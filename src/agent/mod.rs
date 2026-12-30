//! 与目标 JVM 内运行的内置轻量 Agent（`dbin-agent`）交互：
//! 用 `jps` 列出 JVM 并匹配当前工程；把编译进签名包的 `dbin-agent.jar`
//! 释放到插件私有目录，通过 `java -jar`（JDK Attach API）挂载到目标进程；
//! 之后经回环 HTTP（`POST http://127.0.0.1:<port>/api`）与内置 Agent 通信
//! （version / stop / springProperty / jacksonReady / invoke），不执行任何脚本命令。
//! 每次绑定的会话密钥通过 stdin 传给启动器（绝不放进命令行参数、日志、URL 或明文头），
//! 且客户端在发送任何业务数据前先完成零秘密的挑战应答以验证对端持有会话密钥并属于目标 PID；
//! 所有业务请求与响应均以会话密钥加密并带 HMAC-SHA256（信封内再校验 token 与 pid），
//! 即使原 JVM 退出后端口被其它本地服务抢占，对方也拿不到方法名、参数或令牌。
//! Agent 只监听 127.0.0.1，无 telnet 端口、无外网请求、无版本检查。

pub(crate) mod crypto;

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
pub const BUNDLED_AGENT_VERSION: &str = "1.1.0";
const BUNDLED_AGENT_JAR: &[u8] = include_bytes!("../../assets/dbin-agent.jar");

/// 内置 agent jar 在插件数据目录中的文件名。
pub fn bundled_jar_name() -> String {
    format!("dbin-agent-{BUNDLED_AGENT_VERSION}.jar")
}

/// 确保内置 `dbin-agent.jar` 存在于插件私有目录（API 1.3 `fs.plugin-dir`，
/// 无需文件系统授权）并返回绝对路径。文件缺失或大小不一致时重写；
/// 文件约 310 KB，远小于宿主单次 16 MiB 写入上限，无需分片或额外校验工具。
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

/// 生成 128 位随机 nonce（32 个小写十六进制字符），用于挑战与信封防重放。
pub fn generate_nonce() -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut out = String::with_capacity(32);
    for counter in 0..2u64 {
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

/// 调用失败详情：`binding_expired` 为 true 表示对端身份/会话认证失败或连接中断，
/// 调用方必须丢弃本地绑定并要求重新挂载，不能把原参数换条连接重发。
#[derive(Debug, Clone)]
pub struct AgentFailure {
    pub message: String,
    pub binding_expired: bool,
}

impl AgentFailure {
    fn expired(message: impl Into<String>) -> Self {
        Self { message: message.into(), binding_expired: true }
    }
    fn normal(message: impl Into<String>) -> Self {
        Self { message: message.into(), binding_expired: false }
    }
}

impl std::fmt::Display for AgentFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

fn raw_post(port: u16, body: &Value, timeout_ms: u32) -> Result<openidea_plugin::HttpResponse, openidea_plugin::Error> {
    let req = HttpRequest {
        method: "POST".to_owned(),
        url: format!("http://127.0.0.1:{port}/api"),
        headers: vec![("Content-Type".to_owned(), "application/json".to_owned())],
        body: Some(body.to_string().into_bytes()),
        timeout_ms: Some(timeout_ms),
    };
    host::fetch(&req)
}

fn transport_failure(e: openidea_plugin::Error, port: u16, timeout_ms: u32, phase: &str) -> AgentFailure {
    match e {
        openidea_plugin::Error::Denied(cap) => AgentFailure::normal(format!("缺少权限 {cap}")),
        other if looks_like_timeout(&other.to_string()) => {
            AgentFailure::normal(format!("{}（127.0.0.1:{port}）", timeout_message(timeout_ms)))
        }
        other => AgentFailure::expired(format!(
            "无法确认内置 Agent 的对端身份（{phase}，127.0.0.1:{port}）：连接失败或对端已断开。为避免把方法名与参数发给占用该端口的其它本地服务，本次操作已中止、未发送业务参数；绑定已失效，请重新绑定进程（{other}）"
        )),
    }
}

/// 零秘密预检握手：只发送随机 nonce（无 Authorization 头、无 token、无业务数据），
/// 校验对端返回的 `pid` 以及 `HMAC-SHA256(kSrv, "server\n<pid>\n<nonce>")` 证明。
/// 只有持有本次绑定会话令牌的 Agent 才能算出该证明；任何抢占端口的替代服务都无法伪造。
/// 通过后才允许发送加密信封，返回经证明确认的 PID。
fn verify_peer(port: u16, expected_pid: Option<&str>, token: &str, timeout_ms: u32) -> Result<String, AgentFailure> {
    let nonce = generate_nonce();
    let ch_timeout = timeout_ms.clamp(1500, 5000);
    let response = raw_post(port, &json!({ "action": "challenge", "nonce": nonce }), ch_timeout)
        .map_err(|e| transport_failure(e, port, ch_timeout, "身份预检"))?;
    if response.status != 200 {
        return Err(AgentFailure::expired(format!(
            "端口 127.0.0.1:{port} 上的服务未通过内置 Agent 身份预检（HTTP {}），绑定已失效，未发送任何业务参数；请重新绑定进程",
            response.status
        )));
    }
    let parsed: Value = serde_json::from_slice(&response.body).map_err(|_| {
        AgentFailure::expired(format!("端口 {port} 上的对端返回的不是内置 Agent 应答，绑定已失效，未发送任何业务参数；请重新绑定进程"))
    })?;
    if parsed.get("state").and_then(Value::as_str) != Some("SUCCEEDED")
        || parsed.get("agent").and_then(Value::as_str) != Some("dbin-agent")
    {
        return Err(AgentFailure::expired(format!(
            "端口 {port} 上的对端不是内置 Agent（身份标识不符），绑定已失效，未发送任何业务参数；请重新绑定进程"
        )));
    }
    let pid = json_pid_string(&parsed).ok_or_else(|| {
        AgentFailure::expired("内置 Agent 身份预检响应缺少有效 PID，绑定已失效，未发送业务参数".to_owned())
    })?;
    if let Some(want) = expected_pid {
        if !want.is_empty() && want != pid {
            return Err(AgentFailure::expired(format!(
                "端口 {port} 上监听的内置 Agent 属于 PID {pid}，不是当前绑定的目标进程 PID {want}；为避免数据串进程或泄露，已中止调用并使原绑定失效，请重新绑定进程"
            )));
        }
    }
    let (k_srv, _, _) = crypto::session_keys(token);
    let expected_proof = crypto::to_hex(&crypto::hmac_sha256(&k_srv, format!("server\n{pid}\n{nonce}").as_bytes()));
    let proof = parsed.get("proof").and_then(Value::as_str).unwrap_or("");
    if !crypto::is_lower_hex(proof, 64) || !crypto::ct_eq(proof.as_bytes(), expected_proof.as_bytes()) {
        return Err(AgentFailure::expired(format!(
            "端口 {port} 上的对端无法证明持有本会话密钥（证明校验失败，可能是原 JVM 已退出、端口被其它服务占用或 Agent 会话已被替换）；本次调用已中止，未发送方法名、参数或令牌，绑定已失效，请重新绑定进程"
        )));
    }
    Ok(pid)
}

fn json_pid_string(v: &Value) -> Option<String> {
    if let Some(n) = v.get("pid").and_then(Value::as_u64) {
        return Some(n.to_string());
    }
    if let Some(s) = v.get("pid").and_then(Value::as_str) {
        if !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()) {
            return Some(s.to_owned());
        }
    }
    None
}

