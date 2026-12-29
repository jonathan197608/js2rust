//! 语料扫描：把每个 JS 文件读成「调用点 / 字符串站点 / import / JSDoc 债务」的事实表。
//!
//! 只做**语法层**的抽取，不猜语义：一个调用点记下名字、实参个数、是否直接 `await`；
//! 一个字符串站点记下它是「像 GraphQL」还是「像 SQL」以及是否含插值。
//! 判据（宿主契约 / schema / SQL 表名 / 类型基线）都在 [`crate::gate`] 里，分工单一。

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use oxc_allocator::Allocator;
use oxc_ast::ast::{
    BinaryExpression, BinaryOperator, CallExpression, Expression, Program, TemplateLiteral,
};
use oxc_ast_visit::{Visit, walk};
use oxc_parser::Parser;
use oxc_span::{GetSpan, SourceType};

/// 一个宿主调用点（callee 是裸标识符的那些；`obj.method()` 另行统计，M1 起）。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct CallSite {
    /// 被调名字。
    pub name: String,
    /// 实参个数。
    pub argc: usize,
    /// 1-based 行号。
    pub line: usize,
    /// 调用表达式是否被直接 `await`（`await f(x)`）。
    pub awaited: bool,
    /// 实参里是否带 `...spread`（个数不定，不判个数）。
    pub spread: bool,
}

/// 内联文本站点。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct StrSite {
    pub line: usize,
    pub kind: StrKind,
    /// 是否含插值（`${...}`）或以 `+` 拼出来的另一段——M0 只标模板里的插值。
    pub dynamic: bool,
    /// 规范化后的文本（去首尾空白，换行压成 `\n`）。
    pub text: String,
}

/// 文本种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum StrKind {
    /// 像 GraphQL：`query/mutation/fragment` 开头，或纯 `{ ... }` 选择集。
    Graphql,
    /// 像 SQL：`select ... from` 之类。
    Sql,
}

impl StrKind {
    pub fn label(self) -> &'static str {
        match self {
            StrKind::Graphql => "graphql",
            StrKind::Sql => "sql",
        }
    }
}

/// 单个文件的扫描结果。
#[derive(Debug, Clone)]
pub struct Unit {
    /// 相对语料根，正斜杠分隔。
    pub rel: String,
    /// 文件名分类：`route` / `func` / `lib`。
    pub kind: &'static str,
    pub lines: usize,
    pub calls: Vec<CallSite>,
    pub strings: Vec<StrSite>,
    pub imports: Vec<String>,
    /// JSDoc 标签总数（`@param`/`@returns`/`@type`）。
    pub doc_tags: usize,
    /// JSDoc 里的 `any` 债务数（`{any}`、`{*}`、`@type {Array<any>}` 之类）。
    pub any_types: usize,
    /// 该文件是否有任何块注释（语料里的 JSDoc 全是块注释）。
    pub has_doc: bool,
    /// 解析失败信息（行号 + 原因）。
    pub errors: Vec<String>,
}

/// 一次全量扫描的汇总。
#[derive(Debug, Default)]
pub struct Scan {
    pub units: Vec<Unit>,
    /// 按文件路径排序后的解析失败。
    pub failures: Vec<String>,
}

impl Scan {
    /// 全部调用点（按文件顺序）。
    pub fn calls(&self) -> impl Iterator<Item = (&Unit, &CallSite)> {
        self.units
            .iter()
            .flat_map(|unit| unit.calls.iter().map(move |call| (unit, call)))
    }

    pub fn total_lines(&self) -> usize {
        self.units.iter().map(|unit| unit.lines).sum()
    }

    /// 每个文件被 import 的名字集合（用来判「不是宿主而是本地模块」）。
    pub fn imported_names(&self) -> BTreeSet<String> {
        self.units
            .iter()
            .flat_map(|unit| unit.imports.iter().cloned())
            .collect()
    }
}

