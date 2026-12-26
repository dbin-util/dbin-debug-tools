//! 插件无需询问用户就知道的工程信息：构建名、主类，以及
//! `application.properties` 或 `application.yml` 中的 HTTP 端口 / context path。
//! 这些信号用来把运行中的 JVM（`jps -lvm`）匹配到当前工程。

use openidea_plugin::Project;

#[derive(Clone, Debug, Default)]
pub struct ProjectInfo {
    pub root: String,
    /// artifactId / rootProject.name / 目录名。
    pub name: String,
    /// 全限定主类名（能从源码中读到时）。
    pub main_class: String,
    pub package: String,
    /// 配置的 server 端口；未找到时为 0（调用方回退到 8080）。
    pub port: u16,
    /// 不带尾部斜杠的 context path；根路径时为空字符串。
    pub context_path: String,
}

impl ProjectInfo {
    pub fn detect(project: &Project) -> Self {
        let root = project.root().unwrap_or_default();
        let mut info = ProjectInfo { root: root.clone(), ..Self::default() };
        info.name = build_name(project, &root);
        if let Some((pkg, class)) = main_class(project) {
            info.package = pkg;
            info.main_class = class;
        }
        let cfg = ServerConfig::load(project, &root);
        info.port = cfg.port;
        info.context_path = cfg.context_path;
        info
    }

    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "root": self.root,
            "name": self.name,
            "mainClass": self.main_class,
            "package": self.package,
            "port": if self.port == 0 { serde_json::Value::Null } else { serde_json::json!(self.port) },
            "contextPath": self.context_path,
        })
    }
}

/// 从工程 Spring 配置中读取的 server 端口 / context path。
#[derive(Default)]
struct ServerConfig {
    port: u16,
    context_path: String,
}

impl ServerConfig {
    /// 按 Spring Boot 的方式读取 `server.port` / `server[.servlet].context-path`：
/// 先读 `bootstrap.*` 和 `application.*`，再读当前激活 profile 的文件
/// （`application-{profile}.yml`，profile 来自 bootstrap/application 或某个
/// `.properties` 文件的 `spring.profiles.active`）。profile 专用配置覆盖基础文件；
/// 同时兼容 Spring Boot 1.x（`server.context-path`）和 2.x+（`server.servlet.context-path`）的键名。
    fn load(project: &Project, root: &str) -> Self {
        let files = config_files(project, root);
        let mut out = ServerConfig::default();
        for dir in config_dirs(&files) {
            let mut base: Vec<(String, String)> = Vec::new();
            for name in ["bootstrap.properties", "bootstrap.yml", "bootstrap.yaml", "application.properties", "application.yml", "application.yaml"] {
                if let Some(entries) = files.get(&format!("{dir}{name}")) {
                    base.extend(entries.clone());
                }
            }
            let mut profiles = profiles_from(&base);
            if profiles.is_empty() {
                profiles.push("default".to_owned());
            }
            for (k, v) in &base {
                out.apply(k, v);
            }
            for profile in profiles {
                for ext in ["properties", "yml", "yaml"] {
                    if let Some(entries) = files.get(&format!("{dir}application-{profile}.{ext}")) {
                        for (k, v) in entries {
                            out.apply(k, v);
                        }
                    }
                }
            }
        }
        out
    }

    fn apply(&mut self, key: &str, value: &str) {
        let value = unwrap_placeholder(value.trim().trim_matches(|c| c == '"' || c == '\''));
        match key {
            "server.port" => {
                if let Ok(port) = value.trim().parse::<u16>() {
                    if port > 0 {
                        self.port = port;
                    }
                }
            }
            "server.servlet.context-path" | "server.context-path" => {
                self.context_path = normalise_context(&value);
            }
            _ => {}
        }
    }
}

/// `spring.profiles.active` / `spring.profiles.include` 中列出的 profile。
fn profiles_from(entries: &[(String, String)]) -> Vec<String> {
    let mut out = Vec::new();
    for (k, v) in entries {
        if k == "spring.profiles.active" || k == "spring.profiles.include" {
            for part in v.split(',') {
                let name = unwrap_placeholder(part.trim().trim_matches(|c| c == '"' || c == '\''));
                let name = name.trim();
                if !name.is_empty() && !name.contains("${") && !name.contains('@') && !out.iter().any(|p| p == name) {
                    out.push(name.to_owned());
                }
            }
        }
    }
    out
}