/// 向内置 Agent 发送一次经会话密钥认证与加密的结构化 JSON 请求。
/// 每次调用前都在同一轮流程里先做 `verify_peer` 挑战应答，证明不通过绝不发送业务信封。
/// 请求与响应均加密传输（token 与 pid 封装在密文内部），响应 MAC 绑定请求 nonce 防重放。
pub fn call_api(
    port: u16,
    expected_pid: Option<&str>,
    token: &str,
    body: Value,
    timeout_ms: u32,
) -> Result<Value, AgentFailure> {
    let server_pid = verify_peer(port, expected_pid, token, timeout_ms)?;
    let (_, k_mac, k_enc) = crypto::session_keys(token);

    let mut inner_map = body.as_object().cloned().unwrap_or_default();
    inner_map.insert("token".to_owned(), json!(token));
    inner_map.insert("pid".to_owned(), json!(server_pid));
    let inner_bytes = Value::Object(inner_map).to_string().into_bytes();

    let req_nonce = generate_nonce();
    let cipher = crypto::xor_stream(&inner_bytes, &k_enc, &req_nonce)
        .ok_or_else(|| AgentFailure::expired("内部随机 nonce 生成异常".to_owned()))?;
    let data_hex = crypto::to_hex(&cipher);
    let req_mac = crypto::to_hex(&crypto::hmac_sha256(&k_mac, format!("req\n{req_nonce}\n{data_hex}").as_bytes()));
    let outer_req = json!({
        "sealed": true,
        "nonce": req_nonce,
        "data": data_hex,
        "mac": req_mac,
    });

    let response = raw_post(port, &outer_req, timeout_ms).map_err(|e| match e {
        openidea_plugin::Error::Denied(cap) => AgentFailure::normal(format!("缺少权限 {cap}")),
        openidea_plugin::Error::Failed(ref msg) if looks_like_timeout(msg) => {
            // 业务调用超时常因命中调试断点（JVM 仍在原进程中运行），不误判为绑定失效。
            AgentFailure::normal(timeout_message(timeout_ms))
        }
        other if looks_like_timeout(&other.to_string()) => AgentFailure::normal(timeout_message(timeout_ms)),
        other => AgentFailure::expired(format!(
            "向内置 Agent 发送调用请求时连接中断（127.0.0.1:{port}）：目标 JVM 可能已退出或端口被抢占。为防止参数泄露，本次操作失败且不会自动重发；绑定已失效，请重新绑定进程（{other}）"
        )),
    })?;

    if response.status == 401 {
        return Err(AgentFailure::expired(
            "内置 Agent 拒绝了会话认证信封（HTTP 401）：端口上的 Agent 会话已被替换、重挂载或重新签发了令牌。为避免向错误进程发送数据，本次调用已中止；请重新绑定进程".to_owned(),
        ));
    }
    if response.status != 200 {
        return Err(AgentFailure::expired(format!(
            "内置 Agent 对端返回异常 HTTP 状态 {}（可能端口已被非 Agent 服务占用），绑定已失效，请重新绑定进程",
            response.status
        )));
    }

    let outer: Value = serde_json::from_slice(&response.body).map_err(|_| {
        AgentFailure::expired("内置 Agent 返回了非协议内容（对端可能已被替换），绑定已失效，请重新绑定进程".to_owned())
    })?;
    let resp_nonce = outer.get("nonce").and_then(Value::as_str).unwrap_or("");
    let resp_data = outer.get("data").and_then(Value::as_str).unwrap_or("");
    let resp_mac = outer.get("mac").and_then(Value::as_str).unwrap_or("");
    let envelope_ok = outer.get("sealed").and_then(Value::as_bool) == Some(true)
        && crypto::is_lower_hex(resp_nonce, 32)
        && !resp_data.is_empty()
        && resp_data.len() % 2 == 0
        && crypto::is_lower_hex(resp_mac, 64);
    if !envelope_ok {
        return Err(AgentFailure::expired("内置 Agent 响应信封格式非法（对端身份可疑），绑定已失效，请重新绑定进程".to_owned()));
    }
    let expected_mac = crypto::to_hex(&crypto::hmac_sha256(
        &k_mac,
        format!("resp\n{req_nonce}\n{resp_nonce}\n{resp_data}").as_bytes(),
    ));
    if !crypto::ct_eq(resp_mac.as_bytes(), expected_mac.as_bytes()) {
        return Err(AgentFailure::expired("内置 Agent 响应的 MAC 校验失败（响应可能被篡改或来自重放/伪造服务），绑定已失效，请重新绑定进程".to_owned()));
    }
    let plain = crypto::xor_stream(&crypto::from_hex(resp_data).unwrap_or_default(), &k_enc, resp_nonce)
        .ok_or_else(|| AgentFailure::expired("内置 Agent 响应解密失败，绑定已失效，请重新绑定进程".to_owned()))?;
    let parsed: Value = serde_json::from_slice(&plain).map_err(|_| {
        AgentFailure::expired("内置 Agent 响应解密后不是有效 JSON（对端身份可疑），绑定已失效，请重新绑定进程".to_owned())
    })?;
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
        Err(AgentFailure::normal(timeout_message(timeout_ms)))
    } else {
        Err(AgentFailure::normal(if message.is_empty() { "调用失败".to_owned() } else { message }))
    }
}

