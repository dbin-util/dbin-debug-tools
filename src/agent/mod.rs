//! 与目标 JVM 内运行的内置轻量 Agent（`dbin-agent`）交互：
//! 用 `jps` 列出 JVM 并匹配当前工程；把编译进签名包的 `dbin-agent.jar`
//! 释放到插件私有目录，通过 `java -jar`（JDK Attach API）挂载到目标进程；
//! 之后经回环 HTTP（`POST http://127.0.0.1:<port>/api`）发送带 Bearer 令牌的结构化 JSON 请求
//! （version / stop / springProperty / jacksonReady / invoke），不执行任何脚本命令。
//! 每次绑定的会话令牌通过 stdin 传给启动器（绝不放进命令行参数或日志），
//! Agent 只监听 127.0.0.1，无 telnet 端口、无外网请求、无版本检查。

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

/// 内置自研 mini-agent 的版本，必须与 `tools/agent` 中 `AgentEntry.VERSION` 一致
/// （单测会校验两者同步）。
pub const BUNDLED_AGENT_VERSION: &str = "1.0.1";
const BUNDLED_AGENT_JAR: &[u8] = include_bytes!("../../assets/dbin-agent.jar");

/// 内置 agent jar 在插件数据目录中的文件名。
pub fn bundled_jar_name() -> String {
    format!("dbin-agent-{BUNDLED_AGENT_VERSION}.jar")
}

/// 确保内置 `dbin-agent.jar` 存在于插件私有目录（API 1.3 `fs.plugin-dir`，
/// 无需文件系统授权）并返回绝对路径。文件缺失或大小不一致时重写；
/// 文件只有约 111 KB，远小于宿主单次 16 MiB 写入上限，无需分片或额外校验工具。
pub fn ensure_bundled_jar() -> Result<String, String> {
    let dir = host::fs::plugin_dir().map_err(|e| format!("无法获取插件数据目录：{e}"))?;
    let path = format!("{}/{}", dir.trim_end_matches(['/', '\\']), bundled_jar_name());
    let up_to_date = host::fs::stat(&path)
        .map(|stat| stat.size == BUNDLED_AGENT_JAR.len() as u64)
        .unwrap_or(false);
    if !up_to_date {
        host::fs::write_bytes(&path, BUNDLED_AGENT_JAR)
            .map_err(|e| format!("无法写出内置 dbin-agent.jar（{}）：{e}", BUNDLED_AGENT_VERSION))?;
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

/// 解析 `jps -lvm` 输出。丢弃 `jps` 自身和 attach 辅助进程；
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
        if main.ends_with("Jps") || lower.contains("jps") || lower.contains("arthas-boot") || lower.contains("dbin-agent") {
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

/// 生成每次绑定独立的 256 位会话令牌（64 个小写十六进制字符）。
/// std 在 wasm32-wasip2 上用 WASI `random_get`（操作系统 CSPRNG）初始化 `RandomState`。
pub fn generate_token() -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut out = String::with_capacity(64);
    for counter in 0..4u64 {
        let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
        hasher.write_u64(counter);
        out.push_str(&format!("{:016x}", hasher.finish()));
    }
    out
}

fn valid_token(token: &str) -> bool {
    token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit())
}

/// 运行 `java -jar <dbin-agent.jar> <pid> <httpPort>`，通过 JDK Attach API
/// 把内置 agent 加载到目标 JVM，并让它只监听 `127.0.0.1:<httpPort>`。
/// 会话令牌通过 **stdin** 传入：命令行参数里没有任何秘密（`ps`/`jps` 看不到），
/// stdout/stderr 也不会打印令牌。`agentmain` 在返回前同步启动带鉴权的 HTTP 服务。
pub fn attach(jar: &str, pid: &str, http_port: u16, token: &str) -> Result<(), String> {
    let jar = jar.trim();
    if jar.is_empty() {
        return Err("内置 Agent 路径为空".to_owned());
    }
    if pid.is_empty() || !pid.chars().all(|c| c.is_ascii_digit()) {
        return Err(format!("PID 不合法：{pid}"));
    }
    if !valid_token(token) {
        return Err("内置 Agent 会话令牌格式错误".to_owned());
    }
    let args: Vec<String> = vec![
        "-jar".to_owned(),
        jar.to_owned(),
        pid.to_owned(),
        http_port.to_string(),
    ];
    let output = host::run_process("java", &args, Some(token))
        .map_err(|e| format!("无法运行 java（需要 JDK 在 PATH 中并有 process:java 权限）：{e}"))?;
    if output.status == Some(0) {
        return Ok(());
    }
    let combined = strip_ansi(&format!("{}\n{}", output.stdout, output.stderr));
    Err(format!("内置 Agent 挂载失败（退出码 {:?}）：{}", output.status, tail(&combined, 400)))
}

fn tail(s: &str, max: usize) -> String {
    let trimmed = s.trim();
    if trimmed.chars().count() <= max {
        return trimmed.to_owned();
    }
    let skip = trimmed.chars().count() - max;
    format!("…{}", trimmed.chars().skip(skip).collect::<String>())
}

/// 判断 `text` 是否像宿主 HTTP 客户端的超时错误
/// （不同平台 / SDK 版本文案不同）。
fn looks_like_timeout(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("timed out") || lower.contains("timeout") || lower.contains("deadline") || text.contains("超时")
}

/// 调用未能及时返回时显示的消息。常见原因是 JVM 停在调试断点：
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
        other => format!("无法访问内置 Agent（127.0.0.1:{port}）：{other}"),
    }
}