/// 扫描语料根下的所有 `*.js`，按 [`crate::config::Config`] 的 glob 分类。
pub fn scan(config: &crate::config::Config) -> Scan {
    let root = config.corpus_root();
    let mut scan = Scan::default();
    let mut files: Vec<(PathBuf, &'static str)> = Vec::new();

    for (globs, kind) in [
        (&config.corpus.routes, "route"),
        (&config.corpus.func, "func"),
        (&config.corpus.libs, "lib"),
    ] {
        for entry in walkdir::WalkDir::new(&root)
            .follow_links(false)
            .into_iter()
            .filter_map(Result::ok)
        {
            if !entry.file_type().is_file() {
                continue;
            }
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("js") {
                continue;
            }
            let rel = relative(&root, path);
            if excluded(&config.corpus.exclude, &rel) {
                continue;
            }
            if globs.iter().any(|glob| glob_match(glob, &rel)) {
                files.push((path.to_path_buf(), kind));
            }
        }
    }

    files.sort();
    files.dedup_by(|a, b| a.0 == b.0);

    for (path, kind) in files {
        let rel = relative(&root, &path);
        match std::fs::read_to_string(&path) {
            Ok(source) => scan.units.push(scan_unit(&rel, kind, &source)),
            Err(err) => {
                let message = format!("{rel}:0 读不到文件：{err}");
                scan.failures.push(message.clone());
                scan.units.push(Unit {
                    rel,
                    kind,
                    lines: 0,
                    calls: Vec::new(),
                    strings: Vec::new(),
                    imports: Vec::new(),
                    doc_tags: 0,
                    any_types: 0,
                    has_doc: false,
                    errors: vec![message],
                });
            }
        }
    }

    for unit in &scan.units {
        scan.failures.extend(unit.errors.iter().cloned());
    }
    scan
}

fn relative(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

fn excluded(prefixes: &[String], rel: &str) -> bool {
    prefixes
        .iter()
        .any(|prefix| rel == prefix || rel.starts_with(&format!("{prefix}/")))
}

/// 扫一个文件。
pub fn scan_unit(rel: &str, kind: &'static str, source: &str) -> Unit {
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, source, SourceType::mjs()).parse();

    let mut unit = Unit {
        rel: rel.to_string(),
        kind,
        lines: source.lines().count(),
        calls: Vec::new(),
        strings: Vec::new(),
        imports: Vec::new(),
        doc_tags: 0,
        any_types: 0,
        has_doc: false,
        errors: Vec::new(),
    };

    for error in &parsed.diagnostics {
        let line = error
            .labels
            .first()
            .map(|label| line_of(source, label.span().start))
            .unwrap_or(0);
        unit.errors
            .push(format!("{rel}:{line} 解析失败：{}", error.message));
    }
    // 解析失败时 AST 仍可能残缺，后面的统计没有意义，直接返回。
    if !unit.errors.is_empty() {
        return unit;
    }

    collect_imports(&parsed.program, source, &mut unit);
    collect_docs(&parsed.program, source, &mut unit);

    let mut collector = Collector {
        source,
        awaited: BTreeSet::new(),
        consumed: BTreeSet::new(),
        calls: Vec::new(),
        strings: Vec::new(),
    };
    collector.visit_program(&parsed.program);
    unit.calls = collector.calls;
    unit.strings = collector.strings;
    unit.calls.sort();
    unit.calls.dedup();
    unit.strings.sort();
    unit.strings.dedup();
    unit
}

fn collect_imports(program: &Program<'_>, _source: &str, unit: &mut Unit) {
    for statement in &program.body {
        match statement {
            oxc_ast::ast::Statement::ImportDeclaration(decl) => {
                if let Some(text) = decl.source.value.as_str() {
                    unit.imports.push(text.to_string());
                }
            }
            oxc_ast::ast::Statement::ExportAllDeclaration(decl) => {
                if let Some(text) = decl.source.value.as_str() {
                    unit.imports.push(text.to_string());
                }
            }
            _ => {}
        }
    }
    unit.imports.sort();
    unit.imports.dedup();
}

fn collect_docs(program: &Program<'_>, source: &str, unit: &mut Unit) {
    for comment in &program.comments {
        let text = &source[comment.span.start as usize..comment.span.end as usize];
        if !text.trim_start().starts_with("/*") {
            continue;
        }
        unit.has_doc = true;
        for tag in [
            "@param",
            "@returns",
            "@return",
            "@type",
            "@typedef",
            "@property",
        ] {
            unit.doc_tags += text.matches(tag).count();
        }
        for marker in ["{any}", "{*}", "<any>", "{Array<any>}", "{Object}"] {
            unit.any_types += text.matches(marker).count();
        }
    }
}

struct Collector<'a> {
    source: &'a str,
    awaited: BTreeSet<u32>,
    /// 已被 `+` 拼串整体消费的字面量（span 起点），不再单独成站点。
    consumed: BTreeSet<u32>,
    calls: Vec<CallSite>,
    strings: Vec<StrSite>,
}

