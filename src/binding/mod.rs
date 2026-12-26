//! 功能目录——把 IDE 窗口的工程通过 Arthas 绑定到它的 JVM：扫描 JVM、
//! 自动绑定工程进程、用 `arthas-boot` 挂载、抢占已有会话、为每个窗口分配空闲端口，
//! 以及重新校验或释放绑定。

use openidea_plugin::Invocation;
use serde_json::{Value, json};

use crate::arthas;
use crate::state::{Bound, DbinDebugTools, Settings, bound_json, settings, settings_json, window_key};

/// 停止 `port` 上的 Arthas 会话，并短暂等待端口释放，
/// 以便重新用 `arthas-boot` 挂载。
fn take_over_port(port: u16) {
    arthas::stop(port);
    for _ in 0..20 {
        if !arthas::probe(port) {
            break;
        }
    }
}

/// 被绑定的 Arthas 会话是否仍在原端口响应同一个 JVM。
/// 读不到 runtime 名称时（探测成功但 PID 未知）仍视该端口属于我们，与 `bind` 的处理一致。
fn binding_intact(bound: &Bound) -> bool {
    if !arthas::probe(bound.http_port) {
        return false;
    }
    match arthas::pid_on_port(bound.http_port) {
        Some(owner) => owner == bound.pid,
        None => true,
    }
}