fn agent_http_request(port: u16, token: Option<&str>, body: &Value, timeout_ms: u32) -> HttpRequest {
    let mut headers = vec![("Content-Type".to_owned(), "application/json".to_owned())];
    if let Some(t) = token {
        headers.push(("Authorization".to_owned(), format!("Bearer {t}")));
    }
    HttpRequest {
        method: "POST".to_owned(),
        url: format!("http://127.0.0.1:{port}/api"),
        headers,
        body: Some(body.to_string().into_bytes()),
        timeout_ms: Some(timeout_ms),
    }
}

/// 向内置 Agent 发送一次带 Bearer 鉴权的结构化 JSON 请求。
/// HTTP 401 或 `state != "SUCCEEDED"` 时返回错误消息；服务端 `code = "timeout"` 映射为断点提示。
pub fn call_api(port: u16, token: &str, body: Value, timeout_ms: u32) -> Result<Value, String> {
    let req = agent_http_request(port, Some(token), &body, timeout_ms);
    let response = host::fetch(&req).map_err(|e| api_error(e, port, timeout_ms))?;
    if response.status == 401 {
        return Err("内置 Agent 鉴权失败（401）：访问令牌不匹配或该端口上的 Agent 会话已被替换，请重新绑定进程".to_owned());
    }
    if response.status != 200 {
        return Err(format!("内置 Agent 返回 HTTP {}：{}", response.status, tail(&response.text(), 200)));
    }
    let text = response.text();
    let parsed: Value = serde_json::from_str(&text).map_err(|_| format!("内置 Agent 返回了无法解析的内容：{}", tail(&text, 200)))?;
    if parsed.get("state").and_then(Value::as_str) == Some("SUCCEEDED") {
        return Ok(parsed);
    }
    let message = parsed
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("调用失败")
        .trim()
        .to_owned();
    let is_timeout = parsed.get("code").and_then(Value::as_str) == Some("timeout")
        || looks_like_timeout(&message)
        || message.contains("exceeded time limit");
    if is_timeout {
        Err(timeout_message(timeout_ms))
    } else {
        Err(if message.is_empty() { "调用失败".to_owned() } else { message })
    }
}

