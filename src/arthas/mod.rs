//! 功能目录——与 Arthas 交互：用 `jps` 列出 JVM、匹配当前工程、
//! 通过 `arthas-boot.jar --attach-only` 挂载、经 agent 的 HTTP API
//! （`POST http://127.0.0.1:<port>/api`）执行命令、探测端口及其所属 PID，
//! 并检测运行中应用的端口、context path 和 Jackson 可用性。

use openidea_plugin::HttpRequest;
use openidea_plugin::host;
use serde_json::{Value, json};

use crate::analysis::project::ProjectInfo;

/// `jps -lvm` 报告的一个 JVM 进程。
#[derive(Clone, Debug)]
pub struct Target {
    pub pid: String,
    pub main: String,
    pub args: String,
    pub score: i32,
    pub reason: String,
}

/// 编译进插件的内置 Arthas 启动器。首次使用时写出到插件的私有数据目录，
/// 供 `java -jar` 运行。
pub const BUNDLED_BOOT_VERSION: &str = "4.3.6";
const BUNDLED_BOOT_JAR: &[u8] = include_bytes!("../../assets/arthas-boot.jar");

/// 内置 jar 在插件数据目录中的文件名。
pub fn bundled_jar_name() -> String {
    format!("arthas-boot-{BUNDLED_BOOT_VERSION}.jar")
}

/// 确保内置 `arthas-boot.jar` 存在于插件私有目录（API 1.3 `fs.plugin-dir`，
/// 无需文件系统授权）并返回绝对路径。大小不一致时重写，
/// 例如插件升级后内置了不同版本的 Arthas。
pub fn ensure_bundled_jar() -> Result<String, String> {
    let dir = host::fs::plugin_dir().map_err(|e| format!("无法获取插件数据目录：{e}"))?;
    let path = format!("{}/{}", dir.trim_end_matches(['/', '\\']), bundled_jar_name());
    let up_to_date = host::fs::stat(&path)
        .map(|stat| stat.size == BUNDLED_BOOT_JAR.len() as u64)
        .unwrap_or(false);
    if !up_to_date {
        host::fs::write_bytes(&path, BUNDLED_BOOT_JAR)
            .map_err(|e| format!("无法写出内置 arthas-boot.jar（{}）：{e}", BUNDLED_BOOT_VERSION))?;
    }
    Ok(path)
}

impl Target {
    /// 该 JVM 是否可能属于当前打开的工程。
    pub fn matched(&self) -> bool {
        self.score >= 50
    }

    pub fn to_json(&self, bound_pid: Option<&str>) -> Value {
        json!({
            "pid": self.pid,
            "main": self.main,
            "matched": self.matched(),
            "reason": self.reason,
            "bound": bound_pid == Some(self.pid.as_str()),
        })
    }
}

/// 去掉进程输出中的 ANSI 颜色转义序列。
pub fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for n in chars.by_ref() {
                    if n.is_ascii_alphabetic() {
                        break;
                    }
                }
                continue;
            }
            continue;
        }
        out.push(c);
    }
    out
}

/// 解析 `jps -lvm` 输出。丢弃 `jps` 自身和 Arthas 辅助进程；
/// 其余按与工程的匹配度打分。
pub fn parse_jps(stdout: &str, project: &ProjectInfo) -> Vec<Target> {
    let mut out = Vec::new();
    for line in stdout.lines() {
        let mut fields = line.split_whitespace();
        let Some(pid) = fields.next() else { continue };
        if pid.is_empty() || !pid.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let Some(main) = fields.next() else { continue };
        let args = fields.collect::<Vec<_>>().join(" ");
        let lower = main.to_ascii_lowercase();
        if main.ends_with("Jps") || lower.contains("jps") || lower.contains("arthas-boot") || lower.contains("arthas-core") || lower.contains("arthas-agent") {
            continue;
        }
        let (score, reason) = score(main, &args, project);
        out.push(Target { pid: pid.to_owned(), main: main.to_owned(), args, score, reason });
    }
    out
}

fn simple_name(main: &str) -> &str {
    let file = main.rsplit(['/', '\\']).next().unwrap_or(main);
    let file = file.strip_suffix(".jar").unwrap_or(file);
    file.rsplit('.').next().unwrap_or(file)
}

