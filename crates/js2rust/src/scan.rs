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

/// 一条「某个名字必须存在于某个模块」的约束。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportSpec {
    /// 模块写法（裸名或相对路径），归一化前。
    pub module: String,
    /// 期望存在于目标模块的名字：`import {a}` 是 `a`，`import a` 是 `default`，
    /// `export {a as b} from "m"` 是 `a`。
    pub imported: String,
    /// 本文件里的本地名（报错时给人看）。
    pub local: String,
    /// `import * as ns` / `export * from`：名字集合静态算不全，跳过名字核对。
    pub namespace: bool,
    /// `export { a as b } from "m"`：报错措辞不同（本地名是导出的那个名字）。
    pub reexport: bool,
    /// 行号（1 起）。
    pub line: usize,
}

/// 单个文件的扫描结果。
#[derive(Debug, Clone)]
pub struct Unit {
    /// 相对语料根，正斜杠分隔。
    pub rel: String,
    /// 文件名分类：`route` / `func` / `lib`。
    pub kind: &'static str,
    /// 源码原文。
    ///
    /// 留着它是因为「门禁校验的文本」和「编进字节码的文本」必须是**同一份**：
    /// 编译阶段再去读一次盘，文件在这几秒里被改就会得到「按 A 过门、按 B 出货」。
    pub source: String,
    pub lines: usize,
    pub calls: Vec<CallSite>,
    pub strings: Vec<StrSite>,
    /// 该文件 `import` 的模块路径（裸名或相对路径，归一化前的写法）。
    pub imports: Vec<String>,
    /// 该文件每条 `import`/再导出的**具名约束**（G5 静态核对链接用）。
    ///
    /// `imports` 只记「引了哪些模块」，够 G1 把导入名从宿主里摘出去；但「引进来的名字
    /// 在那个模块里到底存不存在」要靠这份明细——那是 QuickJS 只在**实例化**阶段才会报的
    /// 链接错（`Could not find export 'x' in module 'y'`），不静态核对就只能等运行期。
    pub import_specs: Vec<ImportSpec>,
    /// 该文件**本地可见的绑定名**：`import` 的本地名 + 顶层 `function`/`const`/`let`/`class`。
    ///
    /// G1 用它把「本地函数/导入的助手」从「宿主函数」里摘出去——不摘的话，
    /// 每调一次本地 helper 都会被报成「未声明宿主」，`host=error` 就永远开不起来。
    pub bindings: Vec<String>,
    /// 该文件**静态可见的导出名**（`export function f`、`export const f`、`export { a as b }`、
    /// `export default` → `default`）。
    ///
    /// 写进容器的导出表，让运行期不必先求值就知道这个脚本有哪些入口（`bridge!` 据此生成
    /// 一函数一方法的包装）。它是**静态**结果：`export *` 展开不进来（那种文件把
    /// `star_exports` 置真，宏就不给它们生成包装，调用仍按活命名空间判定）。
    pub exports: Vec<String>,
    /// 该文件有 `export * from "…"`：导出集合静态算不全。
    pub star_exports: bool,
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

