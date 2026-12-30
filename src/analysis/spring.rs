//! 从解析后的 Java 文件生成面板提供的方法列表。
//!
//! 带 Spring 映射的方法成为 HTTP 端点：动词、路径（类前缀 + 方法路径），每个参数
//! 归类为路径变量、查询参数、请求头、请求体或普通参数。其他所有 public 方法成为
//! 进程内直调。每个方法还会生成 JSON 参数模板，让编辑器从合法的内容开始。

use std::collections::HashMap;

use serde_json::{Map, Value, json};

use super::java::{Ann, JavaFile, Method, Param};

/// 方法参数引用的工程 POJO：实例字段及枚举常量（用于预填和解释参数模板；
/// 实际类型由 Agent 在 JVM 内按反射参数类型解析，无需在插件侧传类名）。
#[derive(Clone, Debug, Default)]
pub struct PojoInfo {
    pub fields: Vec<(String, String)>,
    /// 类型为枚举时的常量（`Status.ACTIVE` → `"ACTIVE"`）。
    pub enum_values: Vec<String>,
}

/// 方法参数引用的工程 POJO 类型，按简单类型名索引：`User` →
/// `PojoInfo { fields: [...], enum_values: [] }`（参数类型由 Agent 在 JVM 内按反射解析）。
pub type Fields = HashMap<String, PojoInfo>;

/// 参数模板中展开工程 POJO 的最大嵌套深度。
const MAX_FIELDS_DEPTH: u8 = 3;

/// 参数值在 JSON 参数对象中的来源位置。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    Path,
    Query,
    Body,
    Header,
    /// 未加注解的参数：对进程内直调按位置传参，对 HTTP 是查询字段。
    Arg,
}

impl Place {
    pub fn as_str(&self) -> &'static str {
        match self {
            Place::Path => "path",
            Place::Query => "query",
            Place::Body => "body",
            Place::Header => "header",
            Place::Arg => "arg",
        }
    }
}

#[derive(Clone, Debug)]
pub struct ParamInfo {
    /// 在 Java 声明中的名称。
    pub name: String,
    pub ty: String,
    /// 在 JSON 参数对象中的名称（有注解值用注解值，否则用原名称）。
    pub key: String,
    pub place: Place,
    pub required: bool,
    pub default: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Spring 端点：对已绑定的应用通过 HTTP 调用。
    Http { verb: String, paths: Vec<String> },
    /// 在 JVM 内通过内置 Agent 进程内直调。
    Jvm,
}

#[derive(Clone, Debug)]
pub struct Endpoint {
    /// 方法在 [`JavaFile::methods`] 中的下标，也就是页面回传的 id。
    pub id: usize,
    pub line: usize,
    pub end_line: usize,
    pub class: String,
    /// 默认的 Spring bean 名称（存活实例找不到时，
/// 用于通过 ApplicationContext 定位实例）。
    pub bean: String,
    pub method: String,
    pub is_static: bool,
    pub signature: String,
    pub mode: Mode,
    pub params: Vec<ParamInfo>,
    pub label: String,
    /// 端点主模式（映射方法为 HTTP，其余为进程内直调）的参数模板。
    pub template: String,
    /// 进程内直调的按位置参数模板；任意 public 方法，
/// 无论是否映射，都可以通过进程内直调调用。
    pub jvm_template: String,
    /// 是否存在带 `@RequestBody` 注解的参数。
    pub has_body: bool,
    /// 此文件已知的工程 POJO 类型，用于为进程内直调参数预填对象字段
/// （按类名反序列化）。
    pub fields: Fields,
}

impl Endpoint {
    pub fn is_http(&self) -> bool {
        matches!(self.mode, Mode::Http { .. })
    }