fn score(main: &str, args: &str, project: &ProjectInfo) -> (i32, String) {
    // 1. 主类与工程源码中的完全一致。
    if !project.main_class.is_empty() && main == project.main_class {
        return (100, "主类匹配".to_owned());
    }
    // 2. JVM 从工程目录内启动，或启动参数中带有工程路径（IDE 经常传入）。
    if !project.root.is_empty() && (args.contains(&project.root) || main.contains(&project.root)) {
        return (90, "项目路径匹配".to_owned());
    }
    let stem = main.rsplit(['/', '\\']).next().unwrap_or(main);
    let is_jar = stem.ends_with(".jar");
    // 3. jar 文件名包含工程的构建名。
    if is_jar && !project.name.is_empty() {
        let jar_stem = stem.trim_end_matches(".jar");
        if jar_stem == project.name || jar_stem.starts_with(&format!("{}-", project.name)) {
            return (80, "包名匹配".to_owned());
        }
    }
    // 4. 类位于工程的根 package 下。
    if !project.package.is_empty() && main.starts_with(&format!("{}.", project.package)) {
        return (60, "包名匹配".to_owned());
    }
    // 5. 最后兜底：名称与构建名相同（Demoboot3 / demoboot3）。
    if !project.name.is_empty() && simple_name(main).eq_ignore_ascii_case(&project.name) {
        return (55, "名称匹配".to_owned());
    }
    (0, String::new())
}

/// 可自动绑定的唯一目标：只有一个匹配，或某个匹配的分数严格高于其他所有匹配。
/// 平局或匹配过多时保持手动选择。
pub fn auto_candidate(targets: &[Target]) -> Option<&Target> {
    let mut matched: Vec<&Target> = targets.iter().filter(|t| t.matched()).collect();
    if matched.is_empty() {
        return None;
    }
    matched.sort_by(|a, b| b.score.cmp(&a.score));
    if matched.len() == 1 || matched[0].score > matched[1].score {
        Some(matched[0])
    } else {
        None
    }
}

pub fn list_targets(project: &ProjectInfo) -> Result<Vec<Target>, String> {
    let output = host::run_process("jps", &["-lvm".to_owned()], None)
        .map_err(|e| format!("无法运行 jps（需要 process:jps 权限）：{e}"))?;
    if output.status != Some(0) {
        return Err(format!("jps 执行失败：{}", output.stderr.trim()));
    }
    Ok(parse_jps(&output.stdout, project))
}

/// `arthas-boot --attach-only` 的结果。
#[derive(Clone, Debug)]
pub struct Attached {
    /// 为 true 表示 agent 已在监听，arthas-boot 跳过了挂载。
    pub already: bool,
}

/// 运行 `java -jar <jar> <pid> --telnet-port <t> --http-port <h> --attach-only`。
pub fn attach(jar: &str, pid: &str, telnet_port: u16, http_port: u16) -> Result<Attached, String> {
    let jar = jar.trim();
    if jar.is_empty() {
        return Err("请先在 Settings › Plugins › dbin-debug-tools 里配置 arthas-boot.jar 的路径".to_owned());
    }
    if pid.is_empty() || !pid.chars().all(|c| c.is_ascii_digit()) {
        return Err(format!("PID 不合法：{pid}"));
    }
    let args: Vec<String> = vec![
        "-jar".to_owned(),
        jar.to_owned(),
        pid.to_owned(),
        "--telnet-port".to_owned(),
        telnet_port.to_string(),
        "--http-port".to_owned(),
        http_port.to_string(),
        "--attach-only".to_owned(),
    ];
    let output = host::run_process("java", &args, None)
        .map_err(|e| format!("无法运行 java（需要 JDK 在 PATH 中并有 process:java 权限）：{e}"))?;
    let stdout = strip_ansi(&output.stdout);
    let stderr = strip_ansi(&output.stderr);
    let combined = format!("{stdout}\n{stderr}");
    let lower = combined.to_ascii_lowercase();
    // 退出码 0 表示 arthas-boot 执行完成；agent 是否真的在监听由随后的 API 探测验证。
// 不同 Arthas 版本的文案不同（"skip attach"、"already using port" 等），
// 所以只用来区分是否复用了已有会话。
    if output.status == Some(0) {
        let already = lower.contains("skip attach") || lower.contains("already using port") || lower.contains("already listen");
        return Ok(Attached { already });
    }
    Err(format!("arthas-boot 挂载失败（退出码 {:?}）：{}", output.status, tail(&combined, 400)))
}

