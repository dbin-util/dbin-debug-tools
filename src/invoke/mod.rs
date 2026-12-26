//! 功能目录——把端点和用户输入的 JSON 变成实际调用：
//! - `handler`：面板侧处理（方法列表、POJO 解析、预览 / 调用消息、响应格式化）；
//! - `http`：HTTP 请求构造；
//! - `ognl`：OGNL / vmtool 命令构造与 Spring 回退。
//!
//! HTTP 端点：先填充路径模板（每个 `{name}` 从 JSON 对象中查找并标记为已消费——
//! 这正是 GET「路径参数」能生效的原因），再处理声明的请求头，校验声明的查询参数，
//! 剩下的字段在没有 `@RequestBody` 时组成查询串，有 `@RequestBody` 时组成 JSON 请求体。
//!
//! OGNL 端点：每个参数按声明类型转换成 OGNL 字面量，方法在类上调用（静态方法）
//! 或通过 `vmtool` 的第一个实例调用（Spring bean）。任何不支持的情况都会明确说明
//! 原因并拒绝，绝不猜测。

pub(crate) mod handler;
mod http;
mod ognl;

use serde_json::{Map, Value, json};

use crate::analysis::spring::{Endpoint, Mode};

use http::build_http;
use ognl::build_ognl;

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

#[derive(Clone, Debug)]
pub struct OgnlCall {
    pub command: String,
    pub expression: String,
    /// 同样的调用，但返回值先在 JVM 内通过 Jackson 序列化成 JSON 字符串再返回。
/// 仅在目标应用有 Jackson 时使用（见 `arthas::jackson_ready`）；标量返回值
/// （String、Character、null）在运行期原样透传。
    pub json_command: Option<String>,
    /// 实例方法的备选命令：如果 `vmtool getInstances` 找不到类（尚未加载、懒加载 bean）
/// 或没有实例，尝试用其他方式获取实例：先从 ApplicationContext 获取 Spring bean，
/// 再为非 Spring bean 的类新建对象。
    pub fallbacks: Vec<Fallback>,
    /// 不带表达式的 `vmtool getInstances --className <class> --limit 1`：
/// 用来区分「类没有实例」与「被调用的方法自身抛出了异常」。
    pub instances_probe: Option<String>,
}

impl OgnlCall {
    /// 要执行的命令：当 `json` 为 true 且存在 JSON 序列化版本时用它，否则用普通版本。
    pub fn exec_command(&self, json: bool) -> &str {
        if json {
            if let Some(cmd) = &self.json_command {
                return cmd;
            }
        }
        &self.command
    }
}

/// 实例调用的一次重试，以及实例的获取方式，供结果说明：`"springBean"`
/// （ApplicationContext.getBean）或 `"newInstance"`（AutowireCapableBeanFactory.createBean——
/// 由容器新建的实例）。
#[derive(Clone, Debug)]
pub struct Fallback {
    pub command: String,
    /// 同样的重试，但要求 Jackson 把返回值序列化为 JSON。
    pub json_command: Option<String>,
    pub via: &'static str,
}

#[derive(Clone, Debug)]
pub enum Built {
    Http { call: HttpCall, curl: String, consumed: Vec<Consumed>, notes: Vec<String> },
    Ognl { call: OgnlCall, consumed: Vec<Consumed> },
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
            Built::Ognl { call, consumed } => json!({
                "ok": true,
                "mode": "ognl",
                "command": call.command,
                "expression": call.expression,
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

/// 按 `ep` 的要求构造调用。
pub fn build(ep: &Endpoint, params: &Value, port: u16, context_path: &str) -> Result<Built, String> {
    match &ep.mode {
        Mode::Http { verb, paths } => {
            let path = paths.first().map(String::as_str).unwrap_or("/");
            build_http(ep, verb, path, params, port, context_path)
        }
        Mode::Ognl => build_ognl(ep, params),
    }
}

/// 根据当前面板 Tab 构造调用：`"http"` 构造真实 HTTP 请求（仅限映射端点），
/// `"arthas"` 构造 OGNL / vmtool 命令（任意 public 方法，包括 Controller 映射方法）。
/// 未指定 Tab 时沿用端点的主模式。
pub fn build_for(
    ep: &Endpoint,
    params: &Value,
    port: u16,
    context_path: &str,
    tab: Option<&str>,
) -> Result<Built, String> {
    match tab {
        Some("arthas") => build_ognl(ep, params),
        Some("http") => match &ep.mode {
            Mode::Http { verb, paths } => {
                let path = paths.first().map(String::as_str).unwrap_or("/");
                build_http(ep, verb, path, params, port, context_path)
            }
            Mode::Ognl => Err("这个方法没有 Spring 映射注解，不能通过 HTTP 调用；请切到「Arthas 调用」".to_owned()),
        },
        _ => build(ep, params, port, context_path),
    }
}

#[cfg(test)]
mod tests;