    pub fn to_json(&self) -> Value {
        let params: Vec<Value> = self
            .params
            .iter()
            .map(|p| {
                json!({
                    "name": p.name,
                    "key": p.key,
                    "ty": p.ty,
                    "place": p.place.as_str(),
                    "required": p.required,
                    "default": p.default,
                })
            })
            .collect();
        let mut out = json!({
            "id": self.id,
            "line": self.line,
            "label": self.label,
            "signature": self.signature,
            "static": self.is_static,
            "params": params,
            "template": self.template,
            "jvmTemplate": self.jvm_template,
        });
        match &self.mode {
            Mode::Http { verb, paths } => {
                out["mode"] = json!("http");
                out["verb"] = json!(verb);
                out["paths"] = json!(paths);
                out["path"] = json!(paths.first().cloned().unwrap_or_default());
            }
            Mode::Jvm => {
                out["mode"] = json!("jvm");
            }
        }
        out
    }
}

/// 按书写名称在 `fields` 中查找工程类型：`User`、
/// `com.demo.User`、`List<User>` 的元素 `User`——都以简单名索引。
pub fn lookup_pojo<'a>(fields: &'a Fields, ty: &str) -> Option<&'a PojoInfo> {
    let base = base_type(ty);
    fields.get(base).or_else(|| fields.get(base.rsplit('.').next().unwrap_or(base)))
}

/// 去掉泛型后的基础类型：`List<String>` → `List`，`int[]` → `int[]`。
pub fn base_type(ty: &str) -> &str {
    let ty = ty.trim();
    ty.split('<').next().unwrap_or(ty).trim()
}

/// `ty` 是否为整数基本类型或其包装类型。
pub fn is_integral(ty: &str) -> bool {
    matches!(
        base_type(ty),
        "byte" | "Byte" | "short" | "Short" | "int" | "Integer" | "long" | "Long"
    )
}

pub fn is_floating(ty: &str) -> bool {
    matches!(base_type(ty), "float" | "Float" | "double" | "Double")
}

pub fn is_boolean(ty: &str) -> bool {
    matches!(base_type(ty), "boolean" | "Boolean")
}

/// 参数模板预填自己处理的类型：标量、字符串、集合、Map 和数组。
/// 其他类型可能是工程 POJO，其字段可以展开进模板。
pub fn is_builtin_type(ty: &str) -> bool {
    let ty = ty.trim();
    if ty.ends_with("[]") {
        return true;
    }
    matches!(
        base_type(ty),
        "byte" | "Byte" | "short" | "Short" | "int" | "Integer" | "long" | "Long"
            | "float" | "Float" | "double" | "Double" | "boolean" | "Boolean"
            | "String" | "java.lang.String" | "CharSequence" | "char" | "Character"
            | "BigDecimal" | "java.math.BigDecimal" | "BigInteger" | "java.math.BigInteger"
            | "List" | "ArrayList" | "LinkedList" | "Collection" | "Iterable" | "Set" | "HashSet"
            | "LinkedHashSet" | "TreeSet" | "java.util.List" | "java.util.ArrayList"
            | "java.util.LinkedList" | "java.util.Collection" | "java.util.Set" | "java.util.HashSet"
            | "java.util.LinkedHashSet" | "java.util.TreeSet"
            | "Map" | "HashMap" | "LinkedHashMap" | "TreeMap" | "JSONObject" | "java.util.Map"
            | "java.util.HashMap" | "java.util.LinkedHashMap" | "java.util.TreeMap"
            | "java.lang.Character"
            | "UUID" | "java.util.UUID" | "Date" | "java.util.Date"
            | "LocalDate" | "java.time.LocalDate" | "LocalDateTime" | "java.time.LocalDateTime"
            | "LocalTime" | "java.time.LocalTime" | "Instant" | "java.time.Instant"
            | "Duration" | "java.time.Duration"
            | "Object" | ""
    )
}

/// 根据 `fields` 为工程类型 `ty` 生成示例 JSON 对象；类型未知
/// 或嵌套过深时返回 `None`。
fn sample_pojo(ty: &str, fields: &Fields, depth: u8) -> Option<Value> {
    if is_builtin_type(ty) {
        return None;
    }
    let info = lookup_pojo(fields, ty)?;
    if let Some(first) = info.enum_values.first() {
        return Some(json!(first));
    }
    if depth == 0 || info.fields.is_empty() {
        return None;
    }
    let mut map = Map::new();
    for (name, fty) in &info.fields {
        // 标量 / 集合取零值示例；嵌套的工程 POJO 或枚举展开为对应类型的值；
// 其他保持 null，让直调传 null，而不是因虚构对象报错。
        let value = if is_builtin_type(fty) {
            sample_zero(fty)
        } else {
            sample_pojo(fty, fields, depth - 1).unwrap_or(Value::Null)
        };
        map.insert(name.clone(), value);
    }
    Some(Value::Object(map))
}

