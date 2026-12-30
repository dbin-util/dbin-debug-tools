//! `invoke` 功能目录——面向面板的调用处理：读取当前 Java 文件的方法列表、
//! 解析工程中的 POJO / 枚举类型、生成请求预览并执行 HTTP / 进程内调用。

use std::collections::HashSet;

use openidea_plugin::{Error, HttpRequest, Invocation, host};
use serde_json::{Value, json};

use crate::agent;
use crate::invoke;
use crate::analysis::java;
use crate::analysis::spring::{self, Endpoint};
use crate::state::{DbinDebugTools, bound_json, parse_port, settings, settings_json};

/// 为光标读取的最长 Java 文档长度（字节）。
const MAX_TEXT: usize = 4 << 20;
/// 发送给页面的最长响应体长度（字符）。
const MAX_BODY: usize = 200_000;

/// 自定义请求头与目标不匹配时的统一提示。
const STALE_HEADERS_ERROR: &str =
    "目标已变化（应用端口或绑定进程改变），原自定义请求头已失效并已从输入框清空；请确认新目标后重新添加请求头再发送";
/// 目标指纹版本与格式：页面按同一规则计算并随 preview / invoke 回传。
fn target_key(port: u16, context_path: &str, bound_id: Option<&str>) -> String {
    format!("v1|port={port}|ctx={context_path}|bind={}", bound_id.unwrap_or("none"))
}

enum HeadersError {
    Invalid(String),
    Stale,
}

pub(crate) struct EditorContext {
    pub(crate) path: String,
    pub(crate) file: java::JavaFile,
    pub(crate) endpoints: Vec<Endpoint>,
    /// 第一个光标选区所在的行号。
    pub(crate) line: usize,
}

pub(crate) fn read_editor(ctx: &Invocation) -> Result<EditorContext, String> {
    let editor = ctx.editor().ok_or_else(|| "当前没有打开的编辑器：请先打开一个 Java 文件".to_owned())?;
    let document = editor.document().map_err(|e| format!("读取编辑器内容失败：{e}"))?;
    if document.text.len() > MAX_TEXT {
        return Err("文件太大，无法解析".to_owned());
    }
    let path = editor.path();
    let file = java::parse(&document.text).ok_or_else(|| "无法解析这个文件：找不到类声明（目前支持 Java）".to_owned())?;
    let endpoints = spring::endpoints(&file);
    let line = editor.selections().ok().and_then(|s| s.first().map(|r| r.start.line as usize)).unwrap_or(0);
    Ok(EditorContext { path, file, endpoints, line })
}

/// 解析插件已知的工程类型信息，用于方法参数的模板预填（含嵌套字段）：
/// POJO / record 的实例字段、枚举的常量。通过编辑器文件的 import 和 package
/// 在同名类型中选择正确的类；找不到源码的类型不预填字段（参数仍会传给 Agent 转换）。
fn resolve_fields(ctx: &Invocation, file: &java::JavaFile) -> spring::Fields {
    let mut out = spring::Fields::new();
    let Some(project) = ctx.project() else { return out };
    let mut queue: Vec<(String, Option<String>)> = Vec::new();
    let push_type = |ty: &str, package: &str, imports: &[String], queue: &mut Vec<(String, Option<String>)>| {
        let base = spring::base_type(ty).trim();
        if base.is_empty() || spring::is_builtin_type(ty) || base.ends_with("[]") {
            return;
        }
        let simple = base.rsplit('.').next().unwrap_or(base).to_owned();
        let hint = if base.contains('.') {
            Some(base.to_owned())
        } else {
            resolve_import(package, imports, &simple)
        };
        if simple.is_empty() || simple.contains('$') {
            return;
        }
        if !queue.iter().any(|(name, _)| name == &simple) {
            queue.push((simple, hint));
        }
    };
    for method in &file.methods {
        for p in &method.params {
            push_type(&p.ty, &file.package, &file.imports, &mut queue);
        }
    }
    let mut seen: HashSet<String> = HashSet::new();
    while let Some((simple, hint)) = queue.pop() {
        if !seen.insert(simple.clone()) || out.contains_key(&simple) {
            continue;
        }
        let Ok(paths) = project.find_files(&format!("**/{simple}.java"), 8) else { continue };
        if paths.is_empty() {
            continue;
        }
        // 优先选择 package 与 import 或同包提示匹配的文件。
        let chosen = hint
            .as_deref()
            .and_then(|fqn| {
                let suffix = format!("/{}.java", fqn.replace('.', "/"));
                paths.iter().find(|p| p.replace('\\', "/").ends_with(&suffix)).cloned()
            })
            .or_else(|| paths.first().cloned());
        let Some(path) = chosen else { continue };
        let Ok(text) = project.read_file(&path) else { continue };
        let parsed = java::parse(&text);
        let package = parsed.as_ref().map(|p| p.package.clone()).unwrap_or_default();
        let enum_values = if parsed.as_ref().is_some_and(|p| p.kind == "enum") || java::fields(&text).is_empty() {
            java::enum_constants(&text)
        } else {
            Vec::new()
        };
        let declared = if enum_values.is_empty() { java::fields(&text) } else { Vec::new() };
        let imports = parsed.as_ref().map(|p| p.imports.clone()).unwrap_or_default();
        for (_, fty) in &declared {
            push_type(fty, &package, &imports, &mut queue);
        }
        // 没有显式字段的类（标记 DTO、没有字段的 record）仍是可解析类型，
        // 可用于预填 `{}` 模板；Agent 在目标 JVM 内按反射类型完成构造。
        out.insert(simple, spring::PojoInfo { fields: declared, enum_values });
    }
    out
}