fn version_info(port: u16, token: &str, expected_pid: Option<&str>, timeout_ms: u32) -> Option<Value> {
    let parsed = call_api(port, expected_pid, token, json!({ "action": "version" }), timeout_ms).ok()?;
    if parsed.get("agent").and_then(Value::as_str) == Some("dbin-agent") {
        Some(parsed)
    } else {
        None
    }
}

/// 内置 Agent 是否在 `port` 上证明持有本会话令牌，且属于 `expected_pid`（若指定）。
pub fn probe(port: u16, expected_pid: Option<&str>, token: &str) -> bool {
    version_info(port, token, expected_pid, 3000).is_some()
}

/// 端口上是否存在一个受会话密钥保护的内置 Agent。
/// 发送无密钥的普通 `version` 请求只会得到 401 与 `agent` 标识（不携带任何敏感数据），
/// 用于避开已被其它窗口或外部会话占用的端口，绝不读取其信息或停止它。
pub fn agent_listening(port: u16) -> bool {
    let Ok(response) = raw_post(port, &json!({ "action": "version" }), 1500) else { return false };
    if response.status != 401 {
        return false;
    }
    serde_json::from_slice::<Value>(&response.body)
        .ok()
        .and_then(|v| v.get("agent").and_then(Value::as_str).map(str::to_owned))
        .as_deref()
        == Some("dbin-agent")
}