/// 类型的 JSON 零值，用于预填参数模板。
pub fn sample_zero(ty: &str) -> Value {
    let ty = ty.trim();
    if ty.ends_with("[]") {
        return json!([]);
    }
    match base_type(ty) {
        "byte" | "Byte" | "short" | "Short" | "int" | "Integer" | "long" | "Long" | "float" | "Float"
        | "double" | "Double" | "BigDecimal" | "BigInteger" => json!(0),
        "boolean" | "Boolean" => json!(false),
        "String" | "CharSequence" | "char" | "Character" => json!(""),
        "List" | "ArrayList" | "LinkedList" | "Collection" | "Iterable" | "Set" | "HashSet" | "LinkedHashSet"
        | "TreeSet" | "java.util.List" | "java.util.ArrayList" | "java.util.LinkedList" | "java.util.Collection"
        | "java.util.Set" | "java.util.HashSet" | "java.util.LinkedHashSet" | "java.util.TreeSet" => json!([]),
        "Map" | "HashMap" | "LinkedHashMap" | "TreeMap" | "JSONObject" | "java.util.Map" | "java.util.HashMap"
        | "java.util.LinkedHashMap" | "java.util.TreeMap" => json!({}),
        "Object" => Value::Null,
        // 未知类型（Servlet / 框架注入参数、工程中无源码的类）：null 可以干净地传给 Agent；
// 对象 `{}` 则无法构造字面量。
        _ => Value::Null,
    }
}

/// 按参数类型转换默认值得到的 JSON 值。
fn coerce_default(default: &str, ty: &str) -> Value {
    if is_boolean(ty) {
        if default.eq_ignore_ascii_case("true") {
            return json!(true);
        }
        if default.eq_ignore_ascii_case("false") {
            return json!(false);
        }
    }
    if is_integral(ty) {
        if let Ok(n) = default.parse::<i64>() {
            return json!(n);
        }
    }
    if is_floating(ty) {
        if let Ok(n) = default.parse::<f64>() {
            return json!(n);
        }
    }
    json!(default)
}

/// 路径变量示例值：数字类型用 1，字符串用 "1"，
/// 除非占位符的正则明显需要字母。
fn path_sample(ty: &str, pattern: Option<&str>) -> Value {
    if is_integral(ty) {
        return json!(1);
    }
    if is_floating(ty) {
        return json!(1.0);
    }
    if is_boolean(ty) {
        return json!(true);
    }
    if let Some(pattern) = pattern {
        let letters = pattern.contains("a-z") || pattern.contains("A-Z");
        let digits = pattern.contains("0-9");
        if letters && !digits {
            return json!("abc");
        }
    }
    json!("1")
}

/// `/api` + `/users/{id}` → `/api/users/{id}`；空部分会合并掉。
pub fn join_path(prefix: &str, path: &str) -> String {
    let a = prefix.trim().trim_matches('/');
    let b = path.trim().trim_matches('/');
    match (a.is_empty(), b.is_empty()) {
        (true, true) => "/".to_owned(),
        (true, false) => format!("/{b}"),
        (false, true) => format!("/{a}"),
        (false, false) => format!("/{a}/{b}"),
    }
}

/// 路径模板中的占位符名称：`/u/{id}/r/{rid:[0-9]+}` → `id`、`rid`。
pub fn path_variables(path: &str) -> Vec<(String, Option<String>)> {
    let mut out = Vec::new();
    let mut rest = path;
    while let Some(open) = rest.find('{') {
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else { break };
        let inner = &after[..close];
        let (name, pattern) = match inner.split_once(':') {
            Some((n, p)) => (n.trim(), Some(p.trim().to_owned())),
            None => (inner.trim(), None),
        };
        if !name.is_empty() {
            out.push((name.to_owned(), pattern));
        }
        rest = &after[close + 1..];
    }
    out
}

