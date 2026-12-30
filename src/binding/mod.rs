//! 功能目录——把 IDE 窗口的工程绑定到它的 JVM：扫描 JVM、自动绑定工程进程、
//! 通过 JDK Attach 挂载内置 `dbin-agent`（每次绑定生成独立的 256 位会话密钥）、
//! 为每个窗口分配互不冲突的回环端口，以及重新校验或释放绑定。
//!
//! 安全原则：
//! - 会话令牌只通过启动器的 **stdin** 传入，绝不出现在进程命令行参数或日志里；
//! - 插件也不会把令牌下发到 iframe 页面（`bound_json` 不含 `token`）；
//! - 只停止本窗口持有令牌的 Agent，绝不尝试停止其它窗口或外部会话的 Agent。

use openidea_plugin::Invocation;
use serde_json::{Value, json};

use crate::agent;
use crate::analysis::project::ProjectInfo;
use crate::state::{Bound, DbinDebugTools, Settings, bound_json, settings, settings_json, window_key};

/// 被绑定的内置 Agent 会话是否仍在原端口响应，且认可本窗口持有的令牌并属于同一 JVM。
fn binding_intact(bound: &Bound) -> bool {
    // 挑战应答验证对端持有本会话令牌，并确认响应中的 PID 就是绑定的目标 PID。
    agent::probe(bound.http_port, Some(&bound.pid), &bound.token)
}

impl DbinDebugTools {
    /// 已绑定进程退出、内置 Agent 停止，或其端口被其它服务/会话占用后，该绑定不再有效；
    /// 同时为仍有效的绑定补全运行期端口 / context-path / Jackson 探测。
    fn refresh_binding_state(&mut self, ctx: &Invocation) {
        let w = self.window_mut(ctx);
        if let Some(bound) = &w.bound {
            if !binding_intact(bound) {
                w.bound = None;
            }
        }
        // 应用可能在绑定之后才完成启动：刷新时重试运行期端口 / Jackson 探测，直到成功。
        if let Some(bound) = &mut w.bound {
            if bound.detected_port.is_none() {
                bound.detected_port = agent::detect_app_port(bound.http_port, Some(&bound.pid), &bound.token);
            }
            if bound.detected_context.is_none() {
                bound.detected_context = agent::detect_context_path(bound.http_port, Some(&bound.pid), &bound.token);
            }
            if !bound.json_ready {
                bound.json_ready = agent::jackson_ready(bound.http_port, Some(&bound.pid), &bound.token);
            }
        }
    }

    /// 组装 `targets` 响应（可附带扫描错误和提示条）。
    fn targets_reply(
        &self,
        ctx: &Invocation,
        info: &ProjectInfo,
        s: &Settings,
        targets: &[agent::Target],
        error: Option<String>,
        notice: Option<Value>,
    ) -> Value {
        let bound = self.window(ctx).and_then(|w| w.bound.as_ref()).cloned();
        let bound_pid = bound.as_ref().map(|b| b.pid.clone());
        let list: Vec<Value> = targets.iter().map(|t| t.to_json(bound_pid.as_deref())).collect();
        let app_port = self.default_port(ctx, info);
        let context_path = self.context_path(ctx, info);
        let mut message = json!({
            "type": "targets",
            "list": list,
            "bound": bound.as_ref().map(bound_json),
            "project": info.to_json(),
            "settings": settings_json(s, app_port, &context_path),
        });
        if let Some(err) = error {
            message["list"] = json!([]);
            message["error"] = Value::String(err);
        }
        if let Some(notice) = notice {
            message["notice"] = notice;
        }
        message
    }