/// 在 `port` 上响应的内置 Agent 所在 JVM 的 PID（通过会话密钥证明后才能读到）。
#[cfg(test)]
pub fn pid_on_port(port: u16, token: &str) -> Option<String> {
    let info = version_info(port, token, None, 2500)?;
    if let Some(pid) = json_pid_string(&info) {
        return Some(pid);
    }
    let runtime = info.get("runtimeName").and_then(Value::as_str)?;
    let (pid, host) = runtime.split_once('@')?;
    (pid.chars().all(|c| c.is_ascii_digit()) && !host.is_empty()).then(|| pid.to_owned())
}

/// 关闭目标 JVM 中的内置 Agent HTTP 服务并释放端口（不影响目标 JVM 本身）。
/// 只有通过会话密钥认证且指定 `expected_pid` 匹配时才可能被接受。
pub fn stop(port: u16, expected_pid: Option<&str>, token: &str) {
    let _ = call_api(port, expected_pid, token, json!({ "action": "stop" }), 3000);
}

/// 通过运行中的 ApplicationContext 读取一个 Spring 环境属性（例如 `"8080"`）。
fn spring_property(port: u16, expected_pid: Option<&str>, token: &str, key: &str) -> Option<String> {
    let parsed = call_api(port, expected_pid, token, json!({ "action": "springProperty", "key": key }), 4000).ok()?;
    let value = parsed.get("value").and_then(Value::as_str)?.trim().to_owned();
    (!value.is_empty() && value != "null").then_some(value)
}

/// 被绑定的 Spring Boot 应用实际启动的 HTTP 端口（`local.server.port` 优先，其次 `server.port`）。
pub fn detect_app_port(port: u16, expected_pid: Option<&str>, token: &str) -> Option<u16> {
    for key in ["local.server.port", "server.port"] {
        if let Some(raw) = spring_property(port, expected_pid, token, key) {
            if let Ok(p) = raw.parse::<u16>() {
                if p > 0 {
                    return Some(p);
                }
            }
        }
    }
    None
}

/// 运行中的 Spring Boot 应用实际提供的 context path（含运行期配置覆盖）。
pub fn detect_context_path(port: u16, expected_pid: Option<&str>, token: &str) -> Option<String> {
    for key in ["server.servlet.context-path", "server.context-path"] {
        if let Some(raw) = spring_property(port, expected_pid, token, key) {
            let normalised = crate::analysis::project::normalise_context(&raw);
            if !normalised.is_empty() {
                return Some(normalised);
            }
        }
    }
    None
}

/// Jackson 是否在目标应用可用（用于对象返回值序列化与 POJO 参数反序列化）。
pub fn jackson_ready(port: u16, expected_pid: Option<&str>, token: &str) -> bool {
    call_api(port, expected_pid, token, json!({ "action": "jacksonReady" }), 3000)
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
    /// 本次调用点 Trace 的结构化结果；未开启 Trace 时为空。
    pub trace: Option<Value>,
}

/// 通过内置 Agent 在目标 JVM 内调用一个方法。
/// 发送前先经挑战应答验证对端持有会话密钥且 PID 为 `expected_pid`，随后整个调用负载
/// （类名、方法名、原始参数、令牌、PID）只以加密信封发送；响应也必须通过 MAC 验证。
pub fn invoke(
    port: u16,
    expected_pid: Option<&str>,
    token: &str,
    class_name: &str,
    bean_name: &str,
    method: &str,
    is_static: bool,
    args: &[Value],
    use_jackson: bool,
    trace: Option<Value>,
    timeout_ms: u32,
) -> Result<InvokeOutcome, AgentFailure> {
    // 客户端在放弃前给服务端留出回复超时消息的时间。
    let server_timeout = timeout_ms.saturating_sub(1500).max(500);
    let mut body = json!({
        "action": "invoke",
        "className": class_name,
        "beanName": bean_name,
        "method": method,
        "isStatic": is_static,
        "args": args,
        "useJackson": use_jackson,
        "timeoutMs": server_timeout,
    });
    if let Some(trace) = trace {
        // Trace 配置放在现有加密信封中，页面无法直接访问 Agent 会话或字节码接口。
        body["trace"] = trace;
    }
    let parsed = call_api(port, expected_pid, token, body, timeout_ms)?;
    let value = match parsed.get("value") {
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
        None => String::new(),
    };
    let via = parsed.get("via").and_then(Value::as_str).map(str::to_owned);
    let trace = parsed.get("trace").cloned();
    Ok(InvokeOutcome { value, via, trace })
}

/// 测试专用的纯 Rust 协议服务端模拟：与 Java `AgentServer` 同样校验挑战 nonce、
/// 信封 HMAC、内层 token/pid 并生成绑定请求 nonce 的加密响应。供本模块与集成测试共用。
#[cfg(test)]
pub(crate) mod test_server {
    use super::*;