fn uncapitalize(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) => c.to_lowercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

const STEREOTYPES: [&str; 6] = [
    "Component",
    "Service",
    "Controller",
    "Repository",
    "RestController",
    "Configuration",
];

fn bean_name(class_annotations: &[Ann], class_name: &str) -> String {
    for ann in class_annotations {
        if STEREOTYPES.contains(&ann.name.as_str()) {
            if let Some(name) = ann.string(&["value"]).filter(|s| !s.is_empty()) {
                return name;
            }
            return uncapitalize(class_name);
        }
    }
    uncapitalize(class_name)
}

/// 类级 `@RequestMapping` 前缀，或一个空前缀。
fn class_prefixes(file: &JavaFile) -> Vec<String> {
    let mut out = Vec::new();
    for ann in &file.class_annotations {
        if ann.name == "RequestMapping" {
            out.extend(ann.strings(&["value", "path"]));
        }
    }
    if out.is_empty() {
        out.push(String::new());
    }
    out
}

/// 方法为 Spring 映射时的动词与方法级路径。
fn mapping_of(method: &Method) -> Option<(String, Vec<String>)> {
    let ann = method.annotations.iter().find(|a| {
        matches!(
            a.name.as_str(),
            "GetMapping" | "PostMapping" | "PutMapping" | "DeleteMapping" | "PatchMapping" | "RequestMapping"
        )
    })?;
    let verb = match ann.name.as_str() {
        "GetMapping" => "GET".to_owned(),
        "PostMapping" => "POST".to_owned(),
        "PutMapping" => "PUT".to_owned(),
        "DeleteMapping" => "DELETE".to_owned(),
        "PatchMapping" => "PATCH".to_owned(),
        _ => match ann.enums("method").first() {
            Some(v) => v.to_ascii_uppercase(),
            None => {
                // 没有 `method =`：匹配所有动词。有请求体参数则按 POST，否则按 GET——
// 开发者最常用的两种情况。
                if method.params.iter().any(|p| p.annotations.iter().any(|a| a.name == "RequestBody")) {
                    "POST".to_owned()
                } else {
                    "GET".to_owned()
                }
            }
        },
    };
    let mut paths = ann.strings(&["value", "path"]);
    if paths.is_empty() {
        paths.push(String::new());
    }
    Some((verb, paths))
}

fn param_info(p: &Param) -> ParamInfo {
    for ann in &p.annotations {
        match ann.name.as_str() {
            "PathVariable" => {
                let key = ann.string(&["name", "value"]).filter(|s| !s.is_empty()).unwrap_or_else(|| p.name.clone());
                return ParamInfo {
                    name: p.name.clone(),
                    ty: p.ty.clone(),
                    key,
                    place: Place::Path,
                    required: true,
                    default: None,
                };
            }
            "RequestParam" => {
                let key = ann.string(&["name", "value"]).filter(|s| !s.is_empty()).unwrap_or_else(|| p.name.clone());
                let default = ann.string(&["defaultValue"]);
                let required = ann.boolean("required").unwrap_or(true) && default.is_none();
                return ParamInfo {
                    name: p.name.clone(),
                    ty: p.ty.clone(),
                    key,
                    place: Place::Query,
                    required,
                    default,
                };
            }
            "RequestBody" => {
                return ParamInfo {
                    name: p.name.clone(),
                    ty: p.ty.clone(),
                    key: p.name.clone(),
                    place: Place::Body,
                    required: ann.boolean("required").unwrap_or(true),
                    default: None,
                };
            }
            "RequestHeader" => {
                let key = ann.string(&["name", "value"]).filter(|s| !s.is_empty()).unwrap_or_else(|| p.name.clone());
                let default = ann.string(&["defaultValue"]);
                let required = ann.boolean("required").unwrap_or(true) && default.is_none();
                return ParamInfo {
                    name: p.name.clone(),
                    ty: p.ty.clone(),
                    key,
                    place: Place::Header,
                    required,
                    default,
                };
            }
            _ => {}
        }
    }
    ParamInfo {
        name: p.name.clone(),
        ty: p.ty.clone(),
        key: p.name.clone(),
        place: Place::Arg,
        required: false,
        default: None,
    }
}

