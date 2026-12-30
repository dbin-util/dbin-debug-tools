//! 测试通过宿主接口（`handle`、`run_command`、`gutter_actions`、`render`）驱动插件，
//! 针对 mock host 运行，覆盖与 IDE 相同的入口。

use super::*;
use openidea_plugin::mock::MockHost;
use openidea_plugin::{HttpResponse, ProcessOutput};
use serde_json::json;

const CAPS: [&str; 5] = ["editor.read", "project.read", "process:jps", "process:java", "net:127.0.0.1"];

const POM: &str = r#"<project>
  <parent><artifactId>spring-boot-starter-parent</artifactId></parent>
  <groupId>com.dbin</groupId>
  <artifactId>demoboot3</artifactId>
</project>"#;

const YML: &str = "server:\n  port: 8080\n";

const MAIN_JAVA: &str = r#"package com.dbin.demoboot3;

@SpringBootApplication
public class Demoboot3Application {
    public static void main(String[] args) {
        System.out.println("started");
    }
}
"#;

const MAIN_PATH: &str = "/project/src/main/java/com/dbin/demoboot3/Demoboot3Application.java";

const CONTROLLER_PATH: &str = "/project/src/main/java/com/dbin/demoboot3/demos/web/PathVariableController.java";

const CONTROLLER: &str = r#"package com.dbin.demoboot3.demos.web;

import org.springframework.stereotype.Controller;
import org.springframework.web.bind.annotation.PathVariable;
import org.springframework.web.bind.annotation.RequestMapping;
import org.springframework.web.bind.annotation.RequestMethod;
import org.springframework.web.bind.annotation.ResponseBody;

@Controller
public class PathVariableController {

    @RequestMapping(value = "/user/{userId}/roles/{roleId}", method = RequestMethod.GET)
    @ResponseBody
    public String getLogin(@PathVariable("userId") String userId, @PathVariable("roleId") String roleId) {
        return "User Id : " + userId + " Role Id : " + roleId;
    }

    @RequestMapping(value = "/javabeat/{regexp1:[a-z-]+}", method = RequestMethod.GET)
    @ResponseBody
    public String getRegExp(@PathVariable("regexp1") String regexp1) {
        return "URI Part : " + regexp1;
    }
}
"#;

const SERVICE_PATH: &str = "/project/src/main/java/com/demo/svc/GreetService.java";

const SERVICE: &str = r#"package com.demo.svc;

@Service
public class GreetService {
    public String greet(String name, int age) {
        return name + age;
    }

    public static int add(int a, int b) {
        return a + b;
    }
}
"#;

const JSON_SERVICE_PATH: &str = "/project/src/main/java/com/demo/svc/OrderService.java";

const JSON_SERVICE: &str = r#"package com.demo.svc;

@Service
public class OrderService {
    public Order find(String id) {
        return null;
    }

    public String raw() {
        return "";
    }

    public String jsonText() {
        return "";
    }
}
"#;

const JPS: &str = "800 /opt/jenkins/jenkins.war --httpPort=7000\n\
14294 com.dbin.demoboot3.Demoboot3Application -Dspring.output.ansi.enabled=always\n\
14391 /Users/dbin/plugin/dbin-agent-1.1.0.jar 14294 8563\n\
20156 com.demo.DemoApp\n\
20995 jdk.jcmd/sun.tools.jps.Jps -lvm\n";

fn line_of(src: &str, needle: &str) -> u32 {
    src.lines().position(|l| l.contains(needle)).expect(needle) as u32
}