/// 通过文件的显式 import 解析简单类型名，找不到时回退到文件自身所在的 package
/// （同包类无需 import）。
fn resolve_import(package: &str, imports: &[String], simple: &str) -> Option<String> {
    if let Some(found) = imports.iter().find(|i| i.rsplit('.').next() == Some(simple)) {
        return Some(found.clone());
    }
    if !package.is_empty() {
        return Some(format!("{package}.{simple}"));
    }
    None
}

fn basename(path: &str) -> String {
    path.rsplit(['/', '\\']).next().unwrap_or(path).to_owned()
}

impl DbinDebugTools {
    pub(crate) fn catalog(&mut self, ctx: &Invocation, consume_focus: bool) -> Value {
        let info = self.project(ctx);
        let s = settings();
        let bound = self.window(ctx).and_then(|w| w.bound.as_ref()).map(bound_json);
        let project_json = info.to_json();
        let app_port = self.default_port(ctx, &info);
        let context_path = self.context_path(ctx, &info);
        let settings_json = settings_json(&s, app_port, &context_path);
        let focus = if consume_focus {
            self.window_mut(ctx).focus.take()
        } else {
            self.window(ctx).and_then(|w| w.focus)
        };
        match read_editor(ctx) {
            Ok(editor) => {
                let fields = resolve_fields(ctx, &editor.file);
                let endpoints = spring::endpoints_with(&editor.file, &fields);
                let methods: Vec<Value> = endpoints.iter().map(Endpoint::to_json).collect();
                let focus = focus.and_then(|id| endpoints.iter().any(|e| e.id == id).then_some(id));
                let mut message = json!({
                    "type": "catalog",
                    "ok": true,
                    "file": basename(&editor.path),
                    "path": editor.path,
                    "class": editor.file.class(),
                    "package": editor.file.package,
                    "methods": methods,
                    "bound": bound,
                    "project": project_json,
                    "settings": settings_json,
                });
                if let Some(id) = focus {
                    message["focus"] = json!(id);
                }
                message
            }
            Err(error) => json!({
                "type": "catalog",
                "ok": false,
                "error": error,
                "methods": [],
                "bound": bound,
                "project": project_json,
                "settings": settings_json,
            }),
        }
    }
}

impl DbinDebugTools {
    /// 解析请求的公共字段：方法 id、JSON 文本和应用端口。返回端点与解析后的参数对象。
    fn resolve_call(&mut self, ctx: &Invocation, msg: &Value) -> Result<(Endpoint, Value, u16, String), String> {
        let id = msg.get("method").and_then(Value::as_u64).ok_or_else(|| "没有选中方法".to_owned())? as usize;
        let text = msg.get("params").and_then(Value::as_str).unwrap_or("");
        let editor = read_editor(ctx)?;
        let mut ep = editor.endpoints.into_iter().find(|e| e.id == id).ok_or_else(|| "方法已变化，请重新选择方法".to_owned())?;
        // 每次 preview / invoke 重新解析工程 POJO，确保参数模板与预览提示随源码更新。
        ep.fields = resolve_fields(ctx, &editor.file);
        let params: Value = serde_json::from_str(text).map_err(|e| format!("JSON 语法错误：{e}"))?;
        if !params.is_object() {
            return Err("参数必须是 JSON 对象，例如 {\"id\": 1}".to_owned());
        }
        let info = self.project(ctx);
        let port = parse_port(msg.get("port")).unwrap_or_else(|| self.default_port(ctx, &info));
        Ok((ep, params, port, self.context_path(ctx, &info)))
    }

