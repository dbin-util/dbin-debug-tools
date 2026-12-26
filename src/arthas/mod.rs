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

/// 固定版本的内置 Arthas 运行时文件，全部逐字节取自官方发行 zip
/// `com.taobao.arthas:arthas-packaging:4.3.6:bin`（SHA-256 见 README 与单测）。
/// 编译期随 `include_bytes!` 嵌入签名组件，挂载时不访问任何外部网络。
const BUNDLED_CORE_JAR: &[u8] = include_bytes!("../../assets/arthas-core.jar");
const BUNDLED_AGENT_JAR: &[u8] = include_bytes!("../../assets/arthas-agent.jar");
const BUNDLED_SPY_JAR: &[u8] = include_bytes!("../../assets/arthas-spy.jar");
const BUNDLED_CLIENT_JAR: &[u8] = include_bytes!("../../assets/arthas-client.jar");
const BUNDLED_LOGBACK_XML: &[u8] = include_bytes!("../../assets/logback.xml");
const BUNDLED_ARTHAS_PROPS: &[u8] = include_bytes!("../../assets/arthas.properties");

/// 官方 `arthas-core.jar` 的固定 SHA-256，释放时由校验器强制核对。
pub const BUNDLED_CORE_SHA256: &str = "08eef37c45ecc29b1de8c0c0cac9827c0d8eea1051bf69df2330a45e02ff18bf";

/// 宿主 `fs.write-bytes` 单次上限为 16 MiB，而官方 `arthas-core.jar` 为 16.51 MiB。
/// 因此按 8 MiB 切成两段分别写入插件私有目录，再由自带的极简 Java 校验器拼接。
const CORE_PART1_LEN: usize = 8 * 1024 * 1024;
const EXTRACTOR_CLASS_NAME: &str = "ExtractArthasCore";
const EXTRACTOR_CLASS_BYTES: &[u8] = include_bytes!("../../assets/ExtractArthasCore.class");

/// 内置 jar 在插件数据目录中的文件名。
pub fn bundled_jar_name() -> String {
    format!("arthas-boot-{BUNDLED_BOOT_VERSION}.jar")
}