impl DbinDebugTools {
    /// 扫描 JVM，可选择自动绑定当前工程的进程，返回 `targets` 消息
/// （带描述自动绑定结果的 `notice`）。
    pub(crate) fn scan_targets(&mut self, ctx: &Invocation, allow_auto: bool) -> Value {
        let info = self.reload_project(ctx);
        let s = settings();

        // 已绑定进程退出、agent 停止，或其端口被其他 JVM 的 Arthas 抢占后，该绑定不再有效。
        {
            let w = self.window_mut(ctx);
            if let Some(bound) = &w.bound {
                if !binding_intact(bound) {
                    w.bound = None;
                }
            }
            // 应用可能在绑定之后才完成启动：刷新时重试运行期端口 / Jackson 探测，直到成功。
            if let Some(bound) = &mut w.bound {
                if bound.detected_port.is_none() {
                    bound.detected_port = arthas::detect_app_port(bound.http_port);
                }
                if bound.detected_context.is_none() {
                    bound.detected_context = arthas::detect_context_path(bound.http_port);
                }
                if !bound.json_ready {
                    bound.json_ready = arthas::jackson_ready(bound.http_port);
                }
            }
        }

        let mut notice: Option<Value> = None;
        let targets = match arthas::list_targets(&info) {
            Ok(list) => list,
            Err(err) => {
                let bound = self.window(ctx).and_then(|w| w.bound.as_ref()).map(bound_json);
                let app_port = self.default_port(ctx, &info);
                let context_path = self.context_path(ctx, &info);
                return json!({
                    "type": "targets",
                    "list": [],
                    "bound": bound,
                    "project": info.to_json(),
                    "settings": settings_json(&s, app_port, &context_path),
                    "error": err,
                });
            }
        };

        let has_bound = self.window(ctx).and_then(|w| w.bound.as_ref()).is_some();
        let tried = self.window(ctx).and_then(|w| w.auto_tried.clone());
        if !has_bound && allow_auto && s.auto_bind {
            if let Some(cand) = arthas::auto_candidate(&targets).cloned() {
                if tried.as_deref() != Some(cand.pid.as_str()) {
                    match self.bind(ctx, &cand.pid, &cand.main, &cand.args, false) {
                        Ok(bound) => {
                            // 只记录成功的自动绑定；失败的尝试（JVM 仍在启动、端口被占用）在下次刷新时重试。
                            self.window_mut(ctx).auto_tried = Some(bound.pid.clone());
                            notice = Some(json!({
                                "ok": true,
                                "text": if bound.took_over {
                                    format!("已抢占原有 Arthas 会话并自动绑定 PID {}（{}）", bound.pid, cand.reason)
                                } else {
                                    format!("已根据当前项目自动绑定 PID {}（{}）", bound.pid, cand.reason)
                                },
                            }));
                        }
                        Err(err) => {
                            notice = Some(json!({ "ok": false, "text": format!("自动绑定 PID {} 失败：{err}；可手动输入 PID 绑定", cand.pid) }));
                        }
                    }
                }
            }
        }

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

    /// 另一个窗口是否仍持有这些端口之一的有效绑定。
/// 失效的绑定（对应 JVM 或 agent 已退出）不占用端口。
    fn other_window_uses(&self, key: &str, http: u16, telnet: u16) -> bool {
        self.windows.iter().any(|(k, w)| {
            k != key
                && w.bound.as_ref().is_some_and(|b| {
                    (b.http_port == http || b.telnet_port == telnet) && binding_intact(b)
                })
        })
    }

    /// 选择配置的端口，若被其他窗口的绑定占用则顺延到下一组空闲端口
/// （从而多个窗口可分别绑定多个 JVM）。`offset == 0` 时若与非相关 JVM 的 Arthas 冲突，
/// 仍返回原来的拒绝信息，而不是悄悄换端口。
    fn pick_ports(&self, key: &str, pid: &str, s: &Settings) -> Result<(u16, u16), String> {
        for offset in 0..20u16 {
            let (Some(telnet), Some(http)) = (s.telnet_port.checked_add(offset), s.http_port.checked_add(offset)) else {
                break;
            };
            if self.other_window_uses(key, http, telnet) {
                continue;
            }
            if arthas::probe(http) {
                match arthas::pid_on_port(http) {
                    Some(owner) if owner == pid => return Ok((telnet, http)),
                    Some(owner) => {
                        if offset == 0 {
                            return Err(format!(
                                "127.0.0.1:{} 已被 PID {} 的 Arthas 占用，无法绑定 PID {}；请在设置里修改 httpPort，或先停止该 Arthas 会话",
                                http, owner, pid
                            ));
                        }
                        continue;
                    }
                    None => return Ok((telnet, http)),
                }
            }
            return Ok((telnet, http));
        }
        Err(format!(
            "找不到可用的 Arthas 端口（从 telnet {} / http {} 起尝试 20 个）；请在设置里修改 telnetPort / httpPort",
            s.telnet_port, s.http_port
        ))
    }

    /// 把 arthas-boot 挂载到 `pid`（若目标已经监听这些端口则跳过），并校验 HTTP API 可访问。
/// 如果该 JVM 已在我们的 HTTP 端口上有 Arthas agent，则抢占它：停止旧会话并重新挂载
/// 新 agent，使会话归本插件所有。
    fn bind(&mut self, ctx: &Invocation, pid: &str, app: &str, args: &str, manual: bool) -> Result<Bound, String> {
        let pid = pid.trim();
        if pid.is_empty() || !pid.chars().all(|c| c.is_ascii_digit()) {
            return Err(format!("PID 不合法：{pid}"));
        }
        let s = settings();
        // 重新绑定本窗口已持有的进程：仍存活时保留原有状态。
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
        // 从本插件挂载的进程切换走时：停止我们的 agent，释放端口给下次挂载使用。
// 用户自己启动的会话（attached_by_us == false）不做处理。
        if let Some(old) = self.window_mut(ctx).bound.take() {
            if old.attached_by_us && old.pid != pid {
                arthas::stop(old.http_port);
            }
        }
        // 始终使用插件内置启动器与固定版本的内置运行时目录，不接受工程配置指定 JAR，
        // 也不让 arthas-boot 联网查询/下载“最新”运行时。
        let (jar, runtime_home) = arthas::ensure_bundled_runtime()?;

        let key = window_key(ctx);
        let (telnet_port, http_port) = self.pick_ports(&key, pid, &s)?;
        let mut took_over = false;
        // 选定的 HTTP 端口上已有监听？如果会话属于目标 PID 就抢占；属于其他 JVM 则拒绝。
        if arthas::probe(http_port) {
            match arthas::pid_on_port(http_port) {
                Some(owner) if owner == pid => {
                    take_over_port(http_port);
                    took_over = true;
                }
                Some(owner) => {
                    return Err(format!(
                        "127.0.0.1:{} 已被 PID {} 的 Arthas 占用，无法绑定 PID {}；请在设置里修改 httpPort，或先停止该 Arthas 会话",
                        http_port, owner, pid
                    ));
                }
                None => {
                    // 无法判断会话归属；继续走正常 attach，若目标已监听则是空操作。
                }
            }
        }

        let mut attached = arthas::attach(&jar, &runtime_home, pid, telnet_port, http_port)?;
        if !arthas::probe(http_port) {
            // JVM 可能在其他地方启动的默认端口上仍留有 Arthas agent；停掉它以便我们在自己的端口上挂载。
            let default_http = 8563;
            if http_port != default_http
                && arthas::probe(default_http)
                && arthas::pid_on_port(default_http).as_deref() == Some(pid)
            {
                take_over_port(default_http);
                attached = arthas::attach(&jar, &runtime_home, pid, telnet_port, http_port)?;
                took_over = true;
            }
        }
        if !arthas::probe(http_port) {
            return Err(format!(
                "arthas-boot 已返回，但 127.0.0.1:{} 没有响应；目标进程可能已挂载了其它端口的 Arthas 会话，或端口被别的进程占用；请先停止已有 Arthas，或在设置里修改 httpPort",
                http_port
            ));
        }
        // agent 开始监听后：探测 Spring Boot 应用实际启动的端口
// （覆盖 `server.port=0` 和配置覆盖的情况），以及能否把对象结果序列化为 JSON。
        let detected_port = arthas::detect_app_port(http_port);
        let detected_context = arthas::detect_context_path(http_port);
        let json_ready = arthas::jackson_ready(http_port);
        let bound = Bound {
            pid: pid.to_owned(),
            app: app.to_owned(),
            http_port,
            telnet_port,
            attached_by_us: !attached.already,
            manual,
            took_over,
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
        let targets = arthas::list_targets(&info).unwrap_or_default();
        if let Some(t) = targets.iter().find(|t| t.pid == pid) {
            app = t.main.clone();
            args = t.args.clone();
        } else if app.is_empty() {
            app = "手动绑定的 JVM".to_owned();
        }
        let (ok, bound, message) = match self.bind(ctx, &pid, &app, &args, manual) {
            Ok(bound) => {
                let text = if bound.took_over {
                    format!("已抢占原有 Arthas 会话并绑定 PID {}（{}），Arthas HTTP API 端口 {}", bound.pid, bound.app, bound.http_port)
                } else {
                    format!("已绑定 PID {}（{}），Arthas HTTP API 端口 {}", bound.pid, bound.app, bound.http_port)
                };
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
        let mut stop_port = None;
        if let Some(w) = self.windows.get_mut(&window_key(ctx)) {
            if let Some(bound) = w.bound.take() {
                // 用户刚解绑后，不要立刻再次自动绑定同一个进程。
                w.auto_tried = Some(bound.pid.clone());
                if bound.attached_by_us {
                    stop_port = Some(bound.http_port);
                }
            }
        }
        if let Some(port) = stop_port {
            arthas::stop(port);
        }
        json!({ "type": "bound", "ok": true, "bound": Value::Null, "message": "已解除绑定" })
    }

    /// 页面展开进程列表（「切换进程」）时调用：校验已绑定的会话仍属于我们
/// （没有解绑、未被其他服务停止、端口未被抢占），倘若丢失则重新绑定同一 PID。
/// 返回常规 `targets` 消息，可附带 `notice`。
    pub(crate) fn recheck_binding(&mut self, ctx: &Invocation) -> Value {
        let info = self.reload_project(ctx);
        let Some(bound) = self.window(ctx).and_then(|w| w.bound.clone()) else {
            return self.scan_targets(ctx, true);
        };
        let s = settings();
        let mut notice: Option<Value> = None;
        if !binding_intact(&bound) {
            // 旧会话已消失或属于其他服务：丢弃失效状态并重新绑定同一 PID
// （若现在占用我们端口的会话属于该 PID，则抢占它）。
            self.window_mut(ctx).bound = None;
            match self.bind(ctx, &bound.pid, &bound.app, &bound.args, bound.manual) {
                Ok(new) => {
                    self.window_mut(ctx).auto_tried = Some(new.pid.clone());
                    notice = Some(json!({
                        "ok": true,
                        "text": format!(
                            "检测到 PID {} 的绑定已失效（被解绑或被其它 Arthas 会话抢占），已重新绑定",
                            new.pid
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
        let targets = arthas::list_targets(&info).unwrap_or_default();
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