    // 只走一遍树：同一文件若同时命中多组 glob，按 route > func > lib 归类
    // （入口优先——一个 route 被当成 lib 会让 G1 的「未声明名字」统计错位）。
    // 走树时的错误（根不存在、权限不够）不能咽掉：咽掉就变成「扫到 0 个脚本、
    // 五道门全绿、容器里一条脚本都没有」的假绿。下面是逐条进 `failures`。
    for entry in walkdir::WalkDir::new(&root)
        .follow_links(false)
        .into_iter()
        .filter_map(|entry| match entry {
            Ok(entry) => Some(entry),
            Err(err) => {
                scan.failures.push(format!(
                    "语料根 {} 走不下去：{err}（[corpus] root 与 include 对不对？）",
                    root.display()
                ));
                None
            }
        })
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
        let kind = [
            (&config.corpus.routes, "route"),
            (&config.corpus.func, "func"),
            (&config.corpus.libs, "lib"),
        ]
        .into_iter()
        .find_map(|(globs, kind)| {
            globs
                .iter()
                .any(|glob| glob_match(glob, &rel))
                .then_some(kind)
        });
        if let Some(kind) = kind {
            files.push((path.to_path_buf(), kind));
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
                    source: String::new(),
                    lines: 0,
                    calls: Vec::new(),
                    strings: Vec::new(),
                    imports: Vec::new(),
                    bindings: Vec::new(),
                    exports: Vec::new(),
                    star_exports: false,
                    doc_tags: 0,
                    any_types: 0,
                    has_doc: false,
                    import_specs: Vec::new(),
                    errors: vec![message],
                });
            }
        }
    }

    for unit in &scan.units {
        scan.failures.extend(unit.errors.iter().cloned());
    }

    // 一条脚本都没扫到 = 配置写错（root 指错、glob 拼错、忘了 include），必须硬失败：
    // 否则 CI 全绿、`build.rs` 造出一个空容器，线上第一条请求就是 `MissingScript`。
    if scan.units.is_empty() {
        scan.failures.push(format!(
            "语料根 {} 下一个 *.js 都没扫到：检查 [corpus] 的 root 与 route/func/lib 三组 glob",
            root.display()
        ));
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
        source: source.to_string(),
        lines: source.lines().count(),
        calls: Vec::new(),
        strings: Vec::new(),
        imports: Vec::new(),
        import_specs: Vec::new(),
        bindings: Vec::new(),
        exports: Vec::new(),
        star_exports: false,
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
    collect_bindings(&parsed.program, &mut unit);
    collect_exports(&parsed.program, &mut unit);
    collect_docs(&parsed.program, source, &mut unit);

    let mut collector = Collector {
        source,
        awaited: BTreeSet::new(),
        consumed: BTreeSet::new(),
        plus_spans: Vec::new(),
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

fn collect_imports(program: &Program<'_>, source: &str, unit: &mut Unit) {
    use oxc_ast::ast::{ImportDeclarationSpecifier, ModuleExportName, Statement};

    fn name_of(name: &ModuleExportName<'_>) -> String {
        match name {
            ModuleExportName::IdentifierName(id) => id.name.as_str().to_string(),
            ModuleExportName::IdentifierReference(id) => id.name.as_str().to_string(),
            ModuleExportName::StringLiteral(lit) => {
                lit.value.as_str().unwrap_or_default().to_string()
            }
        }
    }

    let mut specs: Vec<ImportSpec> = Vec::new();
    for statement in &program.body {
        match statement {
            Statement::ImportDeclaration(decl) => {
                let module = match decl.source.value.as_str() {
                    Some(text) => text.to_string(),
                    None => continue,
                };
                unit.imports.push(module.clone());
                let line = line_of(source, decl.span.start);
                let Some(specifiers) = &decl.specifiers else {
                    // 纯副作用导入 `import "m"`：只要求模块能解析到。
                    specs.push(ImportSpec {
                        module,
                        imported: String::new(),
                        local: String::new(),
                        namespace: true,
                        reexport: false,
                        line,
                    });
                    continue;
                };
                for specifier in specifiers {
                    specs.push(match specifier {
                        ImportDeclarationSpecifier::ImportSpecifier(spec) => ImportSpec {
                            module: module.clone(),
                            imported: name_of(&spec.imported),
                            local: spec.local.name.as_str().to_string(),
                            namespace: false,
                            reexport: false,
                            line,
                        },
                        ImportDeclarationSpecifier::ImportDefaultSpecifier(spec) => ImportSpec {
                            module: module.clone(),
                            imported: "default".to_string(),
                            local: spec.local.name.as_str().to_string(),
                            namespace: false,
                            reexport: false,
                            line,
                        },
                        ImportDeclarationSpecifier::ImportNamespaceSpecifier(spec) => ImportSpec {
                            module: module.clone(),
                            imported: String::new(),
                            local: spec.local.name.as_str().to_string(),
                            namespace: true,
                            reexport: false,
                            line,
                        },
                    });
                }
            }
            // `export { a as b } from "m"`：要求 m 里真有 a，否则实例化期就报错。
            Statement::ExportFromDeclaration(decl) => {
                let Some(text) = decl.source.value.as_str() else {
                    continue;
                };
                unit.imports.push(text.to_string());
                let line = line_of(source, decl.span.start);
                for specifier in &decl.specifiers {
                    specs.push(ImportSpec {
                        module: text.to_string(),
                        // `export { local as exported } from "m"`：要核对的是 local 那个名字。
                        imported: name_of(&specifier.local),
                        local: name_of(&specifier.exported),
                        namespace: false,
                        reexport: true,
                        line,
                    });
                }
            }
            // `export * from "m"`：只要求模块能解析到，名字集合静态算不全。
            Statement::ExportAllDeclaration(decl) => {
                if let Some(text) = decl.source.value.as_str() {
                    unit.imports.push(text.to_string());
                    specs.push(ImportSpec {
                        module: text.to_string(),
                        imported: String::new(),
                        local: String::new(),
                        namespace: true,
                        reexport: false,
                        line: line_of(source, decl.span.start),
                    });
                }
            }
            _ => {}
        }
    }
    unit.imports.sort();
    unit.imports.dedup();
    specs.sort_by(|a, b| {
        a.module
            .cmp(&b.module)
            .then(a.line.cmp(&b.line))
            .then(a.imported.cmp(&b.imported))
    });
    specs.dedup();
    unit.import_specs = specs;
}

fn collect_bindings(program: &Program<'_>, unit: &mut Unit) {
    use oxc_ast::ast::{
        BindingPattern, Class, Declaration, ExportDefaultDeclarationKind, Function,
        ImportDeclarationSpecifier, Statement, VariableDeclaration,
    };

    fn function_name<'a>(declaration: &Function<'a>) -> Option<&'a str> {
        declaration.id.as_ref().map(|id| id.name.as_str())
    }
    fn class_name<'a>(declaration: &Class<'a>) -> Option<&'a str> {
        declaration.id.as_ref().map(|id| id.name.as_str())
    }
    fn variable_names(declaration: &VariableDeclaration<'_>, out: &mut Vec<String>) {
        for declarator in &declaration.declarations {
            if let BindingPattern::BindingIdentifier(id) = &declarator.id {
                out.push(id.name.as_str().to_string());
            }
        }
    }
    fn declaration_names(declaration: &Declaration<'_>, out: &mut Vec<String>) {
        match declaration {
            Declaration::FunctionDeclaration(decl) => {
                out.extend(function_name(decl.as_ref()).map(str::to_string));
            }
            Declaration::ClassDeclaration(decl) => {
                out.extend(class_name(decl.as_ref()).map(str::to_string));
            }
            Declaration::VariableDeclaration(decl) => variable_names(decl.as_ref(), out),
            _ => {}
        }
    }

    let mut names: Vec<String> = Vec::new();
    for statement in &program.body {
        match statement {
            Statement::ImportDeclaration(decl) => {
                if let Some(specifiers) = &decl.specifiers {
                    for specifier in specifiers {
                        let local = match specifier {
                            ImportDeclarationSpecifier::ImportSpecifier(spec) => &spec.local,
                            ImportDeclarationSpecifier::ImportDefaultSpecifier(spec) => &spec.local,
                            ImportDeclarationSpecifier::ImportNamespaceSpecifier(spec) => {
                                &spec.local
                            }
                        };
                        names.push(local.name.as_str().to_string());
                    }
                }
            }
            // `export const x = …` 在 0.158 里走 `ExportDeclaration`；
            // `export { a }` / `export default f` 的那种另外算（它们不引入新名字的绑定语义
            // 与本地调用无关，故不处理）。
            Statement::ExportDeclaration(export) => {
                declaration_names(&export.declaration, &mut names);
            }
            Statement::FunctionDeclaration(decl) => {
                names.extend(function_name(decl.as_ref()).map(str::to_string));
            }
            Statement::ClassDeclaration(decl) => {
                names.extend(class_name(decl.as_ref()).map(str::to_string));
            }
            Statement::VariableDeclaration(decl) => variable_names(decl, &mut names),
            Statement::ExportDefaultDeclaration(export) => match &export.declaration {
                ExportDefaultDeclarationKind::FunctionDeclaration(decl) => {
                    names.extend(function_name(decl.as_ref()).map(str::to_string));
                }
                ExportDefaultDeclarationKind::ClassDeclaration(decl) => {
                    names.extend(class_name(decl.as_ref()).map(str::to_string));
                }
                _ => {}
            },
            _ => {}
        }
    }
    names.sort();
    names.dedup();
    unit.bindings = names;
}