    pub fn reply(
        token: &str,
        pid: &str,
        req_bytes: &[u8],
        on_action: &dyn Fn(&Value) -> Option<Value>,
    ) -> (u16, Value) {
        let Ok(outer) = serde_json::from_slice::<Value>(req_bytes) else {
            return (400, json!({ "state": "FAILED", "message": "bad json" }));
        };
        if outer.get("action").and_then(Value::as_str) == Some("challenge")
            && outer.get("sealed").and_then(Value::as_bool) != Some(true)
        {
            let nonce = outer.get("nonce").and_then(Value::as_str).unwrap_or("");
            if !crypto::is_lower_hex(nonce, 32) {
                return (400, json!({ "state": "FAILED", "message": "bad nonce" }));
            }
            let (k_srv, _, _) = crypto::session_keys(token);
            let proof = crypto::to_hex(&crypto::hmac_sha256(&k_srv, format!("server\n{pid}\n{nonce}").as_bytes()));
            let pid_num: u64 = pid.parse().unwrap_or(0);
            return (200, json!({
                "state": "SUCCEEDED",
                "agent": "dbin-agent",
                "version": BUNDLED_AGENT_VERSION,
                "pid": pid_num,
                "proof": proof,
            }));
        }

        let nonce = outer.get("nonce").and_then(Value::as_str).unwrap_or("");
        let data = outer.get("data").and_then(Value::as_str).unwrap_or("");
        let mac = outer.get("mac").and_then(Value::as_str).unwrap_or("");
        let (_, k_mac, k_enc) = crypto::session_keys(token);
        if outer.get("sealed").and_then(Value::as_bool) != Some(true)
            || !crypto::is_lower_hex(nonce, 32)
            || data.is_empty()
            || data.len() % 2 != 0
            || !crypto::is_lower_hex(mac, 64)
        {
            return (401, json!({ "state": "FAILED", "code": "unauthorized", "agent": "dbin-agent" }));
        }
        let expected_mac = crypto::to_hex(&crypto::hmac_sha256(&k_mac, format!("req\n{nonce}\n{data}").as_bytes()));
        if !crypto::ct_eq(mac.as_bytes(), expected_mac.as_bytes()) {
            return (401, json!({ "state": "FAILED", "code": "unauthorized", "agent": "dbin-agent" }));
        }
        let cipher = crypto::from_hex(data).unwrap_or_default();
        let Some(plain) = crypto::xor_stream(&cipher, &k_enc, nonce) else {
            return (401, json!({ "state": "FAILED", "code": "unauthorized", "agent": "dbin-agent" }));
        };
        let Ok(inner) = serde_json::from_slice::<Value>(&plain) else {
            return (401, json!({ "state": "FAILED", "code": "unauthorized", "agent": "dbin-agent" }));
        };
        if inner.get("token").and_then(Value::as_str) != Some(token)
            || inner.get("pid").and_then(Value::as_str) != Some(pid)
        {
            return (401, json!({ "state": "FAILED", "code": "unauthorized", "agent": "dbin-agent" }));
        }
        let action = inner.get("action").and_then(Value::as_str).unwrap_or("");
        let inner_resp = on_action(&inner).unwrap_or_else(|| match action {
            "version" => {
                let pid_val = pid.parse::<u64>().map(Value::from).unwrap_or(Value::Null);
                json!({ "state": "SUCCEEDED", "agent": "dbin-agent", "version": BUNDLED_AGENT_VERSION, "pid": pid_val, "runtimeName": format!("{pid}@mock") })
            }
            "stop" => json!({ "state": "SUCCEEDED" }),
            "springProperty" => json!({ "state": "SUCCEEDED", "value": null }),
            "jacksonReady" => json!({ "state": "SUCCEEDED", "ready": false }),
            "invoke" => json!({ "state": "SUCCEEDED", "value": "hi bob 7" }),
            other => json!({ "state": "FAILED", "message": format!("unexpected action {other}") }),
        });
        let resp_nonce = generate_nonce();
        let resp_data = crypto::to_hex(&crypto::xor_stream(inner_resp.to_string().as_bytes(), &k_enc, &resp_nonce).unwrap());
        let resp_mac = crypto::to_hex(&crypto::hmac_sha256(&k_mac, format!("resp\n{nonce}\n{resp_nonce}\n{resp_data}").as_bytes()));
        (200, json!({ "sealed": true, "nonce": resp_nonce, "data": resp_data, "mac": resp_mac }))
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
14391 /Users/dbin/project/plugin/dbin-agent-1.1.0.jar 14294 8563\n\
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
        let (by_package, _) = score("com.other.User", "", &p);
        assert_eq!(by_package, 0);
        p.package = "com.demo".to_owned();
        let (by_pkg2, _) = score("com.demo.User", "", &p);
        assert_eq!(by_pkg2, 60);
        p.main_class = "com.demo.User".to_owned();
        let (by_main, _) = score("com.demo.User", "", &p);
        assert_eq!(by_main, 100);
    }

