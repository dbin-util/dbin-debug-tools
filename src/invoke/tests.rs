//! 调用构造测试：HTTP 请求、OGNL 字面量以及页面读取的预览 JSON。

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
            class: "com.demo.model.User".to_owned(),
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

fn ognl(ep: &spring::Endpoint, params: &str) -> Built {
    build(ep, &obj(params), 8080, "").expect("built")
}

fn command_of(built: &Built) -> &OgnlCall {
    match built {
        Built::Ognl { call, .. } => call,
        _ => panic!("expected ognl"),
    }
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
    let built = build_http(&e, "GET", "/api/users/{userId}", &obj(r#"{"userId": "张三 / 1", "q": "a b&c=d"}"#), 8080, "").expect("built");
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

#[test]
fn static_methods_become_ognl_expressions() {
    let built = ognl(&ep("staticCall"), r#"{"a": "it's \"fine\"\n", "b": 3}"#);
    let call = command_of(&built);
    assert_eq!(call.expression, r#"@com.demo.web.OrderController@staticCall("it\u0027s \"fine\"\n", 3)"#);
    assert_eq!(call.command, format!("ognl '{}'", call.expression));
    // 命令保持单行，唯一的单引号只用于包裹参数。
    assert_eq!(call.command.matches('\'').count(), 2);
}

#[test]
fn instance_methods_go_through_vmtool_instances() {
    let built = ognl(&ep("instanceCall"), r#"{"a": "x", "b": 1}"#);
    let call = command_of(&built);
    assert_eq!(call.expression, r#"instances[0].instanceCall("x", 1)"#);
    assert_eq!(
        call.command,
        r#"vmtool --action getInstances --className com.demo.web.OrderController --limit 1 --express 'instances[0].instanceCall("x", 1)'"#
    );
}

#[test]
fn collections_and_arrays_become_ognl_literals() {
    let built = ognl(&ep("listCall"), r#"{"tags": ["a", "b"], "counts": {"x": 1, "y": 2}}"#);
    assert_eq!(command_of(&built).expression, r#"instances[0].listCall({"a", "b"}, #{"x": 1, "y": 2})"#);
    let built = ognl(&ep("arrayCall"), r#"{"names": ["a", "b"], "nums": [1, 2]}"#);
    assert_eq!(
        command_of(&built).expression,
        r#"instances[0].arrayCall(new java.lang.String[]{"a", "b"}, new int[]{1, 2})"#
    );
    let built = ognl(&ep("listCall"), r#"{"tags": [], "counts": {}}"#);
    assert_eq!(command_of(&built).expression, "instances[0].listCall({}, #{})");
}

#[test]
fn numbers_booleans_and_object_values_are_typed() {
    let built = ognl(&ep("longCall"), r#"{"n": 42, "d": 1, "flag": true}"#);
    assert_eq!(command_of(&built).expression, "instances[0].longCall(42L, 1.0, true)");
    let built = ognl(&ep("objectCall"), r#"{"o": {"k": [1, null, "v"]}}"#);
    assert_eq!(command_of(&built).expression, r#"instances[0].objectCall(#{"k": {1L, null, "v"}})"#);
    let built = ognl(&ep("objectCall"), r#"{"o": null}"#);
    assert_eq!(command_of(&built).expression, "instances[0].objectCall(null)");
}

#[test]
fn unsupported_or_missing_ognl_parameters_are_refused() {
    let err = build(&ep("pojoCall"), &obj(r#"{"user": {"name": "a"}}"#), 8080, "").unwrap_err();
    assert!(err.contains("User"), "{err}");
    assert!(err.contains("OGNL"), "{err}");
    let err = build(&ep("staticCall"), &obj(r#"{"a": "x"}"#), 8080, "").unwrap_err();
    assert!(err.contains("b"), "{err}");
    let err = build(&ep("longCall"), &obj(r#"{"n": "not-a-number", "d": 1, "flag": true}"#), 8080, "").unwrap_err();
    assert!(err.contains("n"), "{err}");
    let err = build(&ep("listCall"), &obj(r#"{"tags": "oops", "counts": {}}"#), 8080, "").unwrap_err();
    assert!(err.contains("tags"), "{err}");
}

#[test]
fn pojo_parameters_are_deserialized_by_jackson_inside_the_jvm() {
    let file = java::parse(SRC).unwrap();
    let eps = spring::endpoints_with(&file, &fields_with_user());
    let save = eps.iter().find(|e| e.method == "saveUser").expect("saveUser");
    let params = obj(r#"{"u": {"name": "alice", "age": 7}}"#);
    let built = build_for(save, &params, 8080, "", Some("arthas")).expect("built");
    let call = command_of(&built);
    let arg = r#"(#poL = instances[0].getClass().getClassLoader(), #poM = @java.lang.Class@forName("com.fasterxml.jackson.databind.ObjectMapper", true, #poL).newInstance(), #poM.registerModules(#poM.findModules(#poL)), #poM.readValue("{\"name\":\"alice\",\"age\":7}", @java.lang.Class@forName("com.demo.model.User", true, #poL)))"#;
    assert_eq!(call.expression, format!("instances[0].saveUser({arg})"));
    assert!(call.command.starts_with("vmtool --action getInstances --className com.demo.web.OrderController --limit 1"));
    // 只有 `--express` 参数用单引号包裹。
    assert_eq!(call.command.matches('\'').count(), 2);
    let json = call.json_command.as_deref().expect("json variant");
    assert!(json.contains("readValue"));
    assert!(json.contains("writeValueAsString(#r)"));
    assert_eq!(json.matches('\'').count(), 2);
    // 回退在 ApplicationContext 实例上求值。
    assert_eq!(call.fallbacks.len(), 4);
    let fallback_arg_ctx = arg.replace("instances[0].getClass().getClassLoader()", "#c.getClassLoader()");
    for fb in &call.fallbacks[..3] {
        assert!(fb.command.contains(&fallback_arg_ctx), "{}", fb.command);
        let fjson = fb.json_command.as_deref().expect("fallback json");
        assert!(fjson.contains(&fallback_arg_ctx), "{}", fjson);
        assert_eq!(fjson.matches('\'').count(), 2);
    }
    let plain = call.fallbacks.last().unwrap();
    assert!(plain.command.starts_with("ognl '"));
    let plain_arg = arg.replace("instances[0].getClass().getClassLoader()", "@java.lang.Thread@currentThread().getContextClassLoader()");
    assert!(plain.command.contains(&plain_arg), "{}", plain.command);
    assert_eq!(plain.command.matches('\'').count(), 2);
    // 普通的（非映射）实例方法也使用同样的字面量。
    let pojo_call = eps.iter().find(|e| e.method == "pojoCall").expect("pojoCall");
    let built = build(pojo_call, &obj(r#"{"user": {"name": "bob"}}"#), 8080, "").expect("built");
    assert!(command_of(&built).expression.starts_with("instances[0].pojoCall((#poL = instances[0].getClass().getClassLoader()"));
    // 静态调用通过 controller 自己的类加载器解析类。
    let static_call = eps.iter().find(|e| e.method == "staticPojo").expect("staticPojo");
    let built = build(static_call, &obj(r#"{"u": {"name": "x", "age": 1}}"#), 8080, "").expect("built");
    let call = command_of(&built);
    assert_eq!(
        call.expression,
        r#"@com.demo.web.OrderController@staticPojo((#poL = @com.demo.web.OrderController@class.getClassLoader(), #poM = @java.lang.Class@forName("com.fasterxml.jackson.databind.ObjectMapper", true, #poL).newInstance(), #poM.registerModules(#poM.findModules(#poL)), #poM.readValue("{\"name\":\"x\",\"age\":1}", @java.lang.Class@forName("com.demo.model.User", true, #poL))))"#
    );
    assert_eq!(call.command.matches('\'').count(), 2);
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
    let built = ognl(&ep("staticCall"), r#"{"a": "x", "b": 1}"#);
    let preview = built.to_json();
    assert_eq!(preview["ok"], true);
    assert_eq!(preview["mode"], "ognl");
    assert_eq!(preview["expression"], r#"@com.demo.web.OrderController@staticCall("x", 1)"#);
    assert_eq!(preview["consumed"][0]["place"], "arg");
}

#[test]
fn mapped_methods_also_build_an_arthas_call_when_the_tab_asks_for_it() {
    let e = ep("getLogin");
    let params = obj(r#"{"userId": "123", "roleId": "abc"}"#);
    // 默认 / HTTP Tab：真实 HTTP 请求。
    let built = build_for(&e, &params, 8080, "", Some("http")).expect("http");
    assert_eq!(call_of(&built).url, "http://127.0.0.1:8080/api/users/123/roles/abc");
    // Arthas Tab：在进程内调用 controller 方法。
    let built = build_for(&e, &params, 8080, "", Some("arthas")).expect("arthas");
    let call = command_of(&built);
    assert_eq!(
        call.command,
        r#"vmtool --action getInstances --className com.demo.web.OrderController --limit 1 --express 'instances[0].getLogin("123", "abc")'"#
    );
    // 未映射的方法不能通过 HTTP 发送。
    let err = build_for(&ep("instanceCall"), &obj(r#"{"a": "x", "b": 1}"#), 8080, "", Some("http")).unwrap_err();
    assert!(err.contains("Arthas"), "{err}");
}

#[test]
fn instance_calls_carry_spring_context_fallbacks() {
    let built = ognl(&ep("instanceCall"), r#"{"a": "x' \" y", "b": 1}"#);
    let call = command_of(&built);
    assert_eq!(call.fallbacks.len(), 4);
    assert_eq!(
        call.fallbacks[0].command,
        r#"vmtool --action getInstances --className org.springframework.context.ApplicationContext --limit 5 --express '(#cs = instances.{? #this.containsBean("orderController")}, #c = #cs[0], #c.getBean("orderController").instanceCall("x\u0027 \" y", 1))'"#
    );
    assert_eq!(call.fallbacks[0].via, "springBean");
    assert!(call.fallbacks[1].command.contains(r#"@java.lang.Class@forName("com.demo.web.OrderController", true, #this.getClassLoader())"#));
    assert!(call.fallbacks[1].command.contains(r#"#c.getBean(@java.lang.Class@forName("com.demo.web.OrderController", true, #c.getClassLoader()))"#));
    assert_eq!(call.fallbacks[1].via, "springBean");
    // 不是 Spring bean：新建实例并在其上调用方法。
    assert!(call.fallbacks[2].command.contains(r#"#c.getAutowireCapableBeanFactory().createBean(@java.lang.Class@forName("com.demo.web.OrderController", true, #c.getClassLoader())).instanceCall("x\u0027 \" y", 1)"#));
    assert_eq!(call.fallbacks[2].via, "newInstance");
    // 纯 JVM（完全没有 Spring）：通过应用类加载器 Class.forName。
    assert!(call.fallbacks[3].command.starts_with("ognl '"));
    assert!(call.fallbacks[3].command.contains(r#"@java.lang.Class@forName("com.demo.web.OrderController", true, @java.lang.Thread@currentThread().getContextClassLoader()).newInstance().instanceCall("x\u0027 \" y", 1)"#));
    assert_eq!(call.fallbacks[3].via, "newInstance");
    // 静态调用只在 OGNL 无法加载类（boot jar）时回退：
// 先在已有实例上，再在容器创建的实例上。
    let built = ognl(&ep("staticCall"), r#"{"a": "x", "b": 1}"#);
    let sb = command_of(&built);
    assert_eq!(sb.fallbacks.len(), 2);
    assert!(sb.fallbacks[0].command.starts_with("vmtool --action getInstances --className com.demo.web.OrderController --limit 1 --express 'instances[0].staticCall("));
    assert!(sb.fallbacks[1].command.contains("getAutowireCapableBeanFactory().createBean("));
    assert_eq!(sb.fallbacks[0].via, "springBean");
    assert_eq!(sb.fallbacks[1].via, "newInstance");
}

#[test]
fn instance_calls_carry_a_json_serializing_variant() {
    let built = ognl(&ep("instanceCall"), r#"{"a": "x", "b": 1}"#);
    let call = command_of(&built);
    // 普通命令保持为预览显示的内容。
    assert_eq!(
        call.command,
        r#"vmtool --action getInstances --className com.demo.web.OrderController --limit 1 --express 'instances[0].instanceCall("x", 1)'"#
    );
    let json = call.json_command.as_deref().expect("json variant");
    assert!(json.starts_with("vmtool --action getInstances --className com.demo.web.OrderController --limit 1 --express '("));
    assert!(json.contains(r#"#r = instances[0].instanceCall("x", 1)"#), "{json}");
    assert!(json.contains(r#"@java.lang.Class@forName("com.fasterxml.jackson.databind.ObjectMapper", true, #l).newInstance()"#), "{json}");
    assert!(json.contains(r#"#r instanceof java.lang.String"#), "{json}");
    assert!(json.contains(r#"#m.registerModules(#m.findModules(#l))"#), "{json}");
    assert!(json.contains(r#"#m.writeValueAsString(#r)"#), "{json}");
    assert_eq!(call.exec_command(false), call.command);
    assert_eq!(call.exec_command(true), json);
    // 只有包裹 `--express` 参数的两个引号可以是单引号。
    assert_eq!(json.matches('\'').count(), 2, "{json}");

    // 每个回退也都有 JSON 版本，使用上下文的类加载器。
    for fallback in &call.fallbacks {
        let fjson = fallback.json_command.as_deref().expect("fallback json");
        assert!(fjson.contains("ClassLoader()"), "{fjson}");
        assert!(fjson.contains("writeValueAsString(#r)"), "{fjson}");
        assert_eq!(fjson.matches('\'').count(), 2, "{fjson}");
    }
    // 静态调用也有 JSON 版本，使用类字面量的类加载器。
    let built = ognl(&ep("staticCall"), r#"{"a": "x", "b": 1}"#);
    let static_json = command_of(&built).json_command.clone().expect("static json");
    assert!(static_json.starts_with("ognl '("), "{static_json}");
    assert!(static_json.contains(r#"@com.demo.web.OrderController@class.getClassLoader()"#), "{static_json}");
    assert!(static_json.contains(r#"#r = @com.demo.web.OrderController@staticCall("x", 1)"#), "{static_json}");
}
