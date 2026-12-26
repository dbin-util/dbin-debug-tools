//! 一个针对 Java 源码的轻量文本解析器。
//!
//! Spring MVC 的映射写在注解里，而注解一旦跨行或带参数，正则表达式就容易出错。
//! 因此本模块对文件做词法分析（包括注释和字符串字面量），再逐个 token 遍历
//! 主类型的成员：注解解析为名称 + 属性，方法参数解析为名称、类型及其自身注解。
//! 嵌套结构直接跳过，而不是只解析一半。

/// 一个词法 token。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Ident,
    Str,
    Char,
    Num,
    Sym,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Tok {
    pub kind: Kind,
    /// 字符串和字符的解码后文本，其他 token 为原始词素。
    pub text: String,
    pub line: usize,
}

impl Tok {
    fn is(&self, s: &str) -> bool {
        self.kind == Kind::Sym && self.text == s
    }

    fn word(&self, s: &str) -> bool {
        self.kind == Kind::Ident && self.text == s
    }
}

/// 一个 `@Name(...)` 注解，属性按顶层逗号切分。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ann {
    /// 简单名称（`GetMapping`，而不是 `org.springframework...GetMapping`）。
    pub name: String,
    pub attrs: Vec<Attr>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attr {
    /// 属性名；裸值（`@GetMapping("/x")`）以 `value` 保存。
    pub key: String,
    pub value: Vec<Tok>,
}

impl Ann {
    /// 名称为 `keys` 中任意一个的属性。
    pub fn attr(&self, keys: &[&str]) -> Option<&Attr> {
        self.attrs.iter().find(|a| keys.contains(&a.key.as_str()))
    }

    /// 属性的全部字符串字面量（单值、数组或 `+` 拼接）。
    pub fn strings(&self, keys: &[&str]) -> Vec<String> {
        self.attr(keys).map(|a| literal_strings(&a.value)).unwrap_or_default()
    }

    /// 属性的第一个字符串（如果有）。
    pub fn string(&self, keys: &[&str]) -> Option<String> {
        self.strings(keys).into_iter().next()
    }

    /// 属性值末尾的标识符：`RequestMethod.GET` → `GET`，
/// `{RequestMethod.GET, RequestMethod.POST}` → 按顺序返回两个。
    pub fn enums(&self, key: &str) -> Vec<String> {
        let Some(attr) = self.attr(&[key]) else { return Vec::new() };
        let mut out = Vec::new();
        for (i, tok) in attr.value.iter().enumerate() {
            if tok.kind != Kind::Ident {
                continue;
            }
            // 点分名称的末段才是常量。
            if attr.value.get(i + 1).is_some_and(|next| next.is(".")) {
                continue;
            }
            out.push(tok.text.clone());
        }
        out
    }

    /// 布尔属性（`required = false`）。
    pub fn boolean(&self, key: &str) -> Option<bool> {
        let attr = self.attr(&[key])?;
        match attr.value.first().map(|t| t.text.as_str()) {
            Some("true") => Some(true),
            Some("false") => Some(false),
            _ => None,
        }
    }
}

/// 一个方法参数。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Param {
    pub name: String,
    /// 原样写出的类型，已规范化：`String`、`List<String>`、`int[]`。
    pub ty: String,
    pub annotations: Vec<Ann>,
}

/// 主类型的一个方法。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Method {
    pub name: String,
    /// 声明所在的第一行（不含注解），从 0 开始计数。
    pub line: usize,
    /// 结束的 `}` 或 `;` 所在行。
    pub end_line: usize,
    pub annotations: Vec<Ann>,
    pub modifiers: Vec<String>,
    pub params: Vec<Param>,
}

impl Method {
    pub fn is_static(&self) -> bool {
        self.modifiers.iter().any(|m| m == "static")
    }

    pub fn is_public(&self) -> bool {
        self.modifiers.iter().any(|m| m == "public")
    }
}

/// 从单个源文件读取到的内容。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JavaFile {
    pub package: String,
    pub class_name: String,
    /// `class`、`interface`、`enum` 或 `record`。
    pub kind: String,
    /// 导入的类型名（static import 会去掉 `static ` 前缀）。
    pub imports: Vec<String>,
    pub class_annotations: Vec<Ann>,
    pub methods: Vec<Method>,
}

