//! HTTP 调用：填充路径模板，取出请求头和查询参数，
//! 并把剩余字段作为查询串或 JSON 请求体发送。

use serde_json::{Map, Value};

use crate::analysis::spring::{Endpoint, Place};

use super::{Built, Consumed, HttpCall, as_object, short};

/// RFC 3986 百分号编码：除未保留字符外全部编码。
pub fn share_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// JSON 标量转文本：字符串原样，数字和布尔值用 JSON 表示。
fn scalar_text(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

/// 查询参数或请求头的值：标量转文本，集合转紧凑 JSON。
fn param_text(v: &Value) -> Option<String> {
    match v {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        other => Some(other.to_string()),
    }
}

/// RFC 7230 请求头名称：非空且全部是 token 字符。
fn valid_header_name(name: &str) -> bool {
    !name.is_empty()
        && name.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b'!' | b'#' | b'$' | b'%' | b'&' | b'\'' | b'*' | b'+' | b'-' | b'.' | b'^' | b'_' | b'`' | b'|' | b'~'
                )
        })
}

fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn curl_of(call: &HttpCall) -> String {
    let mut out = format!("curl -X {} {}", call.verb, shell_quote(&call.url));
    for (k, v) in &call.headers {
        out.push_str(&format!(" -H {}", shell_quote(&format!("{k}: {v}"))));
    }
    if let Some(body) = &call.body {
        out.push_str(&format!(" --data-raw {}", shell_quote(body)));
    }
    out
}

fn join_url(port: u16, context_path: &str, path: &str, query: &str) -> String {
    let ctx = context_path.trim().trim_matches('/');
    let path = if path.starts_with('/') { path.to_owned() } else { format!("/{path}") };
    let prefix = if ctx.is_empty() { String::new() } else { format!("/{ctx}") };
    let mut url = format!("http://127.0.0.1:{port}{prefix}{path}");
    if !query.is_empty() {
        url.push('?');
        url.push_str(query);
    }
    url
}

/// 用 `params` 为 `ep` 构造 HTTP 调用。
pub fn build_http(
    ep: &Endpoint,
    verb: &str,
    path: &str,
    params: &Value,
    port: u16,
    context_path: &str,
    extra_headers: &[(String, String)],
) -> Result<Built, String> {
    let obj = as_object(params)?;
    let mut consumed: Vec<Consumed> = Vec::new();
    let mut used: Vec<String> = Vec::new();

    // 1. 路径变量：模板中的每个 `{name}` 从 JSON 中取出并消费。
    let mut resolved = String::new();
    let mut missing_path: Vec<String> = Vec::new();
    let mut rest = path;
    loop {
        let Some(open) = rest.find('{') else {
            resolved.push_str(rest);
            break;
        };
        resolved.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else {
            resolved.push('{');
            resolved.push_str(after);
            break;
        };
        let inner = &after[..close];
        let name = inner.split(':').next().unwrap_or("").trim().to_owned();
        match obj.get(&name) {
            Some(v) => {
                let Some(text) = scalar_text(v) else {
                    return Err(format!("路径变量 {name} 必须是字符串、数字或布尔值，不能是数组、对象或 null"));
                };
                resolved.push_str(&share_encode(&text));
                if !used.contains(&name) {
                    consumed.push(Consumed { name: name.clone(), place: "path", value: short(&text) });
                    used.push(name);
                }
            }
            None => {
                if !missing_path.contains(&name) {
                    missing_path.push(name.clone());
                }
                // 出错时保留占位符可见，具体拒绝在下面完成。
                resolved.push('{');
                resolved.push_str(inner);
                resolved.push('}');
            }
        }
        rest = &after[close + 1..];
    }
    if !missing_path.is_empty() {
        return Err(format!("缺少路径变量：{}（在 JSON 里补上这些字段）", missing_path.join("、")));
    }

    // 2. 方法上声明的请求头参数。
    let mut headers: Vec<(String, String)> = Vec::new();
    let mut missing: Vec<String> = Vec::new();
    for p in ep.params.iter().filter(|p| p.place == Place::Header) {
        if used.contains(&p.key) {
            continue;
        }
        match obj.get(&p.key) {
            Some(v) => {
                let Some(text) = param_text(v) else { continue };
                headers.push((p.key.clone(), text.clone()));
                consumed.push(Consumed { name: p.key.clone(), place: "header", value: short(&text) });
                used.push(p.key.clone());
            }
            None if p.required => missing.push(p.key.clone()),
            None => {}
        }
    }

    // 3. 必填的查询参数必须提供。
    for p in ep.params.iter().filter(|p| p.place == Place::Query) {
        if p.required && !used.contains(&p.key) && !obj.contains_key(&p.key) {
            missing.push(p.key.clone());
        }
    }
    if !missing.is_empty() {
        return Err(format!("缺少必填参数：{}", missing.join("、")));
    }

    // 4. 剩余未消费的字段，保持用户书写的顺序。
    let mut extra: Vec<(&String, &Value)> = Vec::new();
    for (k, v) in obj {
        if !used.contains(k) {
            extra.push((k, v));
        }
    }

    let mut notes: Vec<String> = Vec::new();
    let body: Option<String>;
    let mut query_parts: Vec<String> = Vec::new();
    if ep.has_body {
        let mut body_map = Map::new();
        let mut fields = 0usize;
        for (k, v) in &extra {
            body_map.insert((*k).clone(), (*v).clone());
            if !v.is_null() {
                consumed.push(Consumed { name: (*k).clone(), place: "body", value: short(&v.to_string()) });
                fields += 1;
            }
        }
        let value = Value::Object(body_map);
        body = Some(value.to_string());
        if fields > 0 {
            notes.push(format!("路径/查询之外的 {fields} 个字段作为 JSON 请求体"));
        }
    } else {
        for (k, v) in &extra {
            let Some(text) = param_text(v) else { continue };
            query_parts.push(format!("{}={}", share_encode(k), share_encode(&text)));
            consumed.push(Consumed { name: (*k).clone(), place: "query", value: short(&text) });
        }
        body = None;
    }

    let query = query_parts.join("&");
    let url = join_url(port, context_path, &resolved, &query);
    if body.is_some() {
        headers.push(("Content-Type".to_owned(), "application/json".to_owned()));
    }

    // 5. 用户手动填写的自定义请求头：空名称的行忽略，同名（忽略大小写）覆盖已声明的请求头或自动 Content-Type。
    let mut applied = 0usize;
    for (raw_name, value) in extra_headers {
        let name = raw_name.trim();
        if name.is_empty() {
            continue;
        }
        if !valid_header_name(name) {
            return Err(format!(
                "自定义请求头名称不合法：{raw_name}（只能包含字母、数字和 - _ . 等 ASCII 符号，不能有空格、冒号或换行）"
            ));
        }
        if value.contains(['\r', '\n', '\0']) {
            return Err(format!("自定义请求头 {name} 的值不能包含换行符或空字符"));
        }
        match headers.iter_mut().find(|(k, _)| k.eq_ignore_ascii_case(name)) {
            Some((_, existing)) => *existing = value.clone(),
            None => headers.push((name.to_owned(), value.clone())),
        }
        applied += 1;
    }
    if applied > 0 {
        notes.push(format!("附加了 {applied} 个自定义请求头（同名覆盖）"));
    }

    let call = HttpCall { verb: verb.to_ascii_uppercase(), url, headers, body };
    let curl = curl_of(&call);
    Ok(Built::Http { call, curl, consumed, notes })
}
