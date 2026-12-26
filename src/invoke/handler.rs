//! `invoke` 功能目录——面向面板的调用处理：读取当前 Java 文件的方法列表、
//! 解析工程中的 POJO / 枚举类型、生成请求预览并执行 HTTP / Arthas 调用。

use std::collections::HashSet;

use openidea_plugin::{Error, HttpRequest, Invocation, host};
use serde_json::{Value, json};

use crate::arthas;
use crate::invoke;
use crate::analysis::java;
use crate::analysis::spring::{self, Endpoint};
use crate::state::{DbinDebugTools, bound_json, parse_port, settings, settings_json};

/// 为光标读取的最长 Java 文档长度（字节）。
const MAX_TEXT: usize = 4 << 20;
/// 发送给页面的最长响应体长度（字符）。
const MAX_BODY: usize = 200_000;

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

/// 解析插件已知的工程类型信息，用于方法参数（含嵌套字段）：POJO / record 的
/// 实例字段、枚举的常量。通过编辑器文件的 import 和 package 在同名类型中选择
/// 正确的类；需要有文件源码（来自依赖 jar 的类型无法解析，会在预览中提示）。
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
        let class = if package.is_empty() { simple.clone() } else { format!("{package}.{simple}") };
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
        // 没有显式字段的类（标记 DTO、没有字段的 record）仍是可解析类型：