fn signature(class: &str, method: &Method) -> String {
    let params: Vec<String> = method.params.iter().map(|p| format!("{} {}", p.ty, p.name)).collect();
    format!("{class}#{}({})", method.name, params.join(", "))
}

fn template_json(endpoint_params: &[ParamInfo], http: bool, paths: &[String], fields: &Fields) -> String {
    let primary = paths.first().map(String::as_str).unwrap_or("/");
    let vars = path_variables(primary);
    let mut map = Map::new();
    for p in endpoint_params {
        match p.place {
            Place::Path => {
                let pattern = vars.iter().find(|(n, _)| *n == p.key).and_then(|(_, pat)| pat.as_deref());
                map.insert(p.key.clone(), path_sample(&p.ty, pattern));
            }
            Place::Query | Place::Header => {
                let value = match &p.default {
                    Some(d) => coerce_default(d, &p.ty),
                    None => sample_zero(&p.ty),
                };
                map.insert(p.key.clone(), value);
            }
            Place::Body => {
                if !http {
                    // 进程内直调按声明参数名逐参传值（与 HTTP 的“请求体即顶层对象”不同），
                    // @RequestBody 参数同样以参数名为键，值是该对象的字段模板。
                    let value = sample_pojo(&p.ty, fields, MAX_FIELDS_DEPTH).unwrap_or_else(|| sample_zero(&p.ty));
                    map.insert(p.key.clone(), value);
                } else if let Some(Value::Object(obj)) = sample_pojo(&p.ty, fields, MAX_FIELDS_DEPTH) {
                    // HTTP 请求体就是对象本身，因此工程 POJO 的字段直接放在模板顶层。
                    for (k, v) in obj {
                        if !map.contains_key(&k) {
                            map.insert(k, v);
                        }
                    }
                }
            }
            Place::Arg => {
                if !http {
                    // 对进程内直调来说每个参数都按位置传递且必须提供，键为声明的名称；
// 工程 POJO 展开为字段组成的对象。
                    let value = sample_pojo(&p.ty, fields, MAX_FIELDS_DEPTH).unwrap_or_else(|| sample_zero(&p.ty));
                    map.insert(p.key.clone(), value);
                } else if let Some(Value::Object(obj)) = sample_pojo(&p.ty, fields, MAX_FIELDS_DEPTH) {
                    // Spring 会把未加注解的 POJO 参数（例如 `saveUser(User u)`）从同名查询 / 表单字段绑定，
// 所以这些字段放在顶层。
                    for (k, v) in obj {
                        if !map.contains_key(&k) {
                            map.insert(k, v);
                        }
                    }
                }
                // 其他未加注解的 HTTP 参数直接从用户输入的查询字段绑定，
// 放占位模板只会造成干扰。
            }
        }
    }
    let value = Value::Object(map);
    serde_json::to_string_pretty(&value).unwrap_or_else(|_| "{}".to_owned())
}

/// 按源码顺序返回 `file` 的所有可调用方法。
pub fn endpoints(file: &JavaFile) -> Vec<Endpoint> {
    endpoints_with(file, &Fields::new())
}