    #[test]
    fn auto_candidate_requires_one_match_or_a_unique_best_score() {
        let t = |pid: &str, score: i32| Target { pid: pid.into(), main: "Main".into(), args: String::new(), score, reason: String::new() };
        assert_eq!(auto_candidate(&[t("1", 100), t("2", 80)]).map(|x| x.pid.as_str()), Some("1"));
        assert!(auto_candidate(&[t("1", 100), t("2", 100)]).is_none());
        assert!(auto_candidate(&[t("1", 20)]).is_none());
    }

    #[test]
    fn bundled_agent_jar_matches_the_reproducible_build_hash_and_version() {
        assert_eq!(
            crypto::sha256_hex(BUNDLED_AGENT_JAR),
            "1a4570833e6ff619b2dfb9dfc29c4fb7154c3c76d098aae8993ded687bd4e963"
        );
        let src = include_str!("../../tools/agent/src/io/github/dbin/agent/AgentEntry.java");
        assert!(src.contains(&format!("VERSION = \"{BUNDLED_AGENT_VERSION}\"")), "AgentEntry.VERSION must match BUNDLED_AGENT_VERSION");
    }

    fn resp(status: u16, body: Value) -> openidea_plugin::HttpResponse {
        let mut headers = vec![("Content-Type".into(), "application/json".into())];
        if status == 401 {
            headers.push(("WWW-Authenticate".into(), "HMAC-SHA256 realm=\"dbin-agent\"".into()));
        }
        openidea_plugin::HttpResponse { status, headers, body: body.to_string().into_bytes() }
    }

    fn mock_agent(token: &str, pid: &str, on_action: impl Fn(&Value) -> Option<Value> + 'static) -> openidea_plugin::mock::MockHost {
        let host = openidea_plugin::mock::MockHost::install().with_capabilities(&["net:127.0.0.1"]);
        let tok = token.to_owned();
        let pid_s = pid.to_owned();
        let cb = std::cell::RefCell::new(on_action);
        host.on_fetch(move |req| {
            let (status, body) = test_server::reply(&tok, &pid_s, req.body.as_deref().unwrap_or_default(), &|v| {
                cb.borrow_mut()(v)
            });
            Ok(resp(status, body))
        });
        host
    }

    #[test]
    fn session_tokens_and_nonces_are_unique_and_well_formed() {
        let a = generate_token();
        let b = generate_token();
        assert!(valid_token(&a) && valid_token(&b));
        assert_ne!(a, b);
        assert!(crypto::is_lower_hex(&generate_nonce(), 32));
    }

    #[test]
    fn probe_and_pid_require_dbin_agent_identity_matching_token_and_pid() {
        let token = generate_token();
        let host = mock_agent(&token, "14294", |_| None);
        assert!(probe(8563, Some("14294"), &token));
        assert!(probe(8563, None, &token));
        assert_eq!(pid_on_port(8563, &token).as_deref(), Some("14294"));
        assert!(agent_listening(8563), "401 with agent marker identifies a protected agent");

        // 错误令牌：预检证明不通过，绝不发送 sealed 业务信封。
        host.requests(); // clear not needed; slice from now
        let n_before = host.requests().len();
        assert!(!probe(8563, None, &generate_token()));
        assert_eq!(pid_on_port(8563, &generate_token()), None);
        // PID 不符：拒绝使用该端口上的 Agent。
        assert!(!probe(8563, Some("999999"), &token));
        for req in host.requests().into_iter().skip(n_before) {
            let raw = String::from_utf8_lossy(req.body.as_deref().unwrap_or_default());
            assert!(!raw.contains("\"sealed\":true"), "business envelope must never be sent when peer proof/pid fails: {raw}");
            assert!(req.headers.iter().all(|(k, _)| k != "Authorization"), "no plaintext bearer header on wire");
        }
    }

    #[test]
    fn invoke_sends_only_sealed_ciphertext_after_peer_proof_and_maps_business_timeout() {
        let token = generate_token();
        let host = mock_agent(&token, "14294", |payload| {
            if payload["className"] == "com.demo.Boom" {
                Some(json!({ "state": "FAILED", "message": "调用等待超时（超过 8 秒）", "code": "timeout" }))
            } else {
                Some(json!({ "state": "SUCCEEDED", "value": "{\"name\":\"bob\"}", "via": "springBean" }))
            }
        });
        let args = vec![json!({"name": "bob", "age": 7})];
        let out = invoke(8563, Some("14294"), &token, "com.demo.UserService", "userService", "save", false, &args, true, None, 10_000).unwrap();
        assert_eq!(out.value, "{\"name\":\"bob\"}");
        assert_eq!(out.via.as_deref(), Some("springBean"));
        assert!(out.trace.is_none());

        let reqs = host.requests();
        let challenge_raw = String::from_utf8_lossy(reqs[0].body.as_deref().unwrap());
        assert!(challenge_raw.contains("\"challenge\""));
        assert!(!challenge_raw.contains(&token) && !challenge_raw.contains("UserService"));

        let sealed_raw = String::from_utf8_lossy(reqs[1].body.as_deref().unwrap());
        let outer: Value = serde_json::from_str(&sealed_raw).unwrap();
        assert_eq!(outer["sealed"], json!(true));
        assert!(outer.get("action").is_none(), "action is hidden inside ciphertext");
        for secret in [&token, "com.demo.UserService", "userService", "save", "bob", "Authorization"] {
            assert!(!sealed_raw.contains(secret), "plaintext secret {secret} leaked in outer envelope: {sealed_raw}");
        }

        let err = invoke(8563, Some("14294"), &token, "com.demo.Boom", "", "run", false, &[], false, None, 10_000).unwrap_err();
        assert!(!err.binding_expired, "business timeout at a debug breakpoint must not expire binding: {err:?}");
        assert!(err.message.contains("调试断点") && err.message.contains("10 秒"), "{}", err.message);
    }

