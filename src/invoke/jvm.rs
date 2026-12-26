//! 进程内直调（`jvm` 模式）：按声明参数顺序从参数 JSON 中取值，
//! 组装结构化参数发给目标 JVM 内的内置 Agent（`dbin-agent`）。
//! 参数的类型转换（基本类型/包装类、String、char、BigDecimal、UUID、时间、枚举、
//! 数组、List/Set/Map 泛型、POJO/record）与方法重载选择都在 Agent 内部基于真实
//! Java 反射类型完成，不再拼接 OGNL 表达式。
//!
//! 这里只保留能在插件侧提前给出的友好校验：类名/方法名合法性、必填参数是否齐全、
//! 以及 Web 容器/框架注入参数（如 `HttpServletRequest`）不能随意构造的提示。

use serde_json::{Map, Value};

use crate::analysis::spring::{Endpoint, base_type};

use super::{Built, Consumed, JvmCall, as_object, short};

/// Web 容器 / 框架注入的类型（Spring MVC 参数）：
/// Agent 无法在 JVM 内凭 JSON 构造它们，因此非 null 时给出明确指引。
fn is_framework_type(base: &str) -> bool {
    matches!(
        base,
        "HttpServletRequest"
            | "HttpServletResponse"
            | "HttpSession"
            | "ServletRequest"
            | "ServletResponse"
            | "WebRequest"
            | "NativeWebRequest"
            | "ServletWebRequest"
            | "Model"
            | "ModelMap"
            | "ExtendedModelMap"
            | "BindingResult"
            | "Errors"
            | "Principal"
            | "Authentication"
            | "Locale"
            | "TimeZone"
            | "ZoneId"
            | "WebDataBinder"
            | "SessionStatus"
            | "RedirectAttributes"
            | "UriComponentsBuilder"
            | "MultipartFile"
            | "MultipartHttpServletRequest"
            | "Part"
            | "Pageable"
            | "Sort"
            | "ServerWebExchange"
            | "ServerHttpRequest"
            | "ServerHttpResponse"
            | "WebSession"
    )
}

fn valid_class_name(class: &str) -> bool {
    !class.is_empty()
        && class.split('.').all(|seg| {
            let mut chars = seg.chars();
            chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_' || c == '$')
                && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
        })
}

fn valid_method_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_' || c == '$')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}

fn check_param(v: &Value, ty: &str, param: &str, ep: &Endpoint) -> Result<(), String> {
    let base = base_type(ty);
    if !is_framework_type(base) || v.is_null() {
        return Ok(());
    }
    if ep.is_http() {
        Err(format!(
            "参数 {param}（{ty}）由 Web 容器/框架注入，无法在进程内从 JSON 构造：请在参数 JSON 中填 null 后再调用（方法若实际使用该参数会抛异常），或切换到「HTTP 调用」Tab 用 HTTP 请求调用。"
        ))
    } else {
        Err(format!(
            "参数 {param}（{ty}）由 Web 容器/框架注入，无法在进程内从 JSON 构造：请在参数 JSON 中填 null 后再调用（方法若实际使用该参数会抛异常）。"
        ))
    }
}

/// 用 `params` 为 `ep` 构造进程内直调请求。
pub fn build_jvm(ep: &Endpoint, params: &Value) -> Result<Built, String> {
    if !valid_class_name(&ep.class) || !valid_method_name(&ep.method) {
        return Err(format!("类名或方法名不合法：{}#{}", ep.class, ep.method));
    }
    let obj: &Map<String, Value> = as_object(params)?;
    let mut args: Vec<Value> = Vec::with_capacity(ep.params.len());
    let mut consumed: Vec<Consumed> = Vec::new();
    let mut missing: Vec<String> = Vec::new();
    for p in &ep.params {
        match obj.get(&p.key) {
            Some(v) => {
                check_param(v, &p.ty, &p.key, ep)?;
                args.push(v.clone());
                consumed.push(Consumed { name: p.name.clone(), place: "arg", value: short(&v.to_string()) });
            }
            None => missing.push(p.key.clone()),
        }
    }
    if !missing.is_empty() {
        return Err(format!("缺少参数：{}", missing.join("、")));
    }

    let arg_text: Vec<String> = args.iter().map(Value::to_string).collect();
    let command = format!("{}.{}({})", ep.class, ep.method, arg_text.join(", "));
    let target = if ep.is_static {
        format!("静态调用 · {} · 类加载失败时回退 Spring 容器 createBean", ep.class)
    } else {
        format!(
            "实例方法 · 依次尝试存活实例 → Spring Bean（{}）→ 容器 createBean（带依赖注入）→ 默认构造",
            ep.bean
        )
    };

    Ok(Built::Jvm {
        call: JvmCall {
            class_name: ep.class.clone(),
            bean_name: ep.bean.clone(),
            method: ep.method.clone(),
            is_static: ep.is_static,
            args,
            command,
            target,
        },
        consumed,
    })
}