    /// 扫描 JVM，可选择自动绑定当前工程的进程，返回 `targets` 消息
    /// （带描述自动绑定结果的 `notice`）。
    pub(crate) fn scan_targets(&mut self, ctx: &Invocation, allow_auto: bool) -> Value {
        let info = self.reload_project(ctx);
        let s = settings();
        self.refresh_binding_state(ctx);

        let mut notice: Option<Value> = None;
        let targets = match agent::list_targets(&info) {
            Ok(list) => list,
            Err(err) => return self.targets_reply(ctx, &info, &s, &[], Some(err), None),
        };

        let has_bound = self.window(ctx).and_then(|w| w.bound.as_ref()).is_some();
        let tried = self.window(ctx).and_then(|w| w.auto_tried.clone());
        if !has_bound && allow_auto && s.auto_bind {
            if let Some(cand) = agent::auto_candidate(&targets).cloned() {
                if tried.as_deref() != Some(cand.pid.as_str()) {
                    match self.bind(ctx, &cand.pid, &cand.main, &cand.args, false) {
                        Ok(bound) => {
                            // 只记录成功的自动绑定；失败的尝试（JVM 仍在启动、端口被占用）在下次刷新时重试。
                            self.window_mut(ctx).auto_tried = Some(bound.pid.clone());
                            notice = Some(json!({
                                "ok": true,
                                "text": format!("已根据当前项目自动绑定 PID {}（{}），Agent 仅监听回环并已启用令牌鉴权", bound.pid, cand.reason),
                            }));
                        }
                        Err(err) => {
                            notice = Some(json!({ "ok": false, "text": format!("自动绑定 PID {} 失败：{err}；可手动输入 PID 绑定", cand.pid) }));
                        }
                    }
                }
            }
        }

        self.targets_reply(ctx, &info, &s, &targets, None, notice)
    }

    /// 用户点击面板上的「自动绑定」：无视 autoBind 开关和之前的解绑 / 失败记录，
    /// 立即扫描 Java 进程并绑定当前项目唯一匹配的 JVM。
    pub(crate) fn auto_bind(&mut self, ctx: &Invocation) -> Value {
        let info = self.reload_project(ctx);
        let s = settings();
        self.refresh_binding_state(ctx);

        if let Some(bound) = self.window(ctx).and_then(|w| w.bound.as_ref()) {
            let notice = json!({
                "ok": true,
                "text": format!("当前已绑定 PID {}（{}），无需重复自动绑定；如需切换请展开「切换进程」", bound.pid, bound.app),
            });
            return self.targets_reply(ctx, &info, &s, &[], None, Some(notice));
        }

        let targets = match agent::list_targets(&info) {
            Ok(list) => list,
            Err(err) => {
                let notice = json!({
                    "ok": false,
                    "text": format!("自动绑定失败：{err}；可在下方手动输入 PID 绑定"),
                });
                return self.targets_reply(ctx, &info, &s, &[], Some(err), Some(notice));
            }
        };

        let notice = match agent::auto_candidate(&targets) {
            None => {
                let matched = targets.iter().filter(|t| t.matched()).count();
                let text = if matched > 1 {
                    "自动绑定失败：有多个得分相同的匹配进程，无法确定要绑定哪一个；请从进程列表选择或手动输入 PID"
                } else {
                    "自动绑定失败：没有找到与当前项目匹配的 Java 进程；请从进程列表选择或手动输入 PID 绑定"
                };
                json!({ "ok": false, "text": text })
            }
            Some(cand) => match self.bind(ctx, &cand.pid, &cand.main, &cand.args, false) {
                Ok(bound) => {
                    self.window_mut(ctx).auto_tried = Some(bound.pid.clone());
                    json!({
                        "ok": true,
                        "text": format!("已自动绑定 PID {}（{}），Agent 仅监听回环并已启用令牌鉴权", bound.pid, cand.reason),
                    })
                }
                Err(err) => {
                    json!({ "ok": false, "text": format!("自动绑定 PID {} 失败：{err}；可手动输入 PID 绑定", cand.pid) })
                }
            },
        };

        self.targets_reply(ctx, &info, &s, &targets, None, Some(notice))
    }

    /// 另一个窗口是否仍持有该 HTTP 端口的有效绑定（且本窗口不共享同一份绑定）。
    /// 失效的绑定（对应 JVM 或 Agent 已退出）不占用端口。
    fn other_window_uses(&self, key: &str, http: u16) -> bool {
        self.windows.iter().any(|(k, w)| {
            k != key && w.bound.as_ref().is_some_and(|b| b.http_port == http && binding_intact(b))
        })
    }

    /// 选择配置的 HTTP 端口：跳过其它窗口持有的端口，以及已被其它启用鉴权的
    /// 内置 Agent 会话占用的端口（本插件没有它们的令牌，不会尝试抢占或停止它们）。
    /// 多个窗口绑定多个 JVM 时会自动顺延到 8564、8565……
    fn pick_port(&self, key: &str, s: &Settings) -> Result<u16, String> {
        for offset in 0..20u16 {
            let Some(http) = s.http_port.checked_add(offset) else { break };
            if self.other_window_uses(key, http) {
                continue;
            }
            if agent::agent_listening(http) {
                continue;
            }
            // 端口上的非本插件 HTTP 服务不会被 agent_listening 误判；若 TCP 端口本身被占用，
            // attach 时 HttpServer 绑定会失败并在挂载错误中返回，交由用户调整 httpPort。
            return Ok(http);
        }
        Err(format!(
            "找不到可用的内置 Agent HTTP 端口（从 {} 起尝试 20 个均被其它 Agent 会话占用）；请在设置里修改 httpPort",
            s.http_port
        ))
    }