/// 工程资源目录下所有 `bootstrap*` / `application*` 配置文件，
/// 键为相对工程根目录的 `<dir>/<file>`。
fn config_files(project: &Project, root: &str) -> std::collections::BTreeMap<String, Vec<(String, String)>> {
    let mut rels: Vec<String> = Vec::new();
    let push = |rel: String, rels: &mut Vec<String>| {
        if !rels.contains(&rel) {
            rels.push(rel);
        }
    };
    for ext in ["properties", "yml", "yaml"] {
        for name in ["application", "bootstrap"] {
            for dir in ["src/main/resources/", "src/main/resources/config/"] {
                push(format!("{dir}{name}.{ext}"), &mut rels);
            }
            for sub in ["src/main/resources", "src/main/resources/config"] {
                for glob_ext in [ext] {
                    let pattern = format!("**/{sub}/application*.{glob_ext}");
                    for abs in project.find_files(&pattern, 40).unwrap_or_default() {
                        if let Some(rel) = relative_to(&abs, root) {
                            push(rel, &mut rels);
                        }
                    }
                    let pattern = format!("**/{sub}/bootstrap*.{glob_ext}");
                    for abs in project.find_files(&pattern, 20).unwrap_or_default() {
                        if let Some(rel) = relative_to(&abs, root) {
                            push(rel, &mut rels);
                        }
                    }
                }
            }
        }
    }
    let mut out = std::collections::BTreeMap::new();
    for rel in rels {
        let Ok(text) = project.read_file(&rel) else { continue };
        let entries = if rel.ends_with(".properties") { parse_properties(&text) } else { parse_yml(&text) };
        out.insert(rel, entries);
    }
    out
}

fn relative_to(abs: &str, root: &str) -> Option<String> {
    let abs = abs.replace('\\', "/");
    let root = root.replace('\\', "/");
    let root = root.trim_end_matches('/');
    abs.strip_prefix(&format!("{root}/")).or_else(|| abs.strip_prefix(root)).map(|s| s.trim_start_matches('/').to_owned())
}

/// 包含配置文件的资源目录，排序保证根模块的 `src/main/resources` 最后应用
/// （覆盖嵌套模块的默认值）。
fn config_dirs(files: &std::collections::BTreeMap<String, Vec<(String, String)>>) -> Vec<String> {
    let mut dirs: Vec<String> = files
        .keys()
        .filter_map(|k| k.rfind('/').map(|i| k[..=i].to_owned()))
        .collect();
    dirs.sort_by_key(|d| std::cmp::Reverse(d.len()));
    dirs.dedup();
    dirs
}

/// `server.port: ${PORT:8080}` → `8080`；普通值原样返回。
fn unwrap_placeholder(value: &str) -> String {
    match (value.find("${"), value.rfind('}')) {
        (Some(_), Some(end)) => {
            let inner = &value[2..end];
            inner.rsplit_once(':').map(|(_, default)| default).unwrap_or(inner).to_owned()
        }
        _ => value.to_owned(),
    }
}

fn xml_tag(text: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = text.find(&open)? + open.len();
    let end = start + text[start..].find(&close)?;
    let value = text[start..end].trim();
    (!value.is_empty()).then(|| value.to_owned())
}

/// `/api/` → `/api`，`api` → `/api`，`/` → ``。
pub fn normalise_context(path: &str) -> String {
    let trimmed = path.trim().trim_matches('/');
    if trimmed.is_empty() {
        String::new()
    } else {
        format!("/{trimmed}")
    }
}

fn build_name(project: &Project, root: &str) -> String {
    if let Ok(pom) = project.read_file("pom.xml") {
        if let Some(name) = pom_artifact_id(&pom) {
            return name;
        }
    }
    for file in ["settings.gradle.kts", "settings.gradle", "build.gradle.kts", "build.gradle"] {
        if let Ok(text) = project.read_file(file) {
            if let Some(name) = gradle_name(&text) {
                return name;
            }
        }
    }
    root.rsplit(['/', '\\']).next().unwrap_or("").to_owned()
}

