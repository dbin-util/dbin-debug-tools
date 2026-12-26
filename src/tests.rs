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
14391 /Users/dbin/project/plugin/arthas-boot.jar\n\
20156 com.demo.DemoApp\n\
20995 jdk.jcmd/sun.tools.jps.Jps -lvm\n";

fn line_of(src: &str, needle: &str) -> u32 {
    src.lines().position(|l| l.contains(needle)).expect(needle) as u32
}

fn base_host() -> MockHost {
    arthas::test_clear_extractor_calls();
    // mock 的 fs 目录由已声明的 fs.read/fs.write 授权或已有子文件推断：测试里预声明运行时目录授权，
    // 让模拟提取器写入模拟产物；真实宿主中目录由 Java 校验器在磁盘上创建。
    let pre = MockHost::install();
    let runtime_fs_read = format!("fs.read:{}/{}", openidea_plugin::host::fs::plugin_dir().unwrap(), arthas::runtime_dir_name());
    let mut caps: Vec<&str> = CAPS.to_vec();
    caps.push(runtime_fs_read.as_str());
    let host = pre.with_capabilities(&caps);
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

fn attach_succeeds(host: &MockHost, already: bool) {
    host.on_process("java", move |_, _| {
        let out = if already {
            "[INFO] Process 14294 already using port 3658\n[INFO] The target process already listen port 3658, skip attach.\n"
        } else {
            "[INFO] Try to attach process 14294\n[INFO] Attach process 14294 success.\n"
        };
        Ok(ProcessOutput { status: Some(0), stdout: out.to_owned(), stderr: String::new() })
    });
}

fn json_response(status: u16, body: &str) -> HttpResponse {
    HttpResponse {
        status,
        headers: vec![("Content-Type".to_owned(), "application/json".to_owned())],
        body: body.as_bytes().to_vec(),
    }
}

/// 响应 Arthas HTTP API（version / stop / 自定义 ognl 结果）
/// 以及 :8080 上的示例应用。
fn network(host: &MockHost, on_command: impl Fn(&str) -> Option<String> + 'static) {
    host.on_fetch(move |req| {
        if req.url == "http://127.0.0.1:8563/api" {
            let raw = String::from_utf8_lossy(req.body.as_deref().unwrap_or_default()).to_string();
            let payload: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
            let command = payload["command"].as_str().unwrap_or("").to_owned();
            let reply = if command == "version" {
                json!({ "state": "SUCCEEDED", "body": { "jobStatus": "TERMINATED", "results": [
                    { "type": "version", "version": "4.3.6" }, { "statusCode": 0, "type": "status" }
                ]}})
            } else if command == "stop" {
                json!({ "state": "SUCCEEDED", "body": { "jobStatus": "TERMINATED", "results": [
                    { "statusCode": 0, "type": "status" }
                ]}})
            } else if let Some(reply) = on_command(&command) {
                return Ok(json_response(200, &reply));
            } else if command.contains("getEnvironment().getProperty(") {
                json!({ "state": "SUCCEEDED", "body": { "jobStatus": "TERMINATED", "results": [
                    { "type": "vmtool", "value": "null" }, { "statusCode": 0, "type": "status" }
                ]}})
            } else {
                json!({ "state": "SUCCEEDED", "body": { "jobStatus": "TERMINATED", "results": [
                    { "type": "ognl", "value": "@String[hi bob 7]" }, { "statusCode": 0, "type": "status" }
                ]}})
            };
            return Ok(json_response(200, &reply.to_string()));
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

fn api_commands(host: &MockHost) -> Vec<String> {
    host.requests()
        .iter()
        .filter(|r| r.url.ends_with("/api"))
        .filter_map(|r| {
            let raw = String::from_utf8_lossy(r.body.as_deref()?).to_string();
            serde_json::from_str::<Value>(&raw).ok().and_then(|v| v["command"].as_str().map(str::to_owned))
        })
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
    // 工程信号会送达页面：构建名、主类、端口。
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
    // 在没有编辑器的情况下重新安装：MockHost 没有「关闭编辑器」，
// 所以要获得空编辑器只能新建 mock。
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

    // 非法 JSON 作为预览错误返回，而不是 panic 或发起请求。
    let reply = send(&mut plugin, &host, json!({"type": "preview", "method": 0, "params": "{bad", "port": 8080}));
    assert_eq!(reply["ok"], false);
    assert!(reply["error"].as_str().unwrap().contains("JSON"));
    // 缺失路径变量会给出解释。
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
    // mock 中 :8080 没有服务监听 → fetch 失败。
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
    attach_succeeds(&host, false);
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

    // 先 jps -lvm，再 java -jar ... --attach-only，然后 API 探测。
    let runs = host.process_runs();
    assert_eq!(runs[0].program, "jps");
    assert_eq!(runs[0].args, ["-lvm"]);
    let java = runs.iter().find(|r| is_attach_java_run(r)).unwrap();
    // 内置 Arthas 启动器会写入插件数据目录，
// 并以绝对路径传给 java。
    assert_eq!(java.args[0], "-jar");
    assert!(
        java.args[1].ends_with(&format!("/{}", arthas::bundled_jar_name())),
        "unexpected jar path {}",
        java.args[1]
    );
    // 挂载必须显式指定内置运行时目录与回环监听地址，防止 arthas-boot 联网下载远程版本。
    assert_eq!(java.args[2], "14294");
    assert_eq!(java.args[3], "--arthas-home");
    let runtime_home = &java.args[4];
    assert!(runtime_home.ends_with(&format!("/{}", arthas::runtime_dir_name())), "{runtime_home}");
    assert!(runtime_home.contains("arthas-runtime-4.3.6"), "{runtime_home}");
    assert_eq!(
        java.args[5..],
        ["--target-ip", "127.0.0.1", "--telnet-port", "3658", "--http-port", "8563", "--attach-only"]
    );
    assert!(!java.args.iter().any(|a| a == "--use-version" || a == "--repo-mirror" || a.contains("aliyun")));
    // 运行时提取工具调用在插件私有目录执行，参数全部来自固定常量与私有目录。
    let extract_calls = arthas::test_extractor_calls();
    assert!(!extract_calls.is_empty());
    for ec in &extract_calls {
        assert_eq!(ec[0], "-cp");
        assert_eq!(ec[2], "ExtractArthasCore");
        assert_eq!(ec[6], arthas::BUNDLED_CORE_SHA256);
        for p in [&ec[1], &ec[3], &ec[4], &ec[5]] {
            assert!(!p.starts_with("/project"), "extractor path must not be project-scoped: {p}");
        }
    }
    // 探测会检查配置的端口（version），并询问该端口属于哪个 JVM，
// 然后才把它当作已有会话。
    let commands = api_commands(&host);
    assert!(commands.iter().any(|c| c == "version"));
    assert!(commands.iter().any(|c| c.starts_with("ognl '@java.lang.management.ManagementFactory@getRuntimeMXBean().getName()'")));
}

#[test]
fn jvm_argument_port_overrides_the_project_config() {
    let host = host_with_jps("14294 com.dbin.demoboot3.Demoboot3Application -Dserver.port=18081 -Dserver.servlet.context-path=/v2\n");
    attach_succeeds(&host, false);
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
fn refreshing_does_not_rebind_and_unbinding_stops_only_our_agent() {
    let host = host_with_jps(JPS);
    attach_succeeds(&host, false);
    network(&host, |_| None);
    let mut plugin = DbinDebugTools::default();
    assert_eq!(send(&mut plugin, &host, json!({"type": "targets"}))["bound"]["pid"], "14294");
    assert_eq!(send(&mut plugin, &host, json!({"type": "targets"}))["bound"]["pid"], "14294");
    assert_eq!(host.process_runs().iter().filter(|r| is_attach_java_run(r)).count(), 1, "no second attach");
    assert!(api_commands(&host).iter().all(|c| c != "stop"));

    let reply = send(&mut plugin, &host, json!({"type": "unbind"}));
    assert_eq!(reply["type"], "bound");
    assert_eq!(reply["bound"], Value::Null);
    assert!(api_commands(&host).iter().any(|c| c == "stop"));

    // 用户刚解绑后，同一个 PID 不会立刻再次自动绑定。
    let reply = send(&mut plugin, &host, json!({"type": "targets"}));
    assert_eq!(reply["bound"], Value::Null);
    assert_eq!(host.process_runs().iter().filter(|r| is_attach_java_run(r)).count(), 1);
}

#[test]
fn unbinding_leaves_a_users_own_arthas_session_running() {
    let host = host_with_jps(JPS);
    attach_succeeds(&host, true); // arthas-boot 提示：已在监听，跳过 attach
    network(&host, |_| None);
    let mut plugin = DbinDebugTools::default();
    let reply = send(&mut plugin, &host, json!({"type": "targets"}));
    assert_eq!(reply["bound"]["pid"], "14294", "reply={reply}");
    assert_eq!(reply["bound"]["attachedByUs"], false);
    let reply = send(&mut plugin, &host, json!({"type": "unbind"}));
    assert_eq!(reply["bound"], Value::Null);
    assert!(api_commands(&host).iter().all(|c| c != "stop"), "never stop an agent we did not start");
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
        Ok(ProcessOutput { status: Some(1), stdout: "[ERROR] attach failed: not permitted\n".into(), stderr: String::new() })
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

    // 没有 process:jps 权限时列表为空并显示原因。
    let host2 = MockHost::install().with_capabilities(&["editor.read", "project.read"]);
    let mut plugin2 = DbinDebugTools::default();
    let reply = send(&mut plugin2, &host2, json!({"type": "targets"}));
    assert_eq!(reply["list"], json!([]));
    assert!(reply["error"].as_str().unwrap().contains("jps"), "{}", reply["error"]);
}

#[test]
fn ognl_methods_run_inside_the_bound_jvm_through_the_arthas_api() {
    let host = host_with_jps(JPS);
    attach_succeeds(&host, false);
    network(&host, |command| {
        if command.starts_with("vmtool") && command.contains("greet") {
            Some(json!({ "state": "SUCCEEDED", "body": { "jobStatus": "TERMINATED", "results": [
                { "type": "vmtool", "value": "@String[hi bob 7]" }, { "statusCode": 0, "type": "status" }
            ]}}).to_string())
        } else if command.starts_with("ognl") {
            Some(json!({ "state": "SUCCEEDED", "body": { "jobStatus": "TERMINATED", "results": [
                { "type": "ognl", "value": "@Integer[3]" }, { "statusCode": 0, "type": "status" }
            ]}}).to_string())
        } else {
            None
        }
    });
    host.open_editor(SERVICE_PATH, "java", SERVICE, &[(0, 0, 0, 0)]);
    let mut plugin = DbinDebugTools::default();
    assert_eq!(send(&mut plugin, &host, json!({"type": "targets"}))["bound"]["pid"], "14294");

    let catalog = send(&mut plugin, &host, json!({"type": "refresh"}));
    let methods = catalog["methods"].as_array().unwrap();
    assert_eq!(methods.len(), 2);
    assert_eq!(methods[0]["mode"], "ognl");
    assert_eq!(methods[0]["static"], false);
    assert_eq!(methods[0]["label"], "greetService.greet(String, int)");
    assert_eq!(methods[0]["template"], "{\n  \"name\": \"\",\n  \"age\": 0\n}");
    assert_eq!(methods[1]["static"], true);

    let preview = send(&mut plugin, &host, json!({"type": "preview", "method": 0, "params": "{\"name\":\"bob\",\"age\":7}"}));
    assert_eq!(preview["ok"], true);
    assert_eq!(preview["mode"], "ognl");
    assert_eq!(
        preview["command"],
        r#"vmtool --action getInstances --className com.demo.svc.GreetService --limit 1 --express 'instances[0].greet("bob", 7)'"#
    );

    let result = send(&mut plugin, &host, json!({"type": "invoke", "method": 0, "params": "{\"name\":\"bob\",\"age\":7}"}));
    assert_eq!(result["ok"], true);
    assert_eq!(result["mode"], "ognl");
    assert_eq!(result["display"], "hi bob 7");
    assert_eq!(result["value"], "@String[hi bob 7]");

    let result = send(&mut plugin, &host, json!({"type": "invoke", "method": 1, "params": "{\"a\":1,\"b\":2}"}));
    assert_eq!(result["ok"], true);
    assert_eq!(result["display"], "3");
    let commands = api_commands(&host);
    assert!(commands.iter().any(|c| c == r#"vmtool --action getInstances --className com.demo.svc.GreetService --limit 1 --express 'instances[0].greet("bob", 7)'"#));
    assert!(commands.iter().any(|c| c == "ognl '@com.demo.svc.GreetService@add(1, 2)'"));
}

#[test]
fn ognl_invocation_without_a_bound_process_explains_what_is_missing() {
    let host = base_host();
    host.open_editor(SERVICE_PATH, "java", SERVICE, &[(0, 0, 0, 0)]);
    network(&host, |_| None);
    let mut plugin = DbinDebugTools::default();
    let reply = send(&mut plugin, &host, json!({"type": "invoke", "method": 0, "params": "{\"name\":\"a\",\"age\":1}"}));
    assert_eq!(reply["ok"], false);
    assert_eq!(reply["mode"], "ognl");
    assert!(reply["error"].as_str().unwrap().contains("绑定"), "{}", reply["error"]);
    assert!(host.requests().is_empty());
}

#[test]
fn arthas_errors_are_reported_verbatim() {
    let host = host_with_jps(JPS);
    attach_succeeds(&host, false);
    network(&host, |command| {
        if command.starts_with("vmtool") || command.starts_with("ognl '") {
            Some(json!({ "state": "SUCCEEDED", "body": { "jobStatus": "TERMINATED", "results": [
                { "type": "status", "statusCode": -1, "message": "Can not find class by class name: com.demo.svc.GreetService." }
            ]}}).to_string())
        } else {
            None
        }
    });
    host.open_editor(SERVICE_PATH, "java", SERVICE, &[(0, 0, 0, 0)]);
    let mut plugin = DbinDebugTools::default();
    send(&mut plugin, &host, json!({"type": "targets"}));
    let result = send(&mut plugin, &host, json!({"type": "invoke", "method": 0, "params": "{\"name\":\"a\",\"age\":1}"}));
    assert_eq!(result["ok"], false);
    assert!(result["error"].as_str().unwrap().contains("Can not find class"), "{}", result["error"]);
    assert!(result["command"].as_str().unwrap().starts_with("vmtool"));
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
    // 消息中显式指定的端口（面板输入）优先级最高。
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
    attach_succeeds(&host, false);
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
    attach_succeeds(&host, false);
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
    // 列表仍显示扫描到的进程，但没有标记为已绑定。
    let list = reply["list"].as_array().unwrap();
    assert!(list.iter().all(|t| t["bound"] == false));
}

#[test]
fn manual_bind_works_even_when_jps_is_denied() {
    let pre = MockHost::install();
    let runtime_fs_read = format!("fs.read:{}/{}", openidea_plugin::host::fs::plugin_dir().unwrap(), arthas::runtime_dir_name());
    let host = pre.with_capabilities(&["editor.read", "process:java", "net:127.0.0.1", runtime_fs_read.as_str()]);
    host.set_project_root(Some("/project"));
    attach_succeeds(&host, false);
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

    // JVM 现在已就绪：下次扫描会再次尝试同一个 PID。
    attach_succeeds(&host, false);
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
fn arthas_jar_setting_is_ignored_and_bundled_launcher_is_always_used() {
    let host = host_with_jps(JPS);
    // 工程配置里即使写了自定义 JAR，也不能影响实际执行的启动器。
    host.set_setting("arthasJar", "\"/opt/arthas/arthas-boot.jar\"");
    attach_succeeds(&host, false);
    network(&host, |_| None);
    let mut plugin = DbinDebugTools::default();
    let reply = send(&mut plugin, &host, json!({"type": "targets"}));
    assert_eq!(reply["bound"]["pid"], "14294", "reply={reply}");
    assert!(reply["settings"].get("arthasJar").is_none());
    let java = host.process_runs().into_iter().find(|r| is_attach_java_run(r)).unwrap();
    assert!(
        java.args[1].ends_with(&format!("/{}", arthas::bundled_jar_name())),
        "unexpected launcher: {}",
        java.args[1]
    );
    assert_ne!(java.args[1], "/opt/arthas/arthas-boot.jar");
}


fn arthas_ok(value: &str) -> String {
    json!({ "state": "SUCCEEDED", "body": { "jobStatus": "TERMINATED", "results": [
        { "type": "vmtool", "value": value }, { "statusCode": 0, "type": "status" }
    ]}}).to_string()
}

fn arthas_fail(message: &str) -> String {
    json!({ "state": "SUCCEEDED", "body": { "jobStatus": "TERMINATED", "results": [
        { "type": "status", "statusCode": -1, "message": message }
    ]}}).to_string()
}

#[test]
fn controller_mappings_can_be_called_through_arthas_from_the_arthas_tab() {
    let host = host_with_jps(JPS);
    attach_succeeds(&host, false);
    network(&host, |_| None);
    let mut plugin = DbinDebugTools::default();
    assert_eq!(send(&mut plugin, &host, json!({"type": "targets"}))["bound"]["pid"], "14294");

    // 同一方法、不同 Tab → 使用不同的调用模式。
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
        json!({"type": "preview", "method": 0, "tab": "arthas", "params": "{\"userId\":\"7\",\"roleId\":\"9\"}"}),
    );
    assert_eq!(preview["ok"], true);
    assert_eq!(preview["mode"], "ognl");
    assert_eq!(
        preview["command"],
        r#"vmtool --action getInstances --className com.dbin.demoboot3.demos.web.PathVariableController --limit 1 --express 'instances[0].getLogin("7", "9")'"#
    );

    // 从 Arthas Tab 调用必须访问 Arthas API，绝不能访问 :8080。
    let result = send(
        &mut plugin,
        &host,
        json!({"type": "invoke", "method": 0, "tab": "arthas", "params": "{\"userId\":\"7\",\"roleId\":\"9\"}"}),
    );
    assert_eq!(result["ok"], true);
    assert_eq!(result["mode"], "ognl");
    assert_eq!(result["tab"], "arthas");
    assert!(host.requests().iter().all(|r| !r.url.starts_with("http://127.0.0.1:8080")), "no HTTP call to the app");

    // 方法列表也为映射方法提供 OGNL 模板。
    let catalog = send(&mut plugin, &host, json!({"type": "refresh"}));
    assert_eq!(catalog["methods"][0]["ognlTemplate"], "{\n  \"userId\": \"1\",\n  \"roleId\": \"1\"\n}");
}

#[test]
fn missing_class_or_empty_instances_fall_back_to_the_spring_context_bean() {
    let host = host_with_jps(JPS);
    attach_succeeds(&host, false);
    network(&host, |command| {
        if command.contains("org.springframework.context.ApplicationContext") {
            Some(arthas_ok("@String[from spring bean]"))
        } else if command.contains("className com.demo.svc.GreetService") {
            Some(arthas_fail("Can not find class by class name: com.demo.svc.GreetService."))
        } else {
            None
        }
    });
    host.open_editor(SERVICE_PATH, "java", SERVICE, &[(0, 0, 0, 0)]);
    let mut plugin = DbinDebugTools::default();
    send(&mut plugin, &host, json!({"type": "targets"}));

    let result = send(&mut plugin, &host, json!({"type": "invoke", "method": 0, "tab": "arthas", "params": "{\"name\":\"bob\",\"age\":7}"}));
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["display"], "from spring bean");
    assert_eq!(result["via"], "springBean");
    assert!(result.get("viaSpring").is_none());
    assert!(result["command"].as_str().unwrap().contains("ApplicationContext"));
    assert!(result["command"].as_str().unwrap().contains(r#"getBean("greetService")"#));
    let commands = api_commands(&host);
    assert!(commands.iter().any(|c| c.contains("ApplicationContext") && c.contains(r#"getBean("greetService")"#)));
}

#[test]
fn empty_instance_array_triggers_the_spring_fallback() {
    let host = host_with_jps(JPS);
    attach_succeeds(&host, false);
    network(&host, |command| {
        if command.contains("className com.demo.svc.GreetService") {
            if command.contains("--express") {
                Some(arthas_fail("Failed to execute ognl, exception message: java.lang.ArrayIndexOutOfBoundsException, please check $HOME/logs/arthas/arthas.log for more details."))
            } else {
                Some(arthas_ok("@GreetService[][isEmpty=true;size=0]"))
            }
        } else if command.contains("ApplicationContext") {
            Some(arthas_ok("@String[from context]"))
        } else {
            None
        }
    });
    host.open_editor(SERVICE_PATH, "java", SERVICE, &[(0, 0, 0, 0)]);
    let mut plugin = DbinDebugTools::default();
    send(&mut plugin, &host, json!({"type": "targets"}));
    let result = send(&mut plugin, &host, json!({"type": "invoke", "method": 0, "tab": "arthas", "params": "{\"name\":\"bob\",\"age\":7}"}));
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["display"], "from context");
    assert_eq!(result["via"], "springBean");
}

#[test]
fn non_spring_class_falls_back_to_a_fresh_instance() {
    let host = host_with_jps(JPS);
    attach_succeeds(&host, false);
    network(&host, |command| {
        if command.contains("className com.demo.svc.GreetService") {
            Some(arthas_fail("Can not find class by class name: com.demo.svc.GreetService."))
        } else if command.contains("createBean(") {
            Some(arthas_ok("@String[fresh instance]"))
        } else if command.contains("ApplicationContext") {
            Some(arthas_fail("No qualifying bean of type 'com.demo.svc.GreetService' available"))
        } else {
            None
        }
    });
    host.open_editor(SERVICE_PATH, "java", SERVICE, &[(0, 0, 0, 0)]);
    let mut plugin = DbinDebugTools::default();
    send(&mut plugin, &host, json!({"type": "targets"}));

    let result = send(&mut plugin, &host, json!({"type": "invoke", "method": 0, "tab": "arthas", "params": "{\"name\":\"bob\",\"age\":7}"}));
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["display"], "fresh instance");
    assert_eq!(result["via"], "newInstance");
    let command = result["command"].as_str().unwrap();
    assert!(command.contains("getAutowireCapableBeanFactory().createBean("), "{command}");
    assert!(command.contains(r#"@java.lang.Class@forName("com.demo.svc.GreetService", true, #c.getClassLoader())"#), "{command}");
    assert!(command.ends_with(r#".greet("bob", 7))'"#), "{command}");
    let commands = api_commands(&host);
    let bean_attempts = commands.iter().filter(|c| c.contains("getBean(")).count();
    assert_eq!(bean_attempts, 2, "name + type bean lookups before constructing: {commands:?}");
}

#[test]
fn all_fallbacks_failing_explains_what_was_tried() {
    let host = host_with_jps(JPS);
    attach_succeeds(&host, false);
    network(&host, |command| {
        if command.contains("className com.demo.svc.GreetService") {
            Some(arthas_fail("Can not find class by class name: com.demo.svc.GreetService."))
        } else if command.contains("createBean(") {
            Some(arthas_fail("BeanInstantiationException: no default constructor"))
        } else if command.contains("ApplicationContext") {
            Some(arthas_fail("No qualifying bean of type 'com.demo.svc.GreetService' available"))
        } else if command.starts_with("ognl '") {
            Some(arthas_fail("java.lang.InstantiationException: no default constructor"))
        } else {
            None
        }
    });
    host.open_editor(SERVICE_PATH, "java", SERVICE, &[(0, 0, 0, 0)]);
    let mut plugin = DbinDebugTools::default();
    send(&mut plugin, &host, json!({"type": "targets"}));
    let result = send(&mut plugin, &host, json!({"type": "invoke", "method": 0, "tab": "arthas", "params": "{\"name\":\"bob\",\"age\":7}"}));
    assert_eq!(result["ok"], false);
    let error = result["error"].as_str().unwrap();
    assert!(error.contains("Can not find class by class name"), "{error}");
    assert!(error.contains("新建实例"), "{error}");
    assert!(error.contains("no default constructor"), "{error}");
    assert!(result.get("via").is_none());
}

#[test]
fn method_exception_with_live_instances_is_not_retried_through_spring() {
    let host = host_with_jps(JPS);
    attach_succeeds(&host, false);
    network(&host, |command| {
        if command.contains("className com.demo.svc.GreetService") {
            if command.contains("--express") {
                Some(arthas_fail("Failed to execute ognl, exception message: java.lang.ArrayIndexOutOfBoundsException: Index 5 out of bounds for length 2"))
            } else {
                Some(arthas_ok("@GreetService[][isEmpty=false;size=1]"))
            }
        } else {
            None
        }
    });
    host.open_editor(SERVICE_PATH, "java", SERVICE, &[(0, 0, 0, 0)]);
    let mut plugin = DbinDebugTools::default();
    send(&mut plugin, &host, json!({"type": "targets"}));
    let result = send(&mut plugin, &host, json!({"type": "invoke", "method": 0, "tab": "arthas", "params": "{\"name\":\"bob\",\"age\":7}"}));
    assert_eq!(result["ok"], false);
    assert!(result["error"].as_str().unwrap().contains("Index 5"), "{}", result["error"]);
    assert!(
        api_commands(&host).iter().all(|c| !(c.contains("ApplicationContext") && c.contains("getBean("))),
        "must not re-invoke via Spring"
    );
}

#[test]
fn binding_a_process_with_our_arthas_port_takes_the_session_over() {
    let host = host_with_jps(JPS);
    attach_succeeds(&host, false);
    network(&host, |command| {
        if command.contains("getRuntimeMXBean") {
            Some(json!({ "state": "SUCCEEDED", "body": { "jobStatus": "TERMINATED", "results": [
                { "type": "ognl", "value": "@String[14294@host]" }, { "statusCode": 0, "type": "status" }
            ]}}).to_string())
        } else {
            None
        }
    });
    let mut plugin = DbinDebugTools::default();
    let reply = send(&mut plugin, &host, json!({"type": "bind", "pid": "14294", "app": "com.dbin.demoboot3.Demoboot3Application"}));
    assert_eq!(reply["ok"], true, "{reply}");
    assert_eq!(reply["bound"]["attachedByUs"], true);
    assert_eq!(reply["bound"]["tookOver"], true);
    assert!(reply["message"].as_str().unwrap().contains("抢占"), "{}", reply["message"]);
    let commands = api_commands(&host);
    assert!(commands.iter().any(|c| c == "stop"), "old session must be stopped");
    let java = host.process_runs().into_iter().find(|r| is_attach_java_run(r)).expect("fresh attach");
    assert_eq!(java.args[2], "14294");
}

#[test]
fn refusal_when_the_port_belongs_to_another_jvm() {
    let host = host_with_jps(JPS);
    attach_succeeds(&host, false);
    network(&host, |command| {
        if command.contains("getRuntimeMXBean") {
            Some(json!({ "state": "SUCCEEDED", "body": { "jobStatus": "TERMINATED", "results": [
                { "type": "ognl", "value": "@String[99999@host]" }, { "statusCode": 0, "type": "status" }
            ]}}).to_string())
        } else {
            None
        }
    });
    let mut plugin = DbinDebugTools::default();
    let reply = send(&mut plugin, &host, json!({"type": "bind", "pid": "14294"}));
    assert_eq!(reply["ok"], false);
    let msg = reply["message"].as_str().unwrap();
    assert!(msg.contains("99999") && msg.contains("14294"), "{msg}");
    assert!(host.process_runs().iter().all(|r| r.program != "java"), "no attach when the port is someone else's");
    assert!(api_commands(&host).iter().all(|c| c != "stop"), "never stop another JVM's Arthas");
}


/// 绑定阶段的 Jackson 探测成功的 mock 网络，
/// 用于验证 OGNL 调用走 JSON 序列化版本。
fn json_network(
    host: &MockHost,
    on_command: impl Fn(&str) -> Option<String> + 'static,
) {
    network(host, move |command| {
        if command.contains(r#"forName("com.fasterxml.jackson.databind.ObjectMapper", true, instances[0].getClassLoader()).getName()"#) {
            return Some(arthas_ok("@String[com.fasterxml.jackson.databind.ObjectMapper]"));
        }
        on_command(command)
    });
}

#[test]
fn object_results_are_serialized_to_json_and_pretty_printed() {
    let host = host_with_jps(JPS);
    attach_succeeds(&host, false);
    json_network(&host, |command| {
        if command.contains("writeValueAsString(#r)") && command.contains("find(") {
            Some(arthas_ok(r#"@String[{"id":"7","total":12,"items":["a","b"]}]"#))
        } else {
            None
        }
    });
    host.open_editor(JSON_SERVICE_PATH, "java", JSON_SERVICE, &[(0, 0, 0, 0)]);
    let mut plugin = DbinDebugTools::default();
    send(&mut plugin, &host, json!({"type": "targets"}));

    // 预览仍然显示普通、可读的命令。
    let preview = send(&mut plugin, &host, json!({"type": "preview", "method": 0, "params": "{\"id\":\"7\"}"}));
    assert_eq!(
        preview["command"],
        r#"vmtool --action getInstances --className com.demo.svc.OrderService --limit 1 --express 'instances[0].find("7")'"#
    );

    let result = send(&mut plugin, &host, json!({"type": "invoke", "method": 0, "params": "{\"id\":\"7\"}"}));
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["json"], true);
    let display = result["display"].as_str().unwrap();
    assert!(display.contains("\n  \"id\": \"7\""), "pretty JSON: {display}");
    assert!(display.contains("\n  \"items\": ["), "pretty JSON: {display}");
    assert_eq!(result["command"], preview["command"], "result shows the logical command, not the wrapper");

    let commands = api_commands(&host);
    let executed = commands.iter().find(|c| c.contains("find(")).expect("invoke command");
    assert!(executed.contains("writeValueAsString(#r)"), "{executed}");
    assert!(executed.contains("registerModules"), "{executed}");
}

#[test]
fn string_results_stay_plain_or_get_pretty_printed_when_they_are_json() {
    let host = host_with_jps(JPS);
    attach_succeeds(&host, false);
    json_network(&host, |command| {
        if command.contains(r#"instances[0].raw()"#) {
            Some(arthas_ok("@String[plain text]"))
        } else if command.contains(r#"instances[0].jsonText()"#) {
            Some(arthas_ok(r#"@String[{"a":1,"b":[2,3]}]"#))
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
    attach_succeeds(&host, false);
    network(&host, |command| {
        if command.contains(r#"getProperty("local.server.port")"#) {
            Some(arthas_ok("@String[19090]"))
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

    // 消息中显式指定的端口（用户输入）仍然优先。
    let preview = send(&mut plugin, &host, json!({"type": "preview", "method": 0, "params": "{\"userId\":1,\"roleId\":2}", "port": 9999}));
    assert_eq!(preview["url"], "http://127.0.0.1:9999/user/1/roles/2");

    // appPort 设置非零时优先于运行期探测。
    host.set_setting("appPort", "18090");
    let catalog = send(&mut plugin, &host, json!({"type": "refresh"}));
    assert_eq!(catalog["settings"]["appPort"], 18090);
}

#[test]
fn runtime_port_detection_is_retried_on_refresh_after_the_app_starts() {
    let host = host_with_jps(JPS);
    attach_succeeds(&host, false);
    let started = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = started.clone();
    network(&host, move |command| {
        if command.contains(r#"getProperty("local.server.port")"#) && flag.load(std::sync::atomic::Ordering::SeqCst) {
            Some(arthas_ok("@String[19091]"))
        } else {
            None
        }
    });
    let mut plugin = DbinDebugTools::default();
    let reply = send(&mut plugin, &host, json!({"type": "targets"}));
    // 绑定成功时 Web 服务器尚未启动：回退到工程配置。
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
fn arthas_timeouts_use_the_setting_and_suggest_resuming_debug_breakpoints() {
    let host = host_with_jps(JPS);
    attach_succeeds(&host, false);
    host.set_setting("invokeTimeoutSec", "60");
    network(&host, |command| {
        if command.contains("greet(") {
            Some(json!({
                "state": "INTERRUPTED",
                "message": "The job is exceeded time limit, force interrupt",
                "body": { "jobStatus": "RUNNING", "timeExpired": true }
            }).to_string())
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

    // 请求携带了 execTimeout，因此 Arthas 自身等待约 58.5 秒，而不是默认的 30 秒。
    let body = host
        .requests()
        .into_iter()
        .filter_map(|r| String::from_utf8(r.body?).ok())
        .find(|b| b.contains("greet("))
        .expect("invoke request");
    let sent: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(sent["execTimeout"], 58_500);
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
    assert_eq!(m["ognlTemplate"], "{\n  \"u\": {\n    \"name\": \"\",\n    \"age\": 0\n  }\n}");

    // 使用预填模板的 HTTP 调用可以正常工作。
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

    // Arthas 直接调用把 POJO JSON 转成针对工程类的 Jackson readValue 调用
// （package 从 User.java 读取）。
    let preview = send(
        &mut plugin,
        &host,
        json!({"type": "preview", "method": m["id"], "tab": "arthas", "params": m["ognlTemplate"]}),
    );
    assert_eq!(preview["ok"], true, "{preview}");
    let expr = preview["expression"].as_str().unwrap();
    assert!(expr.starts_with("instances[0].saveUser((#poL = instances[0].getClass().getClassLoader()"), "{expr}");
    assert!(expr.contains(r#"@java.lang.Class@forName("com.fasterxml.jackson.databind.ObjectMapper", true, #poL)"#), "{expr}");
    assert!(expr.contains(r#"@java.lang.Class@forName("com.dbin.demoboot3.demos.web.User", true, #poL)"#), "{expr}");
    assert!(expr.contains(r#"readValue("{\"name\":\"\",\"age\":0}""#), "{expr}");
    assert_eq!(preview["command"].as_str().unwrap().matches('\'').count(), 2, "{preview}");
}

#[test]
fn rebinding_checks_the_session_and_binds_again_when_it_was_lost() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    let host = host_with_jps(JPS);
    let running = Arc::new(AtomicBool::new(true));
    let owner: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let run = running.clone();
    host.on_process("java", move |_, _| {
        run.store(true, Ordering::SeqCst);
        Ok(ProcessOutput {
            status: Some(0),
            stdout: "[INFO] Attach process 14294 success.\n".into(),
            stderr: String::new(),
        })
    });
    let run = running.clone();
    let own = owner.clone();
    host.on_fetch(move |req| {
        if req.url == "http://127.0.0.1:8563/api" {
            let raw = String::from_utf8_lossy(req.body.as_deref().unwrap_or_default()).to_string();
            let payload: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
            let command = payload["command"].as_str().unwrap_or("").to_owned();
            if command == "stop" {
                run.store(false, Ordering::SeqCst);
                return Ok(json_response(200, &arthas_ok("@String[stopped]")));
            }
            if !run.load(Ordering::SeqCst) {
                return Err(Error::Failed("connection refused".into()));
            }
            if command.contains("getRuntimeMXBean") {
                let current = own.lock().unwrap().clone();
                if let Some(name) = current {
                    return Ok(json_response(200, &arthas_ok(&format!("@String[{name}]"))));
                }
            }
            return Ok(json_response(200, &json!({ "state": "SUCCEEDED", "body": { "jobStatus": "TERMINATED", "results": [
                { "type": "version", "version": "4.3.6" }, { "statusCode": 0, "type": "status" }
            ]}}).to_string()));
        }
        Err(Error::Failed(format!("unexpected url {}", req.url)))
    });

    let mut plugin = DbinDebugTools::default();
    let reply = send(&mut plugin, &host, json!({"type": "targets"}));
    assert_eq!(reply["bound"]["pid"], "14294", "reply={reply}");
    assert_eq!(host.process_runs().iter().filter(|r| is_attach_java_run(r)).count(), 1);
    // 绑定不得弹出 IDE 通知；由页面显示提示。
    assert!(host.notifications().is_empty(), "no popup after binding");

    // 会话健康：检查不会做任何改动，也不会重新 attach。
    *owner.lock().unwrap() = Some("14294@host".to_owned());
    let reply = send(&mut plugin, &host, json!({"type": "rebind"}));
    assert_eq!(reply["type"], "targets");
    assert_eq!(reply["bound"]["pid"], "14294", "reply={reply}");
    assert!(reply.get("notice").is_none(), "{reply}");
    assert_eq!(host.process_runs().iter().filter(|r| is_attach_java_run(r)).count(), 1);

    // Arthas 会话消失（被解绑 / 在别处停止）：重新绑定。
    running.store(false, Ordering::SeqCst);
    *owner.lock().unwrap() = None;
    let reply = send(&mut plugin, &host, json!({"type": "rebind"}));
    assert_eq!(reply["bound"]["pid"], "14294", "{reply}");
    assert_eq!(reply["notice"]["ok"], true, "{reply}");
    assert!(reply["notice"]["text"].as_str().unwrap().contains("重新绑定"), "{reply}");
    assert_eq!(host.process_runs().iter().filter(|r| is_attach_java_run(r)).count(), 2);
    assert!(host.notifications().is_empty(), "rebinding is reported on the page, not as a popup");

    // 我们的端口被其他 JVM 的 Arthas 抢占：报告冲突。
    *owner.lock().unwrap() = Some("99999@host".to_owned());
    let reply = send(&mut plugin, &host, json!({"type": "rebind"}));
    assert_eq!(reply["bound"], Value::Null, "{reply}");
    assert_eq!(reply["notice"]["ok"], false, "{reply}");
    let text = reply["notice"]["text"].as_str().unwrap();
    assert!(text.contains("99999") && text.contains("14294"), "{text}");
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
    // 点击行号列按钮会以精确的方法 id 运行插件自己声明的命令，
// 与光标位置无关。
    assert_eq!(actions[0].command, "dbin-debug-tools.invoke");
    let arg = actions[0].argument.as_deref().expect("method id argument");
    host.open_editor(CONTROLLER_PATH, "java", CONTROLLER, &[(0, 0, 0, 0)]);
    plugin.run_command("dbin-debug-tools.invoke", &host.invocation(), Some(arg)).unwrap();
    let (_, text) = host.view_messages().pop().expect("catalog");
    let msg: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(msg["focus"], 0);
    assert_eq!(host.revealed_views(), [VIEW.to_owned()]);
    // 面板尚未挂载时发出的方法列表会被丢弃；
// focus 会保留到页面首次请求方法列表。
    let ready = send(&mut plugin, &host, json!({"type": "ready"}));
    assert_eq!(ready["focus"], 0, "{ready}");
    // 第二个按钮聚焦第二个方法。
    let arg = actions[1].argument.as_deref().expect("method id argument");
    plugin.run_command("dbin-debug-tools.invoke", &host.invocation(), Some(arg)).unwrap();
    let (_, text) = host.view_messages().pop().expect("catalog");
    let msg: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(msg["focus"], 1);
    // 失效的 id 会报错，而不是悄悄调用其他方法。
    assert!(plugin.run_command("dbin-debug-tools.invoke", &host.invocation(), Some("99")).is_err());
    let other = Document { language: "rust".to_owned(), ..doc };
    assert!(plugin.gutter_actions(&other).is_empty());
}

#[test]
fn bindings_are_isolated_per_window_project_and_get_separate_ports() {
    let host = host_with_jps(JPS);
    attach_succeeds(&host, false);
    // 8563（PID 14294）和 8564（PID 20156）上各有一个 Arthas agent。
    host.on_fetch(move |req| {
        for (port, pid) in [(8563u16, "14294"), (8564u16, "20156")] {
            let base = format!("http://127.0.0.1:{port}/api");
            if req.url == base {
                let raw = String::from_utf8_lossy(req.body.as_deref().unwrap_or_default()).to_string();
                let payload: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
                let command = payload["command"].as_str().unwrap_or("").to_owned();
                if command == "stop" {
                    return Ok(json_response(200, &arthas_ok("@String[stopped]")));
                }
                if command.contains("getRuntimeMXBean") {
                    return Ok(json_response(200, &arthas_ok(&format!("@String[{pid}@host]"))));
                }
                return Ok(json_response(200, &json!({ "state": "SUCCEEDED", "body": { "jobStatus": "TERMINATED", "results": [
                    { "type": "version", "version": "4.3.6" }, { "statusCode": 0, "type": "status" }
                ]}}).to_string()));
            }
        }
        Err(Error::Failed(format!("unexpected url {}", req.url)))
    });

    let mut plugin = DbinDebugTools::default();

    // 窗口 A（工程 /projectA）在默认端口绑定 PID 14294。
    host.set_project_root(Some("/projectA"));
    let reply = send(&mut plugin, &host, json!({"type": "bind", "pid": "14294", "app": "demoA"}));
    assert_eq!(reply["ok"], true, "{reply}");
    assert_eq!(reply["bound"]["pid"], "14294", "reply={reply}");
    assert_eq!(reply["bound"]["httpPort"], 8563);

    // 窗口 B（工程 /projectB）绑定另一个 PID；由于窗口 A 的 agent 占用 8563，
// 它会自动选用下一组空闲端口。
    host.set_project_root(Some("/projectB"));
    let reply = send(&mut plugin, &host, json!({"type": "bind", "pid": "20156", "app": "demoB"}));
    assert_eq!(reply["ok"], true, "{reply}");
    assert_eq!(reply["bound"]["pid"], "20156");
    assert_eq!(reply["bound"]["httpPort"], 8564);
    let last_java = host.process_runs().into_iter().rev().find(|r| is_attach_java_run(r)).expect("attach run");
    let args = last_java.args.join(" ");
    assert!(args.contains("--http-port 8564"), "{args}");
    assert!(args.contains("--telnet-port 3659"), "{args}");

    // 每个窗口仍然只看到自己的绑定。
    let b = send(&mut plugin, &host, json!({"type": "refresh"}));
    assert_eq!(b["bound"]["pid"], "20156", "{b}");
    host.set_project_root(Some("/projectA"));
    let a = send(&mut plugin, &host, json!({"type": "refresh"}));
    assert_eq!(a["bound"]["pid"], "14294", "{a}");
    assert_eq!(a["bound"]["httpPort"], 8563);

    // 解绑窗口 B 不会影响窗口 A 的绑定。
    host.set_project_root(Some("/projectB"));
    let reply = send(&mut plugin, &host, json!({"type": "unbind"}));
    assert_eq!(reply["bound"], Value::Null);
    host.set_project_root(Some("/projectA"));
    let a = send(&mut plugin, &host, json!({"type": "refresh"}));
    assert_eq!(a["bound"]["pid"], "14294", "{a}");
}

#[test]
fn json_probe_failure_keeps_the_plain_commands() {
    let host = host_with_jps(JPS);
    attach_succeeds(&host, false);
    // 默认 mock 对两次 Jackson 探测都返回 "@String[hi bob 7]" → 不具备 JSON 序列化条件。
    network(&host, |command| {
        if command.contains("greet(") {
            Some(arthas_ok("@String[hi bob 7]"))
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
    let executed = api_commands(&host).into_iter().find(|c| c.contains("greet(")).unwrap();
    assert_eq!(
        executed,
        r#"vmtool --action getInstances --className com.demo.svc.GreetService --limit 1 --express 'instances[0].greet("bob", 7)'"#
    );
}

#[test]
fn the_rendered_page_inlines_its_stylesheet_and_script() {
    // webview/index.html 以相对路径引用 style.css 和 app.js
// （Web 视图正是这样从包目录加载它们）；Views::render 返回内联后的同一页面，
// 作为单份自包含 HTML 文档。
    let page = page();
    assert!(page.contains("<!doctype html>"), "{:.80}", page);
    assert!(!page.contains(r#"href="style.css""#), "stylesheet link not inlined");
    assert!(!page.contains(r#"src="app.js""#), "script src not inlined");
    assert!(page.contains(".toast--ok"), "style.css content missing");
    assert!(page.contains("postMessage"), "app.js content missing");
    assert!(page.trim_end().ends_with("</html>"));
}