    /// 把内置 `dbin-agent` 挂载到 `pid`（附带新生成的会话令牌），并校验其带鉴权的 HTTP 服务可访问。
    fn bind(&mut self, ctx: &Invocation, pid: &str, app: &str, args: &str, manual: bool) -> Result<Bound, String> {
        let pid = pid.trim();
        if pid.is_empty() || !pid.chars().all(|c| c.is_ascii_digit()) {
            return Err(format!("PID 不合法：{pid}"));
        }
        let s = settings();
        // 重新绑定本窗口已持有的进程：仍存活且令牌有效时保留原有会话（无需重新挂载）。
        if let Some(bound) = self.window(ctx).and_then(|w| w.bound.as_ref()) {
            if bound.pid == pid && binding_intact(bound) {
                let mut kept = bound.clone();
                if manual {
                    kept.manual = true;
                    if let Some(b) = self.window_mut(ctx).bound.as_mut() {
                        b.manual = true;
                    }
                }
                return Ok(kept);
            }
        }
        // 从本窗口已绑定的进程切换走（或旧会话已失效）时：只停止本窗口持有令牌的旧 Agent。
        if let Some(old) = self.window_mut(ctx).bound.take() {
            if old.attached_by_us {
                agent::stop(old.http_port, Some(&old.pid), &old.token);
            }
        }
        // 始终使用插件内置的 dbin-agent.jar（源码可复现构建），不接受工程配置指定 JAR，
        // 也不访问任何外部网络下载运行时。
        let jar = agent::ensure_bundled_jar()?;

        let key = window_key(ctx);
        let http_port = self.pick_port(&key, &s)?;
        // 每次新挂载都生成独立的 256 位随机令牌，通过 stdin 交给启动器。
        let token = agent::generate_token();
        agent::attach(&jar, pid, http_port, &token)?;
        if !agent::probe(http_port, Some(pid), &token) {
            return Err(format!(
                "内置 Agent 挂载命令已返回，但 127.0.0.1:{http_port} 的鉴权探测没有通过；可能是目标 JVM 不支持 Attach、端口被其它程序占用或监听失败，请检查目标进程日志，或在设置里修改 httpPort"
            ));
        }
        // Agent 开始监听后：探测 Spring Boot 应用实际启动的端口
        // （覆盖 `server.port=0` 和配置覆盖的情况），以及 Jackson 是否可用。
        let detected_port = agent::detect_app_port(http_port, Some(pid), &token);
        let detected_context = agent::detect_context_path(http_port, Some(pid), &token);
        let json_ready = agent::jackson_ready(http_port, Some(pid), &token);
        // 绑定身份指纹：只暴露不可逆的短哈希，令牌本身仍只留在插件内存中。
        let id = {
            let digest = agent::crypto::to_hex(&agent::crypto::sha256(format!("dbin-binding\n{pid}\n{http_port}\n{token}").as_bytes()));
            digest[..16].to_owned()
        };
        let bound = Bound {
            pid: pid.to_owned(),
            app: app.to_owned(),
            http_port,
            id,
            token,
            attached_by_us: true,
            manual,
            args: args.to_owned(),
            detected_port,
            detected_context,
            json_ready,
        };
        self.window_mut(ctx).bound = Some(bound.clone());
        Ok(bound)
    }