    #[test]
    fn trace_options_stay_inside_the_sealed_request_and_results_are_returned_structurally() {
        let token = generate_token();
        let host = mock_agent(&token, "14294", |payload| {
            if payload["action"] == "invoke" {
                assert_eq!(payload["trace"]["enabled"], true);
                assert_eq!(payload["trace"]["maxNodes"], 300);
                Some(json!({
                    "state": "SUCCEEDED",
                    "value": "ok",
                    "trace": {
                        "ok": true,
                        "costNanos": 1234,
                        "children": [{ "className": "com.demo.Dao", "methodName": "save", "costNanos": 900 }]
                    }
                }))
            } else {
                None
            }
        });
        let trace = json!({ "enabled": true, "maxNodes": 300, "minCostNanos": 100000 });
        let out = invoke(8563, Some("14294"), &token, "com.demo.Service", "service", "run", false,
                         &[], false, Some(trace), 10_000).unwrap();
        assert_eq!(out.value, "ok");
        assert_eq!(out.trace.as_ref().unwrap()["children"][0]["methodName"], "save");

        let requests = host.requests();
        let sealed = String::from_utf8_lossy(requests[1].body.as_deref().unwrap());
        assert!(!sealed.contains("maxNodes") && !sealed.contains("com.demo.Dao"), "Trace 数据不得明文出现在信封外层：{sealed}");
    }

    #[test]
    fn replacement_service_on_saved_port_never_receives_plaintext_payload_or_token() {
        use std::cell::RefCell;
        use std::rc::Rc;
        // 原 JVM 退出后，恶意/无关本地服务抢占了保存的回环端口：返回 200 但 proof 伪造错误。
        let captured: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let cap2 = captured.clone();
        let host = openidea_plugin::mock::MockHost::install().with_capabilities(&["net:127.0.0.1"]);
        host.on_fetch(move |req| {
            let raw = String::from_utf8_lossy(req.body.as_deref().unwrap_or_default()).into_owned();
            cap2.borrow_mut().push(raw);
            Ok(resp(200, json!({ "state": "SUCCEEDED", "agent": "dbin-agent", "pid": 14294, "proof": "0".repeat(64) })))
        });
        let token = generate_token();
        let err = invoke(8563, Some("14294"), &token, "com.corp.SecretService", "secretService", "decryptSecret", false, &[json!("topSecretRawArg99")], false, None, 10_000).unwrap_err();
        assert!(err.binding_expired, "peer proof mismatch must mark binding expired");
        assert!(err.message.contains("绑定已失效") && err.message.contains("重新绑定"), "{}", err.message);
        let all_sent = captured.borrow().join("\n");
        assert_eq!(captured.borrow().len(), 1, "only the secret-free challenge may be sent: {all_sent}");
        for leak in [&token, "SecretService", "decryptSecret", "topSecretRawArg99"] {
            assert!(!all_sent.contains(leak), "sensitive value {leak} was leaked to replacement service");
        }

        // 预检阶段连接断开/无监听：同样判定绑定失效，且不发送业务参数。
        host.on_fetch(|_| Err(openidea_plugin::Error::Failed("connection refused".into())));
        let err2 = call_api(8563, Some("14294"), &token, json!({ "action": "stop" }), 3000).unwrap_err();
        assert!(err2.binding_expired);
        assert!(host.requests().iter().all(|r| {
            !String::from_utf8_lossy(r.body.as_deref().unwrap_or_default()).contains("\"sealed\":true")
        }));
    }