/// 读取版本/身份信息；只有对端确实是本插件的 `dbin-agent` 且令牌匹配时才返回 `Some`。
fn version_info(port: u16, token: &str, timeout_ms: u32) -> Option<Value> {
    let parsed = call_api(port, token, json!({ "action": "version" }), timeout_ms).ok()?;
    if parsed.get("agent").and_then(Value::as_str) == Some("dbin-agent") {
        Some(parsed)
    } else {
        None
    }
}

/// 内置 Agent 是否在 `port` 上响应并认可本会话的令牌（不会把其它 HTTP 服务误判成它）。
pub fn probe(port: u16, token: &str) -> bool {
    version_info(port, token, 3000).is_some()
}

/// 端口上是否存在一个开启了 Bearer 鉴权的内置 Agent（用无效令牌探测 401 特征识别）。
/// 只用于避开已被其它窗口或外部会话占用的端口，不会读取其信息、更不会尝试停止它。
pub fn agent_listening(port: u16) -> bool {
    let dummy = "0".repeat(64);
    let req = agent_http_request(port, Some(&dummy), &json!({ "action": "version" }), 1500);
    let Ok(response) = host::fetch(&req) else { return false };
    if response.status != 401 {
        return false;
    }
    serde_json::from_slice::<Value>(&response.body)
        .ok()
        .and_then(|v| v.get("agent").and_then(Value::as_str).map(str::to_owned))
        .as_deref()
        == Some("dbin-agent")
}

/// 在 `port` 上响应的内置 Agent 所在 JVM 的 PID（令牌验证通过后才能读到）。
pub fn pid_on_port(port: u16, token: &str) -> Option<String> {
    let info = version_info(port, token, 2500)?;
    if let Some(n) = info.get("pid").and_then(Value::as_u64) {
        return Some(n.to_string());
    }
    if let Some(n) = info.get("pid").and_then(Value::as_str) {
        if !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()) {
            return Some(n.to_owned());
        }
    }
    let runtime = info.get("runtimeName").and_then(Value::as_str)?;
    let (pid, host) = runtime.split_once('@')?;
    (pid.chars().all(|c| c.is_ascii_digit()) && !host.is_empty()).then(|| pid.to_owned())
}

/// 关闭目标 JVM 中的内置 Agent HTTP 服务并释放端口（不影响目标 JVM 本身）。
/// 只有持有本会话令牌的调用才会被服务端接受。
pub fn stop(port: u16, token: &str) {
    let _ = call_api(port, token, json!({ "action": "stop" }), 3000);
}

/// 通过运行中的 ApplicationContext 读取一个 Spring 环境属性（例如 `"8080"`）。
/// Agent 端会检查最多 5 个上下文并在 Web 上下文包含该属性时优先使用它。
fn spring_property(port: u16, token: &str, key: &str) -> Option<String> {
    let parsed = call_api(port, token, json!({ "action": "springProperty", "key": key }), 4000).ok()?;
    let value = parsed.get("value").and_then(Value::as_str)?.trim().to_owned();
    (!value.is_empty() && value != "null").then_some(value)
}