fn tail(s: &str, max: usize) -> String {
    let trimmed = s.trim();
    if trimmed.chars().count() <= max {
        return trimmed.to_owned();
    }
    let skip = trimmed.chars().count() - max;
    format!("…{}", trimmed.chars().skip(skip).collect::<String>())
}

/// Jackson 的 Mapper 类：用于把对象返回值转成 JSON。
pub const JACKSON_MAPPER: &str = "com.fasterxml.jackson.databind.ObjectMapper";

/// 判断 `text` 是否像宿主 HTTP 客户端的超时错误
/// （不同平台 / SDK 版本文案不同）。
fn looks_like_timeout(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("timed out") || lower.contains("timeout") || lower.contains("deadline") || text.contains("超时")
}

/// Arthas 调用未能及时返回时显示的消息。常见原因是 JVM 停在调试断点：
/// 用户在 IDE 中 Resume 之前不会有任何返回。
pub fn timeout_message(timeout_ms: u32) -> String {
    let secs = timeout_ms / 1000;
    format!(
        "调用等待 {secs} 秒后仍未返回（超时）。如果程序暂停在调试断点，请在 IDE 中继续运行（Resume）后重试；也可以在 Settings › Plugins › dbin-debug-tools 调大「调用超时时间」；方法本身执行过久也会这样。"
    )
}

fn api_error(e: openidea_plugin::Error, port: u16, timeout_ms: u32) -> String {
    match e {
        openidea_plugin::Error::Denied(cap) => format!("缺少权限 {cap}"),
        other if looks_like_timeout(&other.to_string()) => timeout_message(timeout_ms),
        other => format!("无法访问 Arthas HTTP API（127.0.0.1:{port}）：{other}"),
    }
}

/// 一次通过 HTTP API 的 `exec` 产生的输出。
#[derive(Clone, Debug)]
pub struct ExecOutput {
    /// 第一个带值的 result 项（ognl/vmtool）打印出的 value。
    pub value: Option<String>,
}

/// 通过 `POST /api` 执行一条 Arthas 命令。`timeout_ms` 控制整个等待时间：
/// `execTimeout` 传给 Arthas，让服务端把任务保持得比默认 30 秒更久（而不是强行中断），
/// HTTP 客户端等待时间略长于服务端，以便收到服务端自己的超时回复。
pub fn exec(port: u16, command: &str, timeout_ms: u32) -> Result<ExecOutput, String> {
    // 在客户端放弃前给服务端留出回复时间。
    let server_timeout = timeout_ms.saturating_sub(1500).max(500);
    let body = json!({ "action": "exec", "command": command, "execTimeout": server_timeout }).to_string();
    let req = HttpRequest {
        method: "POST".to_owned(),
        url: format!("http://127.0.0.1:{port}/api"),
        headers: vec![("Content-Type".to_owned(), "application/json".to_owned())],
        body: Some(body.into_bytes()),
        timeout_ms: Some(timeout_ms),
    };
    let response = host::fetch(&req).map_err(|e| api_error(e, port, timeout_ms))?;
    if response.status != 200 {
        return Err(format!("Arthas HTTP API 返回 HTTP {}：{}", response.status, tail(&response.text(), 200)));
    }
    let text = response.text();
    let parsed: Value = serde_json::from_str(&text).map_err(|_| format!("Arthas 返回了无法解析的内容：{}", tail(&text, 200)))?;
    match parse_exec_response(&parsed) {
        Err(err) if looks_like_timeout(&err) || err.contains("exceeded time limit") => {
            Err(timeout_message(timeout_ms))
        }
        other => other,
    }
}