/// 固定运行时目录在插件数据目录下的文件夹名。
pub fn runtime_dir_name() -> String {
    format!("arthas-runtime-{BUNDLED_BOOT_VERSION}")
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

/// 确保内置固定版本 Arthas 运行时完整存在于插件私有目录，返回 `(arthas-boot.jar 路径, arthas-home 目录)`。
/// 之后挂载始终传 `--arthas-home <runtime_dir>`，使 `arthas-boot` 直接进入 `verifyArthasHome`
/// 分支，绝不查询 `arthas.aliyun.com`、也不下载或解析其它版本。
pub fn ensure_bundled_runtime() -> Result<(String, String), String> {
    let jar = ensure_bundled_jar()?;
    let dir = host::fs::plugin_dir().map_err(|e| format!("无法获取插件数据目录：{e}"))?;
    let base = dir.trim_end_matches(['/', '\\']).to_owned();
    let runtime_dir = format!("{base}/{}", runtime_dir_name());
    let core_path = format!("{runtime_dir}/arthas-core.jar");
    let part1_path = format!("{base}/arthas-core-{BUNDLED_BOOT_VERSION}.part1");
    let part2_path = format!("{base}/arthas-core-{BUNDLED_BOOT_VERSION}.part2");
    let helper_path = format!("{base}/{EXTRACTOR_CLASS_NAME}.class");

    let helper_ok = host::fs::stat(&helper_path)
        .map(|s| s.size == EXTRACTOR_CLASS_BYTES.len() as u64)
        .unwrap_or(false);
    if !helper_ok {
        host::fs::write_bytes(&helper_path, EXTRACTOR_CLASS_BYTES)
            .map_err(|e| format!("无法写出内置运行时校验器：{e}"))?;
    }

    // 已有缓存仍交给校验器核对 SHA-256；只有缺失或大小不对时才重新写出两段字节。
    let core_size_ok = host::fs::stat(&core_path)
        .map(|s| s.size == BUNDLED_CORE_JAR.len() as u64)
        .unwrap_or(false);
    if !core_size_ok {
        let (part1, part2) = BUNDLED_CORE_JAR.split_at(CORE_PART1_LEN);
        host::fs::write_bytes(&part1_path, part1)
            .map_err(|e| format!("无法写出内置 arthas-core 分片 1：{e}"))?;
        host::fs::write_bytes(&part2_path, part2)
            .map_err(|e| format!("无法写出内置 arthas-core 分片 2：{e}"))?;
    }

    // 参数全部来自插件私有目录常量，不接受任何工程配置或用户输入；只使用已有的 process:java 权限。
    let args: Vec<String> = vec![
        "-cp".to_owned(),
        base.clone(),
        EXTRACTOR_CLASS_NAME.to_owned(),
        runtime_dir.clone(),
        part1_path,
        part2_path,
        BUNDLED_CORE_SHA256.to_owned(),
    ];
    run_core_extractor(&args)?;
    let extracted_ok = host::fs::stat(&core_path)
        .map(|s| s.size == BUNDLED_CORE_JAR.len() as u64)
        .unwrap_or(false);
    if !extracted_ok {
        return Err("内置 arthas-core.jar 释放后不存在或大小不符".to_owned());
    }

    // 运行时目录已由上面的工具创建；其余单文件均远小于 16 MiB，直接写入。
    let small_files: [(&str, &[u8]); 5] = [
        ("arthas-agent.jar", BUNDLED_AGENT_JAR),
        ("arthas-spy.jar", BUNDLED_SPY_JAR),
        ("arthas-client.jar", BUNDLED_CLIENT_JAR),
        ("logback.xml", BUNDLED_LOGBACK_XML),
        ("arthas.properties", BUNDLED_ARTHAS_PROPS),
    ];
    for (name, bytes) in small_files {
        let path = format!("{runtime_dir}/{name}");
        // 每次绑定都重写这些小文件，保证内容始终与签名包内嵌的固定版本字节一致
        //（不做仅按文件大小判断的缓存复用）。
        host::fs::write_bytes(&path, bytes).map_err(|e| format!("无法写出内置 {name}：{e}"))?;
    }
    Ok((jar, runtime_dir))
}

#[cfg(not(test))]
fn run_core_extractor(args: &[String]) -> Result<(), String> {
    let output = host::run_process("java", args, None)
        .map_err(|e| format!("无法运行 java 释放内置 Arthas 运行时（需要 process:java 权限）：{e}"))?;
    if output.status == Some(0) {
        return Ok(());
    }
    let combined = strip_ansi(&format!("{}\n{}", output.stdout, output.stderr));
    Err(format!("内置 Arthas 运行时释放或校验失败（退出码 {:?}）：{}", output.status, tail(&combined, 300)))
}

/// 单元测试接缝：mock 宿主不允许在 `on_process` 回调内重入 fs 写入，且测试不应依赖本机 JVM。
/// 默认行为在宿主 fs 虚拟文件系统里放入官方 core jar，并记录参数供测试断言。
#[cfg(test)]
thread_local! {
    static EXTRACTOR_CALLS: std::cell::RefCell<Vec<Vec<String>>> = const { std::cell::RefCell::new(Vec::new()) };
    static EXTRACTOR_FAILURE: std::cell::Cell<Option<&'static str>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
fn run_core_extractor(args: &[String]) -> Result<(), String> {
    EXTRACTOR_CALLS.with(|c| c.borrow_mut().push(args.to_vec()));
    if let Some(msg) = EXTRACTOR_FAILURE.with(|f| f.get()) {
        return Err(format!("内置 Arthas 运行时释放或校验失败：{msg}"));
    }
    host::fs::write_bytes(&format!("{}/arthas-core.jar", args[3]), BUNDLED_CORE_JAR)
        .map_err(|e| format!("测试写入模拟 core 失败：{e}"))
}

#[cfg(test)]
pub(crate) fn test_extractor_calls() -> Vec<Vec<String>> {
    EXTRACTOR_CALLS.with(|c| c.borrow().clone())
}

#[cfg(test)]
pub(crate) fn test_clear_extractor_calls() {
    EXTRACTOR_CALLS.with(|c| c.borrow_mut().clear());
    EXTRACTOR_FAILURE.with(|f| f.set(None));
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

/// 运行 `java -jar <jar> <pid> --arthas-home <dir> --target-ip 127.0.0.1 --telnet-port <t> --http-port <h> --attach-only`。
pub fn attach(jar: &str, runtime_home: &str, pid: &str, telnet_port: u16, http_port: u16) -> Result<Attached, String> {
    let jar = jar.trim();
    let runtime_home = runtime_home.trim();
    if jar.is_empty() || runtime_home.is_empty() {
        return Err("内置 Arthas 启动器或运行时目录路径为空".to_owned());
    }
    if pid.is_empty() || !pid.chars().all(|c| c.is_ascii_digit()) {
        return Err(format!("PID 不合法：{pid}"));
    }
    let args: Vec<String> = vec![
        "-jar".to_owned(),
        jar.to_owned(),
        pid.to_owned(),
        "--arthas-home".to_owned(),
        runtime_home.to_owned(),
        "--target-ip".to_owned(),
        "127.0.0.1".to_owned(),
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
    fn bundled_runtime_assets_are_the_pinned_official_arthas_436_files() {
        assert_eq!(BUNDLED_BOOT_VERSION, "4.3.6");
        assert_eq!(sha256_hex(BUNDLED_BOOT_JAR), "88e6c30beec6d9bb22a0e527a5d696add8a03e052d8541d58f04939b04322759");
        assert_eq!(BUNDLED_CORE_JAR.len(), 17_320_234);
        assert_eq!(sha256_hex(BUNDLED_CORE_JAR), BUNDLED_CORE_SHA256);
        assert_eq!(sha256_hex(BUNDLED_AGENT_JAR), "fe8e41afd399652788b2fd511c889a371256ff0b473b97a54ac7f004ce93ae3f");
        assert_eq!(sha256_hex(BUNDLED_SPY_JAR), "9b3491e82510f52031089c4691a44136f89afeae569804b6a23cc915fc36f91e");
        assert_eq!(sha256_hex(BUNDLED_CLIENT_JAR), "26fcbb608233f4989a54ae49e5affaf0e791845cf26a374304a6b39205fd9e4c");
        assert_eq!(sha256_hex(BUNDLED_LOGBACK_XML), "e038b9c097cf0fe801483c65871565f6d120c1365c4d55b65666b05d533f7445");
        assert_eq!(sha256_hex(BUNDLED_ARTHAS_PROPS), "74b8083c189078f5f294596fbcc4014cc483db95635927b8f37691eadddf6270");
        // 拆分的两段都远小于宿主单次写入 16 MiB 的上限。
        let (p1, p2) = BUNDLED_CORE_JAR.split_at(CORE_PART1_LEN);
        assert!(p1.len() < 16 * 1024 * 1024 && p2.len() < 16 * 1024 * 1024);
    }

    #[test]
    fn bundled_runtime_is_released_and_verified_in_plugin_private_dir() {
        let pre = openidea_plugin::mock::MockHost::install();
        let runtime_fs_read = format!("fs.read:{}/{}", host::fs::plugin_dir().unwrap(), runtime_dir_name());
        let _host = pre.with_capabilities(&["process:java", runtime_fs_read.as_str()]);
        test_clear_extractor_calls();
        let (jar, runtime_dir) = ensure_bundled_runtime().unwrap();
        assert!(jar.ends_with(&bundled_jar_name()), "{jar}");
        assert!(runtime_dir.ends_with(&runtime_dir_name()), "{runtime_dir}");
        let plugin_dir = host::fs::plugin_dir().unwrap();
        assert!(runtime_dir.starts_with(&plugin_dir), "runtime must live under plugin_dir");

        let calls = test_extractor_calls();
        assert_eq!(calls.len(), 1);
        let args = &calls[0];
        assert_eq!(args[0], "-cp");
        assert_eq!(args[1], plugin_dir);
        assert_eq!(args[2], "ExtractArthasCore");
        assert_eq!(args[3], runtime_dir);
        assert_eq!(args[6], BUNDLED_CORE_SHA256);

        assert_eq!(host::fs::stat(&format!("{runtime_dir}/arthas-core.jar")).unwrap().size, BUNDLED_CORE_JAR.len() as u64);
        assert_eq!(host::fs::stat(&format!("{runtime_dir}/arthas-agent.jar")).unwrap().size, BUNDLED_AGENT_JAR.len() as u64);
        assert_eq!(host::fs::stat(&format!("{runtime_dir}/arthas-spy.jar")).unwrap().size, BUNDLED_SPY_JAR.len() as u64);
        assert_eq!(host::fs::stat(&format!("{runtime_dir}/arthas-client.jar")).unwrap().size, BUNDLED_CLIENT_JAR.len() as u64);
        assert_eq!(host::fs::stat(&format!("{runtime_dir}/logback.xml")).unwrap().size, BUNDLED_LOGBACK_XML.len() as u64);
        assert_eq!(host::fs::stat(&format!("{runtime_dir}/arthas.properties")).unwrap().size, BUNDLED_ARTHAS_PROPS.len() as u64);

        // 第二次调用复用私有目录，仍会走 SHA-256 校验，不经过外部 shell 或工程路径。
        test_clear_extractor_calls();
        let (_, runtime_dir2) = ensure_bundled_runtime().unwrap();
        assert_eq!(runtime_dir2, runtime_dir);
        assert_eq!(test_extractor_calls().len(), 1);
        // 生产路径只运行 java，不需要额外 process 权限或网络权限。
        assert_eq!(EXTRACTOR_FAILURE.with(|f| f.get()), None);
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
        let attached = attach("/tmp/arthas-boot.jar", "/tmp/arthas-home-4.3.6", "7", 3658, 8563).unwrap();
        assert!(!attached.already);
        host.on_process("java", |args, _| {
            assert!(args.windows(2).any(|w| w[0] == "--arthas-home" && w[1] == "/tmp/arthas-home-4.3.6"));
            assert!(args.windows(2).any(|w| w[0] == "--target-ip" && w[1] == "127.0.0.1"));
            Ok(ProcessOutput { status: Some(0), stdout: "The target process already listen port 3658, skip attach.\n".into(), stderr: String::new() })
        });
        assert!(attach("/tmp/arthas-boot.jar", "/tmp/arthas-home-4.3.6", "7", 3658, 8563).unwrap().already);
    }

}
