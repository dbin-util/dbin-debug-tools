//! 调用构造测试：HTTP 请求、进程内结构化调用参数以及页面读取的预览 JSON。

use super::*;
use crate::analysis::java;
use crate::analysis::spring::{self, Fields};

const SRC: &str = r#"package com.demo.web;

@RestController
@RequestMapping("/api")
public class OrderController {
    @GetMapping("/users/{userId}/roles/{roleId}")
    public String getLogin(@PathVariable("userId") String userId, @PathVariable("roleId") String roleId) {
        return null;
    }

    @GetMapping("/hello")
    public String hello(@RequestParam(name = "name", defaultValue = "unknown user") String name) {
        return null;
    }

    @GetMapping("/search")
    public String search(@RequestParam("q") String q, @RequestParam(value = "page", required = false) Integer page) {
        return null;
    }

    @PostMapping("/orders/{id}")
    public String create(@PathVariable Long id, @RequestBody Order order, @RequestHeader("X-Tenant") String tenant) {
        return null;
    }

    @PostMapping("/form")
    public String form(@RequestParam("name") String name) {
        return null;
    }

    @DeleteMapping("/orders/{id}")
    public String remove(@PathVariable("id") long id) {
        return null;
    }

    @GetMapping("/javabeat/{regexp1:[a-z-]+}")
    public String regexp(@PathVariable("regexp1") String regexp1) {
        return null;
    }

    public static String staticCall(String a, int b) { return a; }
    public String instanceCall(String a, int b) { return a; }
    public String listCall(List<String> tags, Map<String, Integer> counts) { return null; }
    public String arrayCall(String[] names, int[] nums) { return null; }
    public String longCall(long n, Double d, boolean flag) { return null; }
    public String objectCall(Object o) { return null; }
    public String pojoCall(User user) { return null; }
    @PostMapping("/save_user")
    public String saveUser(User u) { return "user will save: name=" + u.getName() + ", age=" + u.getAge(); }
    public static String staticPojo(User u) { return null; }
}
"#;

fn fields_with_user() -> Fields {
    let mut fields = Fields::new();
    fields.insert(
        "User".to_owned(),
        crate::analysis::spring::PojoInfo {
            fields: vec![("name".to_owned(), "String".to_owned()), ("age".to_owned(), "Integer".to_owned())],
            enum_values: Vec::new(),
        },
    );
    fields
}

fn eps() -> Vec<spring::Endpoint> {
    let file = java::parse(SRC).expect("parsed");
    spring::endpoints(&file)
}

fn ep(method: &str) -> spring::Endpoint {
    eps().into_iter().find(|e| e.method == method).expect(method)
}