/// 解析 Arthas HTTP API 的 `state` / `body.results` 结构。
pub fn parse_exec_response(parsed: &Value) -> Result<ExecOutput, String> {
    let state = parsed.get("state").and_then(Value::as_str).unwrap_or("");
    if state != "SUCCEEDED" {
        let message = parsed
            .get("message")
            .and_then(Value::as_str)
            .or_else(|| parsed.get("body").and_then(|b| b.get("message")).and_then(Value::as_str))
            .unwrap_or("命令执行失败");
        return Err(message.trim().to_owned());
    }
    let body = parsed.get("body").cloned().unwrap_or(Value::Null);
    if let Some(job) = body.get("jobStatus").and_then(Value::as_str) {
        if job != "TERMINATED" {
            return Err(format!("Arthas 命令未结束（{job}）"));
        }
    }
    let mut values: Vec<String> = Vec::new();
    let mut error: Option<String> = None;
    if let Some(results) = body.get("results").and_then(Value::as_array) {
        for item in results {
            let code = item.get("statusCode").and_then(Value::as_i64);
            if code.is_some_and(|c| c != 0) {
                error = Some(
                    item.get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("Arthas 命令返回错误")
                        .trim()
                        .to_owned(),
                );
                continue;
            }
            if let Some(v) = item.get("value") {
                values.push(match v {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                });
            }
        }
    }
    if let Some(err) = error {
        return Err(err);
    }
    Ok(ExecOutput { value: if values.is_empty() { None } else { Some(values.join("\n")) } })
}

/// Arthas HTTP API 是否在 `port` 上响应。
pub fn probe(port: u16) -> bool {
    exec(port, "version", 3000).is_ok()
}

/// JVM runtime 名称中的 PID 部分（`"14294@host"` → `"14294"`）。
pub fn parse_runtime_pid(raw: &str) -> Option<String> {
    let text = pretty_value(raw);
    // HotSpot 的 runtime 名称是 `<pid>@<host>`；要求包含 `@`，
// 避免把其他数字输出误当成 PID。
    let (pid, host) = text.split_once('@')?;
    let pid = pid.trim();
    if !pid.is_empty() && !host.trim().is_empty() && pid.chars().all(|c| c.is_ascii_digit()) {
        Some(pid.to_owned())
    } else {
        None
    }
}

/// 在 `port` 上响应 Arthas HTTP API 的 JVM 的 PID（能读到的话）。
pub fn pid_on_port(port: u16) -> Option<String> {
    let output = exec(
        port,
        "ognl '@java.lang.management.ManagementFactory@getRuntimeMXBean().getName()'",
        2500,
    )
    .ok()?;
    parse_runtime_pid(output.value.as_deref()?)
}

/// 尽力而为的 `stop`：关闭 agent 并释放其端口。
pub fn stop(port: u16) {
    let _ = exec(port, "stop", 3000);
}

/// 解开 Arthas 的 `@Type[value]` 包装：`@String[hi]` → `hi`。
pub fn pretty_value(raw: &str) -> String {
    let trimmed = raw.trim();
    if !trimmed.starts_with('@') || !trimmed.ends_with(']') {
        return trimmed.to_owned();
    }
    let Some(open) = trimmed.find('[') else { return trimmed.to_owned() };
    // 包装类型名中不含空白：`@String[`、`@ArrayList[`。
    if trimmed[1..open].chars().any(char::is_whitespace) || open <= 1 {
        return trimmed.to_owned();
    }
    trimmed[open + 1..trimmed.len() - 1].trim().to_owned()
}

/// 通过运行中的 ApplicationContext 读取一个 Spring 环境属性
/// （返回解开包装后的值，例如 `"8080"`）。应用可能有多个上下文
/// （Spring Cloud bootstrap 父上下文、management 上下文等），
/// 因此会检查所有实例，并在 Web 上下文包含该属性时优先使用它。
fn spring_property(port: u16, key: &str) -> Option<String> {
    let command = format!(
        "vmtool --action getInstances --className org.springframework.context.ApplicationContext --limit 5 --express '(#ws = instances.{{? #this.getClass().getName().contains(\"Web\") && #this.getEnvironment().getProperty(\"{key}\") != null}}, #cs = instances.{{? #this.getEnvironment().getProperty(\"{key}\") != null}}, #c = (#ws.size() > 0 ? #ws[0] : (#cs.size() > 0 ? #cs[0] : null)), #c == null ? null : #c.getEnvironment().getProperty(\"{key}\"))'"
    );
    let out = exec(port, &command, 4000).ok()?;
    let value = pretty_value(out.value.as_deref()?);
    (!value.is_empty() && value != "null").then_some(value)
}

