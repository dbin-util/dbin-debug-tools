//! 插件状态：从宿主读取的设置、每个 IDE 窗口把工程绑定到 JVM 的状态，
//! 以及面板启动时使用的端口 / context-path 默认值。

use std::collections::HashMap;

use openidea_plugin::{Invocation, host};
use serde_json::{Value, json};

use crate::analysis::project::{self, ProjectInfo};

#[derive(Clone, Debug)]
pub(crate) struct Settings {
    pub(crate) auto_bind: bool,
    pub(crate) http_port: u16,
    pub(crate) app_port: u16,
    /// 一次调用（进程内或 HTTP）最多等待结果的时间（毫秒）。
    /// JVM 停在调试断点时只有 Resume 后才会响应，所以默认值较宽裕，并可在设置中调整。
    pub(crate) invoke_timeout_ms: u32,
}

fn port_setting(key: &str, fallback: u16) -> u16 {
    host::setting_number(key)
        .filter(|n| *n >= 1.0 && *n <= 65535.0)
        .map(|n| n as u16)
        .unwrap_or(fallback)
}

pub(crate) fn settings() -> Settings {
    // 内置 Agent 固定使用随插件发布的 dbin-agent.jar（见 `agent::ensure_bundled_jar`），
    // 不读取任何“自定义 JAR 路径”设置：工程内配置不能决定要执行的代码。
    Settings {
        auto_bind: host::setting_bool("autoBind").unwrap_or(true),
        http_port: port_setting("httpPort", 8563),
        app_port: host::setting_number("appPort")
            .filter(|n| *n >= 0.0 && *n <= 65535.0)
            .map(|n| n as u16)
            .unwrap_or(0),
        invoke_timeout_ms: invoke_timeout_ms(),
    }
}

/// 调用超时（毫秒）：`invokeTimeoutSec`（5–3600 秒），默认 300 秒。
fn invoke_timeout_ms() -> u32 {
    let secs = host::setting_number("invokeTimeoutSec")
        .filter(|n| *n >= 5.0 && *n <= 3600.0)
        .map(|n| n as u32)
        .unwrap_or(300);
    secs * 1000
}

#[derive(Clone, Debug)]
pub(crate) struct Bound {
    pub(crate) pid: String,
    pub(crate) app: String,
    pub(crate) http_port: u16,
    /// 本次绑定身份的非秘密指纹（由 PID、Agent 端口与随机令牌派生，不可逆推令牌）。
    /// 页面把它与实际目标端口、context-path 一起用于绑定自定义请求头；
    /// 解绑 / 失效 / 重新挂载后身份变化，旧请求头不再匹配新目标。
    pub(crate) id: String,
    /// 本次绑定生成的 256 位会话密钥（令牌），只保存在插件内存中：
    /// 不写入工程文件、不放进进程命令行、不发送给 Webview 页面或日志。
    pub(crate) token: String,
    /// 为 true 表示内置 Agent 由本插件挂载，解绑时会发送 `stop` 释放它。
    pub(crate) attached_by_us: bool,
    /// 为 true 表示 PID 是用户手动输入的，而不是从扫描列表中选择的。
    pub(crate) manual: bool,
    /// 被绑定进程的 `jps -lvm` 启动参数（用于读取 `-Dserver.port=…`）。
    pub(crate) args: String,
    /// 被绑定的 Spring Boot 应用实际启动的 HTTP 端口（`local.server.port`），
    /// 在上下文就绪后通过内置 Agent 探测得到。
    pub(crate) detected_port: Option<u16>,
    /// 运行期从 Spring Environment 读取的 context path（`server.servlet.context-path`
    /// / `server.context-path`），包含 Apollo/Nacos/启动参数覆盖后的值。
    pub(crate) detected_context: Option<String>,
    /// Jackson 是否可用，用于在 JVM 内序列化对象返回值与反序列化 POJO 参数。
    pub(crate) json_ready: bool,
}

/// 属于单个 IDE 窗口工程的状态：绑定到哪个 JVM、自动绑定尝试记录，以及编辑器要求聚焦的方法。
/// 插件是一个由所有窗口共享的 WebAssembly 实例，所以绑定状态按工程根目录隔离：
/// 两个打开不同工程的窗口各自绑定自己的 JVM（各自的 Agent 也使用独立的 HTTP 端口）。
#[derive(Default)]
pub(crate) struct WindowState {
    pub(crate) bound: Option<Bound>,
    /// 编辑器上下文菜单要求聚焦的方法 id；在下次返回方法列表时消费。
    pub(crate) focus: Option<usize>,
    /// 本窗口中已尝试过自动绑定的 PID。
    pub(crate) auto_tried: Option<String>,
    /// 工程识别信息，在刷新 / 请求 targets 时重新读取。
    pub(crate) info: Option<ProjectInfo>,
}