fn obj(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

fn http(ep: &spring::Endpoint, params: &str, port: u16) -> Built {
    build(ep, &obj(params), port, "").expect("built")
}

fn call_of(built: &Built) -> &HttpCall {
    match built {
        Built::Http { call, .. } => call,
        _ => panic!("expected http"),
    }
}

fn jvm(ep: &spring::Endpoint, params: &str) -> Built {
    build(ep, &obj(params), 8080, "").expect("built")
}

#[test]
fn get_takes_path_variables_out_of_the_json_automatically() {
    let built = http(&ep("getLogin"), r#"{"userId": 123, "roleId": "abc", "debug": true}"#, 8080);
    let call = call_of(&built);
    assert_eq!(call.verb, "GET");
    assert_eq!(call.url, "http://127.0.0.1:8080/api/users/123/roles/abc?debug=true");
    assert_eq!(call.body, None);
    let Built::Http { consumed, curl, .. } = &built else { panic!() };
    let names: Vec<(&str, &str)> = consumed.iter().map(|c| (c.name.as_str(), c.place)).collect();
    assert_eq!(names, [("userId", "path"), ("roleId", "path"), ("debug", "query")]);
    assert!(curl.starts_with("curl -X GET 'http://127.0.0.1:8080/api/users/123/roles/abc?debug=true'"));
}

#[test]
fn path_segments_and_query_values_are_percent_encoded() {
    let mut e = ep("getLogin");
    e.params.truncate(1); // 只保留 userId
    let built = build_http(&e, "GET", "/api/users/{userId}", &obj(r#"{"userId": "张三 / 1", "q": "a b&c=d"}"#), 8080, "", &[]).expect("built");
    assert_eq!(call_of(&built).url, "http://127.0.0.1:8080/api/users/%E5%BC%A0%E4%B8%89%20%2F%201?q=a%20b%26c%3Dd");
}

#[test]
fn missing_or_non_scalar_path_variables_are_refused_with_a_clear_message() {
    let e = ep("getLogin");
    let err = build(&e, &obj(r#"{"userId": 1}"#), 8080, "").unwrap_err();
    assert!(err.contains("roleId"), "{err}");
    let err = build(&e, &obj(r#"{"userId": [1], "roleId": 2}"#), 8080, "").unwrap_err();
    assert!(err.contains("userId"), "{err}");
    let err = build(&e, &obj(r#"{"userId": null, "roleId": 2}"#), 8080, "").unwrap_err();
    assert!(err.contains("userId"), "{err}");
}

#[test]
fn default_query_values_may_be_omitted_but_required_ones_are_checked() {
    // name 有默认值：可以省略，完全不生成查询串。
    let built = http(&ep("hello"), r#"{}"#, 8080);
    assert_eq!(call_of(&built).url, "http://127.0.0.1:8080/api/hello");
    // q 是必填的。
    let err = build(&ep("search"), &obj(r#"{"page": 2}"#), 8080, "").unwrap_err();
    assert!(err.contains("q"), "{err}");
    let built = http(&ep("search"), r#"{"q": "hello world", "page": 2}"#, 8080);
    assert_eq!(call_of(&built).url, "http://127.0.0.1:8080/api/search?q=hello%20world&page=2");
}

#[test]
fn post_with_body_puts_path_header_and_the_rest_as_body() {
    let e = ep("create");
    let built = http(&e, r#"{"id": 7, "X-Tenant": "t1", "name": "苹果", "qty": 2}"#, 8080);
    let call = call_of(&built);
    assert_eq!(call.verb, "POST");
    assert_eq!(call.url, "http://127.0.0.1:8080/api/orders/7");
    assert_eq!(call.headers, vec![("X-Tenant".to_owned(), "t1".to_owned()), ("Content-Type".to_owned(), "application/json".to_owned())]);
    // 保持键顺序，已消费的 path/header 键不再出现。
    assert_eq!(call.body.as_deref(), Some(r#"{"name":"苹果","qty":2}"#));
    let Built::Http { consumed, notes, curl, .. } = &built else { panic!() };
    let places: Vec<&str> = consumed.iter().map(|c| c.place).collect();
    assert_eq!(places, ["path", "header", "body", "body"]);
    assert_eq!(notes.len(), 1);
    assert!(curl.contains("--data-raw"));
}

#[test]
fn post_without_body_annotation_sends_the_rest_as_query_parameters() {
    let built = http(&ep("form"), r#"{"name": "x"}"#, 8080);
    let call = call_of(&built);
    assert_eq!(call.verb, "POST");
    assert_eq!(call.url, "http://127.0.0.1:8080/api/form?name=x");
    assert_eq!(call.body, None);
    assert!(call.headers.is_empty());
}

#[test]
fn required_header_is_checked() {
    let e = ep("create");
    let err = build(&e, &obj(r#"{"id": 7, "name": "x"}"#), 8080, "").unwrap_err();
    assert!(err.contains("X-Tenant"), "{err}");
}

#[test]
fn delete_and_numeric_path_samples_and_context_path() {
    let e = ep("remove");
    let built = build(&e, &obj(r#"{"id": 42}"#), 9000, "/ctx/").expect("built");
    let call = call_of(&built);
    assert_eq!(call.verb, "DELETE");
    assert_eq!(call.url, "http://127.0.0.1:9000/ctx/api/orders/42");
    // 路径模板示例值：Long 类型 id → 1
    let file = java::parse(SRC).unwrap();
    let eps = spring::endpoints(&file);
    let remove = eps.iter().find(|x| x.method == "remove").unwrap();
    assert_eq!(remove.template, "{\n  \"id\": 1\n}");
}

#[test]
fn regex_placeholder_is_replaced_by_its_name() {
    let built = http(&ep("regexp"), r#"{"regexp1": "somewords"}"#, 8080);
    assert_eq!(call_of(&built).url, "http://127.0.0.1:8080/api/javabeat/somewords");
}

#[test]
fn non_object_params_are_refused() {
    let e = ep("hello");
    for bad in ["[1,2]", "\"x\"", "1", "null"] {
        let err = build(&e, &obj(bad), 8080, "").unwrap_err();
        assert!(err.contains("JSON 对象"), "{bad}: {err}");
    }
}

fn jvm_call<'a>(built: &'a Built) -> &'a JvmCall {
    match built {
        Built::Jvm { call, .. } => call,
        _ => panic!("expected jvm"),
    }
}

#[test]
fn static_methods_pass_raw_json_args_and_a_readable_preview() {
    let built = jvm(&ep("staticCall"), r#"{"a": "it's \"fine\"\n", "b": 3}"#);
    let call = jvm_call(&built);
    assert!(call.is_static);
    assert_eq!(call.class_name, "com.demo.web.OrderController");
    assert_eq!(call.method, "staticCall");
    assert_eq!(call.args, vec![Value::String("it's \"fine\"\n".to_owned()), json!(3)]);
    assert_eq!(call.command, r#"com.demo.web.OrderController.staticCall("it's \"fine\"\n", 3)"#);
    // 人类可读预览不拼接任何脚本语法。
    assert!(!call.command.contains("ognl") && !call.command.contains("@"));
}

#[test]
fn instance_methods_carry_class_bean_and_ordered_json_args() {
    let built = jvm(&ep("instanceCall"), r#"{"a": "x", "b": 1}"#);
    let call = jvm_call(&built);
    assert!(!call.is_static);
    assert_eq!(call.bean_name, "orderController");
    assert_eq!(call.args, vec![json!("x"), json!(1)]);
    assert!(call.target.contains("存活实例") && call.target.contains("orderController"));
}

#[test]
fn collections_arrays_numbers_booleans_and_objects_stay_structured_json() {
    let built = jvm(&ep("listCall"), r#"{"tags": ["a", "b"], "counts": {"x": 1, "y": 2}}"#);
    assert_eq!(jvm_call(&built).args, vec![json!(["a", "b"]), json!({"x": 1, "y": 2})]);

    let built = jvm(&ep("arrayCall"), r#"{"names": ["a", "b"], "nums": [1, 2]}"#);
    assert_eq!(jvm_call(&built).args, vec![json!(["a", "b"]), json!([1, 2])]);

    let built = jvm(&ep("longCall"), r#"{"n": 42, "d": 1, "flag": true}"#);
    assert_eq!(jvm_call(&built).args, vec![json!(42), json!(1), json!(true)]);

    let built = jvm(&ep("objectCall"), r#"{"o": {"k": [1, null, "v"]}}"#);
    assert_eq!(jvm_call(&built).args, vec![json!({"k": [1, null, "v"]})]);

    // 依赖 jar 里工程没有源码的复杂类型也允许透传给 Agent，由 Agent 在 JVM 内尝试转换。
    let built = jvm(&ep("pojoCall"), r#"{"user": {"name": "a"}}"#);
    assert_eq!(jvm_call(&built).args, vec![json!({"name": "a"})]);
}

#[test]
fn missing_or_non_object_or_framework_params_are_refused() {
    let err = build(&ep("staticCall"), &obj(r#"{"a": "x"}"#), 8080, "").unwrap_err();
    assert!(err.contains("b"), "{err}");
    let err = build(&ep("staticCall"), &obj(r#"[1, 2]"#), 8080, "").unwrap_err();
    assert!(err.contains("JSON 对象"), "{err}");

    // 框架注入参数：非 null 给出明确指引，null 允许传递。
    let mut e = ep("instanceCall");
    e.params[0].ty = "HttpServletRequest".to_owned();
    let err = build(&e, &obj(r#"{"a": "not-null", "b": 1}"#), 8080, "").unwrap_err();
    assert!(err.contains("框架注入") && err.contains("null"), "{err}");
    let ok = build(&e, &obj(r#"{"a": null, "b": 1}"#), 8080, "").unwrap();
    assert_eq!(jvm_call(&ok).args[0], Value::Null);

    // 非法类名/方法名被拒绝。
    let mut e = ep("staticCall");
    e.class = "com.demo.Foo;evil".to_owned();
    assert!(build(&e, &obj(r#"{"a":"x","b":1}"#), 8080, "").is_err());
}

#[test]
fn pojo_parameters_are_passed_for_jackson_in_jvm() {
    let file = java::parse(SRC).unwrap();
    let eps = spring::endpoints_with(&file, &fields_with_user());
    let save = eps.iter().find(|e| e.method == "saveUser").expect("saveUser");
    let params = obj(r#"{"u": {"name": "alice", "age": 7}}"#);
    let built = build_for(save, &params, 8080, "", Some("jvm")).expect("built");
    let call = jvm_call(&built);
    assert_eq!(call.args, vec![json!({"name": "alice", "age": 7})]);
    assert_eq!(call.class_name, "com.demo.web.OrderController");

    // HTTP Tab 仍然为映射方法构造查询风格的请求。
    let http_built = build_for(save, &obj(r#"{"name": "alice", "age": 7}"#), 8080, "", Some("http")).expect("http");
    assert_eq!(call_of(&http_built).url, "http://127.0.0.1:8080/api/save_user?name=alice&age=7");
}

#[test]
fn preview_json_has_the_shape_the_page_reads() {
    let built = http(&ep("getLogin"), r#"{"userId": 1, "roleId": 2}"#, 8080);
    let preview = built.to_json();
    assert_eq!(preview["ok"], true);
    assert_eq!(preview["mode"], "http");
    assert_eq!(preview["method"], "GET");
    assert_eq!(preview["url"], "http://127.0.0.1:8080/api/users/1/roles/2");
    assert_eq!(preview["consumed"][0]["name"], "userId");
    assert_eq!(preview["consumed"][0]["place"], "path");

    let built = jvm(&ep("staticCall"), r#"{"a": "x", "b": 1}"#);
    let preview = built.to_json();
    assert_eq!(preview["ok"], true);
    assert_eq!(preview["mode"], "jvm");
    assert!(preview["command"].as_str().unwrap().contains("staticCall"));
    assert!(preview["target"].as_str().unwrap().contains("静态"));
    assert_eq!(preview["consumed"][0]["place"], "arg");
}

#[test]
fn mapped_methods_also_build_a_jvm_call_when_the_tab_asks_for_it() {
    let e = ep("getLogin");
    let params = obj(r#"{"userId": "123", "roleId": "abc"}"#);
    let built = build_for(&e, &params, 8080, "", Some("http")).expect("http");
    assert_eq!(call_of(&built).url, "http://127.0.0.1:8080/api/users/123/roles/abc");

    let built = build_for(&e, &params, 8080, "", Some("jvm")).expect("jvm");
    assert_eq!(jvm_call(&built).args, vec![json!("123"), json!("abc")]);

    // 未映射的方法不能通过 HTTP 发送。
    let err = build_for(&ep("instanceCall"), &obj(r#"{"a": "x", "b": 1}"#), 8080, "", Some("http")).unwrap_err();
    assert!(err.contains("进程内调用"), "{err}");
}

#[test]
fn custom_headers_are_merged_and_override_declared_or_auto_headers() {
    let e = ep("create");
    let params = obj(r#"{"id": 1, "X-Tenant": "declared", "item": "x"}"#);
    let extra = vec![
        (" X-Tenant ".to_owned(), "override-tenant".to_owned()),
        ("X-Debug".to_owned(), "1".to_owned()),
        ("content-type".to_owned(), "application/problem+json".to_owned()),
        ("   ".to_owned(), "ignored".to_owned()),
    ];
    let built = build_http(&e, "POST", "/api/orders/{id}", &params, 8080, "", &extra).expect("built");
    let call = call_of(&built);
    let header = |name: &str| {
        call.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    };
    assert_eq!(header("X-Tenant"), Some("override-tenant"));
    assert_eq!(header("X-Debug"), Some("1"));
    assert_eq!(header("Content-Type"), Some("application/problem+json"));
    assert_eq!(call.headers.iter().filter(|(k, _)| k.eq_ignore_ascii_case("X-Tenant")).count(), 1);
    assert_eq!(call.headers.iter().filter(|(k, _)| k.eq_ignore_ascii_case("Content-Type")).count(), 1);
    let Built::Http { curl, notes, .. } = &built else { panic!("http") };
    assert!(curl.contains("-H 'X-Debug: 1'"), "{curl}");
    assert!(notes.iter().any(|n| n.contains("3 个自定义请求头")), "{notes:?}");
}

#[test]
fn invalid_custom_headers_are_rejected() {
    let e = ep("getLogin");
    let params = obj(r#"{"userId": 1, "roleId": 2}"#);
    let bad_name = vec![("Bad Name".to_owned(), "x".to_owned())];
    let err = build_http(&e, "GET", "/api/users/{userId}/roles/{roleId}", &params, 8080, "", &bad_name).unwrap_err();
    assert!(err.contains("名称不合法"), "{err}");
    let bad_value = vec![("X-Token".to_owned(), "a\r\nX-Evil: 1".to_owned())];
    let err = build_http(&e, "GET", "/api/users/{userId}/roles/{roleId}", &params, 8080, "", &bad_value).unwrap_err();
    assert!(err.contains("不能包含换行符"), "{err}");
}