/// 被绑定的 Spring Boot 应用实际启动的 HTTP 端口：`local.server.port` 在 Web 服务器启动时
/// 由 Spring Boot 设置（也能反映 `server.port=0` 随机端口），
/// 读取不到时回退到 `server.port`。
pub fn detect_app_port(port: u16, token: &str) -> Option<u16> {
    for key in ["local.server.port", "server.port"] {
        if let Some(raw) = spring_property(port, token, key) {
            if let Ok(p) = raw.parse::<u16>() {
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
pub fn detect_context_path(port: u16, token: &str) -> Option<String> {
    for key in ["server.servlet.context-path", "server.context-path"] {
        if let Some(raw) = spring_property(port, token, key) {
            let normalised = crate::analysis::project::normalise_context(&raw);
            if !normalised.is_empty() {
                return Some(normalised);
            }
        }
    }
    None
}

/// Jackson 是否在目标应用可用，从而可在 JVM 内把对象返回值序列化为 JSON、
/// 并把复杂参数反序列化为 POJO。Agent 会依次尝试 Spring 上下文类加载器、
/// 线程上下文类加载器和系统类加载器。
pub fn jackson_ready(port: u16, token: &str) -> bool {
    call_api(port, token, json!({ "action": "jacksonReady" }), 3000)
        .ok()
        .and_then(|v| v.get("ready").and_then(Value::as_bool))
        .unwrap_or(false)
}

/// 一次进程内方法调用的成功结果。
#[derive(Clone, Debug)]
pub struct InvokeOutcome {
    /// 返回值字符串：String 原样，数字/布尔为文本，其余对象在有 Jackson 时为 JSON。
    pub value: String,
    /// 实例获取方式：`None` 表示存活实例或静态直调；`Some("springBean")` 或 `Some("newInstance")`。
    pub via: Option<String>,
}

/// 通过内置 Agent 在目标 JVM 内调用一个方法。实例查找、参数类型转换和重载选择都在
/// Agent 内部一次完成；方法自身抛出的业务异常不会重试。所有请求携带 Bearer 会话令牌。
pub fn invoke(
    port: u16,
    token: &str,
    class_name: &str,
    bean_name: &str,
    method: &str,
    is_static: bool,
    args: &[Value],
    use_jackson: bool,
    timeout_ms: u32,
) -> Result<InvokeOutcome, String> {
    // 客户端在放弃前给服务端留出回复超时消息的时间。
    let server_timeout = timeout_ms.saturating_sub(1500).max(500);
    let body = json!({
        "action": "invoke",
        "className": class_name,
        "beanName": bean_name,
        "method": method,
        "isStatic": is_static,
        "args": args,
        "useJackson": use_jackson,
        "timeoutMs": server_timeout,
    });
    let parsed = call_api(port, token, body, timeout_ms)?;
    let value = match parsed.get("value") {
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
        None => String::new(),
    };
    let via = parsed.get("via").and_then(Value::as_str).map(str::to_owned);
    Ok(InvokeOutcome { value, via })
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
14391 /Users/dbin/project/plugin/dbin-agent-1.0.1.jar 14294 8563\n\
20156 com.demo.DemoApp\n\
20995 jdk.jcmd/sun.tools.jps.Jps -lvm -Dapplication.home=/opt/jdk\n";

    #[test]
    fn jps_output_is_parsed_without_jps_and_agent_helper_processes() {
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
        let (by_jar, reason) = score("/opt/app/demoboot3-0.0.1-SNAPSHOT.jar", "", &project());
        assert_eq!((by_jar, reason.as_str()), (80, "包名匹配"));
        let mut p = project();
        p.main_class.clear();
        let (by_package, _) = score("com.dbin.demoboot3.tools.OtherMain", "", &p);
        assert_eq!(by_package, 60);
        let (by_root, _) = score("com.other.Main", "-Dapp.root=/work/demoboot3", &project());
        assert_eq!(by_root, 90);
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
        let b2 = Target { score: 100, ..b.clone() };
        assert!(auto_candidate(&[a.clone(), b2, none.clone()]).is_none());
        assert!(auto_candidate(&[none]).is_none());
    }

    #[test]
    fn ansi_colours_are_stripped() {
        assert_eq!(strip_ansi("\x1b[32m[INFO]\x1b[0m Attach process 1 success."), "[INFO] Attach process 1 success.");
    }

    #[test]
    fn bundled_agent_is_small_written_to_plugin_dir_and_in_sync_with_java_source() {
        assert!(BUNDLED_AGENT_JAR.len() < 256 * 1024, "agent jar too large: {}", BUNDLED_AGENT_JAR.len());
        assert_eq!(&BUNDLED_AGENT_JAR[..2], b"PK", "must be a zip/jar file");
        let java_entry = include_str!("../../tools/agent/src/io/github/dbin/agent/AgentEntry.java");
        assert!(
            java_entry.contains(&format!("VERSION = \"{BUNDLED_AGENT_VERSION}\"")),
            "BUNDLED_AGENT_VERSION must match AgentEntry.VERSION"
        );

        let _host = openidea_plugin::mock::MockHost::install();
        let path = ensure_bundled_jar().unwrap();
        assert!(path.ends_with(&format!("/{}", bundled_jar_name())), "{path}");
        assert!(path.starts_with(&host::fs::plugin_dir().unwrap()), "must live in plugin private dir");
        assert_eq!(host::fs::stat(&path).unwrap().size, BUNDLED_AGENT_JAR.len() as u64);
        assert_eq!(host::fs::read_bytes(&path).unwrap(), BUNDLED_AGENT_JAR);
        assert_eq!(ensure_bundled_jar().unwrap(), path);
    }

    /// 纯 Rust 的 SHA-256（仅测试用），避免单测依赖外部命令或新增 crate。
    fn sha256_hex(data: &[u8]) -> String {
        const K: [u32; 64] = [
            0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
            0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
            0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
            0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
            0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
            0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
            0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
            0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
        ];
        let mut h: [u32; 8] = [
            0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
        ];
        let bit_len = (data.len() as u64).wrapping_mul(8);
        let mut msg = data.to_vec();
        msg.push(0x80);
        while msg.len() % 64 != 56 {
            msg.push(0);
        }
        msg.extend_from_slice(&bit_len.to_be_bytes());
        for block in msg.chunks_exact(64) {
            let mut w = [0u32; 64];
            for i in 0..16 {
                w[i] = u32::from_be_bytes([block[4 * i], block[4 * i + 1], block[4 * i + 2], block[4 * i + 3]]);
            }
            for i in 16..64 {
                let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
                let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
                w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
            }
            let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh) =
                (h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]);
            for i in 0..64 {
                let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
                let ch = (e & f) ^ ((!e) & g);
                let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
                let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
                let maj = (a & b) ^ (a & c) ^ (b & c);
                let t2 = s0.wrapping_add(maj);
                hh = g; g = f; f = e; e = d.wrapping_add(t1);
                d = c; c = b; b = a; a = t1.wrapping_add(t2);
            }
            for (slot, v) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
                *slot = slot.wrapping_add(v);
            }
        }
        h.iter().map(|v| format!("{v:08x}")).collect()
    }

    #[test]
    fn bundled_agent_jar_matches_the_reproducible_build_hash() {
        assert_eq!(
            sha256_hex(BUNDLED_AGENT_JAR),
            "531af67bf9143fb3fe713d120808a042b6d03989a49505369c268938afd27d74"
        );
    }

    fn ok_json(extra: Value) -> openidea_plugin::HttpResponse {
        let mut body = json!({ "state": "SUCCEEDED" });
        if let (Some(dst), Some(src)) = (body.as_object_mut(), extra.as_object()) {
            for (k, v) in src {
                dst.insert(k.clone(), v.clone());
            }
        }
        openidea_plugin::HttpResponse {
            status: 200,
            headers: vec![("Content-Type".into(), "application/json".into())],
            body: body.to_string().into_bytes(),
        }
    }

    #[test]
    fn session_tokens_are_256_bit_hex_and_unique() {
        let a = generate_token();
        let b = generate_token();
        assert!(valid_token(&a) && valid_token(&b));
        assert_ne!(a, b);
    }

    #[test]
    fn probe_and_pid_require_dbin_agent_identity_and_matching_token() {
        let token = generate_token();
        let host = openidea_plugin::mock::MockHost::install().with_capabilities(&["net:127.0.0.1"]);
        let expected = format!("Bearer {token}");
        host.on_fetch(move |req| {
            let authed = req.headers.iter().any(|(k, v)| k == "Authorization" && v == &expected);
            if !authed {
                return Ok(openidea_plugin::HttpResponse {
                    status: 401,
                    headers: vec![],
                    body: json!({ "state": "FAILED", "code": "unauthorized", "agent": "dbin-agent" }).to_string().into_bytes(),
                });
            }
            Ok(ok_json(json!({ "agent": "dbin-agent", "version": BUNDLED_AGENT_VERSION, "pid": 14294, "runtimeName": "14294@host" })))
        });
        assert!(probe(8563, &token));
        assert_eq!(pid_on_port(8563, &token).as_deref(), Some("14294"));
        assert!(agent_listening(8563), "401 with agent marker identifies a protected agent");

        // 错误令牌不能读取版本或 PID。
        assert!(!probe(8563, &generate_token()));
        assert_eq!(pid_on_port(8563, &generate_token()), None);

        // 令牌正确但对端不是本插件的 agent 也不能误判。
        let expected2 = format!("Bearer {token}");
        host.on_fetch(move |req| {
            let authed = req.headers.iter().any(|(k, v)| k == "Authorization" && v == &expected2);
            if !authed {
                return Ok(openidea_plugin::HttpResponse { status: 401, headers: vec![], body: b"{\"agent\":\"something-else\"}".to_vec() });
            }
            Ok(ok_json(json!({ "agent": "something-else" })))
        });
        assert!(!probe(8563, &token));
        assert!(!agent_listening(8563), "non-agent 401 is not misidentified as dbin-agent");
    }

    #[test]
    fn invoke_sends_structured_payload_with_bearer_header_and_maps_timeout() {
        let token = generate_token();
        let host = openidea_plugin::mock::MockHost::install().with_capabilities(&["net:127.0.0.1"]);
        let expected = format!("Bearer {token}");
        host.on_fetch(move |req| {
            assert!(req.headers.iter().any(|(k, v)| k == "Authorization" && v == &expected), "Bearer header required");
            let sent: Value = serde_json::from_slice(req.body.as_deref().unwrap()).unwrap();
            if sent["className"] == "com.demo.Boom" {
                Ok(openidea_plugin::HttpResponse {
                    status: 200,
                    headers: vec![],
                    body: json!({ "state": "FAILED", "message": "调用等待超时（超过 8 秒）", "code": "timeout" }).to_string().into_bytes(),
                })
            } else {
                Ok(ok_json(json!({ "value": "{\"name\":\"bob\"}", "via": "springBean" })))
            }
        });
        let args = vec![json!({"name": "bob", "age": 7})];
        let out = invoke(8563, &token, "com.demo.UserService", "userService", "save", false, &args, true, 10_000).unwrap();
        assert_eq!(out.value, "{\"name\":\"bob\"}");
        assert_eq!(out.via.as_deref(), Some("springBean"));

        let reqs = host.requests();
        let sent: Value = serde_json::from_slice(reqs[0].body.as_deref().unwrap()).unwrap();
        assert_eq!(sent["action"], "invoke");
        assert_eq!(sent["args"][0]["age"], 7);
        assert_eq!(sent["useJackson"], true);
        assert_eq!(sent["timeoutMs"], 8500, "server timeout leaves client headroom");
        assert!(!String::from_utf8_lossy(reqs[0].body.as_deref().unwrap_or_default()).contains(&token), "token never in request body");
        assert!(!reqs[0].url.contains(&token), "token never in URL");

        let err = invoke(8563, &token, "com.demo.Boom", "", "run", false, &[], false, 10_000).unwrap_err();
        assert!(err.contains("调试断点") && err.contains("10 秒"), "{err}");
    }

    #[test]
    fn unauthorized_401_is_reported_clearly_without_leaking_token() {
        let token = generate_token();
        let host = openidea_plugin::mock::MockHost::install().with_capabilities(&["net:127.0.0.1"]);
        host.on_fetch(|_| Ok(openidea_plugin::HttpResponse {
            status: 401,
            headers: vec![],
            body: br#"{"state":"FAILED","code":"unauthorized","agent":"dbin-agent"}"#.to_vec(),
        }));
        let err = call_api(8563, &token, json!({ "action": "version" }), 3000).unwrap_err();
        assert!(err.contains("401") && err.contains("鉴权"), "{err}");
        assert!(!err.contains(&token));
    }

    #[test]
    fn a_client_side_timeout_is_also_explained() {
        let host = openidea_plugin::mock::MockHost::install().with_capabilities(&["net:127.0.0.1"]);
        host.on_fetch(|_| Err(openidea_plugin::Error::Failed("request timed out".into())));
        let err = call_api(8563, &generate_token(), json!({ "action": "version" }), 3000).unwrap_err();
        assert!(err.contains("调试断点") && err.contains("3 秒"), "{err}");
    }

    #[test]
    fn detect_app_port_reads_spring_property_and_skips_non_numbers() {
        let host = openidea_plugin::mock::MockHost::install().with_capabilities(&["net:127.0.0.1"]);
        host.on_fetch(|req| {
            let raw = String::from_utf8_lossy(req.body.as_deref().unwrap_or_default()).to_string();
            let key = serde_json::from_str::<Value>(&raw).unwrap_or(Value::Null)["key"].as_str().unwrap_or("").to_owned();
            if key == "local.server.port" {
                Ok(ok_json(json!({ "value": "18099" })))
            } else {
                Ok(ok_json(json!({ "value": null })))
            }
        });
        let token = generate_token();
        assert_eq!(detect_app_port(8563, &token), Some(18099));
        assert_eq!(host.requests().len(), 1);

        host.on_fetch(|_| Ok(ok_json(json!({ "value": "not-a-port" }))));
        assert_eq!(detect_app_port(8563, &token), None);
    }

    #[test]
    fn jackson_ready_reads_ready_flag() {
        let host = openidea_plugin::mock::MockHost::install().with_capabilities(&["net:127.0.0.1"]);
        host.on_fetch(|_| Ok(ok_json(json!({ "ready": true }))));
        assert!(jackson_ready(8563, &generate_token()));
        host.on_fetch(|_| Ok(ok_json(json!({ "ready": false }))));
        assert!(!jackson_ready(8563, &generate_token()));
    }

    #[test]
    fn attach_passes_token_via_stdin_never_in_process_arguments() {
        use openidea_plugin::ProcessOutput;
        use std::cell::RefCell;
        use std::rc::Rc;
        let host = openidea_plugin::mock::MockHost::install().with_capabilities(&["process:java"]);
        let seen_stdin: Rc<RefCell<Vec<Option<String>>>> = Rc::new(RefCell::new(Vec::new()));
        let seen = seen_stdin.clone();
        host.on_process("java", move |_, stdin| {
            seen.borrow_mut().push(stdin.map(str::to_owned));
            Ok(ProcessOutput { status: Some(0), stdout: "dbin-agent attached to pid 7 on 127.0.0.1:8564\n".into(), stderr: String::new() })
        });
        let token = generate_token();
        attach("/tmp/plugin/dbin-agent-1.0.1.jar", "7", 8564, &token).unwrap();
        assert_eq!(seen_stdin.borrow().as_slice(), &[Some(token.clone())], "token must arrive on stdin");
        let run = host.process_runs().pop().unwrap();
        assert_eq!(run.program, "java");
        assert_eq!(run.args, ["-jar", "/tmp/plugin/dbin-agent-1.0.1.jar", "7", "8564"]);
        assert!(run.args.iter().all(|a| !a.contains(&token)), "token must never appear in argv");

        host.on_process("java", |_, _| {
            Ok(ProcessOutput { status: Some(1), stdout: String::new(), stderr: "java.io.IOException: Attach not supported\n".into() })
        });
        let err = attach("/tmp/plugin/dbin-agent-1.0.1.jar", "7", 8564, &token).unwrap_err();
        assert!(err.contains("Attach not supported"), "{err}");
        assert!(attach("/tmp/jar", "7; rm -rf /", 8564, &token).is_err());
        assert!(attach("/tmp/jar", "7", 8564, "short-token").is_err());
    }
}