impl JavaFile {
    pub fn is_interface(&self) -> bool {
        self.kind == "interface"
    }

    /// `com.acme.OrderController`。
    pub fn class(&self) -> String {
        if self.package.is_empty() {
            self.class_name.clone()
        } else {
            format!("{}.{}", self.package, self.class_name)
        }
    }
}

const MODIFIERS: [&str; 12] = [
    "public",
    "protected",
    "private",
    "static",
    "final",
    "abstract",
    "synchronized",
    "native",
    "default",
    "strictfp",
    "transient",
    "volatile",
];

const NOT_METHOD: [&str; 16] = [
    "if", "for", "while", "switch", "catch", "synchronized", "return", "new", "do", "else", "try",
    "assert", "throw", "case", "yield", "this",
];

/// 对 Java 源码做词法分析；从不失败——无法识别的字符当作符号处理。
pub(crate) fn lex(src: &str) -> Vec<Tok> {
    let mut out = Vec::new();
    let mut i = 0usize;
    let mut line = 0usize;
    let n = src.len();
    while i < n {
        let Some(c) = src[i..].chars().next() else { break };
        let next_i = i + c.len_utf8();
        if c == '\n' {
            line += 1;
            i = next_i;
            continue;
        }
        if c.is_whitespace() {
            i = next_i;
            continue;
        }
        if c == '/' && src[next_i..].starts_with('/') {
            while i < n && !src[i..].starts_with('\n') {
                i += src[i..].chars().next().map_or(1, char::len_utf8);
            }
            continue;
        }
        if c == '/' && src[next_i..].starts_with('*') {
            i = next_i + 1;
            while i < n && !src[i..].starts_with("*/") {
                let ch = src[i..].chars().next().unwrap_or(' ');
                if ch == '\n' {
                    line += 1;
                }
                i += ch.len_utf8();
            }
            i = (i + 2).min(n);
            continue;
        }
        // 文本块：整体当作一个字符串跳过，避免其中的花括号干扰深度判断。
        if c == '"' && src[next_i..].starts_with("\"\"") {
            let start_line = line;
            i = next_i + 2;
            let mut text = String::new();
            while i < n {
                if src[i..].starts_with("\"\"\"") {
                    i += 3;
                    break;
                }
                let ch = src[i..].chars().next().unwrap_or(' ');
                if ch == '\n' {
                    line += 1;
                }
                text.push(ch);
                i += ch.len_utf8();
            }
            out.push(Tok { kind: Kind::Str, text, line: start_line });
            continue;
        }
        if c == '"' || c == '\'' {
            let quote = c;
            let start_line = line;
            i = next_i;
            let mut text = String::new();
            while i < n {
                let ch = src[i..].chars().next().unwrap_or(' ');
                if ch == '\\' {
                    let esc_i = i + 1;
                    if esc_i >= n {
                        i = esc_i;
                        break;
                    }
                    let esc = src[esc_i..].chars().next().unwrap_or(' ');
                    i = esc_i + esc.len_utf8();
                    match esc {
                        'n' => text.push('\n'),
                        't' => text.push('\t'),
                        'r' => text.push('\r'),
                        'b' => text.push('\u{8}'),
                        'f' => text.push('\u{c}'),
                        'u' => {
                            let hex = src.get(i..i + 4).unwrap_or("");
                            if hex.len() == 4 {
                                if let Ok(v) = u32::from_str_radix(hex, 16) {
                                    if let Some(decoded) = char::from_u32(v) {
                                        text.push(decoded);
                                        i += 4;
                                        continue;
                                    }
                                }
                            }
                            text.push('u');
                        }
                        other => text.push(other),
                    }
                    continue;
                }
                if ch == quote {
                    i += ch.len_utf8();
                    break;
                }
                if ch == '\n' {
                    line += 1;
                }
                text.push(ch);
                i += ch.len_utf8();
            }
            let kind = if quote == '"' { Kind::Str } else { Kind::Char };
            out.push(Tok { kind, text, line: start_line });
            continue;
        }
        if c.is_ascii_digit() {
            let start = i;
            let mut j = next_i;
            while j < n {
                let ch = src[j..].chars().next().unwrap_or(' ');
                if ch.is_ascii_alphanumeric() || ch == '_' || ch == '.' {
                    j += ch.len_utf8();
                } else {
                    break;
                }
            }
            out.push(Tok { kind: Kind::Num, text: src[start..j].to_owned(), line });
            i = j;
            continue;
        }
        if c.is_alphabetic() || c == '_' || c == '$' {
            let start = i;
            let mut j = next_i;
            while j < n {
                let ch = src[j..].chars().next().unwrap_or(' ');
                if ch.is_alphanumeric() || ch == '_' || ch == '$' {
                    j += ch.len_utf8();
                } else {
                    break;
                }
            }
            out.push(Tok { kind: Kind::Ident, text: src[start..j].to_owned(), line });
            i = j;
            continue;
        }
        out.push(Tok { kind: Kind::Sym, text: c.to_string(), line });
        i = next_i;
    }
    out
}

