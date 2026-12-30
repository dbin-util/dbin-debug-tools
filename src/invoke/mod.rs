//! 功能目录——把端点和用户输入的 JSON 变成实际调用：
//! - `handler`：面板侧处理（方法列表、POJO 解析、预览 / 调用消息、响应格式化）；
//! - `http`：HTTP 请求构造；
//! - `jvm`：进程内直调请求构造（参数取值、校验与目标实例策略说明）。
//!
//! HTTP 端点：先填充路径模板（每个 `{name}` 从 JSON 对象中查找并标记为已消费——
//! 这正是 GET「路径参数」能生效的原因），再处理声明的请求头，校验声明的查询参数，
//! 剩下的字段在没有 `@RequestBody` 时组成查询串，有 `@RequestBody` 时组成 JSON 请求体。
//!
//! 进程内端点：把参数 JSON 按声明顺序原样作为结构化 `args` 发给内置 Agent，
//! 由 Agent 在目标 JVM 内基于真实 Java 反射类型完成参数转换、重载选择与实例回退。
//! 非法结构或无法构造的框架参数会在插件侧提前拒绝，绝不猜测。

pub(crate) mod handler;
mod http;
pub(crate) mod jvm;

use serde_json::{Map, Value, json};

use crate::analysis::spring::{Endpoint, Mode};

use http::build_http;
use jvm::build_jvm;

#[derive(Clone, Debug)]
pub struct Consumed {
    pub name: String,
    pub place: &'static str,
    pub value: String,
}

impl Consumed {
    fn json(&self) -> Value {
        json!({ "name": self.name, "place": self.place, "value": self.value })
    }
}

#[derive(Clone, Debug)]
pub struct HttpCall {
    pub verb: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<String>,
}

/// 一次发给内置 Agent 的进程内调用（结构化参数，非脚本字符串）。
#[derive(Clone, Debug)]
pub struct JvmCall {
    pub class_name: String,
    pub bean_name: String,
    pub method: String,
    pub is_static: bool,
    pub args: Vec<Value>,
    /// 人类可读的调用预览，例如 `com.demo.UserService.save({"name":"bob"})`。
    pub command: String,
    /// 实例获取 / 调用策略说明，供预览展示。
    pub target: String,
}

#[derive(Clone, Debug)]
pub enum Built {
    Http { call: HttpCall, curl: String, consumed: Vec<Consumed>, notes: Vec<String> },
    Jvm { call: JvmCall, consumed: Vec<Consumed> },
}

impl Built {
    pub fn to_json(&self) -> Value {
        match self {
            Built::Http { call, curl, consumed, notes } => {
                let headers: Vec<Value> = call.headers.iter().map(|(k, v)| json!([k, v])).collect();
                json!({
                    "ok": true,
                    "mode": "http",
                    "method": call.verb,
                    "url": call.url,
                    "headers": headers,
                    "body": call.body,
                    "curl": curl,
                    "consumed": consumed.iter().map(Consumed::json).collect::<Vec<_>>(),
                    "notes": notes,
                })
            }
            Built::Jvm { call, consumed } => json!({
                "ok": true,
                "mode": "jvm",
                "command": call.command,
                "target": call.target,
                "consumed": consumed.iter().map(Consumed::json).collect::<Vec<_>>(),
            }),
        }
    }
}

fn bad_params() -> String {
    "参数必须是 JSON 对象，例如 {\"id\": 1}".to_owned()
}

fn as_object(params: &Value) -> Result<&Map<String, Value>, String> {
    params.as_object().ok_or_else(bad_params)
}

fn short(v: &str) -> String {
    const MAX: usize = 48;
    if v.chars().count() <= MAX {
        return v.to_owned();
    }
    let cut: String = v.chars().take(MAX - 1).collect();
    format!("{cut}…")
}

/// 按 `ep` 的要求构造调用（仅测试辅助；面板请求走 `build_for_with_headers`）。
#[cfg(test)]
pub fn build(ep: &Endpoint, params: &Value, port: u16, context_path: &str) -> Result<Built, String> {
    match &ep.mode {
        Mode::Http { verb, paths } => {
            let path = paths.first().map(String::as_str).unwrap_or("/");
            build_http(ep, verb, path, params, port, context_path, &[])
        }
        Mode::Jvm => build_jvm(ep, params),
    }
}

/// 根据当前面板 Tab 构造调用：`"http"` 构造真实 HTTP 请求（仅限映射端点），
/// `"jvm"` 构造进程内直调请求（任意 public 方法，包括 Controller 映射方法）。
/// 未指定 Tab 时沿用端点的主模式。
#[cfg(test)]
pub fn build_for(
    ep: &Endpoint,
    params: &Value,
    port: u16,
    context_path: &str,
    tab: Option<&str>,
) -> Result<Built, String> {
    build_for_with_headers(ep, params, port, context_path, tab, &[])
}

/// 与 `build_for` 相同，但 HTTP 调用时附带用户在面板「请求头」里手动填写的自定义请求头。
/// 自定义请求头同样名（忽略大小写）覆盖方法上声明的 `@RequestHeader` 和自动添加的 `Content-Type`。
pub fn build_for_with_headers(
    ep: &Endpoint,
    params: &Value,
    port: u16,
    context_path: &str,
    tab: Option<&str>,
    extra_headers: &[(String, String)],
) -> Result<Built, String> {
    match tab {
        Some("jvm") => build_jvm(ep, params),
        Some("http") => match &ep.mode {
            Mode::Http { verb, paths } => {
                let path = paths.first().map(String::as_str).unwrap_or("/");
                build_http(ep, verb, path, params, port, context_path, extra_headers)
            }
            Mode::Jvm => Err("这个方法没有 Spring 映射注解，不能通过 HTTP 调用；请切到「进程内调用」".to_owned()),
        },
        _ => match &ep.mode {
            Mode::Http { verb, paths } => {
                let path = paths.first().map(String::as_str).unwrap_or("/");
                build_http(ep, verb, path, params, port, context_path, extra_headers)
            }
            Mode::Jvm => build_jvm(ep, params),
        },
    }
}

#[cfg(test)]
mod tests;