#[derive(Default)]
pub struct DbinDebugTools {
    pub(crate) windows: HashMap<String, WindowState>,
}

/// 标识发起调用的窗口所属工程；不同工程的窗口保持各自独立的状态。
/// 没有工程时回退为空字符串。
pub(crate) fn window_key(ctx: &Invocation) -> String {
    ctx.project().and_then(|p| p.root().ok()).unwrap_or_default()
}

pub(crate) fn bound_json(bound: &Bound) -> Value {
    json!({
        "pid": bound.pid,
        "app": bound.app,
        "id": bound.id,
        "httpPort": bound.http_port,
        "attachedByUs": bound.attached_by_us,
        "manual": bound.manual,
    })
}

/// 随方法列表 / targets / bound 响应一起下发的设置块，让页面的端口和
/// context-path 输入框与被绑定 JVM 保持同步。
pub(crate) fn settings_json(s: &Settings, app_port: u16, context_path: &str) -> Value {
    json!({
        "autoBind": s.auto_bind,
        "httpPort": s.http_port,
        "appPort": app_port,
        "contextPath": context_path,
        "invokeTimeoutSec": s.invoke_timeout_ms / 1000,
    })
}

pub(crate) fn parse_port(v: Option<&Value>) -> Option<u16> {
    let v = v?;
    match v {
        Value::Number(n) => n.as_u64().and_then(|n| u16::try_from(n).ok()),
        Value::String(s) => s.trim().parse::<u16>().ok(),
        _ => None,
    }
    .filter(|p| *p > 0)
}

impl DbinDebugTools {
    pub(crate) fn window(&self, ctx: &Invocation) -> Option<&WindowState> {
        self.windows.get(&window_key(ctx))
    }

    pub(crate) fn window_mut(&mut self, ctx: &Invocation) -> &mut WindowState {
        let key = window_key(ctx);
        self.windows.entry(key).or_default()
    }

    pub(crate) fn project(&mut self, ctx: &Invocation) -> ProjectInfo {
        let key = window_key(ctx);
        if !self.windows.contains_key(&key) {
            let info = ctx.project().map(|p| ProjectInfo::detect(&p)).unwrap_or_default();
            self.windows.insert(key.clone(), WindowState { info: Some(info), ..Default::default() });
        }
        let w = self.windows.get_mut(&key).expect("inserted above");
        if w.info.is_none() {
            w.info = Some(ctx.project().map(|p| ProjectInfo::detect(&p)).unwrap_or_default());
        }
        w.info.clone().unwrap_or_default()
    }

    pub(crate) fn reload_project(&mut self, ctx: &Invocation) -> ProjectInfo {
        let info = ctx.project().map(|p| ProjectInfo::detect(&p)).unwrap_or_default();
        self.window_mut(ctx).info = Some(info.clone());
        info
    }

    /// 面板使用的初始端口：显式设置 → 被绑定应用实际启动的端口（从 Spring Environment 读取）
    /// → 被绑定 JVM 的 `-Dserver.port` → 工程配置 → 8080。
    pub(crate) fn default_port(&self, ctx: &Invocation, info: &ProjectInfo) -> u16 {
        let s = settings();
        if s.app_port != 0 {
            return s.app_port;
        }
        let bound = self.window(ctx).and_then(|w| w.bound.as_ref());
        if let Some(p) = bound.and_then(|b| b.detected_port) {
            return p;
        }
        if let Some(args) = bound.map(|b| b.args.as_str()) {
            if let Some(p) = project::arg_port(args) {
                return p;
            }
        }
        if info.port != 0 { info.port } else { 8080 }
    }

    /// 面板使用的初始 context path：运行中的 JVM 报告的（Spring Environment，包含 Apollo/Nacos/`-D` 覆盖）
    /// → JVM 启动参数 → 静态工程配置。
    pub(crate) fn context_path(&self, ctx: &Invocation, info: &ProjectInfo) -> String {
        let bound = self.window(ctx).and_then(|w| w.bound.as_ref());
        if let Some(detected) = bound.and_then(|b| b.detected_context.as_ref()) {
            return detected.clone();
        }
        if let Some(args) = bound.and_then(|b| project::arg_context(&b.args)) {
            return args;
        }
        info.context_path.clone()
    }
}