/// 与 `open` 处左括号配对的右括号 token 下标。
fn matching(toks: &[Tok], open: usize, o: &str, c: &str) -> Option<usize> {
    let mut depth = 0i32;
    for (i, tok) in toks.iter().enumerate().skip(open) {
        if tok.is(o) {
            depth += 1;
        } else if tok.is(c) {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
    }
    None
}

/// 在未嵌套于 `()`、`{}`、`[]`、`<>` 中的逗号处切分 token。
fn split_top(toks: &[Tok]) -> Vec<&[Tok]> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut start = 0usize;
    for (i, tok) in toks.iter().enumerate() {
        if tok.kind != Kind::Sym {
            continue;
        }
        match tok.text.as_str() {
            "(" | "{" | "[" | "<" => depth += 1,
            ")" | "}" | "]" | ">" => depth -= 1,
            "," if depth <= 0 => {
                parts.push(&toks[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    if start <= toks.len() {
        parts.push(&toks[start..]);
    }
    parts.into_iter().filter(|p| !p.is_empty()).collect()
}

fn parse_attrs(args: &[Tok]) -> Vec<Attr> {
    split_top(args)
        .into_iter()
        .filter_map(|part| {
            if part.len() >= 2 && part[0].kind == Kind::Ident && part[1].is("=") {
                Some(Attr { key: part[0].text.clone(), value: part[2..].to_vec() })
            } else {
                Some(Attr { key: "value".to_owned(), value: part.to_vec() })
            }
        })
        .collect()
}

/// 解析从 `toks[at] == '@'` 开始的注解；返回该注解及紧跟其后的下标。
fn parse_ann(toks: &[Tok], at: usize) -> Option<(Ann, usize)> {
    if !toks.get(at)?.is("@") {
        return None;
    }
    let mut i = at + 1;
    if toks.get(i)?.kind != Kind::Ident {
        return None;
    }
    let mut name = toks[i].text.clone();
    i += 1;
    while toks.get(i).is_some_and(|t| t.is(".")) && toks.get(i + 1).is_some_and(|t| t.kind == Kind::Ident) {
        name = toks[i + 1].text.clone();
        i += 2;
    }
    let mut attrs = Vec::new();
    if toks.get(i).is_some_and(|t| t.is("(")) {
        if let Some(close) = matching(toks, i, "(", ")") {
            attrs = parse_attrs(&toks[i + 1..close]);
            i = close + 1;
        }
    }
    Some((Ann { name, attrs }, i))
}

/// 属性值的字符串字面量：单值、数组或 `+` 拼接的各部分。
fn literal_strings(vals: &[Tok]) -> Vec<String> {
    vals.iter().filter(|t| t.kind == Kind::Str).map(|t| t.text.clone()).collect()
}

/// 由 token 还原类型文本：`List < String >` → `List<String>`。
fn render_type(toks: &[Tok]) -> String {
    let mut out = String::new();
    let mut prev_ident = false;
    for tok in toks {
        let ident = tok.kind == Kind::Ident;
        if ident && prev_ident {
            out.push(' ');
        }
        out.push_str(&tok.text);
        if tok.kind == Kind::Sym && tok.text == "," {
            out.push(' ');
        }
        prev_ident = ident;
    }
    // 可变参数对反射来说就是数组。
    if out.ends_with("...") {
        out.truncate(out.len() - 3);
        out.push_str("[]");
    }
    out
}

fn parse_params(toks: &[Tok]) -> Vec<Param> {
    split_top(toks)
        .into_iter()
        .filter_map(|part| {
            let mut i = 0usize;
            let mut annotations = Vec::new();
            while i < part.len() {
                if part[i].is("@") {
                    if let Some((ann, next)) = parse_ann(part, i) {
                        annotations.push(ann);
                        i = next;
                        continue;
                    }
                }
                if part[i].word("final") {
                    i += 1;
                    continue;
                }
                break;
            }
            let rest = &part[i..];
            if rest.len() < 2 {
                return None;
            }
            let name_tok = rest.last()?;
            if name_tok.kind != Kind::Ident {
                return None;
            }
            let mut ty_toks = &rest[..rest.len() - 1];
            // C 风格数组声明：`String args[]`。
            while ty_toks.last().is_some_and(|t| t.is("[") || t.is("]")) {
                ty_toks = &ty_toks[..ty_toks.len() - 1];
            }
            let mut ty = render_type(ty_toks);
            if rest.len() > ty_toks.len() + 1 {
                ty.push_str("[]");
            }
            if ty.is_empty() {
                return None;
            }
            Some(Param { name: name_tok.text.clone(), ty, annotations })
        })
        .collect()
}

/// 从 `src` 读取 package、主类型及其方法。
pub fn parse(src: &str) -> Option<JavaFile> {
    let toks = lex(src);
    let n = toks.len();
    let mut i = 0usize;
    let mut package = String::new();

    // 文件头：package、import、注解，然后是主类型。
    let mut class_annotations = Vec::new();
    let mut class_name: Option<String> = None;
    let mut kind = String::from("class");
    let mut imports: Vec<String> = Vec::new();
    while i < n {
        let t = &toks[i];
        if t.word("package") {
            let mut j = i + 1;
            let mut name = String::new();
            while j < n && !toks[j].is(";") {
                name.push_str(&toks[j].text);
                j += 1;
            }
            package = name;
            i = j + 1;
            continue;
        }
        if t.word("import") {
            let mut j = i + 1;
            let mut name = String::new();
            while j < n && !toks[j].is(";") {
                name.push_str(&toks[j].text);
                j += 1;
            }
            let name = name.strip_prefix("static").unwrap_or(&name).trim().to_owned();
            if !name.is_empty() && !name.ends_with(".*") && !imports.contains(&name) {
                imports.push(name);
            }
            i = j + 1;
            continue;
        }
        if t.is("@") {
            // `@interface` 声明的是注解类型本身，而不是被注解的类型。
            if toks.get(i + 1).is_some_and(|t| t.word("interface")) {
                break;
            }
            if let Some((ann, next)) = parse_ann(&toks, i) {
                class_annotations.push(ann);
                i = next;
                continue;
            }
            i += 1;
            continue;
        }
        if t.kind == Kind::Ident && matches!(t.text.as_str(), "class" | "interface" | "enum" | "record") {
            if let Some(name) = toks.get(i + 1).filter(|t| t.kind == Kind::Ident) {
                class_name = Some(name.text.clone());
                kind = t.text.clone();
                i += 2;
                break;
            }
        }
        i += 1;
    }
    let class_name = class_name?;
    // 跳过 `extends` / `implements` / 类型参数，直到类体。
    while i < n && !toks[i].is("{") {
        i += 1;
    }
    if i >= n {
        return Some(JavaFile { package, class_name, kind, imports, class_annotations, methods: Vec::new() });
    }
    i += 1; // 越过类体的 '{'

    let mut methods = Vec::new();
    let mut anns: Vec<Ann> = Vec::new();
    while i < n {
        let t = &toks[i];
        if t.is("}") {
            break;
        }
        if t.is("@") {
            if let Some((ann, next)) = parse_ann(&toks, i) {
                anns.push(ann);
                i = next;
                continue;
            }
            i += 1;
            continue;
        }
        if t.is(";") {
            anns.clear();
            i += 1;
            continue;
        }
        // 成员头部：直到第一个 `(`、`;`、`{`、`=` 或 `}`。
        let start = i;
        let mut j = i;
        while j < n {
            let tok = &toks[j];
            if tok.is("(") || tok.is(";") || tok.is("{") || tok.is("=") || tok.is("}") {
                break;
            }
            j += 1;
        }
        let Some(hit) = toks.get(j) else { break };
        if hit.is("}") {
            break;
        }
        if hit.is("(") {
            // 方法或构造器：名称是头部的最后一个标识符。
            let head = &toks[start..j];
            let name = head.iter().rev().find(|t| t.kind == Kind::Ident).map(|t| t.text.clone());
            let close = matching(&toks, j, "(", ")").unwrap_or(n - 1);
            let mut k = close + 1;
            // 跳过 `throws ...` 和注解的 `default ...` 默认值。
            while k < n && !toks[k].is("{") && !toks[k].is(";") {
                k += 1;
            }
            let is_decl = name.as_deref().is_some_and(|nm| !NOT_METHOD.contains(&nm)) && head.len() >= 2;
            if is_decl {
                let params = parse_params(&toks[j + 1..close]);
                let modifiers: Vec<String> = head
                    .iter()
                    .filter(|t| t.kind == Kind::Ident && MODIFIERS.contains(&t.text.as_str()))
                    .map(|t| t.text.clone())
                    .collect();
                let decl_line = head.first().map_or(toks[j].line, |t| t.line);
                let (end_line, next) = if toks.get(k).is_some_and(|t| t.is("{")) {
                    let close_brace = matching(&toks, k, "{", "}").unwrap_or(k);
                    (toks.get(close_brace).map_or(toks[k].line, |t| t.line), close_brace + 1)
                } else {
                    (toks.get(k).map_or(toks[j].line, |t| t.line), k + 1)
                };
                let nm = name.unwrap_or_default();
                // 构造器不能作为方法调用。
                if nm != class_name {
                    methods.push(Method {
                        name: nm,
                        line: decl_line,
                        end_line,
                        annotations: std::mem::take(&mut anns),
                        modifiers,
                        params,
                    });
                } else {
                    anns.clear();
                }
                i = next;
                continue;
            }
            anns.clear();
            i = close + 1;
            continue;
        }
        if hit.is("{") {
            // 静态初始化块或嵌套类型：里面的方法不属于本类。
            let close = matching(&toks, j, "{", "}").unwrap_or(j);
            i = close + 1;
            anns.clear();
            continue;
        }
        if hit.is("=") {
            // 带初始化器的字段；数组初始化器中会包含花括号。
            let mut k = j + 1;
            while k < n {
                if toks[k].is(";") {
                    k += 1;
                    break;
                }
                if toks[k].is("{") {
                    if let Some(close) = matching(&toks, k, "{", "}") {
                        k = close + 1;
                        continue;
                    }
                }
                k += 1;
            }
            i = k;
            anns.clear();
            continue;
        }
        // `;` —— 没有初始化器的字段。
        i = j + 1;
        anns.clear();
    }

    Some(JavaFile { package, class_name, kind, imports, class_annotations, methods })
}

/// 按源码顺序返回 `src` 中主类型的实例字段 `(name, type)`。
/// 忽略静态字段、常量和初始化块；跳过嵌套类型和方法体。
pub fn fields(src: &str) -> Vec<(String, String)> {
    let toks = lex(src);
    let n = toks.len();
    let mut i = 0usize;
    let mut kind = "";
    let mut components: Vec<(String, String)> = Vec::new();
    while i < n {
        let t = &toks[i];
        if t.kind == Kind::Ident && matches!(t.text.as_str(), "class" | "interface" | "enum" | "record") {
            if toks.get(i + 1).is_some_and(|t| t.kind == Kind::Ident) {
                kind = t.text.as_str();
                i += 2;
                break;
            }
        }
        i += 1;
    }
    // 只有类（和 record）的类体才有需要展开的字段。
    if kind != "class" && kind != "record" {
        return Vec::new();
    }
    if kind == "record" {
        // `record User(String name, int age)`——头部组件就是 record 的字段，
// 它们位于类体的 `{` 之前。
        let mut j = i;
        while j < n && !toks[j].is("(") && !toks[j].is("{") {
            j += 1;
        }
        if toks.get(j).is_some_and(|t| t.is("(")) {
            if let Some(close) = matching(&toks, j, "(", ")") {
                components = parse_params(&toks[j + 1..close]).into_iter().map(|p| (p.name, p.ty)).collect();
                i = close + 1;
            }
        }
    }
    while i < n && !toks[i].is("{") {
        i += 1;
    }
    if i >= n {
        return Vec::new();
    }
    i += 1; // 越过类体的 '{'

    let mut out = Vec::new();
    while i < n {
        let t = &toks[i];
        if t.is("}") {
            break;
        }
        if t.is("@") {
            if let Some((_, next)) = parse_ann(&toks, i) {
                i = next;
                continue;
            }
            i += 1;
            continue;
        }
        if t.is(";") {
            i += 1;
            continue;
        }
        if t.kind == Kind::Ident && matches!(t.text.as_str(), "class" | "interface" | "enum" | "record") {
            // 嵌套类型：跳过整个类型体。
            let mut j = i;
            while j < n && !toks[j].is("{") {
                j += 1;
            }
            if j < n {
                let close = matching(&toks, j, "{", "}").unwrap_or(j);
                i = close + 1;
                continue;
            }
            break;
        }
        let start = i;
        let mut j = i;
        while j < n && !(toks[j].is("(") || toks[j].is(";") || toks[j].is("{") || toks[j].is("=") || toks[j].is("}")) {
            j += 1;
        }
        let Some(hit) = toks.get(j) else { break };
        if hit.is("}") {
            break;
        }
        if hit.is("(") {
            // 方法或构造器：跳过参数和函数体。
            let close = matching(&toks, j, "(", ")").unwrap_or(j);
            let mut k = close + 1;
            while k < n && !toks[k].is("{") && !toks[k].is(";") {
                k += 1;
            }
            if k < n && toks[k].is("{") {
                i = matching(&toks, k, "{", "}").unwrap_or(k) + 1;
            } else {
                i = k + 1;
            }
            continue;
        }
        if hit.is("{") {
            // 初始化块或嵌套类型体。
            i = matching(&toks, j, "{", "}").unwrap_or(j) + 1;
            continue;
        }
        // 字段声明：`head` 是 `=`、`;` 或 `}` 之前的所有内容。
        if let Some((name, ty)) = field_of(&toks[start..j]) {
            out.push((name, ty));
        }
        let mut k = j;
        while k < n && !toks[k].is(";") {
            if toks[k].is("{") {
                if let Some(close) = matching(&toks, k, "{", "}") {
                    k = close + 1;
                    continue;
                }
            }
            k += 1;
        }
        i = k + 1;
    }
    for component in components {
        if !out.iter().any(|(n, _)| *n == component.0) {
            out.push(component);
        }
    }
    out
}

/// `enum` 声明的常量：`enum Status { ACTIVE, LOCKED(1), ...; }`
/// → `["ACTIVE", "LOCKED"]`。
pub fn enum_constants(src: &str) -> Vec<String> {
    let toks = lex(src);
    let n = toks.len();
    let mut i = 0usize;
    while i + 1 < n {
        if toks[i].word("enum") && toks[i + 1].kind == Kind::Ident {
            i += 2;
            break;
        }
        i += 1;
    }
    while i < n && !toks[i].is("{") {
        i += 1;
    }
    if i >= n {
        return Vec::new();
    }
    i += 1;
    let mut out = Vec::new();
    while i < n {
        if toks[i].is("}") || toks[i].is(";") {
            break;
        }
        if toks[i].is(",") {
            i += 1;
            continue;
        }
        if toks[i].is("@") {
            if let Some((_, next)) = parse_ann(&toks, i) {
                i = next;
                continue;
            }
            i += 1;
            continue;
        }
        if toks[i].kind != Kind::Ident {
            break;
        }
        out.push(toks[i].text.clone());
        i += 1;
        // 跳过构造参数 / 匿名类体，直到顶层 `,`、`;` 或 `}`。
        let mut depth = 0i32;
        while i < n {
            let t = &toks[i];
            if t.is("(") || t.is("{") || t.is("[") {
                depth += 1;
            } else if t.is(")") || t.is("}") || t.is("]") {
                if depth == 0 {
                    break;
                }
                depth -= 1;
            } else if depth == 0 && (t.is(",") || t.is(";")) {
                break;
            }
            i += 1;
        }
        if toks.get(i).is_some_and(|t| t.is(",")) {
            i += 1;
            continue;
        }
        break;
    }
    out
}

/// `private String name` → `("name", "String")`；不是字段的头部返回 `None`。
fn field_of(head: &[Tok]) -> Option<(String, String)> {
    if head.iter().any(|t| t.word("static")) {
        return None;
    }
    let mut rest: Vec<&Tok> = Vec::new();
    let mut k = 0usize;
    while k < head.len() {
        if head[k].is("@") {
            if let Some((_, next)) = parse_ann(head, k) {
                k = next;
                continue;
            }
            k += 1;
            continue;
        }
        if head[k].kind == Kind::Ident && MODIFIERS.contains(&head[k].text.as_str()) {
            k += 1;
            continue;
        }
        rest.push(&head[k]);
        k += 1;
    }
    if rest.len() < 2 || rest.iter().any(|t| t.is(",")) {
        return None;
    }
    let name_tok = rest.last()?;
    if name_tok.kind != Kind::Ident {
        return None;
    }
    let ty = render_type(&rest[..rest.len() - 1].iter().map(|t| (*t).clone()).collect::<Vec<_>>());
    if ty.is_empty() {
        return None;
    }
    Some((name_tok.text.clone(), ty))
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONTROLLER: &str = r#"package com.demo.web;

import org.springframework.web.bind.annotation.*;

@Controller
@RequestMapping("/api")
public class UserController {
    @GetMapping("/users/{userId}/roles/{roleId}")
    @ResponseBody
    public String getLogin(@PathVariable("userId") String userId,
                           @PathVariable("roleId") String roleId) {
        return "User Id : " + userId + " Role Id : " + roleId;
    }

    @RequestMapping(value = "/hello", method = RequestMethod.GET)
    public String hello(@RequestParam(name = "name", defaultValue = "unknown user") String name) {
        return "Hello " + name;
    }

    @PostMapping(value = {"/a", "/b"})
    public void create(@RequestBody User user) {
    }

    private int counter = 1;
    static { int x = 1; }

    static class Inner {
        public void skipped() {
        }
    }

    public UserController() {
    }
}
"#;

    #[test]
    fn reads_class_annotations_and_methods() {
        let file = parse(CONTROLLER).expect("parsed");
        assert_eq!(file.package, "com.demo.web");
        assert_eq!(file.class_name, "UserController");
        assert_eq!(file.class(), "com.demo.web.UserController");
        let names: Vec<&str> = file.class_annotations.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["Controller", "RequestMapping"]);
        assert_eq!(file.class_annotations[1].string(&["value"]).as_deref(), Some("/api"));

        // 构造器、字段、静态块和嵌套类都不是方法。
        let names: Vec<&str> = file.methods.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, ["getLogin", "hello", "create"]);
    }

    #[test]
    fn reads_annotations_and_parameters() {
        let file = parse(CONTROLLER).expect("parsed");
        let login = &file.methods[0];
        assert!(!login.is_static());
        assert!(login.is_public());
        let ann_names: Vec<&str> = login.annotations.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(ann_names, ["GetMapping", "ResponseBody"]);
        assert_eq!(login.annotations[0].string(&["value"]).as_deref(), Some("/users/{userId}/roles/{roleId}"));
        assert_eq!(login.params.len(), 2);
        assert_eq!(login.params[0].name, "userId");
        assert_eq!(login.params[0].ty, "String");
        assert_eq!(login.params[0].annotations[0].name, "PathVariable");
        assert_eq!(login.params[0].annotations[0].string(&["value"]).as_deref(), Some("userId"));
        assert_eq!(login.params[1].name, "roleId");

        let hello = &file.methods[1];
        let mapping = &hello.annotations[0];
        assert_eq!(mapping.name, "RequestMapping");
        assert_eq!(mapping.strings(&["value", "path"]), vec!["/hello".to_owned()]);
        assert_eq!(mapping.enums("method"), vec!["GET".to_owned()]);
        let q = &hello.params[0];
        assert_eq!(q.name, "name");
        assert_eq!(q.ty, "String");
        assert_eq!(q.annotations[0].string(&["name"]).as_deref(), Some("name"));
        assert_eq!(q.annotations[0].string(&["defaultValue"]).as_deref(), Some("unknown user"));

        let create = &file.methods[2];
        assert_eq!(create.annotations[0].name, "PostMapping");
        assert_eq!(create.annotations[0].strings(&["value"]), vec!["/a".to_owned(), "/b".to_owned()]);
        assert_eq!(create.params[0].annotations[0].name, "RequestBody");
        // end_line 包含整个方法体，光标就是靠它判断所在方法。
        assert!(create.end_line > create.line);
    }

    #[test]
    fn handles_multiline_annotations_generics_and_boolean_attrs() {
        let src = r#"package p;

@RestController
public class DeepController {
    @PostMapping(
        value = {"/a", "/b"},
        consumes = "application/json"
    )
    public java.util.Map<String, Integer> save(
            @RequestParam(
                value = "q",
                required = false) String q,
            @RequestBody final java.util.List<User> users) {
        return null;
    }

    public static String[] names(List<String> rows, int... nums) {
        return null;
    }
}
"#;
        let file = parse(src).expect("parsed");
        assert_eq!(file.methods.len(), 2);
        let save = &file.methods[0];
        let post = &save.annotations[0];
        assert_eq!(post.name, "PostMapping");
        assert_eq!(post.strings(&["value", "path"]), vec!["/a".to_owned(), "/b".to_owned()]);
        assert_eq!(post.string(&["consumes"]).as_deref(), Some("application/json"));
        assert_eq!(save.params[0].name, "q");
        assert_eq!(save.params[0].ty, "String");
        assert_eq!(save.params[0].annotations[0].boolean("required"), Some(false));
        assert_eq!(save.params[1].name, "users");
        assert_eq!(save.params[1].ty, "java.util.List<User>");
        assert_eq!(save.params[1].annotations[0].name, "RequestBody");

        let names = &file.methods[1];
        assert!(names.is_static());
        assert_eq!(names.params[0].ty, "List<String>");
        assert_eq!(names.params[1].ty, "int[]");
        assert_eq!(names.params[1].name, "nums");
    }

    #[test]
    fn skips_initialisers_text_blocks_and_comments_safely() {
        let src = r#"package p;

public class Tricky {
    private String text = """
        } not a closing brace {
        """;
    private int[] numbers = {1, 2, 3};
    private String query = "a } b { c";

    /* } comment { */
    // } line comment
    public String after(String x) {
        if (x == null) { return "}"; }
        return x;
    }
}
"#;
        let file = parse(src).expect("parsed");
        assert_eq!(file.methods.len(), 1);
        assert_eq!(file.methods[0].name, "after");
        assert_eq!(file.methods[0].params[0].ty, "String");
    }

    #[test]
    fn reads_interface_methods_without_bodies() {
        let src = r#"package p;
public interface Api {
    @GetMapping("/ping")
    String ping(String host);
}
"#;
        let file = parse(src).expect("parsed");
        assert_eq!(file.methods.len(), 1);
        assert_eq!(file.methods[0].name, "ping");
        assert_eq!(file.methods[0].end_line, file.methods[0].line);
    }

    #[test]
    fn a_file_without_a_type_has_no_model() {
        assert!(parse("package p;\n// nothing here\n").is_none());
        assert!(parse("").is_none());
    }

    #[test]
    fn reads_instance_fields_of_the_primary_type() {
        let src = r#"package com.demo.web;

import java.util.List;

public class User {
    private static final long serialVersionUID = 1L;
    private String name;
    private Integer age = 18;
    protected List<String> tags = new ArrayList<>();
    private Address address;
    public static int counter;

    public User() {
        int local = 1;
    }

    public String getName() { return name; }

    static class Inner {
        private String secret;
    }
}
"#;
        assert_eq!(
            fields(src),
            vec![
                ("name".to_owned(), "String".to_owned()),
                ("age".to_owned(), "Integer".to_owned()),
                ("tags".to_owned(), "List<String>".to_owned()),
                ("address".to_owned(), "Address".to_owned()),
            ]
        );
        assert!(fields("public interface Api { String ping(); }").is_empty());
        assert!(fields("public enum Kind { A, B; }").is_empty());
    }
}