impl<'a> Visit<'a> for Collector<'a> {
    fn visit_await_expression(&mut self, it: &oxc_ast::ast::AwaitExpression<'a>) {
        // 先登记再下潜：子节点（`await f(x)` 里的 `f(x)`）能读到这条记录。
        self.awaited.insert(it.argument.span().start);
        walk::walk_await_expression(self, it);
    }

    fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
        if let Expression::Identifier(id) = &it.callee {
            self.calls.push(CallSite {
                name: id.name.as_str().to_string(),
                argc: it.arguments.len(),
                line: line_of(self.source, it.span.start),
                awaited: self.awaited.contains(&it.span.start),
                spread: it
                    .arguments
                    .iter()
                    .any(|arg| matches!(arg, oxc_ast::ast::Argument::SpreadElement(_))),
            });
        }
        walk::walk_call_expression(self, it);
    }

    fn visit_string_literal(&mut self, it: &oxc_ast::ast::StringLiteral<'a>) {
        if self.consumed.contains(&it.span.start) {
            return;
        }
        if let Some(text) = it.value.as_str()
            && let Some(kind) = classify(text)
        {
            self.strings.push(StrSite {
                line: line_of(self.source, it.span.start),
                kind,
                dynamic: false,
                text: normalize(text),
            });
        }
        walk::walk_string_literal(self, it);
    }

    fn visit_template_literal(&mut self, it: &TemplateLiteral<'a>) {
        if self.consumed.contains(&it.span.start) {
            return;
        }
        let raw: String = it
            .quasis
            .iter()
            .map(|quasi| quasi.value.raw.as_str())
            .collect::<Vec<_>>()
            .join("${…}");
        if let Some(kind) = classify(&raw) {
            self.strings.push(StrSite {
                line: line_of(self.source, it.span.start),
                kind,
                dynamic: !it.expressions.is_empty(),
                text: normalize(&raw),
            });
        }
        walk::walk_template_literal(self, it);
    }

    /// `"select ... " + id + " from orders"`：整条 `+` 链拍平成一段，
    /// 只要拍平后像 SQL，就记成**动态**站点（这是注入面的判据来源）。
    fn visit_binary_expression(&mut self, it: &BinaryExpression<'a>) {
        if it.operator == BinaryOperator::Addition {
            let mut text = String::new();
            let left_literal = flatten_plus(&it.left, &mut text);
            let right_literal = flatten_plus(&it.right, &mut text);
            if let Some(kind) = classify(&text) {
                self.strings.push(StrSite {
                    line: line_of(self.source, it.span.start),
                    kind,
                    dynamic: !(left_literal && right_literal),
                    text: normalize(&text),
                });
                // 链里的字面量已经被这段整体代表，别再单独成站点。
                let mut spans = BTreeSet::new();
                collect_literal_spans(&it.left, &mut spans);
                collect_literal_spans(&it.right, &mut spans);
                self.consumed.extend(spans);
            }
        }
        walk::walk_binary_expression(self, it);
    }
}

/// 拍平 `+` 链；返回「是否全部由字面量构成」。
fn flatten_plus(expr: &Expression<'_>, out: &mut String) -> bool {
    match expr {
        Expression::StringLiteral(lit) => match lit.value.as_str() {
            Some(text) => {
                out.push_str(text);
                true
            }
            None => {
                out.push_str("${…}");
                false
            }
        },
        Expression::TemplateLiteral(tpl) => {
            for (index, quasi) in tpl.quasis.iter().enumerate() {
                out.push_str(quasi.value.raw.as_str());
                if index < tpl.expressions.len() {
                    out.push_str("${…}");
                }
            }
            tpl.expressions.is_empty()
        }
        Expression::ParenthesizedExpression(paren) => flatten_plus(&paren.expression, out),
        Expression::BinaryExpression(bin) if bin.operator == BinaryOperator::Addition => {
            let left = flatten_plus(&bin.left, out);
            let right = flatten_plus(&bin.right, out);
            left && right
        }
        _ => {
            out.push_str("${…}");
            false
        }
    }
}

fn collect_literal_spans(expr: &Expression<'_>, out: &mut BTreeSet<u32>) {
    match expr {
        Expression::StringLiteral(lit) => {
            out.insert(lit.span.start);
        }
        Expression::TemplateLiteral(tpl) => {
            out.insert(tpl.span.start);
        }
        Expression::ParenthesizedExpression(paren) => collect_literal_spans(&paren.expression, out),
        Expression::BinaryExpression(bin) if bin.operator == BinaryOperator::Addition => {
            collect_literal_spans(&bin.left, out);
            collect_literal_spans(&bin.right, out);
        }
        _ => {}
    }
}

/// 文本种类判定：宁可漏判（M0 只报不拦），也不要误判成「像 SQL」把噪声拉满。
fn classify(text: &str) -> Option<StrKind> {
    let head = text.trim_start();
    if head.is_empty() || head.len() > 8000 {
        return None;
    }
    let lower = head.to_ascii_lowercase();
    let graphql = lower.starts_with("query ")
        || lower.starts_with("query{")
        || lower.starts_with("mutation ")
        || lower.starts_with("mutation{")
        || lower.starts_with("fragment ")
        || lower.starts_with("subscription ")
        || (head.starts_with('{')
            && head.contains('}')
            && (head.contains(':') || head.contains('(')));
    if graphql {
        return Some(StrKind::Graphql);
    }
    let sql = (lower.starts_with("select ") || lower.starts_with("with "))
        && lower.contains(" from ")
        || lower.starts_with("insert into ")
        || lower.starts_with("update ")
        || lower.starts_with("delete from ");
    if sql {
        return Some(StrKind::Sql);
    }
    None
}