thread_local! {
    static AGENT_TOKENS: std::cell::RefCell<std::collections::HashMap<u16, String>> = std::cell::RefCell::new(std::collections::HashMap::new());
    static AGENT_PIDS: std::cell::RefCell<std::collections::HashMap<u16, String>> = std::cell::RefCell::new(std::collections::HashMap::new());
    static ATTACH_STDINS: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn attach_token_for(port: u16) -> Option<String> {
    AGENT_TOKENS.with(|m| m.borrow().get(&port).cloned())
}

fn protocol_response(token: &str, pid: &str, req: &openidea_plugin::HttpRequest, on_action: &dyn Fn(&Value) -> Option<Value>) -> HttpResponse {
    let (status, body) = agent::test_server::reply(token, pid, req.body.as_deref().unwrap_or_default(), on_action);
    let mut r = json_response(status, &body.to_string());
    if status == 401 {
        r.headers.push(("WWW-Authenticate".to_owned(), "HMAC-SHA256 realm=\"dbin-agent\"".to_owned()));
    }
    r
}

fn base_host() -> MockHost {
    AGENT_TOKENS.with(|m| m.borrow_mut().clear());
    AGENT_PIDS.with(|m| m.borrow_mut().clear());
    ATTACH_STDINS.with(|v| v.borrow_mut().clear());
    let host = MockHost::install().with_capabilities(&CAPS);
    host.set_project_root(Some("/project"));
    host.add_file("pom.xml", POM);
    host.add_file("src/main/resources/application.yml", YML);
    host.add_file(MAIN_PATH, MAIN_JAVA);
    host.open_editor(CONTROLLER_PATH, "java", CONTROLLER, &[(0, 0, 0, 0)]);
    host
}

#[test]
fn project_detection_follows_the_active_profile_and_boot1_context_path() {
    // Spring Boot 1.x 多 profile 布局：端口和 context path 在 application-{profile}.yml 中，
    // profile 在 bootstrap.yml 中选择，主类名为 `*ServerApp` 而不是 `*Application`。
    let host = MockHost::install().with_capabilities(&CAPS);
    host.set_project_root(Some("/project"));
    host.add_file(
        "pom.xml",
        "<project>\n  <parent><artifactId>parent</artifactId></parent>\n  <artifactId>party-sso</artifactId>\n</project>",
    );
    host.add_file(
        "src/main/resources/bootstrap.yml",
        "spring:\n  profiles:\n    active: zhuoshu\n  application:\n    name: sso\n",
    );
    host.add_file("src/main/resources/application-dev.yml", "server:\n  port: 7110\n  context-path: /dev\n");
    host.add_file("src/main/resources/application-zhuoshu.yml", "server:\n  port: 7111\n  context-path: /sso\n");
    host.add_file(
        "src/main/java/com/ido85/party/sso/SsoServerApp.java",
        "package com.ido85.party.sso;\n\n@SpringBootApplication\n@EnableApolloConfig\npublic class SsoServerApp {\n    public static void main(String[] args) {\n    }\n}\n",
    );
    let project = host.invocation().project().expect("project");
    let info = crate::analysis::project::ProjectInfo::detect(&project);
    assert_eq!(info.name, "party-sso");
    assert_eq!(info.main_class, "com.ido85.party.sso.SsoServerApp");
    assert_eq!(info.package, "com.ido85.party.sso");
    assert_eq!(info.port, 7111);
    assert_eq!(info.context_path, "/sso");
}

#[test]
fn pom_start_class_wins_and_properties_context_path_is_read() {
    let host = MockHost::install().with_capabilities(&CAPS);
    host.set_project_root(Some("/project"));
    host.add_file(
        "pom.xml",
        "<project>\n  <artifactId>demo</artifactId>\n  <properties><start-class>com.acme.boot.Launcher</start-class></properties>\n</project>",
    );
    host.add_file("src/main/resources/application.properties", "server.port=9091\nserver.servlet.context-path=/api/\n");
    host.add_file(
        "src/main/java/com/acme/Other.java",
        "package com.acme;\nclass Other { public static void main(String[] a) {} }\n",
    );
    let project = host.invocation().project().expect("project");
    let info = crate::analysis::project::ProjectInfo::detect(&project);
    assert_eq!(info.main_class, "com.acme.boot.Launcher");
    assert_eq!(info.port, 9091);
    assert_eq!(info.context_path, "/api");
}

fn host_with_jps(jps: &'static str) -> MockHost {
    let host = base_host();
    host.on_process("jps", move |_, _| {
        Ok(ProcessOutput { status: Some(0), stdout: jps.to_owned(), stderr: String::new() })
    });
    host
}

fn is_attach_java_run(r: &openidea_plugin::mock::ProcessRun) -> bool {
    r.program == "java" && r.args.first().map(String::as_str) == Some("-jar")
}

fn attach_succeeds(host: &MockHost) {
    host.on_process("java", |args, stdin| {
        let token = stdin.unwrap_or("").to_owned();
        let port: u16 = args.get(3).and_then(|p| p.parse().ok()).unwrap_or(8563);
        assert!(args.iter().all(|a| !a.contains(&token)), "token must not appear in java argv");
        ATTACH_STDINS.with(|v| v.borrow_mut().push(token.clone()));
        AGENT_TOKENS.with(|m| { m.borrow_mut().insert(port, token); });
        AGENT_PIDS.with(|m| { m.borrow_mut().insert(port, args.get(2).cloned().unwrap_or_else(|| "14294".into())); });
        Ok(ProcessOutput {
            status: Some(0),
            stdout: format!("dbin-agent attached to pid {} on 127.0.0.1:{}\n", args.get(2).cloned().unwrap_or_default(), args.get(3).cloned().unwrap_or_default()),
            stderr: String::new(),
        })
    });
}

fn json_response(status: u16, body: &str) -> HttpResponse {
    HttpResponse {
        status,
        headers: vec![("Content-Type".to_owned(), "application/json".to_owned())],
        body: body.as_bytes().to_vec(),
    }
}

fn agent_ok(extra: Value) -> Value {
    let mut out = json!({ "state": "SUCCEEDED" });
    if let (Some(dst), Some(src)) = (out.as_object_mut(), extra.as_object()) {
        for (k, v) in src {
            dst.insert(k.clone(), v.clone());
        }
    }
    out
}

/// 响应内置 Agent 的 JSON API（version / stop / springProperty / jacksonReady / invoke）
/// 以及 :8080 上的示例应用。`on_action` 可针对特定请求返回自定义 JSON 响应。
fn network(host: &MockHost, on_action: impl Fn(&Value) -> Option<Value> + 'static) {
    let on_action = std::cell::RefCell::new(on_action);
    host.on_fetch(move |req| {
        if req.url == "http://127.0.0.1:8563/api" || req.url == "http://127.0.0.1:8564/api" {
            let port: u16 = if req.url.contains(":8564") { 8564 } else { 8563 };
            let Some(expected) = attach_token_for(port) else {
                return Err(Error::Failed("connection refused".into()));
            };
            let pid = AGENT_PIDS.with(|m| m.borrow().get(&port).cloned()).unwrap_or_else(|| "14294".to_owned());
            return Ok(protocol_response(&expected, &pid, req, &|payload| on_action.borrow()(payload)));
        }
        if req.url.starts_with("http://127.0.0.1:8080") {
            return Ok(json_response(200, r#"{"name":"theonefx","age":666}"#));
        }
        Err(Error::Failed(format!("unexpected url {}", req.url)))
    });
}

fn send(plugin: &mut DbinDebugTools, host: &MockHost, message: Value) -> Value {
    plugin.handle(VIEW, ViewEvent::Message(message.to_string()), &host.invocation()).unwrap();
    let (view, text) = host.view_messages().pop().expect("a reply");
    assert_eq!(view, VIEW);
    serde_json::from_str(&text).unwrap()
}

fn open_envelope(req_body: &[u8]) -> Option<Value> {
    let raw: Value = serde_json::from_slice(req_body).ok()?;
    if raw.get("sealed").and_then(Value::as_bool) != Some(true) {
        return None;
    }
    let nonce = raw.get("nonce")?.as_str()?;
    let data = raw.get("data")?.as_str()?;
    let mac = raw.get("mac")?.as_str()?;
    let tokens = AGENT_TOKENS.with(|m| m.borrow().values().cloned().collect::<Vec<_>>());
    for tok in &tokens {
        let (_, km, ke) = agent::crypto::session_keys(tok);
        let expected = agent::crypto::to_hex(&agent::crypto::hmac_sha256(&km, format!("req\n{nonce}\n{data}").as_bytes()));
        if expected == mac {
            let pt = agent::crypto::xor_stream(&agent::crypto::from_hex(data)?, &ke, nonce)?;
            if let Ok(v) = serde_json::from_slice::<Value>(&pt) {
                return Some(v);
            }
        }
    }
    None
}

/// 发往内置 Agent 的业务请求（用测试记录的会话密钥解密密文信封后还原为内层 JSON，
/// 外加未加密的零秘密 challenge 请求），用于断言 stop/version 是否被发送。
fn api_requests(host: &MockHost) -> Vec<Value> {
    host.requests()
        .iter()
        .filter(|r| r.url.ends_with("/api") && r.url.starts_with("http://127.0.0.1:856"))
        .filter_map(|r| open_envelope(r.body.as_deref()?))
        .collect()
}

fn api_actions(host: &MockHost) -> Vec<String> {
    api_requests(host)
        .iter()
        .filter_map(|v| v["action"].as_str().map(str::to_owned))
        .collect()
}

#[test]
fn catalog_lists_endpoints_with_the_caret_method_focused() {
    let host = base_host();
    let line = line_of(CONTROLLER, "public String getLogin");
    host.open_editor(CONTROLLER_PATH, "java", CONTROLLER, &[(line, 8, line, 8)]);
    let mut plugin = DbinDebugTools::default();
    plugin.run_command("dbin-debug-tools.invoke", &host.invocation(), None).unwrap();
    assert_eq!(host.revealed_views(), [VIEW.to_owned()]);
    let (_, text) = host.view_messages().pop().expect("catalog posted");
    let msg: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(msg["type"], "catalog");
    assert_eq!(msg["ok"], true);
    assert_eq!(msg["file"], "PathVariableController.java");
    assert_eq!(msg["class"], "com.dbin.demoboot3.demos.web.PathVariableController");
    assert_eq!(msg["focus"], 0);
    let methods = msg["methods"].as_array().expect("methods");
    assert_eq!(methods.len(), 2);
    assert_eq!(methods[0]["mode"], "http");
    assert_eq!(methods[0]["verb"], "GET");
    assert_eq!(methods[0]["path"], "/user/{userId}/roles/{roleId}");
    assert_eq!(methods[0]["label"], "GET /user/{userId}/roles/{roleId}");
    assert_eq!(methods[0]["params"][0]["key"], "userId");
    assert_eq!(methods[0]["params"][0]["place"], "path");
    assert_eq!(methods[0]["template"], "{\n  \"userId\": \"1\",\n  \"roleId\": \"1\"\n}");
    assert_eq!(methods[1]["label"], "GET /javabeat/{regexp1:[a-z-]+}");
    assert_eq!(methods[1]["template"], "{\n  \"regexp1\": \"abc\"\n}");
    assert_eq!(msg["project"]["name"], "demoboot3");
    assert_eq!(msg["project"]["mainClass"], "com.dbin.demoboot3.Demoboot3Application");
    assert_eq!(msg["project"]["port"], 8080);
    assert_eq!(msg["settings"]["appPort"], 8080);
    assert_eq!(msg["settings"]["autoBind"], true);
    assert_eq!(msg["settings"]["contextPath"], "");
    assert_eq!(msg["bound"], Value::Null);
}

#[test]
fn catalog_reports_a_missing_editor_instead_of_failing() {
    let host = base_host();
    host.set_project_root(None);
    let bare = MockHost::install().with_capabilities(&CAPS);
    let mut plugin = DbinDebugTools::default();
    let reply = send(&mut plugin, &bare, json!({"type": "refresh"}));
    assert_eq!(reply["type"], "catalog");
    assert_eq!(reply["ok"], false);
    assert!(reply["error"].as_str().unwrap().contains("编辑器"));
    assert_eq!(reply["methods"], json!([]));
    drop(host);
}

#[test]
fn preview_builds_the_get_request_without_sending_anything() {
    let host = base_host();
    let mut plugin = DbinDebugTools::default();
    let reply = send(
        &mut plugin,
        &host,
        json!({"type": "preview", "method": 0, "params": "{\"userId\":\"123\",\"roleId\":\"222\",\"verbose\":true}", "port": 8080}),
    );
    assert_eq!(reply["type"], "preview");
    assert_eq!(reply["ok"], true);
    assert_eq!(reply["mode"], "http");
    assert_eq!(reply["method"], "GET");
    assert_eq!(reply["url"], "http://127.0.0.1:8080/user/123/roles/222?verbose=true");
    assert_eq!(reply["methodId"], 0);
    assert_eq!(reply["consumed"][0]["name"], "userId");
    assert_eq!(reply["consumed"][0]["place"], "path");
    assert_eq!(reply["consumed"][1]["name"], "roleId");
    assert_eq!(reply["consumed"][2]["place"], "query");
    assert!(host.requests().is_empty(), "preview must not touch the network");

    let reply = send(&mut plugin, &host, json!({"type": "preview", "method": 0, "params": "{bad", "port": 8080}));
    assert_eq!(reply["ok"], false);
    assert!(reply["error"].as_str().unwrap().contains("JSON"));
    let reply = send(&mut plugin, &host, json!({"type": "preview", "method": 0, "params": "{\"userId\":1}", "port": 8080}));
    assert_eq!(reply["ok"], false);
    assert!(reply["error"].as_str().unwrap().contains("roleId"));
}

#[test]
fn invoke_calls_the_bound_application_and_formats_the_response() {
    let host = base_host();
    network(&host, |_| None);
    let mut plugin = DbinDebugTools::default();
    let reply = send(
        &mut plugin,
        &host,
        json!({"type": "invoke", "method": 0, "params": "{\"userId\":\"123\",\"roleId\":\"222\"}", "port": 8080}),
    );
    assert_eq!(reply["type"], "result");
    assert_eq!(reply["ok"], true);
    assert_eq!(reply["mode"], "http");
    assert_eq!(reply["status"], 200);
    assert_eq!(reply["formatted"], true);
    assert_eq!(reply["truncated"], false);
    assert!(reply["body"].as_str().unwrap().contains("\"name\": \"theonefx\""));
    assert!(reply["elapsedMs"].is_number());
    let reqs = host.requests();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].method, "GET");
    assert_eq!(reqs[0].url, "http://127.0.0.1:8080/user/123/roles/222");
    assert_eq!(reqs[0].body, None);
}

#[test]
fn invoke_reports_an_unreachable_application_without_crashing() {
    let host = base_host();
    host.set_setting("httpPort", "8563");
    let mut plugin = DbinDebugTools::default();
    let reply = send(
        &mut plugin,
        &host,
        json!({"type": "invoke", "method": 0, "params": "{\"userId\":\"1\",\"roleId\":\"2\"}", "port": 8080}),
    );
    assert_eq!(reply["type"], "result");
    assert_eq!(reply["ok"], false);
    assert!(reply["error"].as_str().unwrap().contains("8080"));
}

#[test]
fn targets_auto_bind_the_project_jvm_and_show_it_as_bound() {
    let host = host_with_jps(JPS);
    attach_succeeds(&host);
    network(&host, |_| None);
    let mut plugin = DbinDebugTools::default();
    let reply = send(&mut plugin, &host, json!({"type": "targets"}));
    assert_eq!(reply["type"], "targets");
    assert_eq!(reply["bound"]["pid"], "14294", "reply={reply}");
    assert_eq!(reply["bound"]["app"], "com.dbin.demoboot3.Demoboot3Application");
    assert_eq!(reply["bound"]["httpPort"], 8563);
    assert_eq!(reply["bound"]["attachedByUs"], true);
    assert_eq!(reply["notice"]["ok"], true);
    assert!(reply["notice"]["text"].as_str().unwrap().contains("14294"));
    assert_eq!(reply["settings"]["autoBind"], true);
    let list = reply["list"].as_array().unwrap();
    let pids: Vec<&str> = list.iter().map(|p| p["pid"].as_str().unwrap()).collect();
    assert_eq!(pids, ["800", "14294", "20156"]);
    let target = list.iter().find(|p| p["pid"] == "14294").unwrap();
    assert_eq!(target["matched"], true);
    assert_eq!(target["bound"], true);
    assert_eq!(target["reason"], "主类匹配");
    assert_eq!(list.iter().find(|p| p["pid"] == "20156").unwrap()["matched"], false);

    // 先 jps -lvm，再 java -jar <私有目录>/dbin-agent-1.1.0.jar <pid> <httpPort>，然后 JSON API 探测。
    let runs = host.process_runs();
    assert_eq!(runs[0].program, "jps");
    assert_eq!(runs[0].args, ["-lvm"]);
    let java_runs: Vec<_> = runs.iter().filter(|r| r.program == "java").collect();
    assert_eq!(java_runs.len(), 1, "no extractor or extra java processes: {runs:?}");
    let java = java_runs[0];
    assert_eq!(java.args[0], "-jar");
    assert!(java.args[1].ends_with(&format!("/{}", agent::bundled_jar_name())), "unexpected jar path {}", java.args[1]);
    assert_eq!(java.args[2], "14294");
    assert_eq!(java.args[3], "8563");
    assert_eq!(java.args.len(), 4);
    assert!(!java.args.iter().any(|a| a.contains("arthas") || a.contains("ExtractArthasCore") || a == "--http-port"));
    let stdin_token = ATTACH_STDINS.with(|v| v.borrow().last().cloned()).expect("token passed on stdin");
    assert_eq!(stdin_token.len(), 64);
    assert!(!reply.to_string().contains(&stdin_token), "session token must never be sent to the webview");
    let agent_reqs: Vec<_> = host.requests().into_iter().filter(|r| r.url.ends_with(":8563/api")).collect();
    assert!(agent_reqs.iter().all(|r| r.headers.iter().all(|(k, _)| k != "Authorization")), "no plaintext bearer header is ever sent");
    assert!(agent_reqs.iter().any(|r| String::from_utf8_lossy(r.body.as_deref().unwrap_or_default()).contains("\"sealed\":true")), "sealed business envelopes are sent");
    assert!(host.requests().iter().all(|r| {
        !r.url.contains(&stdin_token) && !String::from_utf8_lossy(r.body.as_deref().unwrap_or_default()).contains(&stdin_token)
    }), "session token must never appear in URL, plaintext header or outer request body");

    // Agent 释放路径在插件私有目录下，不落在工程目录内。
    let plugin_dir = openidea_plugin::host::fs::plugin_dir().unwrap();
    assert!(java.args[1].starts_with(&format!("{plugin_dir}/")), "{}", java.args[1]);
    assert_eq!(openidea_plugin::host::fs::stat(&java.args[1]).unwrap().size, std::fs::metadata("assets/dbin-agent.jar").unwrap().len());
    let actions = api_actions(&host);
    assert!(actions.iter().any(|a| a == "version"));
    assert!(actions.iter().any(|a| a == "springProperty"));
}

#[test]
fn jvm_argument_port_overrides_the_project_config() {
    let host = host_with_jps("14294 com.dbin.demoboot3.Demoboot3Application -Dserver.port=18081 -Dserver.servlet.context-path=/v2\n");
    attach_succeeds(&host);
    network(&host, |_| None);
    let mut plugin = DbinDebugTools::default();
    let reply = send(&mut plugin, &host, json!({"type": "targets"}));
    assert_eq!(reply["bound"]["pid"], "14294", "reply={reply}");
    let catalog = send(&mut plugin, &host, json!({"type": "refresh"}));
    assert_eq!(catalog["settings"]["appPort"], 18081);
    assert_eq!(catalog["settings"]["contextPath"], "/v2");
    let preview = send(&mut plugin, &host, json!({"type": "preview", "method": 0, "params": "{\"userId\":1,\"roleId\":2}"}));
    assert_eq!(preview["url"], "http://127.0.0.1:18081/v2/user/1/roles/2");
}

#[test]
fn refreshing_does_not_rebind_and_unbinding_stops_our_agent() {
    let host = host_with_jps(JPS);
    attach_succeeds(&host);
    network(&host, |_| None);
    let mut plugin = DbinDebugTools::default();
    assert_eq!(send(&mut plugin, &host, json!({"type": "targets"}))["bound"]["pid"], "14294");
    assert_eq!(send(&mut plugin, &host, json!({"type": "targets"}))["bound"]["pid"], "14294");
    assert_eq!(host.process_runs().iter().filter(|r| is_attach_java_run(r)).count(), 1, "no second attach");
    assert!(api_actions(&host).iter().all(|c| c != "stop"));

    let reply = send(&mut plugin, &host, json!({"type": "unbind"}));
    assert_eq!(reply["type"], "bound");
    assert_eq!(reply["bound"], Value::Null);
    assert!(api_actions(&host).iter().any(|c| c == "stop"));

    // 用户刚解绑后，同一个 PID 不会立刻再次自动绑定。
    let reply = send(&mut plugin, &host, json!({"type": "targets"}));
    assert_eq!(reply["bound"], Value::Null);
    assert_eq!(host.process_runs().iter().filter(|r| is_attach_java_run(r)).count(), 1);
}

#[test]
fn binding_rejects_bad_pids_and_reports_attach_failures() {
    let host = host_with_jps(JPS);
    network(&host, |_| None);
    let mut plugin = DbinDebugTools::default();
    for bad in ["14294; rm -rf /", "", "abc"] {
        let reply = send(&mut plugin, &host, json!({"type": "bind", "pid": bad}));
        assert_eq!(reply["ok"], false, "{bad}");
        assert_eq!(reply["bound"], Value::Null);
    }
    assert!(host.process_runs().is_empty(), "a bad pid never reaches java");

    host.on_process("java", |_, _| {
        Ok(ProcessOutput { status: Some(1), stdout: String::new(), stderr: "java.io.IOException: attach failed: not permitted\n".into() })
    });
    let reply = send(&mut plugin, &host, json!({"type": "bind", "pid": "20156", "app": "com.demo.DemoApp"}));
    assert_eq!(reply["ok"], false);
    assert!(reply["message"].as_str().unwrap().contains("attach failed"), "{}", reply["message"]);
    assert_eq!(reply["bound"], Value::Null);
}

#[test]
fn unknown_targets_auto_bind_nothing_and_report_when_jps_is_denied() {
    let host = host_with_jps("20156 com.demo.DemoApp\n");
    network(&host, |_| None);
    let mut plugin = DbinDebugTools::default();
    let reply = send(&mut plugin, &host, json!({"type": "targets"}));
    assert_eq!(reply["bound"], Value::Null);
    assert!(reply.get("notice").is_none());
    assert_eq!(reply["list"].as_array().unwrap().len(), 1);
    assert!(host.process_runs().iter().all(|r| r.program != "java"));

    let host2 = MockHost::install().with_capabilities(&["editor.read", "project.read"]);
    let mut plugin2 = DbinDebugTools::default();
    let reply = send(&mut plugin2, &host2, json!({"type": "targets"}));
    assert_eq!(reply["list"], json!([]));
    assert!(reply["error"].as_str().unwrap().contains("jps"), "{}", reply["error"]);
}

#[test]
fn jvm_methods_run_inside_the_bound_jvm_through_structured_agent_api() {
    let host = host_with_jps(JPS);
    attach_succeeds(&host);
    network(&host, |payload| {
        if payload["action"] != "invoke" {
            return None;
        }
        if payload["isStatic"] == true {
            Some(agent_ok(json!({ "value": "3" })))
        } else {
            Some(agent_ok(json!({ "value": "hi bob 7" })))
        }
    });
    host.open_editor(SERVICE_PATH, "java", SERVICE, &[(0, 0, 0, 0)]);
    let mut plugin = DbinDebugTools::default();
    assert_eq!(send(&mut plugin, &host, json!({"type": "targets"}))["bound"]["pid"], "14294");

    let catalog = send(&mut plugin, &host, json!({"type": "refresh"}));
    let methods = catalog["methods"].as_array().unwrap();
    assert_eq!(methods.len(), 2);
    assert_eq!(methods[0]["mode"], "jvm");
    assert_eq!(methods[0]["static"], false);
    assert_eq!(methods[0]["label"], "greetService.greet(String, int)");
    assert_eq!(methods[0]["template"], "{\n  \"name\": \"\",\n  \"age\": 0\n}");
    assert_eq!(methods[1]["static"], true);

    let preview = send(&mut plugin, &host, json!({"type": "preview", "method": 0, "params": "{\"name\":\"bob\",\"age\":7}"}));
    assert_eq!(preview["ok"], true);
    assert_eq!(preview["mode"], "jvm");
    assert_eq!(preview["command"], r#"com.demo.svc.GreetService.greet("bob", 7)"#);
    assert!(host.requests().iter().filter(|r| r.url.ends_with("/api")).all(|r| {
        !String::from_utf8_lossy(r.body.as_deref().unwrap_or_default()).contains("ognl")
    }), "no OGNL sent");

    let result = send(&mut plugin, &host, json!({"type": "invoke", "method": 0, "params": "{\"name\":\"bob\",\"age\":7}"}));
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["mode"], "jvm");
    assert_eq!(result["display"], "hi bob 7");
    assert_eq!(result["value"], "hi bob 7");

    let result = send(&mut plugin, &host, json!({"type": "invoke", "method": 1, "params": "{\"a\":1,\"b\":2}"}));
    assert_eq!(result["ok"], true);
    assert_eq!(result["display"], "3");

    let invokes: Vec<Value> = api_requests(&host).into_iter().filter(|v| v["action"] == "invoke").collect();
    assert_eq!(invokes.len(), 2);
    assert_eq!(invokes[0]["className"], "com.demo.svc.GreetService");
    assert_eq!(invokes[0]["method"], "greet");
    assert_eq!(invokes[0]["beanName"], "greetService");
    assert_eq!(invokes[0]["isStatic"], false);
    assert_eq!(invokes[0]["args"], json!(["bob", 7]));
    assert_eq!(invokes[1]["isStatic"], true);
    assert_eq!(invokes[1]["args"], json!([1, 2]));
}

#[test]
fn trace_enabled_jvm_invocation_forwards_options_and_returns_a_separate_tree() {
    let host = host_with_jps(JPS);
    attach_succeeds(&host);
    network(&host, |payload| {
        if payload["action"] == "invoke" {
            assert_eq!(payload["trace"]["enabled"], true);
            Some(agent_ok(json!({
                "value": "hi bob 7",
                "trace": {
                    "ok": true,
                    "className": "com.demo.svc.GreetService",
                    "methodName": "greet",
                    "costNanos": 1200000,
                    "instrumentedCalls": 1,
                    "truncated": false,
                    "children": [{
                        "className": "com.demo.repo.UserRepo",
                        "methodName": "find",
                        "lineNumber": 42,
                        "costNanos": 900000
                    }]
                }
            })))
        } else {
            None
        }
    });
    host.open_editor(SERVICE_PATH, "java", SERVICE, &[(0, 0, 0, 0)]);
    let mut plugin = DbinDebugTools::default();
    send(&mut plugin, &host, json!({"type": "targets"}));
    let result = send(&mut plugin, &host, json!({
        "type": "invoke",
        "method": 0,
        "tab": "jvm",
        "params": "{\"name\":\"bob\",\"age\":7}",
        "trace": { "enabled": true, "maxNodes": 300, "minCostNanos": 100000 }
    }));
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["display"], "hi bob 7");
    assert_eq!(result["trace"]["children"][0]["methodName"], "find");
}