/// 收集**静态可见的导出名**，写进容器的导出表（`bridge!` 据此生成一函数一方法的包装）。
///
/// 三种写法分开处理：
/// - `export function f` / `export const f = …`：直接有名字；
/// - `export { a, b as c }` / `export default f`：取**导出侧**的名字（`as` 右边的、`default`）；
/// - `export * from "…"`：静态算不全，只把 `star_exports` 置真（宏不给这种文件生成包装，
///   调用仍以活命名空间的真实键为准）。
fn collect_exports(program: &Program<'_>, unit: &mut Unit) {
    use oxc_ast::ast::{BindingPattern, Declaration, ModuleExportName, Statement};

    fn module_export_name(name: &ModuleExportName<'_>) -> String {
        match name {
            ModuleExportName::IdentifierName(id) => id.name.as_str().to_string(),
            ModuleExportName::IdentifierReference(id) => id.name.as_str().to_string(),
            // 字符串字面量导出名（`export { a as "x-y" }`）：`as_str` 对含孤立代理的
            // 字面量返回 `None`，那种名字反正也不会被宏用，取空串跳过即可。
            ModuleExportName::StringLiteral(lit) => {
                lit.value.as_str().unwrap_or_default().to_string()
            }
        }
    }

    let mut names: Vec<String> = Vec::new();
    for statement in &program.body {
        match statement {
            Statement::ExportDeclaration(export) => match &export.declaration {
                Declaration::FunctionDeclaration(decl) => {
                    if let Some(id) = &decl.id {
                        names.push(id.name.as_str().to_string());
                    }
                }
                // `export const f = () => …` 导出的是**绑定名**：生成期不判它是不是函数，
                // 名字照登（运行期 `NotCallable` 兜住「导出常量当函数调」）。
                Declaration::VariableDeclaration(decl) => {
                    for declarator in &decl.declarations {
                        if let BindingPattern::BindingIdentifier(id) = &declarator.id {
                            names.push(id.name.as_str().to_string());
                        }
                    }
                }
                _ => {}
            },
            Statement::ExportNamedDeclaration(decl) => {
                for specifier in &decl.specifiers {
                    names.push(module_export_name(&specifier.exported));
                }
            }
            // `export default` 的导出名恒为 `default`；`export default function f` 里的 `f`
            // 只是文件内的绑定名，不是导出名，别混进来。
            // `export { a as b } from "m"`：oxc 0.158 把它单列成 `ExportFromDeclaration`，
            // 导出名是 `exported` 那一侧。漏了这个分支，入口契约会把「转手导出 route 的脚本」
            // 误报成「没有导出 route」，容器条目表也会缺名字。
            Statement::ExportFromDeclaration(decl) => {
                for specifier in &decl.specifiers {
                    names.push(module_export_name(&specifier.exported));
                }
            }
            Statement::ExportDefaultDeclaration(_) => names.push("default".to_string()),
            Statement::ExportAllDeclaration(_) => unit.star_exports = true,
            _ => {}
        }
    }
    names.sort();
    names.dedup();
    unit.exports = names;
}