/// 被绑定的 Spring Boot 应用实际启动的 HTTP 端口：`local.server.port` 在 Web 服务器启动时
/// 由 Spring Boot 设置（也能反映 `server.port=0` 随机端口），
/// 读取不到时回退到 `server.port`。
pub fn detect_app_port(port: u16) -> Option<u16> {
    for key in ["local.server.port", "server.port"] {
        if let Some(raw) = spring_property(port, key) {
            if let Ok(p) = raw.trim().parse::<u16>() {
                if p > 0 {
                    return Some(p);
                }
            }
        }
    }
    None
}

/// 运行中的 Spring Boot 应用实际提供的 context path，从 Spring Environment 读取
/// （Boot 2+ 为 `server.servlet.context-path`，Boot 1.x 为 `server.context-path`）。
/// 涵盖 profile、Apollo/Nacos 配置和 `-D` 覆盖；应用没有 Spring 上下文或两者都未设置时返回 `None`。
pub fn detect_context_path(port: u16) -> Option<String> {
    for key in ["server.servlet.context-path", "server.context-path"] {
        if let Some(raw) = spring_property(port, key) {
            let normalised = crate::analysis::project::normalise_context(&raw);
            if !normalised.is_empty() {
                return Some(normalised);
            }
        }
    }
    None
}

/// Jackson 是否在应用 classpath 上，从而可在 JVM 内把对象返回值序列化为 JSON。
/// 先通过 Spring 上下文的类加载器探测（对可执行 Spring Boot jar 也有效），
/// 再通过 OGNL 自己的类加载器探测普通 classpath 应用。
pub fn jackson_ready(port: u16) -> bool {
    let via_ctx = format!(
        "vmtool --action getInstances --className org.springframework.context.ApplicationContext --limit 1 --express '@java.lang.Class@forName(\"{JACKSON_MAPPER}\", true, instances[0].getClassLoader()).getName()'"
    );
    if mapper_probe_ok(port, &via_ctx) {
        return true;
    }
    let via_ognl = format!("ognl 'new {JACKSON_MAPPER}().getClass().getName()'");
    mapper_probe_ok(port, &via_ognl)
}

