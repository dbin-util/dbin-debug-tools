//! dbin-debug-tools for OpenIDEA 插件入口：插件声明（`Plugin`、`Views`、
//! `LanguageFeatures`）、消息路由、调用命令与行号列按钮、面板页面拼装。
//!
//! 通过内置自研轻量 Agent（`dbin-agent.jar` + JDK Attach）绑定运行中的 JVM，
//! 并调用光标所在的方法（或在「HTTP 调用」Tab 发送 Spring HTTP 请求）。
//!
//! 页面是由 `webview/` 拼装出的单份 HTML 文档，负责表单交互；本 crate 负责
//! 与 IDE 打交道：用 `jps -lvm` 列出 JVM、匹配当前工程并挂载内置 Agent、对 Java 文件
//! 的方法分类（Spring 映射端点 / 可进程内调用的方法）、根据用户输入的 JSON
//! 构造 HTTP / 进程内结构化调用并执行。
//!
//! 功能目录：
//! - `analysis`：Java / Spring / 工程配置解析（`java`、`spring`、`project`）
//! - `agent`：JVM 列表、内置 Agent 释放与挂载、回环 HTTP JSON API 与运行期探测
//! - `binding`：扫描 JVM、attach、端口选择、重绑 / 解绑
//! - `invoke`：面板调用处理（`handler`）以及把端点与 JSON 构造成 HTTP
//!   （`http`）或进程内（`jvm`）调用
//! - `state`（根目录文件）：设置、按窗口隔离的绑定状态、端口默认值

mod agent;
mod analysis;
mod binding;
mod invoke;
mod state;

use std::sync::OnceLock;

use openidea_plugin::language_features::{Document, GutterAction, LanguageFeatures};
use openidea_plugin::views::{Body, View, ViewEvent, Viewport, Views};
use openidea_plugin::{Error, Invocation, Plugin, host, register_plugin};
use serde_json::Value;

use analysis::{java, spring};
use invoke::handler::read_editor;
use state::DbinDebugTools;

/// 工具窗口的 id，与 `[[contributes.views]]` 中的声明一致。
pub const VIEW: &str = "dbin-debug-tools.panel";

/// 页面：`webview/index.html` 是视图自己的页面（Web 视图从插件包目录加载它，
/// `style.css` 和 `app.js` 与它放在同一目录）。`render` 会把这两个文件内联，
/// 作为单份自包含 HTML 文档返回同一页面。
fn page() -> String {
    static PAGE: OnceLock<String> = OnceLock::new();
    PAGE.get_or_init(|| {
        include_str!("../webview/index.html")
            .replace(
                r#"<link rel="stylesheet" href="style.css">"#,
                &format!("<style>\n{}\n</style>", include_str!("../webview/style.css").trim_end()),
            )
            .replace(
                r#"<script src="app.js"></script>"#,
                &format!("<script>\n{}\n</script>", include_str!("../webview/app.js").trim_end()),
            )
    })
    .clone()
}

fn post(message: &Value) -> Result<(), Error> {
    host::post_view_message(VIEW, &message.to_string())
}

impl Plugin for DbinDebugTools {
    fn run_command(&mut self, id: &str, ctx: &Invocation, arg: Option<&str>) -> Result<Option<String>, Error> {
        match id {
            "dbin-debug-tools.open" => {
                host::reveal_view(VIEW).map(|()| None)
            }
            "dbin-debug-tools.invoke" => {
                let editor = read_editor(ctx).map_err(Error::Invalid)?;
                // 行号列按钮点击会把方法 id 作为参数传入；上下文菜单 / 快捷键没有参数，使用光标所在行。
                let endpoint = match arg.and_then(|a| a.trim().parse::<usize>().ok()) {
                    Some(id) => editor
                        .endpoints
                        .iter()
                        .find(|e| e.id == id)
                        .ok_or_else(|| Error::Invalid("方法已变化，请重新点击调用图标".to_owned()))?,
                    None => editor
                        .endpoints
                        .iter()
                        .find(|e| editor.line >= e.line && editor.line <= e.end_line)
                        .ok_or_else(|| Error::Invalid("光标不在任何方法里：把光标放到要调用的方法内".to_owned()))?,
                };
                let id = endpoint.id;
                self.window_mut(ctx).focus = Some(id);
                // 页面可能尚未挂载；已挂载时立刻收到新的方法列表，否则在加载时会主动请求。
// 先看一下 focus：页面未挂载时发出的消息会被丢弃，所以 focus 必须保留到页面
// 首次请求方法列表。
                let message = self.catalog(ctx, false);
                let _ = post(&message);
                host::reveal_view(VIEW).map(|()| None)
            }
            "dbin-debug-tools.bind" => {
                let message = self.scan_targets(ctx, true);
                let _ = post(&message);
                host::reveal_view(VIEW).map(|()| None)
            }
            _ => Err(Error::NotFound(format!("command {id}"))),
        }
    }
}

impl Views for DbinDebugTools {
    fn render(&mut self, view: &str, _viewport: Option<Viewport>, _ctx: &Invocation) -> Result<View, Error> {
        if view != VIEW {
            return Err(Error::NotFound(view.into()));
        }
        Ok(View::new(Body::Html(page())))
    }

    fn handle(&mut self, view: &str, event: ViewEvent, ctx: &Invocation) -> Result<(), Error> {
        if view != VIEW {
            return Err(Error::NotFound(view.into()));
        }
        let ViewEvent::Message(text) = event else { return Ok(()) };
        let Ok(message) = serde_json::from_str::<Value>(&text) else { return Ok(()) };
        let kind = message.get("type").and_then(Value::as_str);
        // 除页面请求方法列表以外的任何消息，都说明它已经收到行号列 / 上下文菜单命令发出的聚焦方法列表。
        if kind != Some("ready") && kind != Some("refresh") {
            self.window_mut(ctx).focus = None;
        }
        let reply = match kind {
            Some("refresh") | Some("ready") => self.catalog(ctx, true),
            Some("targets") => self.scan_targets(ctx, true),
            Some("bind") => self.on_bind(ctx, &message),
            Some("auto_bind") => self.auto_bind(ctx),
            Some("unbind") => self.on_unbind(ctx),
            Some("rebind") => self.recheck_binding(ctx),
            Some("preview") => self.preview(ctx, &message),
            Some("invoke") => self.invoke_call(ctx, &message),
            _ => return Ok(()),
        };
        post(&reply)
    }
}

/// 每个方法声明行旁有一个可点击的行号列「调用」按钮（IDE 的运行图标），位于行号列的折叠控件旁。
/// 点击它会以方法 id 运行 `dbin-debug-tools.invoke`，打开面板、选中该方法并填入参数模板。
impl LanguageFeatures for DbinDebugTools {
    fn gutter_actions(&mut self, doc: &Document) -> Vec<GutterAction> {
        if doc.language != "java" {
            return Vec::new();
        }
        let Some(file) = java::parse(&doc.text) else { return Vec::new() };
        spring::endpoints(&file)
            .into_iter()
            .map(|ep| GutterAction {
                line: ep.line as u32,
                icon: Some("run".to_owned()),
                tooltip: format!("调用 {}（dbin-debug-tools）", ep.method),
                command: "dbin-debug-tools.invoke".to_owned(),
                argument: Some(ep.id.to_string()),
            })
            .collect()
    }
}

register_plugin!(DbinDebugTools, language_features, views);

#[cfg(test)]
mod tests;