/// 工程的 `<artifactId>`，跳过 `<parent>`（父工程 id 不是我们的）。
pub fn pom_artifact_id(pom: &str) -> Option<String> {
    let mut cleaned = pom.to_owned();
    while let Some(start) = cleaned.find("<parent>") {
        let Some(len) = cleaned[start..].find("</parent>") else { break };
        cleaned.replace_range(start..start + len + "</parent>".len(), "");
    }
    let start = cleaned.find("<artifactId>")?;
    let rest = &cleaned[start + "<artifactId>".len()..];
    let value = rest.split('<').next()?.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

fn gradle_name(text: &str) -> Option<String> {
    for line in text.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("rootProject.name") {
            if let Some(rest) = rest.trim_start().strip_prefix('=') {
                let name = rest.trim().trim_matches(|c| c == '"' || c == '\'' || c == ' ');
                if !name.is_empty() {
                    return Some(name.to_owned());
                }
            }
        }
    }
    None
}

/// 从源文件读取 `package a.b;`。
pub fn package_of(text: &str) -> String {
    for line in text.lines().take(64) {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("package ") {
            let name = rest.trim().trim_end_matches(';').trim();
            if !name.is_empty() {
                return name.to_owned();
            }
        }
    }
    String::new()
}

/// 在工程的 Java 文件中查找应用主类。`pom.xml` 的 `<start-class>` / `<mainClass>`
/// 优先（对 Spring Boot 构建是权威值）；否则优先检查名为 `*Application`、`*App`、
/// `*Server`、`*Main`、`*Starter` 的文件，并优先选择带
/// `@SpringBootApplication` / `@SpringBootConfiguration` 注解的类。
fn main_class(project: &Project) -> Option<(String, String)> {
    if let Ok(pom) = project.read_file("pom.xml") {
        for tag in ["start-class", "mainClass"] {
            if let Some(class) = xml_tag(&pom, tag).filter(|c| !c.contains("${") && c.contains('.')) {
                let package = class.rsplit_once('.').map(|(p, _)| p.to_owned()).unwrap_or_default();
                return Some((package, class));
            }
        }
    }
    let mut candidates: Vec<String> = Vec::new();
    let push_all = |files: Vec<String>, candidates: &mut Vec<String>| {
        for f in files {
            if !candidates.contains(&f) {
                candidates.push(f);
            }
        }
    };
    for pattern in [
        "**/*Application.java",
        "**/*App.java",
        "**/*Server.java",
        "**/*Main.java",
        "**/*Starter.java",
        "**/*Bootstrap.java",
    ] {
        push_all(project.find_files(pattern, 40).unwrap_or_default(), &mut candidates);
    }
    let known = candidates.len();
    let all = project.find_files("**/*.java", 800).unwrap_or_default();
    for path in all {
        if !candidates.contains(&path) {
            candidates.push(path);
        }
    }
    let mut first_main: Option<(String, String)> = None;
    for (index, path) in candidates.iter().enumerate() {
        // 优先文件名全部扫描；其余文件最多读 120 个，
// 避免大工程仅为打开面板就读完所有源码。
        if index >= known + 120 {
            break;
        }
        let Ok(text) = project.read_file(path) else { continue };
        if !(text.contains("static void main(") || text.contains("static void main (")) {
            continue;
        }
        let stem = path.rsplit(['/', '\\']).next().unwrap_or("").trim_end_matches(".java");
        if stem.is_empty() {
            continue;
        }
        let pkg = package_of(&text);
        let class = if pkg.is_empty() { stem.to_owned() } else { format!("{pkg}.{stem}") };
        let annotated = text.contains("@SpringBootApplication") || text.contains("@SpringBootConfiguration");
        if annotated {
            return Some((pkg, class));
        }
        if first_main.is_none() {
            first_main = Some((pkg, class));
        }
    }
    first_main
}