    /// 当前实际 HTTP 目标指纹：解析后的应用端口 + context-path + 绑定身份。
    fn current_target_key(&self, ctx: &Invocation, port: u16, context_path: &str) -> String {
        let bound = self.window(ctx).and_then(|w| w.bound.as_ref());
        target_key(port, context_path, bound.map(|b| b.id.as_str()))
    }

    /// 解析并校验自定义请求头：只要提供了非空名称的请求头，就必须同时带上
    /// 与当前目标一致的 `headersTarget` 指纹；端口、context-path 或绑定身份变化后，
    /// 旧请求头会被拒绝（绝不发往新目标）。空白行保持原样交给 `build_http` 忽略。
    fn headers_for_target(
        &self,
        ctx: &Invocation,
        msg: &Value,
        port: u16,
        context_path: &str,
    ) -> Result<Vec<(String, String)>, HeadersError> {
        let headers = extra_headers(msg).map_err(HeadersError::Invalid)?;
        if headers.iter().any(|(key, _)| !key.trim().is_empty()) {
            let expected = self.current_target_key(ctx, port, context_path);
            let supplied = msg.get("headersTarget").and_then(Value::as_str);
            if supplied != Some(expected.as_str()) {
                return Err(HeadersError::Stale);
            }
        }
        Ok(headers)
    }

    pub(crate) fn preview(&mut self, ctx: &Invocation, msg: &Value) -> Value {
        let mut out = match self.preview_built(ctx, msg) {
            Ok((built, port, context_path)) => {
                let mut out = built.to_json();
                out["ok"] = json!(true);
                out["port"] = json!(port);
                out["contextPath"] = json!(context_path);
                out
            }
            Err(HeadersError::Stale) => json!({
                "ok": false,
                "error": STALE_HEADERS_ERROR,
                "code": "headers_stale",
                "headersCleared": true,
            }),
            Err(HeadersError::Invalid(error)) => json!({ "ok": false, "error": error }),
        };
        out["type"] = json!("preview");
        out["methodId"] = msg.get("method").cloned().unwrap_or(Value::Null);
        out["tab"] = msg.get("tab").cloned().unwrap_or(Value::Null);
        if let Some(seq) = msg.get("seq") {
            out["seq"] = seq.clone();
        }
        out
    }

    fn preview_built(&mut self, ctx: &Invocation, msg: &Value) -> Result<(invoke::Built, u16, String), HeadersError> {
        let tab = msg.get("tab").and_then(Value::as_str);
        let (ep, params, port, context_path) = self.resolve_call(ctx, msg).map_err(HeadersError::Invalid)?;
        let extra = self.headers_for_target(ctx, msg, port, &context_path)?;
        let built = invoke::build_for_with_headers(&ep, &params, port, &context_path, tab, &extra)
            .map_err(HeadersError::Invalid)?;
        Ok((built, port, context_path))
    }

    pub(crate) fn invoke_call(&mut self, ctx: &Invocation, msg: &Value) -> Value {
        let mut out = self.invoke_call_inner(ctx, msg);
        // 原样回显调用方的 method id 和 tab，即使用户在等待期间切换了 Tab，页面也能把响应归到正确的 Tab。
        if let Some(obj) = out.as_object_mut() {
            obj.insert("methodId".to_owned(), msg.get("method").cloned().unwrap_or(Value::Null));
            obj.insert("tab".to_owned(), msg.get("tab").cloned().unwrap_or(Value::Null));
        }
        out
    }

