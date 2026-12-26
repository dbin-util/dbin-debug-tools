//! 功能目录——解析当前工程及其 Java 源码：
//! - `java`：`.java` 文件的词法分析与轻量解析（类型、注解、方法、参数）；
//! - `spring`：Spring 映射注解 → 端点，参数分类与 JSON 参数模板；
//! - `project`：从 `pom.xml`、Gradle 文件和 `application*.yml` / `.properties`
//!   识别构建名、主类、HTTP 端口与 context path。

pub(crate) mod java;
pub(crate) mod project;
pub(crate) mod spring;