/// `.properties` 文件中的 `key=value` / `key: value` 行。
pub fn parse_properties(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with('!') {
            continue;
        }
        let Some(pos) = line.find(['=', ':']) else { continue };
        let key = line[..pos].trim().to_owned();
        let value = line[pos + 1..].trim().to_owned();
        if !key.is_empty() {
            out.push((key, value));
        }
    }
    out
}

/// 展平 `application.yml` 的简单映射写法：嵌套键用点号连接，去掉注释，忽略列表。
/// 对 `server.port` 和 `server.servlet.context-path` 已经足够；
/// 完整的 YAML 解析器代码量远超本插件所需。
pub fn parse_yml(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut stack: Vec<(usize, String)> = Vec::new();
    for raw in text.lines() {
        let line = strip_comment(raw);
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed == "---" || trimmed.starts_with('-') {
            continue;
        }
        let indent = line.len() - line.trim_start().len();
        let Some(colon) = find_key_colon(trimmed) else { continue };
        let key = trimmed[..colon].trim().trim_matches(|c| c == '"' || c == '\'');
        let rest = trimmed[colon + 1..].trim();
        if key.is_empty() {
            continue;
        }
        while stack.last().is_some_and(|(i, _)| *i >= indent) {
            stack.pop();
        }
        if rest.is_empty() {
            stack.push((indent, key.to_owned()));
            continue;
        }
        let mut full = String::new();
        for (_, parent) in &stack {
            full.push_str(parent);
            full.push('.');
        }
        full.push_str(key);
        let value = rest.trim_matches(|c| c == '"' || c == '\'');
        // `port: ${PORT:8080}` → 冒号后的默认值（如果存在）。
        let value = match (value.find("${"), value.rfind('}')) {
            (Some(_), Some(end)) => {
                let inner = &value[2..end];
                inner.rsplit_once(':').map(|(_, default)| default).unwrap_or(inner).to_owned()
            }
            _ => value.to_owned(),
        };
        out.push((full, value));
    }
    out
}