    fn invoke_call_inner(&mut self, ctx: &Invocation, msg: &Value) -> Value {
        let tab = msg.get("tab").and_then(Value::as_str);
        let (ep, params, port, context_path) = match self.resolve_call(ctx, msg) {
            Ok(v) => v,
            Err(error) => return json!({ "type": "result", "ok": false, "error": error }),
        };
        let extra = match self.headers_for_target(ctx, msg, port, &context_path) {
            Ok(headers) => headers,
            Err(HeadersError::Stale) => {
                return json!({
                    "type": "result",
                    "ok": false,
                    "mode": "http",
                    "error": STALE_HEADERS_ERROR,
                    "code": "headers_stale",
                    "headersCleared": true,
                });
            }
            Err(HeadersError::Invalid(error)) => {
                let mode = match tab {
                    Some("http") => "http",
                    Some("jvm") => "jvm",
                    _ => if ep.is_http() { "http" } else { "jvm" },
                };
                return json!({ "type": "result", "ok": false, "mode": mode, "error": error });
            }
        };
        let built = match invoke::build_for_with_headers(&ep, &params, port, &context_path, tab, &extra) {
            Ok(b) => b,
            Err(error) => {
                let mode = match tab {
                    Some("http") => "http",
                    Some("jvm") => "jvm",
                    _ => if ep.is_http() { "http" } else { "jvm" },
                };
                return json!({ "type": "result", "ok": false, "mode": mode, "error": error });
            }
        };
        let timeout_ms = settings().invoke_timeout_ms;
        match built {
            invoke::Built::Http { call, .. } => {
                let request = HttpRequest {
                    method: call.verb.clone(),
                    url: call.url.clone(),
                    headers: call.headers.clone(),
                    body: call.body.clone().map(String::into_bytes),
                    timeout_ms: Some(timeout_ms),
                };
                let started = std::time::Instant::now();
                match host::fetch(&request) {
                    Ok(response) => {
                        let elapsed = started.elapsed().as_millis() as u64;
                        let content_type = response
                            .headers
                            .iter()
                            .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
                            .map(|(_, v)| v.clone())
                            .unwrap_or_default();
                        let text = response.text();
                        let (pretty, formatted) = pretty_body(&text, &content_type);
                        let (body, truncated) = truncate_chars(&pretty, MAX_BODY);
                        let headers: Vec<Value> = response.headers.iter().map(|(k, v)| json!([k, v])).collect();
                        json!({
                            "type": "result",
                            "ok": true,
                            "mode": "http",
                            "status": response.status,
                            "elapsedMs": elapsed,
                            "url": call.url,
                            "method": call.verb,
                            "headers": headers,
                            "body": body,
                            "formatted": formatted,
                            "truncated": truncated,
                        })
                    }
                    Err(error) => {
                        let message = match &error {
                            Error::Failed(text) if looks_like_timeout(text) => http_timeout_message(timeout_ms, &call.url),
                            _ => fetch_error(error, &call.url),
                        };
                        json!({
                            "type": "result",
                            "ok": false,
                            "mode": "http",
                            "url": call.url,
                            "method": call.verb,
                            "error": message,
                        })
                    }
                }
            }
            invoke::Built::Jvm { call, .. } => {
                let Some(bound) = self.window(ctx).and_then(|w| w.bound.clone()) else {
                    return json!({
                        "type": "result",
                        "ok": false,
                        "mode": "jvm",
                        "command": call.command,
                        "error": "尚未绑定目标进程：请先在上方选择 PID 绑定（进程内调用需要连接到目标 JVM）",
                    });
                };
                let trace = msg
                    .get("trace")
                    .filter(|value| value.is_object())
                    .cloned();
                let started = std::time::Instant::now();
                let result = agent::invoke(
                    bound.http_port,
                    Some(&bound.pid),
                    &bound.token,
                    &call.class_name,
                    &call.bean_name,
                    &call.method,
                    call.is_static,
                    &call.args,
                    bound.json_ready,
                    trace,
                    timeout_ms,
                );
                match result {
                    Ok(outcome) => {
                        let elapsed = started.elapsed().as_millis() as u64;
                        let raw = outcome.value;
                        let (display, is_json) = match pretty_json(&raw) {
                            Some(pretty) => (pretty, true),
                            None => (raw.clone(), false),
                        };
                        let mut out = json!({
                            "type": "result",
                            "ok": true,
                            "mode": "jvm",
                            "value": raw,
                            "display": display,
                            "command": call.command,
                            "elapsedMs": elapsed,
                        });
                        if is_json {
                            out["json"] = json!(true);
                        }
                        if let Some(via) = outcome.via {
                            out["via"] = json!(via);
                        }
                        if let Some(trace) = outcome.trace {
                            // 业务返回与 Trace 分开下发，Trace 失败不会覆盖已成功的业务结果。
                            out["trace"] = trace;
                        }
                        out
                    }
                    Err(failure) => {
                        let mut out = json!({
                            "type": "result",
                            "ok": false,
                            "mode": "jvm",
                            "command": call.command,
                            "elapsedMs": started.elapsed().as_millis() as u64,
                            "error": failure.message,
                        });
                        if failure.binding_expired {
                            // 对端身份/会话证明不匹配或连接中断：立即丢弃本地绑定，
                            // 通知前端回到未绑定状态，要求重新挂载后才能再次调用。
                            self.window_mut(ctx).bound = None;
                            out["bound"] = Value::Null;
                            out["code"] = json!("binding_expired");
                        }
                        out
                    }
                }
            }
        }
    }
}