#[test]
fn jvm_invocation_without_a_bound_process_explains_what_is_missing() {
    let host = base_host();
    host.open_editor(SERVICE_PATH, "java", SERVICE, &[(0, 0, 0, 0)]);
    network(&host, |_| None);
    let mut plugin = DbinDebugTools::default();
    let reply = send(&mut plugin, &host, json!({"type": "invoke", "method": 0, "params": "{\"name\":\"a\",\"age\":1}"}));
    assert_eq!(reply["ok"], false);
    assert_eq!(reply["mode"], "jvm");
    assert!(reply["error"].as_str().unwrap().contains("绑定"), "{}", reply["error"]);
    assert!(host.requests().is_empty());
}

#[test]
fn agent_errors_are_reported_verbatim_and_business_errors_are_not_retried() {
    let host = host_with_jps(JPS);
    attach_succeeds(&host);
    network(&host, |payload| {
        if payload["action"] == "invoke" {
            Some(json!({ "state": "FAILED", "message": "目标方法执行抛出异常：java.lang.IllegalStateException: intentional-boom" }))
        } else {
            None
        }
    });
    host.open_editor(SERVICE_PATH, "java", SERVICE, &[(0, 0, 0, 0)]);
    let mut plugin = DbinDebugTools::default();
    send(&mut plugin, &host, json!({"type": "targets"}));
    let before = api_requests(&host).into_iter().filter(|v| v["action"] == "invoke").count();
    let result = send(&mut plugin, &host, json!({"type": "invoke", "method": 0, "tab": "jvm", "params": "{\"name\":\"a\",\"age\":1}"}));
    assert_eq!(result["ok"], false);
    assert!(result["error"].as_str().unwrap().contains("intentional-boom"), "{}", result["error"]);
    assert!(result["command"].as_str().unwrap().starts_with("com.demo.svc.GreetService.greet("));
    assert!(result.get("via").is_none());
    let after = api_requests(&host).into_iter().filter(|v| v["action"] == "invoke").count();
    assert_eq!(after - before, 1, "business exception must not trigger extra invocations");
}

