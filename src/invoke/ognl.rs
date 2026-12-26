//! OGNL 调用：把每个 JSON 参数转换成符合其声明 Java 类型的 OGNL 字面量，
//! 并在类上调用方法（静态方法）或通过 `vmtool` 的第一个实例调用（实例方法）；
//! 没有实例时使用 Spring 上下文回退。

use serde_json::{Map, Value};

use crate::analysis::spring::{Endpoint, Fields, base_type, is_builtin_type, lookup_pojo};

use super::{Built, Consumed, Fallback, OgnlCall, as_object, short};

// ── OGNL 字面量 ──────────────────────────────────────────────────────────

fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            // 单引号会提前结束 `--express '...'` 参数，
// 因此改用 OGNL/Java 的 Unicode 转义表示。
            '\'' => out.push_str("\\u0027"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `Base<A, B>` 的泛型实参。
fn generic_args(ty: &str) -> Vec<&str> {
    let Some(open) = ty.find('<') else { return Vec::new() };
    let Some(close) = ty.rfind('>') else { return Vec::new() };
    if close <= open {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut start = open + 1;
    for (i, c) in ty[open + 1..close].char_indices() {
        match c {
            '<' => depth += 1,
            '>' => depth -= 1,
            ',' if depth == 0 => {
                out.push(ty[start..open + 1 + i].trim());
                start = open + 1 + i + 1;
            }
            _ => {}
        }
    }
    let last = ty[start..close].trim();
    if !last.is_empty() {
        out.push(last);
    }
    out
}

fn generic_literal(v: &Value) -> Result<String, String> {
    match v {
        Value::Null => Ok("null".to_owned()),
        Value::Bool(b) => Ok(b.to_string()),
        Value::Number(n) => {
            let text = n.to_string();
            if text.contains('.') || text.contains('e') || text.contains('E') {
                Ok(text)
            } else {
                Ok(format!("{text}L"))
            }
        }
        Value::String(s) => Ok(quote(s)),
        Value::Array(items) => {
            let mut parts = Vec::new();
            for item in items {
                parts.push(generic_literal(item)?);
            }
            Ok(format!("{{{}}}", parts.join(", ")))
        }
        Value::Object(map) => {
            let mut parts = Vec::new();
            for (k, val) in map {
                parts.push(format!("{}: {}", quote(k), generic_literal(val)?));
            }
            Ok(format!("#{{{}}}", parts.join(", ")))
        }
    }
}

fn java_type_name(ty: &str) -> Option<String> {
    Some(match base_type(ty) {
        "String" | "java.lang.String" => "java.lang.String".to_owned(),
        "int" => "int".to_owned(),
        "long" => "long".to_owned(),
        "short" => "short".to_owned(),
        "byte" => "byte".to_owned(),
        "double" => "double".to_owned(),
        "float" => "float".to_owned(),
        "boolean" => "boolean".to_owned(),
        "Integer" | "java.lang.Integer" => "java.lang.Integer".to_owned(),
        "Long" | "java.lang.Long" => "java.lang.Long".to_owned(),
        "Short" | "java.lang.Short" => "java.lang.Short".to_owned(),
        "Byte" | "java.lang.Byte" => "java.lang.Byte".to_owned(),
        "Double" | "java.lang.Double" => "java.lang.Double".to_owned(),
        "Float" | "java.lang.Float" => "java.lang.Float".to_owned(),
        "Boolean" | "java.lang.Boolean" => "java.lang.Boolean".to_owned(),
        _ => return None,
    })
}

fn unsupported(name: &str, ty: &str) -> String {
    format!(
        "参数 {name} 的类型 {ty} 暂不支持 OGNL 直调（支持基本类型、String、List、Map、数组，以及工程里能找到源码的 POJO 类）。"
    )
}

/// 在目标 JVM 内通过应用类加载器由 Jackson 反序列化的工程 POJO（或 POJO 数组），
/// 因此嵌套对象、集合以及 Lombok/record 类型都能正常工作。`#poL` 是应用类加载器，
/// `#poM` 是 mapper 实例；`class_name` 可以是二进制类名或描述符，
/// 如 `[Lcom.demo.User;`。
fn pojo_literal(v: &Value, class_name: &str, loader: &str) -> String {
    format!(
        "(#poL = {loader}, #poM = @java.lang.Class@forName(\"{}\", true, #poL).newInstance(), #poM.registerModules(#poM.findModules(#poL)), #poM.readValue({}, @java.lang.Class@forName({}, true, #poL)))",
        crate::arthas::JACKSON_MAPPER,
        quote(&v.to_string()),
        quote(class_name)
    )
}

/// Web 容器 / 框架注入的类型（Spring MVC 参数）：
/// Arthas 无法在 JVM 内构造它们，因此消息中会明确说明。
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

fn element_literal(
    v: &Value,
    elem_ty: Option<&str>,
    param: &str,
    fields: &Fields,
    loader: &str,
) -> Result<String, String> {
    match elem_ty {
        Some(ty) if !ty.is_empty() && ty != "?" => ognl_literal(v, ty, param, fields, loader),
        _ => generic_literal(v),
    }
}

/// 把一个 JSON 值转换成声明 Java 类型的 OGNL 字面量。`loader` 是求值为
/// 应用类加载器的 OGNL 表达式，构造工程 POJO 时需要。
fn ognl_literal(v: &Value, ty: &str, param: &str, fields: &Fields, loader: &str) -> Result<String, String> {
    let ty = ty.trim();
    if v.is_null() {
        return Ok("null".to_owned());
    }
    // 先处理数组：`String[]`、`int[]` 或工程 POJO 数组。
    if let Some(elem) = ty.strip_suffix("[]") {
        let Some(items) = v.as_array() else {
            return Err(format!("参数 {param} 需要 JSON 数组（{ty}）"));
        };
        if let Some(java) = java_type_name(elem) {
            let mut parts = Vec::new();
            for item in items {
                let literal = if item.is_null() {
                    "null".to_owned()
                } else {
                    ognl_literal(item, elem, param, fields, loader)?
                };
                parts.push(literal);
            }
            return Ok(format!("new {java}[]{{{}}}", parts.join(", ")));
        }
        let elem_base = base_type(elem);
        if let Some(pojo) = lookup_pojo(fields, elem) {
            if pojo.enum_values.is_empty() && valid_class_name(&pojo.class) {
                return Ok(pojo_literal(v, &format!("[L{};", pojo.class), loader));
            }
        }
        if is_builtin_type(elem) || lookup_pojo(fields, elem).is_some() {
            let java = fields
                .get(elem_base)
                .filter(|p| valid_class_name(&p.class))
                .map(|p| p.class.clone())
                .unwrap_or_else(|| elem_base.to_owned());
            let mut parts = Vec::new();
            for item in items {
                let literal = if item.is_null() { "null".to_owned() } else { ognl_literal(item, elem, param, fields, loader)? };
                parts.push(literal);
            }
            return Ok(format!("new {java}[]{{{}}}", parts.join(", ")));
        }
        return Err(unsupported(param, ty));
    }
    let base = base_type(ty);
    match base {
        "Object" | "" => return generic_literal(v),
        "String" | "java.lang.String" | "CharSequence" => {
            return match v {
                Value::String(s) => Ok(quote(s)),
                other => Err(format!("参数 {param} 需要字符串，收到 {}", short(&other.to_string()))),
            };
        }
        "byte" | "Byte" | "short" | "Short" | "int" | "Integer" => {
            return match v.as_i64() {
                Some(n) => Ok(n.to_string()),
                None => Err(format!("参数 {param} 需要整数（{ty}）")),
            };
        }
        "long" | "Long" => {
            return match v.as_i64() {
                Some(n) => Ok(format!("{n}L")),
                None => Err(format!("参数 {param} 需要 64 位整数（{ty}）")),
            };
        }
        "double" | "Double" | "float" | "Float" => {
            return match v.as_f64() {
                Some(n) => {
                    let text = n.to_string();
                    Ok(if text.contains('.') || text.contains('e') || text.contains('E') { text } else { format!("{text}.0") })
                }
                None => Err(format!("参数 {param} 需要数字（{ty}）")),
            };
        }
        "boolean" | "Boolean" => {
            return match v.as_bool() {
                Some(b) => Ok(b.to_string()),
                None => Err(format!("参数 {param} 需要 true / false（{ty}）")),
            };
        }
        "char" | "Character" | "java.lang.Character" => {
            return match v {
                Value::String(s) if s.chars().count() == 1 => Ok(format!("{}.charAt(0)", quote(s))),
                Value::String(_) => Err(format!("参数 {param} 需要单个字符（{ty}）")),
                _ => Err(format!("参数 {param} 需要字符串形式的单个字符（{ty}）")),
            };
        }
        "List" | "ArrayList" | "LinkedList" | "Collection" | "Iterable" | "java.util.List"
        | "java.util.ArrayList" | "java.util.LinkedList" | "java.util.Collection" => {
            let Some(items) = v.as_array() else {
                return Err(format!("参数 {param} 需要 JSON 数组（{ty}）"));
            };
            let args = generic_args(ty);
            let elem = args.first().copied();
            let mut parts = Vec::new();
            for item in items {
                parts.push(element_literal(item, elem, param, fields, loader)?);
            }
            return Ok(format!("{{{}}}", parts.join(", ")));
        }
        "Set" | "HashSet" | "LinkedHashSet" | "TreeSet" | "java.util.Set" | "java.util.HashSet"
        | "java.util.LinkedHashSet" | "java.util.TreeSet" => {
            let Some(items) = v.as_array() else {
                return Err(format!("参数 {param} 需要 JSON 数组（{ty}）"));
            };
            let args = generic_args(ty);
            let elem = args.first().copied();
            let mut parts = Vec::new();
            for item in items {
                parts.push(element_literal(item, elem, param, fields, loader)?);
            }
            let set_type = if base.ends_with("TreeSet") {
                "java.util.TreeSet"
            } else if base.ends_with("HashSet") && !base.ends_with("LinkedHashSet") {
                "java.util.HashSet"
            } else {
                "java.util.LinkedHashSet"
            };
            if parts.is_empty() {
                return Ok(format!("new {set_type}()"));
            }
            return Ok(format!("new {set_type}(@java.util.Arrays@asList({}))", parts.join(", ")));
        }
        "Map" | "HashMap" | "LinkedHashMap" | "TreeMap" | "java.util.Map" | "java.util.HashMap"
        | "java.util.LinkedHashMap" | "java.util.TreeMap" => {
            let Some(map) = v.as_object() else {
                return Err(format!("参数 {param} 需要 JSON 对象（{ty}）"));
            };
            let args = generic_args(ty);
            let val_ty = args.get(1).copied();
            let mut parts = Vec::new();
            for (k, val) in map {
                parts.push(format!("{}: {}", quote(k), element_literal(val, val_ty, param, fields, loader)?));
            }
            return Ok(format!("#{{{}}}", parts.join(", ")));
        }
        "BigDecimal" | "java.math.BigDecimal" => {
            return match v {
                Value::Number(n) => Ok(format!("new java.math.BigDecimal(\"{}\")", n)),
                Value::String(s) if s.parse::<f64>().is_ok() => Ok(format!("new java.math.BigDecimal(\"{s}\")")),
                _ => Err(format!("参数 {param} 需要数字（{ty}）")),
            };
        }
        "BigInteger" | "java.math.BigInteger" => {
            return match v {
                Value::Number(n) if n.is_i64() || n.is_u64() => Ok(format!("new java.math.BigInteger(\"{n}\")")),
                Value::String(s) if s.trim().parse::<i128>().is_ok() => Ok(format!("new java.math.BigInteger(\"{}\")", s.trim())),
                _ => Err(format!("参数 {param} 需要整数（{ty}）")),
            };
        }
        "UUID" | "java.util.UUID" => {
            return match v {
                Value::String(s) => Ok(format!("@java.util.UUID@fromString({})", quote(s))),
                _ => Err(format!("参数 {param} 需要 UUID 字符串（{ty}）")),
            };
        }
        "LocalDate" | "java.time.LocalDate" | "LocalDateTime" | "java.time.LocalDateTime" | "LocalTime"
        | "java.time.LocalTime" | "Instant" | "java.time.Instant" | "Duration" | "java.time.Duration" => {
            let full = match base {
                "LocalDate" | "java.time.LocalDate" => "java.time.LocalDate",
                "LocalDateTime" | "java.time.LocalDateTime" => "java.time.LocalDateTime",
                "LocalTime" | "java.time.LocalTime" => "java.time.LocalTime",
                "Instant" | "java.time.Instant" => "java.time.Instant",
                _ => "java.time.Duration",
            };
            return match v {
                Value::String(s) => Ok(format!("@{full}@parse({})", quote(s))),
                Value::Number(n) if full == "java.time.Duration" => Ok(format!("@{full}@ofMillis({n}L)")),
                Value::Number(n) if full == "java.time.Instant" => Ok(format!("@{full}@ofEpochMilli({n}L)")),
                _ => Err(format!("参数 {param} 需要 ISO 字符串（{ty}），例如 \"2024-01-02\"")),
            };
        }
        "Date" | "java.util.Date" => {
            return match v {
                Value::Number(n) if n.is_i64() || n.is_u64() => Ok(format!("new java.util.Date({n}L)")),
                _ => Err(format!("参数 {param} 需要毫秒时间戳数字（{ty}）")),
            };
        }
        _ => {}
    }
    if let Some(pojo) = lookup_pojo(fields, ty) {
        if !pojo.enum_values.is_empty() && valid_class_name(&pojo.class) {
            // 通过应用类加载器解析：OGNL 自己的类加载器
// 看不到可执行 Spring Boot jar 中的类。
            let enum_class = format!("@java.lang.Class@forName(\"{}\", true, {loader})", pojo.class);
            return match v {
                Value::String(s) if pojo.enum_values.iter().any(|e| e == s) => {
                    Ok(format!("@java.lang.Enum@valueOf({enum_class}, {})", quote(s)))
                }
                Value::String(s) => Err(format!(
                    "参数 {param} 需要枚举 {} 的常量名，收到 \"{s}\"（可选：{}）",
                    ty,
                    pojo.enum_values.join(" / ")
                )),
                Value::Number(n) if n.is_u64() => {
                    let index = n.as_u64().unwrap_or(u64::MAX) as usize;
                    if index < pojo.enum_values.len() {
                        Ok(format!("{enum_class}.getEnumConstants()[{index}]"))
                    } else {
                        Err(format!("参数 {param} 的枚举序号 {index} 超出范围（{ty} 共 {} 个常量）", pojo.enum_values.len()))
                    }
                }
                _ => Err(format!(
                    "参数 {param} 需要枚举常量名（{ty}，可选：{}）",
                    pojo.enum_values.join(" / ")
                )),
            };
        }
        if valid_class_name(&pojo.class) {
            let Some(map) = v.as_object() else {
                return Err(format!("参数 {param} 需要 JSON 对象（{ty}）"));
            };
            return Ok(pojo_literal(&Value::Object(map.clone()), &pojo.class, loader));
        }
    }
    let mut message = if is_framework_type(base) {
        format!(
            "参数 {param}（{ty}）由 Web 容器/框架注入，无法通过 Arthas 在进程内构造：请在参数 JSON 中填 null 后再调用（方法若实际使用该参数会抛异常），或切换到「HTTP 调用」Tab 用 HTTP 请求调用。"
        )
    } else {
        unsupported(param, ty)
    };
    if !crate::analysis::spring::is_builtin_type(ty) && !is_framework_type(base) && !base.is_empty() {
        message.push_str(&format!("（工程里没有找到 {base}.java 源码，无法确定包名与字段）"));
    }
    Err(message)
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

/// 用 `params` 为 `ep` 构造参数列表。对象字面量通过 `loader` 解析类，
/// 因此每个求值上下文（静态 OGNL、vmtool 实例、Spring ApplicationContext）各调用一次。
fn build_args(ep: &Endpoint, obj: &Map<String, Value>, loader: &str) -> Result<(Vec<String>, Vec<Consumed>), String> {
    let mut args: Vec<String> = Vec::new();
    let mut consumed: Vec<Consumed> = Vec::new();
    let mut missing: Vec<String> = Vec::new();
    for p in &ep.params {
        match obj.get(&p.key) {
            Some(v) => {
                let literal = ognl_literal(v, &p.ty, &p.key, &ep.fields, loader).map_err(|err| {
                    if ep.is_http() {
                        // Controller 映射方法仍可通过 HTTP 调用：
// 提示用户切换到支持对象参数的 Tab。
                        format!("{err}\n这是 Spring 接口：请切换到顶部「HTTP 调用」Tab 用 HTTP 调用（参数 JSON 已按对象字段预填）。")
                    } else {
                        err
                    }
                })?;
                args.push(literal);
                consumed.push(Consumed { name: p.name.clone(), place: "arg", value: short(&v.to_string()) });
            }
            None => missing.push(p.key.clone()),
        }
    }
    if !missing.is_empty() {
        return Err(format!("缺少参数：{}", missing.join("、")));
    }
    Ok((args, consumed))
}

/// 用 `params` 为 `ep` 构造 OGNL 调用。
pub fn build_ognl(ep: &Endpoint, params: &Value) -> Result<Built, String> {
    if !valid_class_name(&ep.class) || !valid_method_name(&ep.method) {
        return Err(format!("类名或方法名不合法：{}#{}", ep.class, ep.method));
    }
    let obj = as_object(params)?;
    if ep.is_static {
        // 静态方法直接调用；OGNL 按需加载类。
// 当 OGNL 的类加载器看不到该类（可执行 Spring Boot jar）时，
// 回退为在类的已有实例上调用静态方法，再退到容器创建的实例。
        let loader = format!("@{}@class.getClassLoader()", ep.class);
        let (args, consumed) = build_args(ep, obj, &loader)?;
        let expression = format!("@{}@{}({})", ep.class, ep.method, args.join(", "));
        let command = format!("ognl '{}'", expression);
        let json_expression = json_wrap_call(&expression, &loader);
        let json_command = Some(format!("ognl '{}'", json_expression));
        let (holder_args, _) = build_args(ep, obj, "instances[0].getClass().getClassLoader()")?;
        let holder_call = format!("{}({})", ep.method, holder_args.join(", "));
        let (ctx_args, _) = build_args(ep, obj, "#c.getClassLoader()")?;
        let ctx_call = format!("{}({})", ep.method, ctx_args.join(", "));
        let fallbacks = static_fallbacks(ep, &holder_call, &ctx_call);
        return Ok(Built::Ognl {
            call: OgnlCall {
                command,
                expression,
                json_command,
                fallbacks,
                instances_probe: None,
            },
            consumed,
        });
    }
    // 实例方法：在类的第一个存活实例（通常是 Spring bean）上调用。
// 表达式只使用双引号字符串，以免破坏单引号包裹的 `--express` 参数。
    let (args, consumed) = build_args(ep, obj, "instances[0].getClass().getClassLoader()")?;
    let call = format!("{}({})", ep.method, args.join(", "));
    let expression = format!("instances[0].{call}");
    let command = format!(
        "vmtool --action getInstances --className {} --limit 1 --express '{}'",
        ep.class, expression
    );
    let loader = "instances[0].getClass().getClassLoader()";
    let json_command = Some(format!(
        "vmtool --action getInstances --className {} --limit 1 --express '{}'",
        ep.class,
        json_wrap_call(&expression, loader)
    ));
    // 回退在选中的 ApplicationContext 实例（`#c`）上求值，其类加载器从该实例获取；
// 纯 JVM 回退则使用线程上下文类加载器。
    let (fallback_args, _) = build_args(ep, obj, "#c.getClassLoader()")?;
    let fallback_call = format!("{}({})", ep.method, fallback_args.join(", "));
    let plain_loader = "@java.lang.Thread@currentThread().getContextClassLoader()";
    let (plain_args, _) = build_args(ep, obj, plain_loader)?;
    let plain_call = format!("{}({})", ep.method, plain_args.join(", "));
    let fallbacks = spring_fallbacks(ep, &fallback_call, &plain_call);
    let instances_probe = format!(
        "vmtool --action getInstances --className {} --limit 1",
        ep.class
    );
    Ok(Built::Ognl {
        call: OgnlCall {
            command,
            expression,
            json_command,
            fallbacks,
            instances_probe: Some(instances_probe),
        },
        consumed,
    })
}

/// 包装 `base`（OGNL 调用表达式），让非标量返回值在目标 JVM 内由 Jackson
/// 序列化为 JSON 字符串。标量（String / Character / null）原样返回，
/// 插件仍可格式化打印 JSON 字符串或按原样显示纯文本。`loader` 是求值为应用类加载器的
/// OGNL 表达式；Jackson 及其模块（如用于 `java.time` 的 jsr310）通过它查找，
/// 因为 OGNL 自己的类加载器看不到可执行 Spring Boot jar。
pub fn json_wrap_call(base: &str, loader: &str) -> String {
    format!(
        "(#l = {loader}, #r = {base}, (#r == null || #r instanceof java.lang.String || #r instanceof java.lang.Character) ? #r : (#m = @java.lang.Class@forName(\"{}\", true, #l).newInstance(), #m.registerModules(#m.findModules(#l)), #m.writeValueAsString(#r)))",
        crate::arthas::JACKSON_MAPPER
    )
}

/// 通过 Spring ApplicationContext 获取目标实例的命令（替代
/// `vmtool getInstances --className <class>`）：先按 bean 名称，再按类型
/// （通过上下文自己的类加载器加载类），最后——对于完全不是 Spring bean 的类——
/// 通过上下文的 `AutowireCapableBeanFactory.createBean` 新建实例。
/// 最后一个会在新构造的对象上调用方法（Spring 会注入依赖）。
fn spring_fallbacks(ep: &Endpoint, call: &str, plain_call: &str) -> Vec<Fallback> {
    let ctx = "org.springframework.context.ApplicationContext";
    // 可能同时存在多个 ApplicationContext（Spring Cloud bootstrap 上下文、
// 父 / 管理上下文）：选择真正包含该 bean 的上下文，而不是盲目取 `instances[0]`。
    let prefix = format!("vmtool --action getInstances --className {ctx} --limit 5 --express");
    // Jackson 通过应用上下文的类加载器加载；
// 让该表达式与 `#c` 无关（`#c` 稍后在各 base 内部绑定）。
    let json_loader = "(#wsl = instances.{? #this.getClass().getName().contains(\"Web\")}, (#wsl.size() > 0 ? #wsl[0] : instances[0]).getClassLoader())";
    let mut out = Vec::new();
    let mut push = |base: String, via: &'static str| {
        let command = format!("{prefix} '{base}'");
        let json_command = Some(format!("{prefix} '{}'", json_wrap_call(&base, json_loader)));
        out.push(Fallback { command, json_command, via });
    };
    if !ep.bean.is_empty() {
        // 1. 默认按 bean 名：选择任意 containsBean 为 true 的上下文。
        push(
            format!(
                "(#cs = instances.{{? #this.containsBean({})}}, #c = #cs[0], #c.getBean({}).{call})",
                quote(&ep.bean),
                quote(&ep.bean)
            ),
            "springBean",
        );
    }
    // 2. 按类型：只考虑认识该类型的上下文；
// 用该上下文自己的类加载器加载类（对可执行 Spring Boot jar 有效）。
    push(
        format!(
            "(#cs = instances.{{? #this.getBeanNamesForType(@java.lang.Class@forName({}, true, #this.getClassLoader())).length > 0}}, #c = #cs[0], #c.getBean(@java.lang.Class@forName({}, true, #c.getClassLoader())).{call})",
            quote(&ep.class),
            quote(&ep.class)
        ),
        "springBean",
    );
    // 3. 不是 Spring bean：让容器创建（并自动注入）实例。
// 只使用上下文实例上的方法，这样 OGNL 自己的类加载器无需看到任何 Spring 类字面量。
    push(
        format!(
            "(#ws = instances.{{? #this.getClass().getName().contains(\"Web\")}}, #c = (#ws.size() > 0 ? #ws[0] : instances[0]), #c.getAutowireCapableBeanFactory().createBean(@java.lang.Class@forName({}, true, #c.getClassLoader())).{call})",
            quote(&ep.class)
        ),
        "newInstance",
    );
    // 4. 完全没有 Spring 的纯 JVM：通过 OGNL 使用线程上下文类加载器实例化
// （能访问应用类）。
    let plain_loader = "@java.lang.Thread@currentThread().getContextClassLoader()";
    let plain = format!(
        "@java.lang.Class@forName({}, true, {plain_loader}).newInstance().{plain_call}",
        quote(&ep.class)
    );
    out.push(Fallback {
        command: format!("ognl '{}'", plain),
        json_command: Some(format!("ognl '{}'", json_wrap_call(&plain, plain_loader))),
        via: "newInstance",
    });
    out
}

/// OGNL 自己的类加载器看不到类时的静态方法回退（可执行 Spring Boot jar）：
/// 先在类的已有实例上调用静态方法（vmtool 通过 JVM instrumentation 找到实例），
/// 再在 Spring 容器创建的实例上调用。Java 允许通过声明类的任意实例调用静态方法。
fn static_fallbacks(ep: &Endpoint, holder_call: &str, ctx_call: &str) -> Vec<Fallback> {
    let mut out = Vec::new();
    let holder_prefix = format!(
        "vmtool --action getInstances --className {} --limit 1 --express",
        ep.class
    );
    let holder_base = format!("instances[0].{holder_call}");
    let holder_json_loader = "instances[0].getClass().getClassLoader()";
    out.push(Fallback {
        command: format!("{holder_prefix} '{holder_base}'"),
        json_command: Some(format!("{holder_prefix} '{}'", json_wrap_call(&holder_base, holder_json_loader))),
        via: "springBean",
    });
    let ctx = "org.springframework.context.ApplicationContext";
    let ctx_prefix = format!("vmtool --action getInstances --className {ctx} --limit 5 --express");
    let json_loader = "(#wsl = instances.{? #this.getClass().getName().contains(\"Web\")}, (#wsl.size() > 0 ? #wsl[0] : instances[0]).getClassLoader())";
    let ctx_base = format!(
        "(#ws = instances.{{? #this.getClass().getName().contains(\"Web\")}}, #c = (#ws.size() > 0 ? #ws[0] : instances[0]), #c.getAutowireCapableBeanFactory().createBean(@java.lang.Class@forName({}, true, #c.getClassLoader())).{ctx_call})",
        quote(&ep.class)
    );
    out.push(Fallback {
        command: format!("{ctx_prefix} '{ctx_base}'"),
        json_command: Some(format!("{ctx_prefix} '{}'", json_wrap_call(&ctx_base, json_loader))),
        via: "newInstance",
    });
    out
}