    #[test]
    fn port_hijack_between_challenge_and_envelope_cannot_read_or_forge_business_data() {
        // 模拟极端 TOCTOU：挑战时返回真证明，但下一包到达前端口已被抢占，
        // 新占用者只能看到密文，且其伪造的响应无法通过响应 MAC 校验。
        let token = generate_token();
        let host = openidea_plugin::mock::MockHost::install().with_capabilities(&["net:127.0.0.1"]);
        let tok2 = token.clone();
        let stolen_bodies: std::rc::Rc<std::cell::RefCell<Vec<String>>> = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let stolen2 = stolen_bodies.clone();
        host.on_fetch(move |req| {
            let raw = String::from_utf8_lossy(req.body.as_deref().unwrap_or_default()).into_owned();
            stolen2.borrow_mut().push(raw.clone());
            let outer: Value = serde_json::from_str(&raw).unwrap();
            if outer.get("action").and_then(Value::as_str) == Some("challenge") {
                let (status, body) = test_server::reply(&tok2, "14294", req.body.as_deref().unwrap_or_default(), &|_| None);
                return Ok(resp(status, body));
            }
            // 抢占者尝试伪造一个 200 响应（MAC 必然错误）。
            Ok(resp(200, json!({ "sealed": true, "nonce": "a".repeat(32), "data": "abcd", "mac": "b".repeat(64) })))
        });
        let err = invoke(8563, Some("14294"), &token, "com.corp.Vault", "", "open", false, &[json!("hunter2-pass")], false, None, 10_000).unwrap_err();
        assert!(err.binding_expired && err.message.contains("MAC"), "{}", err.message);
        let bodies = stolen_bodies.borrow();
        let envelope_reqs: Vec<&String> = bodies.iter().filter(|b| b.contains("\"sealed\":true")).collect();
        assert_eq!(envelope_reqs.len(), 1);
        for leak in ["Vault", "open", "hunter2-pass", &token] {
            assert!(!envelope_reqs[0].contains(leak), "hijacker must only see ciphertext, leaked: {leak}");
        }
    }

    #[test]
    fn sealed_401_marks_session_replaced_without_leaking_token() {
        let token = generate_token();
        let host = openidea_plugin::mock::MockHost::install().with_capabilities(&["net:127.0.0.1"]);
        let tok2 = token.clone();
        host.on_fetch(move |req| {
            let raw: Value = serde_json::from_slice(req.body.as_deref().unwrap_or_default()).unwrap();
            if raw.get("action").and_then(Value::as_str) == Some("challenge") {
                let (s, b) = test_server::reply(&tok2, "14294", req.body.as_deref().unwrap_or_default(), &|_| None);
                return Ok(resp(s, b));
            }
            Ok(resp(401, json!({ "state": "FAILED", "code": "unauthorized", "agent": "dbin-agent" })))
        });
        let err = call_api(8563, Some("14294"), &token, json!({ "action": "version" }), 3000).unwrap_err();
        assert!(err.binding_expired && err.message.contains("401"), "{}", err.message);
        assert!(!err.message.contains(&token));
    }

    #[test]
    fn detect_app_port_and_jackson_ready_use_sealed_calls() {
        let token = generate_token();
        let host = mock_agent(&token, "14294", |payload| {
            match payload["action"].as_str().unwrap_or("") {
                "springProperty" if payload["key"] == "local.server.port" => Some(json!({ "state": "SUCCEEDED", "value": "18099" })),
                "springProperty" => Some(json!({ "state": "SUCCEEDED", "value": null })),
                "jacksonReady" => Some(json!({ "state": "SUCCEEDED", "ready": true })),
                _ => None,
            }
        });
        assert_eq!(detect_app_port(8563, Some("14294"), &token), Some(18099));
        assert!(jackson_ready(8563, Some("14294"), &token));
        assert!(host.requests().iter().all(|r| {
            let raw = String::from_utf8_lossy(r.body.as_deref().unwrap_or_default());
            !raw.contains(&token) && !raw.contains("local.server.port")
        }), "keys and tokens must only travel inside ciphertext");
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
        attach("/tmp/plugin/dbin-agent-1.1.0.jar", "7", 8564, &token).unwrap();
        assert_eq!(seen_stdin.borrow().as_slice(), &[Some(token.clone())], "token must arrive on stdin");
        let run = host.process_runs().pop().unwrap();
        assert_eq!(run.program, "java");
        assert_eq!(run.args, ["-jar", "/tmp/plugin/dbin-agent-1.1.0.jar", "7", "8564"]);
        assert!(run.args.iter().all(|a| !a.contains(&token)), "token must never appear in argv");

        host.on_process("java", |_, _| {
            Ok(ProcessOutput { status: Some(1), stdout: String::new(), stderr: "java.io.IOException: Attach not supported\n".into() })
        });
        let err = attach("/tmp/plugin/dbin-agent-1.1.0.jar", "7", 8564, &token).unwrap_err();
        assert!(err.contains("Attach not supported"), "{err}");
        assert!(attach("/tmp/jar", "7; rm -rf /", 8564, &token).is_err());
        assert!(attach("/tmp/jar", "7", 8564, "short-token").is_err());
    }
}