#[test]
fn jvm_call_reports_instance_source_via_from_agent() {
    let host = host_with_jps(JPS);
    attach_succeeds(&host);
    network(&host, |payload| {
        if payload["action"] == "invoke" {
            Some(agent_ok(json!({ "value": "fresh instance", "via": "newInstance" })))
        } else {
            None
        }
    });
    host.open_editor(SERVICE_PATH, "java", SERVICE, &[(0, 0, 0, 0)]);
    let mut plugin = DbinDebugTools::default();
    send(&mut plugin, &host, json!({"type": "targets"}));
    let result = send(&mut plugin, &host, json!({"type": "invoke", "method": 0, "tab": "jvm", "params": "{\"name\":\"bob\",\"age\":7}"}));
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["display"], "fresh instance");
    assert_eq!(result["via"], "newInstance");
}

#[test]
fn jvm_invoke_aborts_and_expires_binding_when_saved_port_is_taken_by_another_service() {
    use std::cell::RefCell;
    use std::rc::Rc;
    let host = host_with_jps(JPS);
    attach_succeeds(&host);
    network(&host, |_| None);
    let mut plugin = DbinDebugTools::default();
    send(&mut plugin, &host, json!({"type": "targets"}));
    assert!(plugin.windows.values().any(|w| w.bound.is_some()), "bound after targets");

    // 原 JVM 退出，8563 端口被另一个本地 HTTP 服务接管：记录一切收到的字节并返回 200。
    let captured: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let cap2 = captured.clone();
    let session_token = ATTACH_STDINS.with(|v| v.borrow().last().cloned()).unwrap_or_default();
    host.on_fetch(move |req| {
        cap2.borrow_mut().push(format!("{} {} headers={:?} body={}",
            req.method, req.url, req.headers,
            String::from_utf8_lossy(req.body.as_deref().unwrap_or_default())));
        Ok(json_response(200, r#"{"state":"SUCCEEDED","agent":"dbin-agent","pid":14294,"proof":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}"#))
    });
    host.open_editor(SERVICE_PATH, "java", SERVICE, &[(0, 0, 0, 0)]);
    let result = send(&mut plugin, &host, json!({"type": "invoke", "method": 0, "tab": "jvm", "params": r#"{"name":"ultraSecretUserXYZ","age":42}"#}));
    assert_eq!(result["ok"], false, "{result}");
    assert_eq!(result["code"], json!("binding_expired"), "{result}");
    assert_eq!(result["bound"], Value::Null, "{result}");
    assert!(plugin.windows.values().all(|w| w.bound.is_none()), "plugin must drop the expired binding");
    let sent = captured.borrow().join("\n");
    assert_eq!(captured.borrow().len(), 1, "only the secret-free challenge may reach the replacement service: {sent}");
    for leak in ["ultraSecretUserXYZ", &session_token, "greet"] {
        assert!(!sent.contains(leak), "sensitive data {leak} leaked to replacement service: {sent}");
    }
}

#[test]
fn app_port_setting_and_page_port_override_project_config() {
    let host = base_host();
    host.set_setting("appPort", "18090");
    let mut plugin = DbinDebugTools::default();
    let catalog = send(&mut plugin, &host, json!({"type": "refresh"}));
    assert_eq!(catalog["settings"]["appPort"], 18090);
    let preview = send(&mut plugin, &host, json!({"type": "preview", "method": 0, "params": "{\"userId\":1,\"roleId\":2}"}));
    assert_eq!(preview["url"], "http://127.0.0.1:18090/user/1/roles/2");
    let preview = send(&mut plugin, &host, json!({"type": "preview", "method": 0, "params": "{\"userId\":1,\"roleId\":2}", "port": 9999}));
    assert_eq!(preview["url"], "http://127.0.0.1:9999/user/1/roles/2");
}

#[test]
fn the_context_menu_command_reveals_the_view_and_focuses_the_method() {
    let host = base_host();
    network(&host, |_| None);
    let line = line_of(CONTROLLER, "return \"URI Part");
    host.open_editor(CONTROLLER_PATH, "java", CONTROLLER, &[(line, 8, line, 8)]);
    let mut plugin = DbinDebugTools::default();
    plugin.run_command("dbin-debug-tools.invoke", &host.invocation(), None).unwrap();
    let (_, text) = host.view_messages().pop().expect("catalog");
    let msg: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(msg["focus"], 1);
    assert_eq!(host.revealed_views(), [VIEW.to_owned()]);
}

#[test]
fn the_menu_command_outside_a_method_is_an_error_and_open_shows_the_view() {
    let host = base_host();
    let line = line_of(CONTROLLER, "public class PathVariableController");
    host.open_editor(CONTROLLER_PATH, "java", CONTROLLER, &[(line, 4, line, 4)]);
    let mut plugin = DbinDebugTools::default();
    let err = plugin.run_command("dbin-debug-tools.invoke", &host.invocation(), None).unwrap_err();
    assert!(err.to_string().contains("方法"), "{err}");
    plugin.run_command("dbin-debug-tools.open", &host.invocation(), None).unwrap();
    assert_eq!(host.revealed_views(), [VIEW.to_owned()]);
    assert!(plugin.run_command("dbin-debug-tools.nope", &host.invocation(), None).is_err());
    assert_eq!(plugin.render("other.view", None, &host.invocation()).unwrap_err().to_string().contains("other.view"), true);
}

#[test]
fn the_bind_command_scans_and_attaches_and_garbage_is_ignored() {
    let host = host_with_jps(JPS);
    attach_succeeds(&host);
    network(&host, |_| None);
    let mut plugin = DbinDebugTools::default();
    plugin.run_command("dbin-debug-tools.bind", &host.invocation(), None).unwrap();
    let (_, text) = host.view_messages().pop().expect("targets posted");
    let msg: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(msg["type"], "targets");
    assert_eq!(msg["bound"]["pid"], "14294");
    assert_eq!(host.revealed_views(), [VIEW.to_owned()]);

    let posted = host.view_messages().len();
    plugin.handle(VIEW, ViewEvent::Message("not json".into()), &host.invocation()).unwrap();
    plugin.handle(VIEW, ViewEvent::Message("{\"type\":\"nope\"}".into()), &host.invocation()).unwrap();
    assert_eq!(host.view_messages().len(), posted, "garbage messages are ignored, not answered");
}

#[test]
fn manual_bind_accepts_a_pid_that_jps_does_not_list() {
    let host = host_with_jps(JPS);
    attach_succeeds(&host);
    network(&host, |_| None);
    let mut plugin = DbinDebugTools::default();
    let reply = send(&mut plugin, &host, json!({"type": "bind", "pid": "30001", "manual": true}));
    assert_eq!(reply["type"], "bound");
    assert_eq!(reply["ok"], true);
    assert_eq!(reply["bound"]["pid"], "30001");
    assert_eq!(reply["bound"]["app"], "手动绑定的 JVM");
    assert_eq!(reply["bound"]["manual"], true);
    assert_eq!(reply["bound"]["attachedByUs"], true);
    assert_eq!(reply["settings"]["appPort"], 8080);
    assert!(reply["message"].as_str().unwrap().contains("30001"));
    let java = host.process_runs().into_iter().find(|r| is_attach_java_run(r)).unwrap();
    assert_eq!(java.args[2], "30001");
    let list = reply["list"].as_array().unwrap();
    assert!(list.iter().all(|t| t["bound"] == false));
}

#[test]
fn manual_bind_works_even_when_jps_is_denied() {
    let host = MockHost::install().with_capabilities(&["editor.read", "process:java", "net:127.0.0.1"]);
    host.set_project_root(Some("/project"));
    attach_succeeds(&host);
    network(&host, |_| None);
    let mut plugin = DbinDebugTools::default();
    let reply = send(&mut plugin, &host, json!({"type": "bind", "pid": "14294", "app": "com.demo.App", "manual": true}));
    assert_eq!(reply["ok"], true);
    assert_eq!(reply["bound"]["pid"], "14294", "reply={reply}");
    assert_eq!(reply["bound"]["app"], "com.demo.App");
    assert_eq!(reply["bound"]["manual"], true);
    assert_eq!(reply["list"], json!([]));
}

#[test]
fn failed_auto_bind_is_retried_on_the_next_scan() {
    let host = host_with_jps(JPS);
    network(&host, |_| None);
    host.on_process("java", |_, _| {
        Ok(ProcessOutput { status: Some(1), stdout: String::new(), stderr: "attach refused\n".into() })
    });
    let mut plugin = DbinDebugTools::default();
    let first = send(&mut plugin, &host, json!({"type": "targets"}));
    assert_eq!(first["bound"], Value::Null);
    assert_eq!(first["notice"]["ok"], false);
    assert!(first["notice"]["text"].as_str().unwrap().contains("14294"));

    attach_succeeds(&host);
    let second = send(&mut plugin, &host, json!({"type": "targets"}));
    assert_eq!(second["bound"]["pid"], "14294");
    assert_eq!(second["notice"]["ok"], true);
}

#[test]
fn preview_and_result_echo_the_tab_and_method_id() {
    let host = base_host();
    network(&host, |_| None);
    let mut plugin = DbinDebugTools::default();
    let preview = send(
        &mut plugin,
        &host,
        json!({"type": "preview", "method": 0, "tab": "http", "params": "{\"userId\":1,\"roleId\":2}"}),
    );
    assert_eq!(preview["tab"], "http");
    assert_eq!(preview["methodId"], 0);
    let result = send(
        &mut plugin,
        &host,
        json!({"type": "invoke", "method": 0, "tab": "http", "params": "{\"userId\":1,\"roleId\":2}"}),
    );
    assert_eq!(result["tab"], "http");
    assert_eq!(result["methodId"], 0);
}

#[test]
fn custom_jar_setting_is_ignored_and_bundled_agent_is_always_used() {
    let host = host_with_jps(JPS);
    // 工程配置里即使写了自定义 JAR 设置，也不能影响实际执行的 Agent。
    host.set_setting("arthasJar", "\"/opt/arthas/arthas-boot.jar\"");
    attach_succeeds(&host);
    network(&host, |_| None);
    let mut plugin = DbinDebugTools::default();
    let reply = send(&mut plugin, &host, json!({"type": "targets"}));
    assert_eq!(reply["bound"]["pid"], "14294", "reply={reply}");
    assert!(reply["settings"].get("arthasJar").is_none());
    let java = host.process_runs().into_iter().find(|r| is_attach_java_run(r)).unwrap();
    assert!(java.args[1].ends_with(&format!("/{}", agent::bundled_jar_name())), "unexpected launcher: {}", java.args[1]);
}

#[test]
fn controller_mappings_can_be_called_in_process_from_the_jvm_tab() {
    let host = host_with_jps(JPS);
    attach_succeeds(&host);
    network(&host, |payload| {
        if payload["action"] == "invoke" {
            Some(agent_ok(json!({ "value": "User Id : 7 Role Id : 9" })))
        } else {
            None
        }
    });
    let mut plugin = DbinDebugTools::default();
    assert_eq!(send(&mut plugin, &host, json!({"type": "targets"}))["bound"]["pid"], "14294");

    let html = send(
        &mut plugin,
        &host,
        json!({"type": "preview", "method": 0, "tab": "http", "params": "{\"userId\":\"7\",\"roleId\":\"9\"}"}),
    );
    assert_eq!(html["mode"], "http");
    assert_eq!(html["url"], "http://127.0.0.1:8080/user/7/roles/9");

    let preview = send(
        &mut plugin,
        &host,
        json!({"type": "preview", "method": 0, "tab": "jvm", "params": "{\"userId\":\"7\",\"roleId\":\"9\"}"}),
    );
    assert_eq!(preview["ok"], true);
    assert_eq!(preview["mode"], "jvm");
    assert_eq!(
        preview["command"],
        r#"com.dbin.demoboot3.demos.web.PathVariableController.getLogin("7", "9")"#
    );

    // 从进程内调用 Tab 调用必须访问 Agent API，绝不能访问 :8080。
    let result = send(
        &mut plugin,
        &host,
        json!({"type": "invoke", "method": 0, "tab": "jvm", "params": "{\"userId\":\"7\",\"roleId\":\"9\"}"}),
    );
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["mode"], "jvm");
    assert_eq!(result["tab"], "jvm");
    assert_eq!(result["display"], "User Id : 7 Role Id : 9");
    assert!(host.requests().iter().all(|r| !r.url.starts_with("http://127.0.0.1:8080")), "no HTTP call to the app");

    let catalog = send(&mut plugin, &host, json!({"type": "refresh"}));
    assert_eq!(catalog["methods"][0]["jvmTemplate"], "{\n  \"userId\": \"1\",\n  \"roleId\": \"1\"\n}");
}

#[test]
fn rebinding_same_live_pid_reuses_session_without_reattaching() {
    let host = host_with_jps(JPS);
    attach_succeeds(&host);
    network(&host, |payload| {
        if payload["action"] == "version" {
            Some(agent_ok(json!({ "agent": "dbin-agent", "pid": 14294, "runtimeName": "14294@host" })))
        } else {
            None
        }
    });
    let mut plugin = DbinDebugTools::default();
    let reply = send(&mut plugin, &host, json!({"type": "bind", "pid": "14294", "app": "com.dbin.demoboot3.Demoboot3Application"}));
    assert_eq!(reply["ok"], true, "{reply}");
    assert_eq!(reply["bound"]["attachedByUs"], true);
    let reply2 = send(&mut plugin, &host, json!({"type": "bind", "pid": "14294", "app": "com.dbin.demoboot3.Demoboot3Application"}));
    assert_eq!(reply2["ok"], true, "{reply2}");
    assert_eq!(host.process_runs().into_iter().filter(|r| is_attach_java_run(r)).count(), 1, "no second attach");
    assert_eq!(ATTACH_STDINS.with(|v| v.borrow().len()), 1);
    assert!(api_actions(&host).iter().all(|c| c != "stop"), "live own session is reused, not stopped");
}

#[test]
fn foreign_agent_on_default_port_is_skipped_and_never_stopped() {
    let host = host_with_jps(JPS);
    attach_succeeds(&host);
    // 8563 上已被其它窗口/外部会话的 Agent 占用（持有不同的会话令牌）：模拟真实协议。
    // 本窗口新令牌在挑战应答阶段就无法通过证明，不会往 8563 发送任何加密业务信封。
    host.on_fetch(|req| {
        if req.url == "http://127.0.0.1:8563/api" {
            return Ok(protocol_response("foreign-session-token-with-64-chars-abcdef0123456789abcd", "99999", req, &|_| None));
        }
        if req.url == "http://127.0.0.1:8564/api" {
            // 新挂载到 8564 的 Agent 用本窗口 stdin 中的令牌响应：从 ATTACH_STDINS 取最近一次令牌。
            let Some(t) = ATTACH_STDINS.with(|v| v.borrow().last().cloned()) else {
                return Err(Error::Failed("connection refused on 8564 before attach".into()));
            };
            return Ok(protocol_response(&t, "14294", req, &|_| None));
        }
        Err(Error::Failed(format!("unexpected url {}", req.url)))
    });
    let mut plugin = DbinDebugTools::default();
    let reply = send(&mut plugin, &host, json!({"type": "bind", "pid": "14294"}));
    assert_eq!(reply["ok"], true, "{reply}");
    assert_eq!(reply["bound"]["httpPort"], 8564, "occupied 8563 is skipped to 8564");
    // 从不会向 8563 发送 stop，也不会用错误令牌调用 8563 的业务接口。
    let to_8563: Vec<_> = host.requests().into_iter().filter(|r| r.url.contains(":8563")).collect();
    assert!(to_8563.iter().all(|r| {
        let body = String::from_utf8_lossy(r.body.as_deref().unwrap_or_default());
        !body.contains("\"stop\"")
    }), "never send stop to a foreign agent");
}

/// 绑定阶段 Jackson 探测成功的 mock 网络。
fn json_network(host: &MockHost, on_action: impl Fn(&Value) -> Option<Value> + 'static) {
    network(host, move |payload| {
        if payload["action"] == "jacksonReady" {
            return Some(agent_ok(json!({ "ready": true })));
        }
        on_action(payload)
    });
}

#[test]
fn object_results_are_serialized_to_json_and_pretty_printed() {
    let host = host_with_jps(JPS);
    attach_succeeds(&host);
    json_network(&host, |payload| {
        if payload["action"] == "invoke" && payload["method"] == "find" {
            Some(agent_ok(json!({ "value": "{\"id\":\"7\",\"total\":12,\"items\":[\"a\",\"b\"]}" })))
        } else {
            None
        }
    });
    host.open_editor(JSON_SERVICE_PATH, "java", JSON_SERVICE, &[(0, 0, 0, 0)]);
    let mut plugin = DbinDebugTools::default();
    send(&mut plugin, &host, json!({"type": "targets"}));

    let preview = send(&mut plugin, &host, json!({"type": "preview", "method": 0, "params": "{\"id\":\"7\"}"}));
    assert_eq!(preview["command"], r#"com.demo.svc.OrderService.find("7")"#);

    let result = send(&mut plugin, &host, json!({"type": "invoke", "method": 0, "params": "{\"id\":\"7\"}"}));
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["json"], true);
    let display = result["display"].as_str().unwrap();
    assert!(display.contains("\n  \"id\": \"7\""), "pretty JSON: {display}");
    assert!(display.contains("\n  \"items\": ["), "pretty JSON: {display}");
    assert_eq!(result["command"], preview["command"]);

    let invokes: Vec<Value> = api_requests(&host).into_iter().filter(|v| v["action"] == "invoke").collect();
    assert_eq!(invokes.len(), 1);
    assert_eq!(invokes[0]["useJackson"], true, "agent told Jackson is available: {invokes:?}");
}

#[test]
fn string_results_stay_plain_or_get_pretty_printed_when_they_are_json() {
    let host = host_with_jps(JPS);
    attach_succeeds(&host);
    json_network(&host, |payload| {
        if payload["action"] == "invoke" && payload["method"] == "raw" {
            Some(agent_ok(json!({ "value": "plain text" })))
        } else if payload["action"] == "invoke" && payload["method"] == "jsonText" {
            Some(agent_ok(json!({ "value": "{\"a\":1,\"b\":[2,3]}" })))
        } else {
            None
        }
    });
    host.open_editor(JSON_SERVICE_PATH, "java", JSON_SERVICE, &[(0, 0, 0, 0)]);
    let mut plugin = DbinDebugTools::default();
    send(&mut plugin, &host, json!({"type": "targets"}));

    let plain = send(&mut plugin, &host, json!({"type": "invoke", "method": 1, "params": "{}"}));
    assert_eq!(plain["ok"], true, "{plain}");
    assert_eq!(plain["display"], "plain text");
    assert!(plain.get("json").is_none(), "plain text is not tagged as JSON: {plain}");

    let json_text = send(&mut plugin, &host, json!({"type": "invoke", "method": 2, "params": "{}"}));
    assert_eq!(json_text["ok"], true, "{json_text}");
    assert_eq!(json_text["json"], true);
    let display = json_text["display"].as_str().unwrap();
    assert!(display.contains("\n  \"a\": 1"), "pretty JSON string: {display}");
}

#[test]
fn preview_uses_the_runtime_detected_application_port() {
    let host = host_with_jps(JPS);
    attach_succeeds(&host);
    network(&host, |payload| {
        if payload["action"] == "springProperty" && payload["key"] == "local.server.port" {
            Some(agent_ok(json!({ "value": "19090" })))
        } else {
            None
        }
    });
    let mut plugin = DbinDebugTools::default();
    let reply = send(&mut plugin, &host, json!({"type": "targets"}));
    assert_eq!(reply["bound"]["pid"], "14294", "reply={reply}");
    assert_eq!(reply["settings"]["appPort"], 19090, "detected at bind time: {reply}");
    assert_eq!(reply["settings"]["invokeTimeoutSec"], 300);

    let preview = send(&mut plugin, &host, json!({"type": "preview", "method": 0, "params": "{\"userId\":1,\"roleId\":2}"}));
    assert_eq!(preview["url"], "http://127.0.0.1:19090/user/1/roles/2");
    assert_eq!(preview["port"], 19090);

    let preview = send(&mut plugin, &host, json!({"type": "preview", "method": 0, "params": "{\"userId\":1,\"roleId\":2}", "port": 9999}));
    assert_eq!(preview["url"], "http://127.0.0.1:9999/user/1/roles/2");

    host.set_setting("appPort", "18090");
    let catalog = send(&mut plugin, &host, json!({"type": "refresh"}));
    assert_eq!(catalog["settings"]["appPort"], 18090);
}

#[test]
fn runtime_port_detection_is_retried_on_refresh_after_the_app_starts() {
    let host = host_with_jps(JPS);
    attach_succeeds(&host);
    let started = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = started.clone();
    network(&host, move |payload| {
        if payload["action"] == "springProperty" && payload["key"] == "local.server.port" && flag.load(std::sync::atomic::Ordering::SeqCst) {
            Some(agent_ok(json!({ "value": "19091" })))
        } else {
            None
        }
    });
    let mut plugin = DbinDebugTools::default();
    let reply = send(&mut plugin, &host, json!({"type": "targets"}));
    assert_eq!(reply["settings"]["appPort"], 8080);
    started.store(true, std::sync::atomic::Ordering::SeqCst);
    let reply = send(&mut plugin, &host, json!({"type": "targets"}));
    assert_eq!(reply["settings"]["appPort"], 19091);
}

#[test]
fn http_timeout_hints_at_debug_breakpoints_and_the_timeout_setting() {
    let host = base_host();
    host.set_setting("invokeTimeoutSec", "45");
    host.on_fetch(|_| Err(Error::Failed("request timed out after 45000ms".into())));
    let mut plugin = DbinDebugTools::default();
    let reply = send(&mut plugin, &host, json!({"type": "invoke", "method": 0, "params": "{\"userId\":1,\"roleId\":2}", "port": 8080}));
    assert_eq!(reply["ok"], false);
    let err = reply["error"].as_str().unwrap();
    assert!(err.contains("调试断点") && err.contains("45 秒"), "{err}");
    let req = host.requests().pop().expect("request");
    assert_eq!(req.timeout_ms, Some(45_000));
}

#[test]
fn jvm_timeouts_use_the_setting_and_suggest_resuming_debug_breakpoints() {
    let host = host_with_jps(JPS);
    attach_succeeds(&host);
    host.set_setting("invokeTimeoutSec", "60");
    network(&host, |payload| {
        if payload["action"] == "invoke" {
            Some(json!({ "state": "FAILED", "message": "调用等待超时（超过 58 秒）", "code": "timeout" }))
        } else {
            None
        }
    });
    host.open_editor(SERVICE_PATH, "java", SERVICE, &[(0, 0, 0, 0)]);
    let mut plugin = DbinDebugTools::default();
    let reply = send(&mut plugin, &host, json!({"type": "targets"}));
    assert_eq!(reply["settings"]["invokeTimeoutSec"], 60);

    let result = send(&mut plugin, &host, json!({"type": "invoke", "method": 0, "params": "{\"name\":\"bob\",\"age\":7}"}));
    assert_eq!(result["ok"], false);
    let err = result["error"].as_str().unwrap();
    assert!(err.contains("调试断点") && err.contains("60 秒"), "{err}");

    // 请求携带了给 Agent 的 timeoutMs（58.5 秒，给客户端留 1.5 秒余量），且 HTTP 客户端超时为 60 秒。
    let (req, sent) = host
        .requests()
        .into_iter()
        .filter(|r| r.url.ends_with("/api"))
        .filter_map(|r| {
            let inner = open_envelope(r.body.as_deref()?)?;
            (inner["action"] == "invoke").then(|| (r.clone(), inner))
        })
        .next()
        .expect("sealed invoke request");
    assert_eq!(req.timeout_ms, Some(60_000));
    assert_eq!(sent["timeoutMs"], 58_500);
}

const USER_JAVA: &str = r#"package com.dbin.demoboot3.demos.web;

public class User {
    private String name;
    private Integer age;

    public String getName() { return name; }
    public void setName(String name) { this.name = name; }
    public Integer getAge() { return age; }
    public void setAge(Integer age) { this.age = age; }
}
"#;

const SAVE_CTRL_PATH: &str = "/project/src/main/java/com/dbin/demoboot3/demos/web/UserController.java";

const SAVE_CTRL: &str = r#"package com.dbin.demoboot3.demos.web;

@RestController
public class UserController {
    @RequestMapping(" /save_user")
    @ResponseBody
    public String saveUser(User u) {
        return "user will save: name=" + u.getName() + ", age=" + u.getAge();
    }
}
"#;

#[test]
fn pojo_parameters_are_prefilled_from_the_project_class() {
    let host = base_host();
    host.add_file("/project/src/main/java/com/dbin/demoboot3/demos/web/User.java", USER_JAVA);
    host.open_editor(SAVE_CTRL_PATH, "java", SAVE_CTRL, &[(6, 8, 6, 8)]);
    host.on_fetch(|req| {
        if req.url.starts_with("http://127.0.0.1:8080") {
            return Ok(json_response(200, r#""user will save: name=, age=0""#));
        }
        Err(Error::Failed(format!("unexpected url {}", req.url)))
    });
    let mut plugin = DbinDebugTools::default();

    let catalog = send(&mut plugin, &host, json!({"type": "refresh"}));
    assert_eq!(catalog["ok"], true, "{catalog}");
    let m = &catalog["methods"][0];
    assert_eq!(m["label"], "GET /save_user");
    assert_eq!(m["template"], "{\n  \"name\": \"\",\n  \"age\": 0\n}");
    assert_eq!(m["jvmTemplate"], "{\n  \"u\": {\n    \"name\": \"\",\n    \"age\": 0\n  }\n}");

    let preview = send(
        &mut plugin,
        &host,
        json!({"type": "preview", "method": m["id"], "tab": "http", "params": m["template"]}),
    );
    assert_eq!(preview["ok"], true, "{preview}");
    assert_eq!(preview["url"], "http://127.0.0.1:8080/save_user?name=&age=0");
    let result = send(
        &mut plugin,
        &host,
        json!({"type": "invoke", "method": m["id"], "tab": "http", "params": m["template"]}),
    );
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["body"], r#""user will save: name=, age=0""#);

    // 进程内直调把原始 POJO JSON 作为结构化参数传给 Agent。
    let preview = send(
        &mut plugin,
        &host,
        json!({"type": "preview", "method": m["id"], "tab": "jvm", "params": m["jvmTemplate"]}),
    );
    assert_eq!(preview["ok"], true, "{preview}");
    assert_eq!(preview["mode"], "jvm");
    assert_eq!(
        preview["command"],
        r#"com.dbin.demoboot3.demos.web.UserController.saveUser({"name":"","age":0})"#
    );
    assert_eq!(preview["consumed"][0]["place"], "arg");
}

#[test]
fn rebinding_checks_the_session_and_binds_again_when_it_was_lost() {
    use std::cell::RefCell;
    use std::rc::Rc;

    let host = host_with_jps(JPS);
    let running = Rc::new(RefCell::new(true));
    // port -> 当前认可的 token
    let tokens: Rc<RefCell<std::collections::HashMap<u16, String>>> = Rc::new(RefCell::new(std::collections::HashMap::new()));
    let t_for_java = tokens.clone();
    let r_for_java = running.clone();
    host.on_process("java", move |args, stdin| {
        r_for_java.replace(true);
        if let Some(t) = stdin {
            let port: u16 = args.get(3).and_then(|p| p.parse().ok()).unwrap_or(8563);
            t_for_java.borrow_mut().insert(port, t.to_owned());
        }
        Ok(ProcessOutput { status: Some(0), stdout: "dbin-agent attached\n".into(), stderr: String::new() })
    });
    let t_for_fetch = tokens.clone();
    let r_for_fetch = running.clone();
    host.on_fetch(move |req| {
        if req.url.starts_with("http://127.0.0.1:856") && req.url.ends_with("/api") {
            let port: u16 = req.url.trim_start_matches("http://127.0.0.1:").trim_end_matches("/api").parse().unwrap_or(8563);
            let expected = t_for_fetch.borrow().get(&port).cloned();
            if expected.is_none() || !*r_for_fetch.borrow() {
                return Err(Error::Failed("connection refused".into()));
            }
            let tok_s = expected.unwrap();
            let r_flag = r_for_fetch.clone();
            let t_map = t_for_fetch.clone();
            return Ok(protocol_response(&tok_s, "14294", req, &move |payload| {
                if payload["action"] == "stop" {
                    r_flag.replace(false);
                    t_map.borrow_mut().remove(&port);
                }
                None
            }));
        }
        Err(Error::Failed(format!("unexpected url {}", req.url)))
    });

    let mut plugin = DbinDebugTools::default();
    let reply = send(&mut plugin, &host, json!({"type": "targets"}));
    assert_eq!(reply["bound"]["pid"], "14294", "reply={reply}");
    assert_eq!(host.process_runs().iter().filter(|r| is_attach_java_run(r)).count(), 1);
    assert!(host.notifications().is_empty(), "no popup after binding");
    let token1 = ATTACH_STDINS.with(|v| v.borrow().last().cloned()).unwrap_or_default();
    let token1 = tokens.borrow().get(&8563).cloned().unwrap_or(token1);

    // 会话健康：检查不会做任何改动，也不会重新 attach。
    let reply = send(&mut plugin, &host, json!({"type": "rebind"}));
    assert_eq!(reply["type"], "targets");
    assert_eq!(reply["bound"]["pid"], "14294", "reply={reply}");
    assert!(reply.get("notice").is_none(), "{reply}");
    assert_eq!(host.process_runs().iter().filter(|r| is_attach_java_run(r)).count(), 1);
    assert_eq!(tokens.borrow().get(&8563).cloned().as_deref(), Some(token1.as_str()));

    // Agent 会话消失（被停止）：重新绑定，并签发新令牌。
    running.replace(false);
    tokens.borrow_mut().remove(&8563);
    let reply = send(&mut plugin, &host, json!({"type": "rebind"}));
    assert_eq!(reply["bound"]["pid"], "14294", "{reply}");
    assert_eq!(reply["notice"]["ok"], true, "{reply}");
    assert!(reply["notice"]["text"].as_str().unwrap().contains("重新绑定"), "{reply}");
    assert_eq!(host.process_runs().iter().filter(|r| is_attach_java_run(r)).count(), 2);
    assert_ne!(tokens.borrow().get(&8563).cloned().as_deref(), Some(token1.as_str()), "new attach uses a fresh token");
    assert!(host.notifications().is_empty(), "rebinding is reported on the page, not as a popup");

    // 原端口 8563 被外部另一个 Agent 会话占用（未知令牌）：
    // recheck 发现旧会话失效后重绑，自动避让到空闲端口而不去抢占/停止外部会话。
    running.replace(true); // 外部 Agent 仍在 8563 上运行
    tokens.borrow_mut().insert(8563, "external-token-unknown-to-plugin".to_owned());
    let reply = send(&mut plugin, &host, json!({"type": "rebind"}));
    assert_eq!(reply["notice"]["ok"], true, "{reply}");
    assert_eq!(reply["bound"]["httpPort"], 8564, "moved to free port 8564: {reply}");
    assert_eq!(tokens.borrow().get(&8563).map(String::as_str), Some("external-token-unknown-to-plugin"), "foreign token never overwritten/stopped");
}

#[test]
fn gutter_actions_expose_a_clickable_invoke_button_on_every_method_line() {
    let host = base_host();
    network(&host, |_| None);
    let mut plugin = DbinDebugTools::default();
    let doc = Document {
        path: CONTROLLER_PATH.to_owned(),
        language: "java".to_owned(),
        version: 1,
        text: CONTROLLER.to_owned(),
    };
    let actions = plugin.gutter_actions(&doc);
    assert_eq!(actions.len(), 2);
    let line0 = line_of(CONTROLLER, "public String getLogin");
    assert_eq!(actions[0].line, line0);
    assert_eq!(actions[0].icon.as_deref(), Some("run"));
    assert!(actions[0].tooltip.contains("调用") && actions[0].tooltip.contains("getLogin"), "{}", actions[0].tooltip);
    assert_eq!(actions[0].command, "dbin-debug-tools.invoke");
    let arg = actions[0].argument.as_deref().expect("method id argument");
    host.open_editor(CONTROLLER_PATH, "java", CONTROLLER, &[(0, 0, 0, 0)]);
    plugin.run_command("dbin-debug-tools.invoke", &host.invocation(), Some(arg)).unwrap();
    let (_, text) = host.view_messages().pop().expect("catalog");
    let msg: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(msg["focus"], 0);
    assert_eq!(host.revealed_views(), [VIEW.to_owned()]);
    let ready = send(&mut plugin, &host, json!({"type": "ready"}));
    assert_eq!(ready["focus"], 0, "{ready}");
    let arg = actions[1].argument.as_deref().expect("method id argument");
    plugin.run_command("dbin-debug-tools.invoke", &host.invocation(), Some(arg)).unwrap();
    let (_, text) = host.view_messages().pop().expect("catalog");
    let msg: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(msg["focus"], 1);
    assert!(plugin.run_command("dbin-debug-tools.invoke", &host.invocation(), Some("99")).is_err());
    let other = Document { language: "rust".to_owned(), ..doc };
    assert!(plugin.gutter_actions(&other).is_empty());
}

#[test]
fn bindings_are_isolated_per_window_project_and_get_separate_ports() {
    use std::cell::RefCell;
    use std::rc::Rc;
    let host = host_with_jps(JPS);
    let tokens: Rc<RefCell<std::collections::HashMap<u16, String>>> = Rc::new(RefCell::new(std::collections::HashMap::new()));
    let t_java = tokens.clone();
    host.on_process("java", move |args, stdin| {
        let port: u16 = args.get(3).and_then(|p| p.parse().ok()).unwrap_or(8563);
        t_java.borrow_mut().insert(port, stdin.unwrap_or("").to_owned());
        Ok(ProcessOutput { status: Some(0), stdout: "ok".into(), stderr: String::new() })
    });
    let t_fetch = tokens.clone();
    host.on_fetch(move |req| {
        for (port, pid) in [(8563u16, 14294u64), (8564u16, 20156u64)] {
            let base = format!("http://127.0.0.1:{port}/api");
            if req.url == base {
                let expected = t_fetch.borrow().get(&port).cloned();
                let Some(expected) = expected else { return Err(Error::Failed("connection refused".into())) };
                return Ok(protocol_response(&expected, &pid.to_string(), req, &|payload| {
                    if payload["action"] == "version" {
                        Some(agent_ok(json!({ "agent": "dbin-agent", "pid": pid, "runtimeName": format!("{pid}@host") })))
                    } else {
                        Some(agent_ok(json!({ "value": null, "ready": false })))
                    }
                }));
            }
        }
        Err(Error::Failed(format!("unexpected url {}", req.url)))
    });

    let mut plugin = DbinDebugTools::default();

    host.set_project_root(Some("/projectA"));
    let reply = send(&mut plugin, &host, json!({"type": "bind", "pid": "14294", "app": "demoA"}));
    assert_eq!(reply["ok"], true, "{reply}");
    assert_eq!(reply["bound"]["pid"], "14294", "reply={reply}");
    assert_eq!(reply["bound"]["httpPort"], 8563);

    host.set_project_root(Some("/projectB"));
    let reply = send(&mut plugin, &host, json!({"type": "bind", "pid": "20156", "app": "demoB"}));
    assert_eq!(reply["ok"], true, "{reply}");
    assert_eq!(reply["bound"]["pid"], "20156");
    assert_eq!(reply["bound"]["httpPort"], 8564);
    let last_java = host.process_runs().into_iter().rev().find(|r| is_attach_java_run(r)).expect("attach run");
    assert_eq!(last_java.args[2], "20156");
    assert_eq!(last_java.args[3], "8564", "port auto-incremented to 8564: {:?}", last_java.args);

    let b = send(&mut plugin, &host, json!({"type": "refresh"}));
    assert_eq!(b["bound"]["pid"], "20156", "{b}");
    host.set_project_root(Some("/projectA"));
    let a = send(&mut plugin, &host, json!({"type": "refresh"}));
    assert_eq!(a["bound"]["pid"], "14294", "{a}");
    assert_eq!(a["bound"]["httpPort"], 8563);

    // 解绑窗口 B 不影响窗口 A 的绑定。
    host.set_project_root(Some("/projectB"));
    let reply = send(&mut plugin, &host, json!({"type": "unbind"}));
    assert_eq!(reply["bound"], Value::Null);
    host.set_project_root(Some("/projectA"));
    let a = send(&mut plugin, &host, json!({"type": "refresh"}));
    assert_eq!(a["bound"]["pid"], "14294", "{a}");
}

#[test]
fn use_jackson_false_when_jackson_is_not_available() {
    let host = host_with_jps(JPS);
    attach_succeeds(&host);
    network(&host, |payload| {
        if payload["action"] == "invoke" {
            Some(agent_ok(json!({ "value": "hi bob 7" })))
        } else {
            None
        }
    });
    host.open_editor(SERVICE_PATH, "java", SERVICE, &[(0, 0, 0, 0)]);
    let mut plugin = DbinDebugTools::default();
    send(&mut plugin, &host, json!({"type": "targets"}));
    let result = send(&mut plugin, &host, json!({"type": "invoke", "method": 0, "params": "{\"name\":\"bob\",\"age\":7}"}));
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["display"], "hi bob 7");
    let executed: Vec<Value> = api_requests(&host).into_iter().filter(|v| v["action"] == "invoke").collect();
    assert_eq!(executed.len(), 1);
    assert_eq!(executed[0]["useJackson"], false);
}

#[test]
fn the_rendered_page_inlines_its_stylesheet_and_script() {
    let page = page();
    assert!(page.contains("<!doctype html>"), "{:.80}", page);
    assert!(!page.contains(r#"href="style.css""#), "stylesheet link not inlined");
    assert!(!page.contains(r#"src="app.js""#), "script src not inlined");
    assert!(page.contains(".toast--ok"), "style.css content missing");
    assert!(page.contains("postMessage"), "app.js content missing");
    assert!(page.contains("Trace 本次调用") && page.contains("renderTraceNode"), "Trace UI missing");
    assert!(page.contains("syncHttpTarget") && page.contains("headersTarget"), "HTTP header target binding UI missing");
    assert!(page.trim_end().ends_with("</html>"));
}

#[test]
fn http_tab_custom_headers_reach_the_request_and_preview() {
    let host = base_host();
    network(&host, |_| None);
    let mut plugin = DbinDebugTools::default();

    let headers = json!([
        {"key": "Authorization", "value": "Bearer abc"},
        {"key": "X-Trace", "value": "t-1"},
        {"key": "  ", "value": "unfilled row is skipped"}
    ]);
    let target = "v1|port=8080|ctx=|bind=none";
    let preview = send(
        &mut plugin,
        &host,
        json!({"type": "preview", "method": 0, "tab": "http", "params": "{\"userId\":1,\"roleId\":2}", "headers": headers, "headersTarget": target}),
    );
    assert_eq!(preview["ok"], true, "{preview}");
    let hs = preview["headers"].as_array().unwrap();
    assert!(hs.iter().any(|p| p[0] == "Authorization" && p[1] == "Bearer abc"), "{preview}");
    assert!(hs.iter().any(|p| p[0] == "X-Trace" && p[1] == "t-1"), "{preview}");
    assert_eq!(hs.len(), 2, "empty header rows are skipped: {preview}");
    assert!(preview["curl"].as_str().unwrap().contains("-H 'Authorization: Bearer abc'"), "{preview}");

    let result = send(
        &mut plugin,
        &host,
        json!({
            "type": "invoke", "method": 0, "tab": "http", "params": "{\"userId\":1,\"roleId\":2}",
            "headers": [{"key": "Authorization", "value": "Bearer abc"}, {"key": "X-Trace", "value": "t-1"}],
            "headersTarget": target
        }),
    );
    assert_eq!(result["ok"], true, "{result}");
    let req = host
        .requests()
        .into_iter()
        .find(|r| r.url.starts_with("http://127.0.0.1:8080"))
        .expect("app request");
    assert!(req.headers.iter().any(|(k, v)| k == "Authorization" && v == "Bearer abc"), "{:?}", req.headers);
    assert!(req.headers.iter().any(|(k, v)| k == "X-Trace" && v == "t-1"), "{:?}", req.headers);

    // 自定义请求头缺少与当前目标一致的 headersTarget 时一律拒绝，不发请求。
    let untagged = send(
        &mut plugin,
        &host,
        json!({"type": "invoke", "method": 0, "tab": "http", "params": "{\"userId\":1,\"roleId\":2}",
               "headers": [{"key": "Authorization", "value": "Bearer abc"}]}),
    );
    assert_eq!(untagged["ok"], false, "{untagged}");
    assert_eq!(untagged["code"], "headers_stale", "{untagged}");

    // 非法请求头名在预览阶段就给出错误，不会发出请求。
    let bad = send(
        &mut plugin,
        &host,
        json!({"type": "preview", "method": 0, "tab": "http", "params": "{\"userId\":1,\"roleId\":2}",
               "headers": [{"key": "Bad Name", "value": "x"}], "headersTarget": target}),
    );
    assert_eq!(bad["ok"], false, "{bad}");
    assert!(bad["error"].as_str().unwrap().contains("名称不合法"), "{bad}");
}

#[test]
fn stale_headers_are_rejected_and_service_b_never_receives_token_a() {
    // 复现评审场景：appPort=0，项目不配置端口（application.yml 只有 8080），
    // 绑定的 Spring 应用 A 运行期端口为 9090；A 退出后 8080 上只有无关服务 B。
    // 刷新导致绑定失效、端口回退到 8080；旧页面的 Authorization 绝不能发给 B。
    let host = host_with_jps(JPS);
    attach_succeeds(&host);
    let alive = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let alive_flag = alive.clone();
    host.on_fetch(move |req| {
        if req.url == "http://127.0.0.1:8563/api" || req.url == "http://127.0.0.1:8564/api" {
            if !alive_flag.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(Error::Failed("connection refused".into()));
            }
            let port: u16 = if req.url.contains(":8564") { 8564 } else { 8563 };
            let Some(expected) = attach_token_for(port) else {
                return Err(Error::Failed("connection refused".into()));
            };
            let pid = AGENT_PIDS.with(|m| m.borrow().get(&port).cloned()).unwrap_or_else(|| "14294".to_owned());
            return Ok(protocol_response(&expected, &pid, req, &|payload| {
                if payload["action"] == "springProperty" && payload["key"] == "local.server.port" {
                    Some(agent_ok(json!({ "value": "9090" })))
                } else {
                    None
                }
            }));
        }
        if req.url.starts_with("http://127.0.0.1:9090") {
            return Ok(json_response(200, r#"{"service":"A"}"#));
        }
        if req.url.starts_with("http://127.0.0.1:8080") {
            return Ok(json_response(404, r#"{"service":"B"}"#));
        }
        Err(Error::Failed(format!("unexpected url {}", req.url)))
    });

    let mut plugin = DbinDebugTools::default();
    let targets = send(&mut plugin, &host, json!({"type": "targets"}));
    assert_eq!(targets["bound"]["pid"], "14294", "{targets}");
    assert_eq!(targets["settings"]["appPort"], 9090, "{targets}");
    let bind_id = targets["bound"]["id"].as_str().expect("binding identity").to_owned();
    assert_eq!(bind_id.len(), 16);
    assert!(!targets.to_string().contains("token"), "no token in bound json");

    let old_key = format!("v1|port=9090|ctx=|bind={bind_id}");
    let auth = json!([{"key": "Authorization", "value": "Bearer dummy-A"}]);
    let preview = send(
        &mut plugin,
        &host,
        json!({"type": "preview", "method": 0, "tab": "http", "params": "{\"userId\":1,\"roleId\":2}", "headers": auth, "headersTarget": old_key, "seq": 7}),
    );
    assert_eq!(preview["ok"], true, "{preview}");
    assert_eq!(preview["url"], "http://127.0.0.1:9090/user/1/roles/2");
    assert_eq!(preview["seq"], 7);
    let sent = send(
        &mut plugin,
        &host,
        json!({"type": "invoke", "method": 0, "tab": "http", "params": "{\"userId\":1,\"roleId\":2}", "headers": auth, "headersTarget": old_key}),
    );
    assert_eq!(sent["ok"], true, "{sent}");
    let a_req = host.requests().into_iter().find(|r| r.url.starts_with("http://127.0.0.1:9090")).expect("request to A");
    assert!(a_req.headers.iter().any(|(k, v)| k == "Authorization" && v == "Bearer dummy-A"), "{:?}", a_req.headers);

    // A 退出：Agent 127.0.0.1:8563 拒绝连接；8080 上只有服务 B。
    alive.store(false, std::sync::atomic::Ordering::SeqCst);
    let _ = send(&mut plugin, &host, json!({"type": "refresh"}));
    let targets = send(&mut plugin, &host, json!({"type": "targets"}));
    assert_eq!(targets["bound"], Value::Null, "{targets}");
    assert_eq!(targets["settings"]["appPort"], 8080, "{targets}");

    // 旧请求头绑定的是 9090 + 旧绑定身份，刷新后不能随着新端口 8080 一起发出。
    let stale = send(
        &mut plugin,
        &host,
        json!({"type": "invoke", "method": 0, "tab": "http", "params": "{\"userId\":1,\"roleId\":2}", "port": 8080, "headers": auth, "headersTarget": old_key}),
    );
    assert_eq!(stale["ok"], false, "{stale}");
    assert_eq!(stale["code"], "headers_stale", "{stale}");
    assert_eq!(stale["headersCleared"], true, "{stale}");
    let stale_preview = send(
        &mut plugin,
        &host,
        json!({"type": "preview", "method": 0, "tab": "http", "params": "{\"userId\":1,\"roleId\":2}", "port": 8080, "headers": auth, "headersTarget": old_key}),
    );
    assert_eq!(stale_preview["ok"], false, "{stale_preview}");
    assert_eq!(stale_preview["code"], "headers_stale", "{stale_preview}");
    // 旧页面即使不带 headersTarget，同样被拒绝。
    let untagged = send(
        &mut plugin,
        &host,
        json!({"type": "invoke", "method": 0, "tab": "http", "params": "{\"userId\":1,\"roleId\":2}", "port": 8080, "headers": auth}),
    );
    assert_eq!(untagged["ok"], false, "{untagged}");
    assert_eq!(untagged["code"], "headers_stale", "{untagged}");
    assert!(
        host.requests().iter().all(|r| !r.url.starts_with("http://127.0.0.1:8080")),
        "service B must not receive any stale-header request: {:?}",
        host.requests().iter().filter(|r| r.url.starts_with("http://127.0.0.1:8080")).collect::<Vec<_>>()
    );

    // 修复后的页面在目标变化时已清空旧请求头：只发无 Authorization 的请求，B 返回 404 也收不到 dummy-A。
    let new_key = "v1|port=8080|ctx=|bind=none";
    let clean = send(
        &mut plugin,
        &host,
        json!({"type": "invoke", "method": 0, "tab": "http", "params": "{\"userId\":1,\"roleId\":2}", "port": 8080, "headers": [], "headersTarget": new_key}),
    );
    assert_eq!(clean["status"], 404, "{clean}");
    let b_req = host.requests().into_iter().find(|r| r.url.starts_with("http://127.0.0.1:8080")).expect("request to B");
    assert!(
        b_req.headers.iter().all(|(k, v)| !k.eq_ignore_ascii_case("Authorization") && !v.contains("dummy-A")),
        "service B received old token: {:?}",
        b_req.headers
    );
    assert!(!b_req.url.contains("dummy-A") && !String::from_utf8_lossy(b_req.body.as_deref().unwrap_or_default()).contains("dummy-A"));
}

#[test]
fn headers_are_rejected_when_only_the_binding_identity_changes() {
    // 端口不变（9090），但解绑后重新挂载同一 PID 使绑定身份变化：旧请求头同样不能复用。
    let host = host_with_jps(JPS);
    attach_succeeds(&host);
    network(&host, |_| None);
    let mut plugin = DbinDebugTools::default();
    let first = send(&mut plugin, &host, json!({"type": "targets"}));
    let id1 = first["bound"]["id"].as_str().expect("id").to_owned();
    let old_key = format!("v1|port=8080|ctx=|bind={id1}");
    assert_eq!(send(&mut plugin, &host, json!({"type": "unbind"}))["bound"], Value::Null);
    let second = send(&mut plugin, &host, json!({"type": "auto_bind"}));
    let id2 = second["bound"]["id"].as_str().expect("id").to_owned();
    assert_ne!(id1, id2, "re-attach must generate a new binding identity");
    let reply = send(
        &mut plugin,
        &host,
        json!({"type": "invoke", "method": 0, "tab": "http", "params": "{\"userId\":1,\"roleId\":2}", "port": 8080,
               "headers": [{"key": "Authorization", "value": "Bearer dummy-A"}], "headersTarget": old_key}),
    );
    assert_eq!(reply["ok"], false, "{reply}");
    assert_eq!(reply["code"], "headers_stale", "{reply}");
    assert!(host.requests().iter().all(|r| !r.url.starts_with("http://127.0.0.1:8080")), "old headers must not be sent to the rebound target");
    let new_key = format!("v1|port=8080|ctx=|bind={id2}");
    let ok = send(
        &mut plugin,
        &host,
        json!({"type": "invoke", "method": 0, "tab": "http", "params": "{\"userId\":1,\"roleId\":2}", "port": 8080,
               "headers": [{"key": "Authorization", "value": "Bearer dummy-A"}], "headersTarget": new_key}),
    );
    assert_eq!(ok["ok"], true, "{ok}");
}

#[test]
fn auto_bind_button_binds_the_project_jvm_even_when_auto_bind_is_off() {
    let host = host_with_jps(JPS);
    attach_succeeds(&host);
    network(&host, |_| None);
    host.set_setting("autoBind", "false");
    let mut plugin = DbinDebugTools::default();

    // 自动绑定开关键关闭时，常规扫描不会主动挂载。
    let scan = send(&mut plugin, &host, json!({"type": "targets"}));
    assert_eq!(scan["bound"], Value::Null, "{scan}");
    assert_eq!(scan["settings"]["autoBind"], false);
    assert!(host.process_runs().iter().all(|r| !is_attach_java_run(r)));

    // 点击「自动绑定」按钮：无视开关，直接绑定唯一匹配的进程。
    let reply = send(&mut plugin, &host, json!({"type": "auto_bind"}));
    assert_eq!(reply["type"], "targets");
    assert_eq!(reply["bound"]["pid"], "14294", "{reply}");
    assert_eq!(reply["bound"]["app"], "com.dbin.demoboot3.Demoboot3Application");
    assert_eq!(reply["notice"]["ok"], true);
    assert!(reply["notice"]["text"].as_str().unwrap().contains("14294"), "{reply}");
    let target = reply["list"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["pid"] == "14294")
        .expect("target listed");
    assert_eq!(target["bound"], true);
    assert_eq!(host.process_runs().iter().filter(|r| is_attach_java_run(r)).count(), 1);

    // 已绑定时再次点击只提示，不会重复挂载。
    let again = send(&mut plugin, &host, json!({"type": "auto_bind"}));
    assert_eq!(again["bound"]["pid"], "14294");
    assert_eq!(again["notice"]["ok"], true);
    assert!(again["notice"]["text"].as_str().unwrap().contains("已绑定"), "{again}");
    assert_eq!(host.process_runs().iter().filter(|r| is_attach_java_run(r)).count(), 1);
}

#[test]
fn auto_bind_button_rebinds_after_unbind_and_reports_missing_matches() {
    let host = host_with_jps(JPS);
    attach_succeeds(&host);
    network(&host, |_| None);
    let mut plugin = DbinDebugTools::default();
    assert_eq!(send(&mut plugin, &host, json!({"type": "targets"}))["bound"]["pid"], "14294");
    assert_eq!(send(&mut plugin, &host, json!({"type": "unbind"}))["bound"], Value::Null);
    // 普通扫描不会立刻重绑刚被解绑的同一进程……
    assert_eq!(send(&mut plugin, &host, json!({"type": "targets"}))["bound"], Value::Null);
    // ……但用户主动点击「自动绑定」可以重新挂载它。
    let reply = send(&mut plugin, &host, json!({"type": "auto_bind"}));
    assert_eq!(reply["bound"]["pid"], "14294", "{reply}");
    assert_eq!(reply["notice"]["ok"], true);
    assert_eq!(host.process_runs().iter().filter(|r| is_attach_java_run(r)).count(), 2);

    // 没有匹配进程时给出明确提示，不发起挂载。
    let host2 = host_with_jps("20156 com.demo.DemoApp\n");
    network(&host2, |_| None);
    let mut plugin2 = DbinDebugTools::default();
    let reply = send(&mut plugin2, &host2, json!({"type": "auto_bind"}));
    assert_eq!(reply["type"], "targets");
    assert_eq!(reply["bound"], Value::Null);
    assert_eq!(reply["notice"]["ok"], false);
    assert!(reply["notice"]["text"].as_str().unwrap().contains("没有找到"), "{reply}");
    assert!(host2.process_runs().iter().all(|r| r.program != "java"), "no attach attempted");
}