    pub(crate) fn on_bind(&mut self, ctx: &Invocation, msg: &Value) -> Value {
        let info = self.reload_project(ctx);
        let s = settings();
        let pid = msg.get("pid").and_then(Value::as_str).unwrap_or("").trim().to_owned();
        let manual = msg.get("manual").and_then(Value::as_bool).unwrap_or(false);
        if pid.is_empty() || !pid.chars().all(|c| c.is_ascii_digit()) {
            // 绝不把不合法的 PID 传给 jps 或 java。
            let bound = self.window(ctx).and_then(|w| w.bound.as_ref()).map(bound_json);
            return json!({
                "type": "bound",
                "ok": false,
                "bound": bound,
                "message": format!("PID 不合法：{pid}"),
            });
        }
        let mut app = msg.get("app").and_then(Value::as_str).unwrap_or("").to_owned();
        let mut args = String::new();
        // 重新运行 jps 得到权威的主类和启动参数。这只是尽力补充：
        // 即使没有 jps 权限或列表中没有该 PID，手动绑定仍然可用。
        let targets = agent::list_targets(&info).unwrap_or_default();
        if let Some(t) = targets.iter().find(|t| t.pid == pid) {
            app = t.main.clone();
            args = t.args.clone();
        } else if app.is_empty() {
            app = "手动绑定的 JVM".to_owned();
        }
        let (ok, bound, message) = match self.bind(ctx, &pid, &app, &args, manual) {
            Ok(bound) => {
                let text = format!("已绑定 PID {}（{}），Agent HTTP 端口 {}（仅回环监听 + 令牌鉴权）", bound.pid, bound.app, bound.http_port);
                // 页面会在底部提示条中显示该信息，不弹 IDE 通知。
                (true, Some(bound), text)
            }
            Err(err) => (false, None, err),
        };
        let bound_pid = bound.as_ref().map(|b| b.pid.clone());
        let list: Vec<Value> = targets.iter().map(|t| t.to_json(bound_pid.as_deref())).collect();
        let app_port = self.default_port(ctx, &info);
        let context_path = self.context_path(ctx, &info);
        json!({
            "type": "bound",
            "ok": ok,
            "bound": bound.as_ref().map(bound_json),
            "list": list,
            "project": info.to_json(),
            "settings": settings_json(&s, app_port, &context_path),
            "message": message,
        })
    }

    pub(crate) fn on_unbind(&mut self, ctx: &Invocation) -> Value {
        let mut stop_info = None;
        if let Some(w) = self.windows.get_mut(&window_key(ctx)) {
            if let Some(bound) = w.bound.take() {
                // 用户刚解绑后，不要立刻再次自动绑定同一个进程。
                w.auto_tried = Some(bound.pid.clone());
                if bound.attached_by_us {
                    stop_info = Some((bound.http_port, bound.pid.clone(), bound.token));
                }
            }
        }
        if let Some((port, pid, token)) = stop_info {
            agent::stop(port, Some(&pid), &token);
        }
        json!({ "type": "bound", "ok": true, "bound": Value::Null, "message": "已解除绑定" })
    }

    /// 页面展开进程列表（「切换进程」）时调用：校验已绑定的会话仍属于我们
    /// （没有解绑、未被停止、端口未被抢占且令牌仍被认可），倘若丢失则重新绑定同一 PID。
    /// 返回常规 `targets` 消息，可附带 `notice`。
    pub(crate) fn recheck_binding(&mut self, ctx: &Invocation) -> Value {
        let info = self.reload_project(ctx);
        let Some(bound) = self.window(ctx).and_then(|w| w.bound.clone()) else {
            return self.scan_targets(ctx, true);
        };
        let s = settings();
        let mut notice: Option<Value> = None;
        if !binding_intact(&bound) {
            // 旧会话已消失或不再认可令牌：丢弃失效状态并重新绑定同一 PID。
            self.window_mut(ctx).bound = None;
            match self.bind(ctx, &bound.pid, &bound.app, &bound.args, bound.manual) {
                Ok(new) => {
                    self.window_mut(ctx).auto_tried = Some(new.pid.clone());
                    notice = Some(json!({
                        "ok": true,
                        "text": format!(
                            "检测到 PID {} 的绑定已失效（被解绑、令牌失效或 Agent 已停止），已重新绑定（新端口 {}）",
                            new.pid, new.http_port
                        ),
                    }));
                }
                Err(err) => {
                    notice = Some(json!({
                        "ok": false,
                        "text": format!(
                            "检测到 PID {} 的绑定已失效，重新绑定失败：{err}",
                            bound.pid
                        ),
                    }));
                }
            }
        }
        let targets = agent::list_targets(&info).unwrap_or_default();
        let bound = self.window(ctx).and_then(|w| w.bound.as_ref()).cloned();
        let bound_pid = bound.as_ref().map(|b| b.pid.clone());
        let list: Vec<Value> = targets.iter().map(|t| t.to_json(bound_pid.as_deref())).collect();
        let app_port = self.default_port(ctx, &info);
        let context_path = self.context_path(ctx, &info);
        let mut message = json!({
            "type": "targets",
            "list": list,
            "bound": bound.as_ref().map(bound_json),
            "project": info.to_json(),
            "settings": settings_json(&s, app_port, &context_path),
        });
        if let Some(notice) = notice {
            message["notice"] = notice;
        }
        message
    }
}