fn normalize(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// 1-based 行号：按字节偏移数换行符。
pub fn line_of(source: &str, offset: u32) -> usize {
    let end = (offset as usize).min(source.len());
    source[..end].bytes().filter(|byte| *byte == b'\n').count() + 1
}

/// 最小 glob：支持 `*`、`?`、`**`（`**` 只按整段匹配，够覆盖 `routes/**/*.js` 这类写法）。
pub fn glob_match(pattern: &str, path: &str) -> bool {
    let pattern: Vec<&str> = pattern.split('/').filter(|seg| !seg.is_empty()).collect();
    let path: Vec<&str> = path.split('/').filter(|seg| !seg.is_empty()).collect();
    matches(&pattern, &path)
}

fn matches(pattern: &[&str], path: &[&str]) -> bool {
    match (pattern.first(), path.first()) {
        (None, None) => true,
        (None, Some(_)) => false,
        (Some(&"**"), _) => {
            // `**` 吃掉 0..n 段。
            (0..=path.len()).any(|skip| matches(&pattern[1..], &path[skip..]))
        }
        (Some(seg), Some(part)) => segment_match(seg, part) && matches(&pattern[1..], &path[1..]),
        (Some(_), None) => false,
    }
}

fn segment_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    segment(&p, &t)
}

fn segment(pattern: &[char], text: &[char]) -> bool {
    match (pattern.first(), text.first()) {
        (None, None) => true,
        (None, Some(_)) => false,
        (Some('*'), _) => (0..=text.len()).any(|skip| segment(&pattern[1..], &text[skip..])),
        (Some('?'), Some(_)) => segment(&pattern[1..], &text[1..]),
        (Some(&c), Some(&d)) => c == d && segment(&pattern[1..], &text[1..]),
        (Some(_), None) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
import { AsyncPub, UtilPub } from "../../js/async.js";

/**
 * 取工作台
 * @param {Object} req 请求
 * @param {string} req.code 编码
 * @returns {Promise<Object>} 结果
 */
export async function main(req) {
  const order = await gql(`query Q($id: ID!) { order(id: $id) { id } }`, { id: req.id });
  const rows = await gql("select id, name from orders where id = ?", [req.id]);
  debug(req.code);
  const p = gql("query X { x }", {});
  return UtilPub.pick(order, ["id"]);
}
"#;

    #[test]
    fn extracts_calls_strings_and_docs() {
        let unit = scan_unit("routes/demo.js", "route", SAMPLE);
        assert!(unit.errors.is_empty(), "{:?}", unit.errors);
        assert_eq!(unit.kind, "route");

        let names: Vec<&str> = unit.calls.iter().map(|call| call.name.as_str()).collect();
        assert!(names.contains(&"gql"), "{names:?}");
        assert!(names.contains(&"debug"), "{names:?}");
        assert!(
            !names.contains(&"pick"),
            "`UtilPub.pick` 的 callee 是成员表达式，M0 不收：{names:?}"
        );

        let gql_calls: Vec<&CallSite> = unit
            .calls
            .iter()
            .filter(|call| call.name == "gql")
            .collect();
        assert_eq!(gql_calls.len(), 3, "三条 gql 调用");
        assert!(gql_calls.iter().filter(|call| call.awaited).count() == 2);
        assert!(
            gql_calls.iter().any(|call| !call.awaited),
            "`const p = gql(...)` 没 await，必须被记下"
        );

        let kinds: Vec<&str> = unit.strings.iter().map(|site| site.kind.label()).collect();
        assert!(kinds.contains(&"graphql"), "{kinds:?}");
        assert!(kinds.contains(&"sql"), "{kinds:?}");

        assert_eq!(unit.imports, vec!["../../js/async.js".to_string()]);
        assert!(unit.doc_tags >= 3, "{unit:?}");
        assert!(unit.has_doc);
    }

    #[test]
    fn parse_error_carries_line() {
        let unit = scan_unit("func/bad.js", "func", "export function main( {");
        assert_eq!(unit.errors.len(), 1, "{:?}", unit.errors);
        assert!(unit.errors[0].contains("bad.js:1"), "{:?}", unit.errors);
    }

    #[test]
    fn glob_covers_corpus_shapes() {
        assert!(glob_match("routes/**/*.js", "routes/a.js"));
        assert!(glob_match("routes/**/*.js", "routes/sub/a.js"));
        assert!(!glob_match("routes/**/*.js", "func/a.js"));
        assert!(glob_match("js/*.js", "js/async.js"));
        assert!(!glob_match("js/*.js", "js/deep/async.js"));
        assert!(glob_match("func/*.js", "func/ai_gen.js"));
    }
}