fn strip_comment(line: &str) -> String {
    let mut out = String::new();
    let mut quote: Option<char> = None;
    for c in line.chars() {
        match (quote, c) {
            (None, '#') => break,
            (None, '"' | '\'') => {
                quote = Some(c);
                out.push(c);
            }
            (Some(q), c) if c == q => {
                quote = None;
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    out
}

fn find_key_colon(s: &str) -> Option<usize> {
    let mut quote: Option<char> = None;
    for (i, c) in s.char_indices() {
        match (quote, c) {
            (None, '"' | '\'') => quote = Some(c),
            (Some(q), c) if c == q => quote = None,
            (None, ':') => return Some(i),
            _ => {}
        }
    }
    None
}

/// 从 JVM 启动参数中读取 `-Dserver.port=8081` / `--server.port=8081`。
pub fn arg_port(args: &str) -> Option<u16> {
    arg_value(args, "server.port").and_then(|v| v.parse::<u16>().ok()).filter(|p| *p > 0)
}

/// 从 JVM 启动参数中读取 `-Dserver.servlet.context-path=/api`。
pub fn arg_context(args: &str) -> Option<String> {
    arg_value(args, "server.servlet.context-path")
        .or_else(|| arg_value(args, "server.context-path"))
        .map(|v| normalise_context(&v))
}

fn arg_value(args: &str, key: &str) -> Option<String> {
    let eq = format!("{key}=");
    for token in args.split_whitespace() {
        let token = token.trim_matches(|c| c == '"' || c == '\'');
        if let Some(rest) = token.strip_prefix("-D").or_else(|| token.strip_prefix("--")) {
            if let Some(value) = rest.strip_prefix(&eq) {
                return Some(value.to_owned());
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pom_artifact_id_skips_the_parent_block() {
        let pom = r#"<project>
  <parent>
    <groupId>org.springframework.boot</groupId>
    <artifactId>spring-boot-starter-parent</artifactId>
    <version>3.0.2</version>
  </parent>
  <groupId>com.dbin</groupId>
  <artifactId>demoboot3</artifactId>
  <dependencies><dependency><artifactId>not-this</artifactId></dependency></dependencies>
</project>"#;
        assert_eq!(pom_artifact_id(pom).as_deref(), Some("demoboot3"));
        assert_eq!(pom_artifact_id("<project><artifactId> plain </artifactId></project>").as_deref(), Some("plain"));
        assert_eq!(pom_artifact_id("<project></project>"), None);
    }

    #[test]
    fn gradle_root_project_name_is_read() {
        assert_eq!(gradle_name("rootProject.name = 'orders-api'\n").as_deref(), Some("orders-api"));
        assert_eq!(gradle_name("rootProject.name = \"orders\"\n").as_deref(), Some("orders"));
        assert_eq!(gradle_name("plugins { id 'java' }\n"), None);
    }

    #[test]
    fn yaml_flattens_nested_keys_and_ignores_comments_and_lists() {
        let yml = r#"# app config
server:
  port: 8081
  servlet:
    context-path: /api   # trailing comment
spring:
  profiles:
    active: dev
  datasource:
    url: jdbc:mysql://localhost:3306/db
logging:
  level:
    root: INFO
"#;
        let entries = parse_yml(yml);
        let get = |k: &str| entries.iter().find(|(key, _)| key == k).map(|(_, v)| v.as_str());
        assert_eq!(get("server.port"), Some("8081"));
        assert_eq!(get("server.servlet.context-path"), Some("/api"));
        assert_eq!(get("spring.datasource.url"), Some("jdbc:mysql://localhost:3306/db"));
        assert_eq!(get("logging.level.root"), Some("INFO"));
        assert_eq!(get("spring.profiles.active"), Some("dev"));
    }

    #[test]
    fn yaml_handles_quotes_environment_placeholders_and_inline_keys() {
        let yml = "server.port: 9090\napp.name: \"a # b\"\nserver:\n  servlet:\n    context-path: '${CTX:/ctx}'\n";
        let entries = parse_yml(yml);
        let get = |k: &str| entries.iter().find(|(key, _)| key == k).map(|(_, v)| v.as_str());
        assert_eq!(get("server.port"), Some("9090"));
        assert_eq!(get("app.name"), Some("a # b"));
        assert_eq!(get("server.servlet.context-path"), Some("/ctx"));
        let yml = "server:\n  port: ${PORT:18080}\n";
        assert_eq!(parse_yml(yml), vec![("server.port".to_owned(), "18080".to_owned())]);
    }

    #[test]
    fn properties_files_are_parsed() {
        let entries = parse_properties("# c\nserver.port = 8082\nserver.servlet.context-path=/app\n! ignored\nfoo:bar\n");
        assert_eq!(
            entries,
            vec![
                ("server.port".to_owned(), "8082".to_owned()),
                ("server.servlet.context-path".to_owned(), "/app".to_owned()),
                ("foo".to_owned(), "bar".to_owned()),
            ]
        );
    }

    #[test]
    fn context_paths_are_normalised() {
        assert_eq!(normalise_context("/api/"), "/api");
        assert_eq!(normalise_context("api"), "/api");
        assert_eq!(normalise_context("/"), "");
        assert_eq!(normalise_context("  "), "");
    }

    #[test]
    fn jvm_arguments_override_port_and_context() {
        let args = "-Dspring.output.ansi.enabled=always -Dserver.port=18081 --server.servlet.context-path=/v2 -Xmx1g";
        assert_eq!(arg_port(args), Some(18081));
        assert_eq!(arg_context(args).as_deref(), Some("/v2"));
        assert_eq!(arg_port("-Xmx1g"), None);
        assert_eq!(arg_port("-Dserver.port=0"), None);
    }

    #[test]
    fn package_and_keys_are_extracted() {
        assert_eq!(package_of("/* x */\npackage com.demo.app;\nclass A {}"), "com.demo.app");
        assert_eq!(package_of("class A {}"), "");
        assert_eq!(
            parse_properties("server.port=1").into_iter().collect::<Vec<_>>(),
            vec![("server.port".to_owned(), "1".to_owned())]
        );
    }
}