fn mapper_probe_ok(port: u16, command: &str) -> bool {
    match exec(port, command, 3000) {
        Ok(out) => out.value.as_deref().map(pretty_value).is_some_and(|v| v == JACKSON_MAPPER),
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project() -> ProjectInfo {
        ProjectInfo {
            root: "/work/demoboot3".to_owned(),
            name: "demoboot3".to_owned(),
            main_class: "com.dbin.demoboot3.Demoboot3Application".to_owned(),
            package: "com.dbin.demoboot3".to_owned(),
            port: 8080,
            context_path: String::new(),
        }
    }

    const JPS: &str = "800 /opt/homebrew/Cellar/jenkins/2.528/libexec/jenkins.war --httpPort=7000\n\
14294 com.dbin.demoboot3.Demoboot3Application -Dspring.output.ansi.enabled=always\n\
14391 /Users/dbin/project/plugin/arthas-boot.jar\n\
20156 com.demo.DemoApp\n\
20995 jdk.jcmd/sun.tools.jps.Jps -lvm -Dapplication.home=/opt/jdk\n";

    #[test]
    fn jps_output_is_parsed_without_jps_and_arthas_helper_processes() {
        let list = parse_jps(JPS, &project());
        let pids: Vec<&str> = list.iter().map(|t| t.pid.as_str()).collect();
        assert_eq!(pids, ["800", "14294", "20156"]);
        let app = list.iter().find(|t| t.pid == "14294").unwrap();
        assert_eq!(app.main, "com.dbin.demoboot3.Demoboot3Application");
        assert_eq!(app.score, 100);
        assert_eq!(app.reason, "主类匹配");
        assert!(app.matched());
        assert!(!list.iter().find(|t| t.pid == "20156").unwrap().matched());
    }

    #[test]
    fn scoring_covers_jar_name_package_path_and_name() {
        // jar 名包含构建名
        let (by_jar, reason) = score("/opt/app/demoboot3-0.0.1-SNAPSHOT.jar", "", &project());
        assert_eq!((by_jar, reason.as_str()), (80, "包名匹配"));
        // 工程 package 内的另一个类，主类未知
        let mut p = project();
        p.main_class.clear();
        let (by_package, _) = score("com.dbin.demoboot3.tools.OtherMain", "", &p);
        assert_eq!(by_package, 60);
        // 启动参数中包含工程根目录
        let (by_root, _) = score("com.other.Main", "-Dapp.root=/work/demoboot3", &project());
        assert_eq!(by_root, 90);
        // 最后兜底：简单名相同
        let mut p = project();
        p.main_class.clear();
        p.package.clear();
        let (by_name, _) = score("com.other.DemoBoot3", "", &p);
        assert_eq!(by_name, 55);
    }

    #[test]
    fn auto_candidate_requires_one_match_or_a_unique_best_score() {
        let a = Target { pid: "1".into(), main: "a".into(), args: String::new(), score: 100, reason: "x".into() };
        let b = Target { pid: "2".into(), main: "b".into(), args: String::new(), score: 80, reason: "y".into() };
        let none = Target { pid: "3".into(), main: "c".into(), args: String::new(), score: 0, reason: String::new() };
        assert_eq!(auto_candidate(&[a.clone(), none.clone()]).map(|t| t.pid.as_str()), Some("1"));
        assert_eq!(auto_candidate(&[a.clone(), b.clone(), none.clone()]).map(|t| t.pid.as_str()), Some("1"));
        // 平局：保持手动
        let b2 = Target { score: 100, ..b.clone() };
        assert!(auto_candidate(&[a.clone(), b2, none.clone()]).is_none());
        // 没有任何匹配
        assert!(auto_candidate(&[none]).is_none());
    }

    #[test]
    fn ansi_colours_are_stripped() {
        assert_eq!(strip_ansi("\x1b[32m[INFO]\x1b[0m Attach process 1 success."), "[INFO] Attach process 1 success.");
    }

    fn api(state: &str, body: Value) -> Value {
        json!({ "state": state, "body": body })
    }

    #[test]
    fn exec_response_reads_values_and_errors() {
        let ok = api("SUCCEEDED", json!({ "jobStatus": "TERMINATED", "results": [
            { "jobId": 1, "type": "ognl", "value": "@String[hi bob 7]" },
            { "jobId": 1, "statusCode": 0, "type": "status" }
        ]}));
        assert_eq!(parse_exec_response(&ok).unwrap().value.as_deref(), Some("@String[hi bob 7]"));

        let failed = api("SUCCEEDED", json!({ "jobStatus": "TERMINATED", "results": [
            { "jobId": 2, "message": "Can not find class by class name: com.nope.X.", "statusCode": -1, "type": "status" }
        ]}));
        let err = parse_exec_response(&failed).unwrap_err();
        assert!(err.contains("Can not find class"), "{err}");

        let unknown = json!({ "state": "FAILED", "message": "Exec command failed: command not found", "body": {} });
        assert!(parse_exec_response(&unknown).unwrap_err().contains("command not found"));

        let pending = api("SUCCEEDED", json!({ "jobStatus": "RUNNING", "results": [] }));
        assert!(parse_exec_response(&pending).unwrap_err().contains("RUNNING"));

        let empty = api("SUCCEEDED", json!({ "jobStatus": "TERMINATED", "results": [
            { "jobId": 3, "statusCode": 0, "type": "status" }
        ]}));
        assert_eq!(parse_exec_response(&empty).unwrap().value, None);
    }

    #[test]
    fn pretty_value_unwraps_arthas_type_markers() {
        assert_eq!(pretty_value("@String[hi bob 7]"), "hi bob 7");
        assert_eq!(pretty_value("@Integer[42]"), "42");
        assert_eq!(pretty_value("@ArrayList[\n    @Integer[1],\n]"), "@Integer[1],");
        assert_eq!(pretty_value("plain text"), "plain text");
        assert_eq!(pretty_value("null"), "null");
        assert_eq!(pretty_value("@String[a [b] c]"), "a [b] c");
    }

    #[test]
    fn runtime_name_yields_the_pid() {
        assert_eq!(parse_runtime_pid("@String[14294@dbins-MacBook.local]").as_deref(), Some("14294"));
        assert_eq!(parse_runtime_pid("14294@host"), Some("14294".to_owned()));
        assert_eq!(parse_runtime_pid("@Integer[3]"), None);
        assert_eq!(parse_runtime_pid("@String[hi bob 7]"), None);
        assert_eq!(parse_runtime_pid("14294"), None);
        assert_eq!(parse_runtime_pid(""), None);
    }

    #[test]
    fn bundled_jar_is_written_into_the_plugin_data_directory() {
        let _host = openidea_plugin::mock::MockHost::install();
        let path = ensure_bundled_jar().unwrap();
        assert!(path.ends_with(&format!("/{}", bundled_jar_name())), "{path}");
        assert_eq!(host::fs::stat(&path).unwrap().size, BUNDLED_BOOT_JAR.len() as u64);
        assert_eq!(host::fs::read_bytes(&path).unwrap(), BUNDLED_BOOT_JAR);
        // 第二次调用复用已有文件并返回同一路径。
        assert_eq!(ensure_bundled_jar().unwrap(), path);
    }

    fn api_ok(value: &str, kind: &str) -> openidea_plugin::HttpResponse {
        openidea_plugin::HttpResponse {
            status: 200,
            headers: vec![("Content-Type".into(), "application/json".into())],
            body: json!({ "state": "SUCCEEDED", "body": { "jobStatus": "TERMINATED", "results": [
                { "type": kind, "value": value }, { "statusCode": 0, "type": "status" }
            ]}}).to_string().into_bytes(),
        }
    }

    #[test]
    fn exec_passes_exec_timeout_and_maps_server_timeouts_to_a_breakpoint_hint() {
        let host = openidea_plugin::mock::MockHost::install().with_capabilities(&["net:127.0.0.1"]);
        host.on_fetch(|_| {
            Ok(openidea_plugin::HttpResponse {
                status: 200,
                headers: vec![("Content-Type".into(), "application/json".into())],
                body: json!({
                    "state": "INTERRUPTED",
                    "message": "The job is exceeded time limit, force interrupt",
                    "body": { "jobStatus": "RUNNING", "timeExpired": true }
                }).to_string().into_bytes(),
            })
        });
        let err = exec(8563, "ognl '@java.lang.Thread@sleep(8000)'", 5000).unwrap_err();
        assert!(err.contains("调试断点"), "{err}");
        assert!(err.contains("5 秒"), "{err}");
        let req = host.requests().pop().expect("request");
        let sent: Value = serde_json::from_slice(req.body.as_deref().unwrap()).unwrap();
        assert_eq!(sent["execTimeout"], 3500, "server must be told to wait longer than its 30 s default");
    }

    #[test]
    fn a_client_side_timeout_is_also_explained() {
        let host = openidea_plugin::mock::MockHost::install().with_capabilities(&["net:127.0.0.1"]);
        host.on_fetch(|_| Err(openidea_plugin::Error::Failed("request timed out".into())));
        let err = exec(8563, "version", 3000).unwrap_err();
        assert!(err.contains("调试断点") && err.contains("3 秒"), "{err}");
    }

    #[test]
    fn detect_app_port_reads_the_spring_environment() {
        let host = openidea_plugin::mock::MockHost::install().with_capabilities(&["net:127.0.0.1"]);
        host.on_fetch(|req| {
            let raw = String::from_utf8_lossy(req.body.as_deref().unwrap_or_default()).to_string();
            let cmd = serde_json::from_str::<Value>(&raw).unwrap_or(Value::Null)["command"].as_str().unwrap_or("").to_owned();
            if cmd.contains(r#"getProperty("local.server.port")"#) {
                Ok(api_ok("@String[18099]", "vmtool"))
            } else {
                Ok(api_ok("null", "vmtool"))
            }
        });
        assert_eq!(detect_app_port(8563), Some(18099));
        let commands: Vec<String> = host
            .requests()
            .iter()
            .filter_map(|r| serde_json::from_slice::<Value>(r.body.as_deref()?).ok()?.get("command")?.as_str().map(str::to_owned))
            .collect();
        assert_eq!(commands.len(), 1, "local.server.port found on first try: {commands:?}");
        assert!(commands[0].contains("getEnvironment().getProperty"));
    }

    #[test]
    fn detect_app_port_falls_back_to_server_port_and_ignores_junk() {
        let host = openidea_plugin::mock::MockHost::install().with_capabilities(&["net:127.0.0.1"]);
        host.on_fetch(|req| {
            let raw = String::from_utf8_lossy(req.body.as_deref().unwrap_or_default()).to_string();
            let cmd = serde_json::from_str::<Value>(&raw).unwrap_or(Value::Null)["command"].as_str().unwrap_or("").to_owned();
            if cmd.contains(r#"getProperty("server.port")"#) {
                Ok(api_ok("@Integer[19090]", "vmtool"))
            } else {
                Ok(api_ok("null", "vmtool"))
            }
        });
        assert_eq!(detect_app_port(8563), Some(19090));
    }

    #[test]
    fn detect_app_port_returns_none_without_a_spring_context() {
        let host = openidea_plugin::mock::MockHost::install().with_capabilities(&["net:127.0.0.1"]);
        host.on_fetch(|_| Ok(api_ok("@String[hi bob 7]", "vmtool")));
        assert_eq!(detect_app_port(8563), None);
    }

    #[test]
    fn jackson_ready_checks_the_context_loader_then_plain_ognl() {
        let host = openidea_plugin::mock::MockHost::install().with_capabilities(&["net:127.0.0.1"]);
        host.on_fetch(|req| {
            let raw = String::from_utf8_lossy(req.body.as_deref().unwrap_or_default()).to_string();
            let cmd = serde_json::from_str::<Value>(&raw).unwrap_or(Value::Null)["command"].as_str().unwrap_or("").to_owned();
            if cmd.contains("ApplicationContext") {
                Ok(api_ok(&format!("@String[{JACKSON_MAPPER}]"), "vmtool"))
            } else {
                Ok(api_ok(&format!("@String[{JACKSON_MAPPER}]"), "ognl"))
            }
        });
        assert!(jackson_ready(8563));
        let commands: Vec<String> = host
            .requests()
            .iter()
            .filter_map(|r| serde_json::from_slice::<Value>(r.body.as_deref()?).ok()?.get("command")?.as_str().map(str::to_owned))
            .collect();
        assert_eq!(commands.len(), 1);
        assert!(commands[0].contains("instances[0].getClassLoader()"), "{}", commands[0]);
        assert!(commands[0].contains("getName()"), "{}", commands[0]);
    }

    #[test]
    fn jackson_ready_falls_back_to_ognl_and_rejects_unrelated_output() {
        let host = openidea_plugin::mock::MockHost::install().with_capabilities(&["net:127.0.0.1"]);
        host.on_fetch(|req| {
            let raw = String::from_utf8_lossy(req.body.as_deref().unwrap_or_default()).to_string();
            let cmd = serde_json::from_str::<Value>(&raw).unwrap_or(Value::Null)["command"].as_str().unwrap_or("").to_owned();
            if cmd.starts_with("ognl 'new ") {
                Ok(api_ok(&format!("@String[{JACKSON_MAPPER}]"), "ognl"))
            } else {
                Ok(openidea_plugin::HttpResponse {
                    status: 200,
                    headers: vec![("Content-Type".into(), "application/json".into())],
                    body: json!({ "state": "SUCCEEDED", "body": { "jobStatus": "TERMINATED", "results": [
                        { "type": "status", "statusCode": -1, "message": "java.lang.ClassNotFoundException: com.fasterxml.jackson.databind.ObjectMapper" }
                    ]}}).to_string().into_bytes(),
                })
            }
        });
        assert!(jackson_ready(8563));
        assert_eq!(host.requests().len(), 2);
    }

    #[test]
    fn jackson_ready_is_false_when_probes_return_something_else() {
        let host = openidea_plugin::mock::MockHost::install().with_capabilities(&["net:127.0.0.1"]);
        host.on_fetch(|_| Ok(api_ok("@String[hi bob 7]", "vmtool")));
        assert!(!jackson_ready(8563));
    }

    #[test]
    fn attach_accepts_a_zero_exit_and_leaves_liveness_to_the_probe() {
        use openidea_plugin::ProcessOutput;
        let host = openidea_plugin::mock::MockHost::install().with_capabilities(&["process:java"]);
        host.on_process("java", |_, _| {
            Ok(ProcessOutput { status: Some(0), stdout: "[INFO] attached 7\n".into(), stderr: String::new() })
        });
        let attached = attach("/tmp/arthas-boot.jar", "7", 3658, 8563).unwrap();
        assert!(!attached.already);
        host.on_process("java", |_, _| {
            Ok(ProcessOutput { status: Some(0), stdout: "The target process already listen port 3658, skip attach.\n".into(), stderr: String::new() })
        });
        assert!(attach("/tmp/arthas-boot.jar", "7", 3658, 8563).unwrap().already);
    }

}