/// 解析面板传来的自定义 HTTP 请求头：
/// `[{"key": "X-Token", "value": "abc"}, ...]`（也接受 `["X-Token", "abc"]` 二元数组）。
/// 未提供或 null 时为空；空名称的行由 `build_http` 忽略。
fn extra_headers(msg: &Value) -> Result<Vec<(String, String)>, String> {
    let Some(raw) = msg.get("headers") else {
        return Ok(Vec::new());
    };
    if raw.is_null() {
        return Ok(Vec::new());
    }
    let list = raw
        .as_array()
        .ok_or_else(|| "自定义请求头格式错误：headers 必须是数组".to_owned())?;
    let mut out = Vec::with_capacity(list.len());
    for (i, item) in list.iter().enumerate() {
        let idx = i + 1;
        let (key, value) = match item {
            Value::Object(map) => {
                let key = map
                    .get("key")
                    .or_else(|| map.get("name"))
                    .and_then(Value::as_str)
                    .ok_or_else(|| format!("第 {idx} 个自定义请求头缺少名称 key"))?;
                let value = match map.get("value") {
                    None | Some(Value::Null) => "",
                    Some(Value::String(s)) => s.as_str(),
                    Some(_) => return Err(format!("第 {idx} 个自定义请求头的值必须是字符串")),
                };
                (key, value)
            }
            Value::Array(pair) if pair.len() == 2 => {
                let key = pair[0]
                    .as_str()
                    .ok_or_else(|| format!("第 {idx} 个自定义请求头的名称必须是字符串"))?;
                let value = pair[1]
                    .as_str()
                    .ok_or_else(|| format!("第 {idx} 个自定义请求头的值必须是字符串"))?;
                (key, value)
            }
            _ => return Err(format!("第 {idx} 个自定义请求头格式错误：需要 {{key, value}}")),
        };
        out.push((key.to_owned(), value.to_owned()));
    }
    Ok(out)
}

fn looks_like_timeout(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("timed out") || lower.contains("timeout") || lower.contains("deadline") || text.contains("超时")
}

fn http_timeout_message(timeout_ms: u32, url: &str) -> String {
    format!(
        "HTTP 请求等待 {} 秒后没有响应（超时）：{url}。如果目标应用暂停在调试断点，请在 IDE 中继续运行（Resume）后重试；也可以在设置里调大「调用超时时间」；接口处理过久也会这样。",
        timeout_ms / 1000
    )
}

/// 格式化 JSON 对象 / 数组文本；不是 JSON 时返回 `None`。
fn pretty_json(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if !(trimmed.starts_with('{') || trimmed.starts_with('[')) {
        return None;
    }
    let value: Value = serde_json::from_str(trimmed).ok()?;
    serde_json::to_string_pretty(&value).ok()
}

fn fetch_error(error: Error, url: &str) -> String {
    match error {
        Error::Denied(cap) => format!("缺少权限 {cap}"),
        Error::Cancelled => "请求已取消".to_owned(),
        other => format!("请求失败（{url}）：{other}"),
    }
}

/// 格式化 JSON 响应；其他内容原样返回。
fn pretty_body(text: &str, content_type: &str) -> (String, bool) {
    let trimmed = text.trim();
    let ct = content_type.to_ascii_lowercase();
    let looks_json = ct.contains("json") || trimmed.starts_with('{') || trimmed.starts_with('[');
    if looks_json && !trimmed.is_empty() {
        if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
            if let Ok(pretty) = serde_json::to_string_pretty(&value) {
                return (pretty, true);
            }
        }
    }
    (text.to_owned(), false)
}

fn truncate_chars(text: &str, max: usize) -> (String, bool) {
    if text.chars().count() <= max {
        (text.to_owned(), false)
    } else {
        (text.chars().take(max).collect(), true)
    }
}