/// 按源码顺序返回 `file` 的所有可调用方法，并用工程 POJO 字段
/// 预填参数模板中的对象参数。
pub fn endpoints_with(file: &JavaFile, fields: &Fields) -> Vec<Endpoint> {
    let class = file.class();
    let bean = bean_name(&file.class_annotations, &file.class_name);
    let prefixes = class_prefixes(file);
    let mut out = Vec::new();
    for (id, method) in file.methods.iter().enumerate() {
        if method.name == "main" {
            continue;
        }
        let mapping = mapping_of(method);
        // 接口方法隐式为 public（Spring service / MyBatis mapper / Feign 客户端常省略关键字）；
// 只有 private 方法被跳过。
        let visible = method.is_public()
            || (file.is_interface() && !method.modifiers.iter().any(|m| m == "private"));
        if mapping.is_none() && !visible {
            continue;
        }
        let params: Vec<ParamInfo> = method.params.iter().map(param_info).collect();
        let has_body = params.iter().any(|p| p.place == Place::Body);
        let jvm_template = template_json(&params, false, &[], fields);
        let (mode, label, template) = match mapping {
            Some((verb, paths)) => {
                let mut full = Vec::new();
                for prefix in &prefixes {
                    for path in &paths {
                        let joined = join_path(prefix, path);
                        if !full.contains(&joined) {
                            full.push(joined);
                        }
                    }
                }
                let label = format!("{verb} {}", full.first().map(String::as_str).unwrap_or("/"));
                let template = template_json(&params, true, &full, fields);
                (Mode::Http { verb, paths: full }, label, template)
            }
            None => {
                let signature_params: Vec<&str> = method.params.iter().map(|p| p.ty.as_str()).collect();
                let label = format!("{bean}.{}({})", method.name, signature_params.join(", "));
                (Mode::Jvm, label, jvm_template.clone())
            }
        };
        out.push(Endpoint {
            id,
            line: method.line,
            end_line: method.end_line,
            class: class.clone(),
            bean: bean.clone(),
            method: method.name.clone(),
            is_static: method.is_static(),
            signature: signature(&class, method),
            mode,
            params,
            label,
            template,
            jvm_template,
            has_body,
            fields: fields.clone(),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::java;

    const CONTROLLER: &str = r#"package com.demo.web;

@RestController
@RequestMapping("/api")
public class OrderController {
    @GetMapping("/users/{userId}/roles/{roleId}")
    public String getLogin(@PathVariable("userId") String userId, @PathVariable("roleId") String roleId) {
        return null;
    }

    @RequestMapping(value = "/hello", method = RequestMethod.GET)
    public String hello(@RequestParam(name = "name", defaultValue = "unknown user") String name) {
        return null;
    }

    @RequestMapping("/javabeat/{regexp1:[a-z-]+}")
    public String regexp(@PathVariable("regexp1") String regexp1) {
        return null;
    }

    @RequestMapping(value = "/user", method = RequestMethod.POST)
    public String create(@RequestBody String body, @RequestHeader("X-Trace") String trace, @RequestParam(value = "dry", required = false) Boolean dry) {
        return null;
    }

    @RequestMapping("/save_user")
    public String saveUser(User u) {
        return null;
    }

    @RequestMapping("/noargs")
    public String noArgs() {
        return null;
    }

    public static String staticHelper(String a, int b) {
        return a + b;
    }

    public String instanceHelper(List<String> tags, Map<String, Integer> counts) {
        return null;
    }

    private void hidden() {
    }

    public static void main(String[] args) {
    }
}
"#;

    fn sample_endpoints() -> Vec<Endpoint> {
        endpoints_of(CONTROLLER)
    }

    fn endpoints_of(src: &str) -> Vec<Endpoint> {
        let file = java::parse(src).expect("parsed");
        endpoints(&file)
    }

    fn label(ep: &Endpoint) -> &str {
        &ep.label
    }

    #[test]
    fn mapped_methods_become_http_endpoints_with_joined_paths() {
        let eps = sample_endpoints();
        assert_eq!(label(&eps[0]), "GET /api/users/{userId}/roles/{roleId}");
        assert!(eps[0].is_http());
        let Mode::Http { verb, paths } = &eps[0].mode else { panic!("http") };
        assert_eq!(verb, "GET");
        assert_eq!(paths, &vec!["/api/users/{userId}/roles/{roleId}".to_owned()]);
        assert_eq!(eps[0].params[0].place, Place::Path);
        assert_eq!(eps[0].params[0].key, "userId");
        assert_eq!(eps[0].params[1].key, "roleId");
        assert_eq!(eps[0].bean, "orderController");
        // 映射方法也附带进程内直调模板，以便通过内置 Agent 调用。
        assert_eq!(eps[0].jvm_template, "{\n  \"userId\": \"1\",\n  \"roleId\": \"1\"\n}");
        assert_eq!(eps[0].to_json()["jvmTemplate"], eps[0].jvm_template);
    }

    #[test]
    fn request_mapping_reads_method_and_defaults() {
        let eps = sample_endpoints();
        assert_eq!(label(&eps[1]), "GET /api/hello");
        let hello = &eps[1];
        assert_eq!(hello.params[0].place, Place::Query);
        assert_eq!(hello.params[0].key, "name");
        assert_eq!(hello.params[0].default.as_deref(), Some("unknown user"));
        assert!(!hello.params[0].required);
        assert_eq!(hello.template, "{\n  \"name\": \"unknown user\"\n}");
    }

    #[test]
    fn regex_placeholders_keep_their_name_and_pick_a_matching_sample() {
        let eps = sample_endpoints();
        assert_eq!(label(&eps[2]), "GET /api/javabeat/{regexp1:[a-z-]+}");
        assert_eq!(eps[2].params[0].key, "regexp1");
        assert_eq!(eps[2].template, "{\n  \"regexp1\": \"abc\"\n}");
    }

    #[test]
    fn body_header_and_optional_query_params_are_classified() {
        let eps = sample_endpoints();
        let create = &eps[3];
        assert_eq!(label(create), "POST /api/user");
        assert!(create.has_body);
        assert_eq!(create.params[0].place, Place::Body);
        assert_eq!(create.params[1].place, Place::Header);
        assert_eq!(create.params[1].key, "X-Trace");
        assert!(create.params[1].required);
        assert_eq!(create.params[2].place, Place::Query);
        assert_eq!(create.params[2].key, "dry");
        assert!(!create.params[2].required);
        // 请求体字段不在模板里：路径、请求头和已声明的查询字段之外剩下的就是请求体。
        assert_eq!(create.template, "{\n  \"X-Trace\": \"\",\n  \"dry\": false\n}");
    }

    #[test]
    fn unannotated_and_argumentless_mappings_are_get_endpoints() {
        let eps = sample_endpoints();
        assert_eq!(label(&eps[4]), "GET /api/save_user");
        assert_eq!(eps[4].params[0].place, Place::Arg);
        assert_eq!(eps[4].template, "{}");
        assert_eq!(label(&eps[5]), "GET /api/noargs");
        assert_eq!(eps[5].template, "{}");
    }

    #[test]
    fn project_pojo_parameters_are_expanded_into_templates() {
        let file = java::parse(CONTROLLER).unwrap();
        let mut fields = Fields::new();
        fields.insert(
            "User".to_owned(),
            PojoInfo {
                fields: vec![("name".to_owned(), "String".to_owned()), ("age".to_owned(), "Integer".to_owned())],
                enum_values: Vec::new(),
            },
        );
        let eps = endpoints_with(&file, &fields);
        let save = &eps[4];
        assert_eq!(label(save), "GET /api/save_user");
        assert_eq!(save.template, "{\n  \"name\": \"\",\n  \"age\": 0\n}");
        assert_eq!(save.jvm_template, "{\n  \"u\": {\n    \"name\": \"\",\n    \"age\": 0\n  }\n}");
        assert_eq!(save.to_json()["template"], save.template);
        assert_eq!(save.to_json()["jvmTemplate"], save.jvm_template);
    }

    #[test]
    fn request_body_pojo_uses_param_name_in_jvm_template() {
        const SRC: &str = r#"package com.demo.web;

@RestController
public class ReportController {
    @PostMapping("/queryByParam")
    public String queryByParam(@RequestBody ReportExamineParam param) {
        return null;
    }
}
"#;
        let file = java::parse(SRC).unwrap();
        let mut fields = Fields::new();
        fields.insert(
            "ReportExamineParam".to_owned(),
            PojoInfo {
                fields: vec![("reportId".to_owned(), "Integer".to_owned()), ("name".to_owned(), "String".to_owned())],
                enum_values: Vec::new(),
            },
        );
        let eps = endpoints_with(&file, &fields);
        let ep = &eps[0];
        // HTTP 请求体：POJO 字段直接在顶层。
        assert_eq!(ep.template, "{\n  \"reportId\": 0,\n  \"name\": \"\"\n}");
        // 进程内直调：必须以声明参数名 `param` 为键，否则 build_jvm 会报“缺少参数：param”。
        assert_eq!(ep.jvm_template, "{\n  \"param\": {\n    \"reportId\": 0,\n    \"name\": \"\"\n  }\n}");
        let params: serde_json::Value = serde_json::from_str(&ep.jvm_template).unwrap();
        let built = crate::invoke::jvm::build_jvm(ep, &params).expect("jvm template is callable");
        let crate::invoke::Built::Jvm { call, .. } = built else { panic!("jvm call") };
        assert_eq!(call.args.len(), 1);
        assert_eq!(call.args[0]["reportId"], 0);
        assert_eq!(call.args[0]["name"], "");
    }

    #[test]
    fn non_mapped_public_methods_become_jvm_endpoints() {
        let eps = sample_endpoints();
        let labels: Vec<&str> = eps.iter().map(label).collect();
        assert_eq!(
            labels,
            [
                "GET /api/users/{userId}/roles/{roleId}",
                "GET /api/hello",
                "GET /api/javabeat/{regexp1:[a-z-]+}",
                "POST /api/user",
                "GET /api/save_user",
                "GET /api/noargs",
                "orderController.staticHelper(String, int)",
                "orderController.instanceHelper(List<String>, Map<String, Integer>)",
            ]
        );
        let helper = &eps[6];
        assert_eq!(helper.mode, Mode::Jvm);
        assert!(helper.is_static);
        assert_eq!(helper.template, "{\n  \"a\": \"\",\n  \"b\": 0\n}");
        let inst = &eps[7];
        assert_eq!(inst.mode, Mode::Jvm);
        assert!(!inst.is_static);
        assert_eq!(inst.template, "{\n  \"tags\": [],\n  \"counts\": {}\n}");
        // private 和 main 不提供
        assert!(eps.iter().all(|e| e.method != "hidden" && e.method != "main"));
        // id 对应回 JavaFile::methods 的下标
        let file = java::parse(CONTROLLER).unwrap();
        assert_eq!(file.methods[eps[7].id].name, "instanceHelper");
        assert!(eps[7].signature.ends_with("#instanceHelper(List<String> tags, Map<String, Integer> counts)"));
    }

    #[test]
    fn class_prefix_and_empty_paths_collapse_cleanly() {
        assert_eq!(join_path("", ""), "/");
        assert_eq!(join_path("/", "/x"), "/x");
        assert_eq!(join_path("/api/", "/x"), "/api/x");
        assert_eq!(join_path("api", "x"), "/api/x");
        assert_eq!(path_variables("/a/{id}/b/{rid:[0-9]+}"), vec![("id".to_owned(), None), ("rid".to_owned(), Some("[0-9]+".to_owned()))]);
    }

    #[test]
    fn root_mapping_without_prefix_keeps_method_path() {
        let src = r#"package p;
@RestController
public class C {
    @GetMapping("/ping")
    public String ping() { return "pong"; }
    @RequestMapping("/anything")
    public String any(@RequestBody String body) { return body; }
}
"#;
        let eps = endpoints_of(src);
        assert_eq!(label(&eps[0]), "GET /ping");
        // `@RequestMapping` 未指定 method 且带请求体参数时默认 POST。
        assert_eq!(label(&eps[1]), "POST /anything");
    }

    #[test]
    fn base_type_and_samples() {
        assert_eq!(base_type("List<String>"), "List");
        assert_eq!(base_type(" int "), "int");
        assert!(is_integral("Long"));
        assert!(is_floating("double"));
        assert!(is_boolean("Boolean"));
        assert_eq!(sample_zero("List<String>"), json!([]));
        assert_eq!(sample_zero("Map<String, Object>"), json!({}));
        assert_eq!(sample_zero("int[]"), json!([]));
        assert_eq!(sample_zero("Object"), Value::Null);
    }
}