fn collect_docs(program: &Program<'_>, source: &str, unit: &mut Unit) {
    for comment in &program.comments {
        let text = &source[comment.span.start as usize..comment.span.end as usize];
        if !text.trim_start().starts_with("/*") {
            continue;
        }
        unit.has_doc = true;
        for tag in ["@param", "@type", "@typedef", "@property"] {
            unit.doc_tags += text.matches(tag).count();
        }
        // `@returns` 里含 `@return`，两个都直接数会双计：`@return` 只认后面不跟 `s` 的。
        unit.doc_tags += text.matches("@returns").count() + count_tag(text, "@return");
        for marker in ["{any}", "{*}", "<any>", "{Array<any>}", "{Object}"] {
            unit.any_types += text.matches(marker).count();
        }
    }
}

/// 数 `tag` 的出现次数，但**跳过后面紧跟 `s` 的那些**（`@return` vs `@returns`）。
fn count_tag(text: &str, tag: &str) -> usize {
    let mut count = 0;
    let mut rest = text;
    while let Some(index) = rest.find(tag) {
        let after = &rest[index + tag.len()..];
        if !after.starts_with('s') {
            count += 1;
        }
        rest = after;
    }
    count
}

struct Collector<'a> {
    source: &'a str,
    awaited: BTreeSet<u32>,
    /// 已被 `+` 拼串整体消费的字面量（span 起点），不再单独成站点。
    consumed: BTreeSet<u32>,
    /// 已经作为「一条拼串」登记过的 `+` 表达式 span。`a + b + c` 会被访问器先看到外层、
    /// 再看到里层；没有这张表，里层 `a + b` 若自己也像 SQL，就会为**同一条语句**再报一处。
    plus_spans: Vec<(u32, u32)>,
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
        // 外层 `+` 已经代表过这条链：里层再报一次就是「一条语句算两处」，
        // 会把 G3 的数字虚高，业务照着数字排期会以为有两处要改。
        let already_covered = self
            .plus_spans
            .iter()
            .any(|&(start, end)| it.span.start >= start && it.span.end <= end);
        if it.operator == BinaryOperator::Addition && !already_covered {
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
                self.plus_spans.push((it.span.start, it.span.end));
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
        // `update ` 太宽（`"update status ..."` 也会命中），要求同一句里有 ` set `。
        || (lower.starts_with("update ") && lower.contains(" set "))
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

    /// 空语料必须硬失败：否则 CI 全绿、容器里一条脚本都没有，线上第一条请求就 `MissingScript`。
    fn scan_with_root(root: &str) -> Scan {
        let dir = std::env::temp_dir().join(format!(
            "js2rust-scan-{}-{}",
            std::process::id(),
            root.len()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = dir.join("js2rust.toml");
        std::fs::write(
            &cfg,
            format!("schema = \"v4\"\n[corpus]\nroot = \"{root}\"\n"),
        )
        .unwrap();
        let config = crate::config::Config::load(&cfg).expect("读配置");
        std::fs::remove_file(&cfg).ok();
        std::fs::remove_dir_all(&dir).ok();
        scan(&config)
    }

    #[test]
    fn empty_corpus_is_a_hard_failure() {
        let empty = std::env::temp_dir().join(format!("js2rust-empty-{}", std::process::id()));
        std::fs::create_dir_all(&empty).unwrap();
        let scan = scan_with_root(&empty.to_string_lossy());
        assert!(scan.units.is_empty());
        assert!(
            scan.failures.iter().any(|msg| msg.contains("都没扫到")),
            "{:?}",
            scan.failures
        );
        std::fs::remove_dir_all(&empty).ok();
    }

    #[test]
    fn missing_corpus_root_is_a_hard_failure() {
        let missing = std::env::temp_dir().join(format!("js2rust-missing-{}", std::process::id()));
        let scan = scan_with_root(&missing.to_string_lossy());
        assert!(!scan.failures.is_empty(), "根不存在也要报出来");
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

    #[test]
    fn one_concatenated_statement_counts_as_one_site() {
        // 外层 `a + b + v` 与里层 `a + b` 都像 SQL，但那是**同一条语句**：
        // 只许登记一处，否则 G3 的「拼接 N 处」会虚高。
        let unit = scan_unit(
            "js/sql_chain.js",
            "lib",
            "export function f(v){ return \"select a from t where x=1\" + \" and y=\" + v; }\n",
        );
        assert!(unit.errors.is_empty(), "{:?}", unit.errors);
        let sql: Vec<&StrSite> = unit
            .strings
            .iter()
            .filter(|site| site.kind == StrKind::Sql)
            .collect();
        assert_eq!(sql.len(), 1, "同一条语句只算一处：{:?}", sql);
        assert!(sql[0].dynamic, "带变量就是动态站点：{:?}", sql[0]);
    }

    #[test]
    fn reexport_from_is_recorded_as_export_name() {
        let unit = crate::scan::scan_unit(
            "routes/reexport.js",
            "route",
            "export { route } from \"../js/impl.js\";\n",
        );
        assert!(
            unit.exports.iter().any(|name| name == "route"),
            "转手导出的名字要进导出表：{:?}",
            unit.exports
        );
        assert_eq!(unit.import_specs.len(), 1);
        assert!(unit.import_specs[0].reexport);
        assert_eq!(unit.import_specs[0].imported, "route");
    }
}