// Jackson 可以在目标 JVM 中用 `{}` 构造它。
        out.insert(
            simple,
            spring::PojoInfo { class, fields: declared, enum_values },
        );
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
        // POJO 参数在 JVM 内按类名构造，所以每次 preview / invoke 也需要解析工程中的 POJO 类。
        ep.fields = resolve_fields(ctx, &editor.file);
        let params: Value = serde_json::from_str(text).map_err(|e| format!("JSON 语法错误：{e}"))?;
        if !params.is_object() {
            return Err("参数必须是 JSON 对象，例如 {\"id\": 1}".to_owned());
        }
        let info = self.project(ctx);
        let port = parse_port(msg.get("port")).unwrap_or_else(|| self.default_port(ctx, &info));
        Ok((ep, params, port, self.context_path(ctx, &info)))
    }

    pub(crate) fn preview(&mut self, ctx: &Invocation, msg: &Value) -> Value {
        match self.preview_built(ctx, msg) {
            Ok((built, port, context_path)) => {
                let mut out = built.to_json();
                out["type"] = json!("preview");
                out["methodId"] = msg.get("method").cloned().unwrap_or(Value::Null);
                out["tab"] = msg.get("tab").cloned().unwrap_or(Value::Null);
                out["port"] = json!(port);
                out["contextPath"] = json!(context_path);
                out
            }
            Err(error) => json!({
                "type": "preview",
                "ok": false,
                "error": error,
                "methodId": msg.get("method").cloned().unwrap_or(Value::Null),
                "tab": msg.get("tab").cloned().unwrap_or(Value::Null),
            }),
        }
    }

    fn preview_built(&mut self, ctx: &Invocation, msg: &Value) -> Result<(invoke::Built, u16, String), String> {
        let tab = msg.get("tab").and_then(Value::as_str);
        let (ep, params, port, context_path) = self.resolve_call(ctx, msg)?;
        let built = invoke::build_for(&ep, &params, port, &context_path, tab)?;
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
        let built = match invoke::build_for(&ep, &params, port, &context_path, tab) {
            Ok(b) => b,
            Err(error) => {
                let mode = match tab {
                    Some("http") => "http",
                    Some("arthas") => "ognl",
                    _ => if ep.is_http() { "http" } else { "ognl" },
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
            invoke::Built::Ognl { call, .. } => {
                let Some(bound) = self.window(ctx).and_then(|w| w.bound.clone()) else {
                    return json!({
                        "type": "result",
                        "ok": false,
                        "mode": "ognl",
                        "command": call.command,
                        "error": "尚未绑定目标进程：请先在上方选择 PID 绑定（实例方法要通过 Arthas 调用）",
                    });
                };
                let started = std::time::Instant::now();
                let (result, used_fallback, via) =
                    run_ognl(bound.http_port, &call, timeout_ms, bound.json_ready);
                match result {
                    Ok(output) => {
                        let elapsed = started.elapsed().as_millis() as u64;
                        let raw = output.value.unwrap_or_default();
                        let unwrapped = arthas::pretty_value(&raw);
                        let (display, is_json) = match pretty_json(&unwrapped) {
                            Some(pretty) => (pretty, true),
                            None => (unwrapped, false),
                        };
                        let mut out = json!({
                            "type": "result",
                            "ok": true,
                            "mode": "ognl",
                            "value": raw,
                            "display": display,
                            "command": call.command,
                            "elapsedMs": elapsed,
                        });
                        if is_json {
                            out["json"] = json!(true);
                        }
                        // 回退时报告实际执行的命令。
                        if let Some(cmd) = used_fallback {
                            out["command"] = json!(cmd);
                        }
                        if let Some(via) = via {
                            out["via"] = json!(via);
                        }
                        out
                    }
                    Err(error) => json!({
                        "type": "result",
                        "ok": false,
                        "mode": "ognl",
                        "command": call.command,
                        "elapsedMs": started.elapsed().as_millis() as u64,
                        "error": error,
                    }),
                }
            }
        }
    }
}

/// 以指定超时执行一次 OGNL / vmtool 调用。当 `json` 为 true 且目标有 Jackson 时，
/// 使用命令的 JSON 序列化版本，使对象结果以 JSON 文本返回。当 `vmtool getInstances`
/// 找不到类或没有实例时，通过 Spring ApplicationContext 重试（先按 bean 名、再按
/// 类型查找，类不是 Spring bean 时用 `AutowireCapableBeanFactory.createBean` 新建实例）。
///
/// 返回输出（主命令产生时为 `None`，回退命令产生时为 `Some(回退命令)`），
/// 以及实例的获取方式（`"springBean"` / `"newInstance"`）。
fn run_ognl(
    port: u16,
    call: &invoke::OgnlCall,
    timeout_ms: u32,
    json: bool,
) -> (Result<arthas::ExecOutput, String>, Option<String>, Option<&'static str>) {
    let command = call.exec_command(json);
    match arthas::exec(port, command, timeout_ms) {
        Ok(output) => (Ok(output), None, None),
        Err(error)
            if !call.fallbacks.is_empty()
                && (is_missing_class(&error)
                    || ((error.contains("IndexOutOfBoundsException")
                        || error.contains("Can not find any instance"))
                        && instances_empty(port, call))) =>
        {
            match run_fallbacks(port, call, &error, timeout_ms, json) {
                Ok((output, used, via)) => (Ok(output), Some(used), Some(via)),
                Err(err) => (Err(err), None, None),
            }
        }
        Err(error) => (Err(error), None, None),
    }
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

fn is_missing_class(error: &str) -> bool {
    error.contains("Can not find class by class name") || error.contains("ClassNotFoundException")
}

/// 不带表达式地探测 `getInstances`：`@Type[][isEmpty=true;size=0]`
/// 表示类已加载但 JVM 中没有任何实例。
fn instances_empty(port: u16, call: &invoke::OgnlCall) -> bool {
    let Some(probe) = &call.instances_probe else { return false };
    match arthas::exec(port, probe, 5000) {
        Ok(out) => {
            let raw = out.value.unwrap_or_default();
            raw.contains("isEmpty=true") || raw.contains("size=0")
        }
        Err(_) => false,
    }
}

fn run_fallbacks(
    port: u16,
    call: &invoke::OgnlCall,
    original: &str,
    timeout_ms: u32,
    json: bool,
) -> Result<(arthas::ExecOutput, String, &'static str), String> {
    let mut last = None;
    for fallback in &call.fallbacks {
        let command = if json {
            fallback.json_command.as_deref().unwrap_or(&fallback.command)
        } else {
            &fallback.command
        };
        match arthas::exec(port, command, timeout_ms) {
            Ok(out) => return Ok((out, command.to_owned(), fallback.via)),
            Err(err) => last = Some(err),
        }
    }
    Err(explain_instance_miss(original, last.as_deref()))
}

fn explain_instance_miss(original: &str, last: Option<&str>) -> String {
    let hint = if is_missing_class(original) {
        "类可能尚未被 JVM 加载，或包名/类名与运行的代码不一致"
    } else {
        "类已加载，但 JVM 中还没有它的实例（Spring Bean 可能尚未初始化，或它不是 Spring Bean）"
    };
    match last {
        Some(last) => format!(
            "{original}\n提示：{hint}；已尝试通过 Spring ApplicationContext 获取 Bean，以及用默认构造新建实例，仍失败：{last}"
        ),
        None => format!("{original}\n提示：{hint}"),
    }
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
