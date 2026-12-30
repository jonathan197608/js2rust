//! 五道门。
//!
//! | 门 | 查什么 | 为什么值这个钱 |
//! |----|--------|----------------|
//! | G1 宿主契约 | 名字存在 / 参数个数 / `async` 是否被 `await` | 宿主是 Rust 写的，JS 里写错一个名字、少一个参数、忘了 `await`，运行期就是静默 `null` 或形状错乱——这是本项目最容易踩且最难查的一类 bug |
//! | G2 GraphQL | 内联串对 `schema.graphql` | 内联串共 477 处，字段名写错在运行期只表现为「返回空」 |
//! | G3 SQL | 这条 SQL 是不是拼出来的 | SQL 在 JS 侧只能拼（`rows(sql:)` 没有参数位），拼串就是注入面；静态 SQL 由 Rust 宿主函数封装后，sqlx 的编译期校验自然覆盖 |
//! | G4 类型债务 | JSDoc 里的 `any` 槽只许降不许升 | jsdoc2ts 已把告警压到「只剩必须改源码」，清零不现实，**只许降**是可持续的口径 |
//! | G5 模块契约 | `import` 的名字是否真在目标模块的导出里、入口脚本是否导出 `route`/`main` | 这类错 QuickJS 只在**实例化**才报，落业务就是「冷门路由第一次被调用就 500」 |
//!
//! 五道门都已落地。**没有静默跳过**：G2 在没配 `[graphql].schema` 时会在报告里打
//! `[PEND]` 并说明「本轮没有校验过任何内联串」；G4 的基线文件坏掉时按不合处理，
//! 而不是当成「还没有基线」把门关掉。

use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::config::{Config, Level};
use crate::scan::{Scan, StrKind, Unit};

/// 门编号。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gate {
    Host,
    Graphql,
    Sql,
    Typing,
    Contract,
}

impl Gate {
    pub fn label(self) -> &'static str {
        match self {
            Gate::Host => "G1 宿主契约",
            Gate::Graphql => "G2 GraphQL",
            Gate::Sql => "G3 SQL",
            Gate::Typing => "G4 类型债务",
            Gate::Contract => "G5 模块契约",
        }
    }

    /// 清单里这类记录的 `kind` 字段。
    pub fn key(self) -> &'static str {
        match self {
            Gate::Host => "host",
            Gate::Graphql => "graphql",
            Gate::Sql => "sql",
            Gate::Typing => "typing",
            Gate::Contract => "contract",
        }
    }
}

/// 一条不合。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub path: String,
    pub line: usize,
    pub message: String,
}

impl std::fmt::Display for Finding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{} {}", self.path, self.line, self.message)
    }
}

/// 一道门的结果。
#[derive(Debug, Clone)]
pub struct GateReport {
    pub gate: Gate,
    pub level: Level,
    pub findings: Vec<Finding>,
    /// 汇总说明（成功也要说话：让人知道这一门到底扫了多少东西）。
    pub notes: Vec<String>,
    /// 尚未实现（配置开了档位但本轮没有实现）。
    pub pending: bool,
}

impl GateReport {
    pub(crate) fn new(gate: Gate, level: Level) -> Self {
        Self {
            gate,
            level,
            findings: Vec::new(),
            notes: Vec::new(),
            pending: false,
        }
    }

    /// 是否通过：`off`/`warn` 恒通过；`error` 看有没有不合。
    pub fn passed(&self) -> bool {
        !self.level.fails() || self.findings.is_empty()
    }
}

/// 跑五道门。
pub fn run(config: &Config, scan: &Scan) -> Vec<GateReport> {
    vec![
        host_gate(config, scan),
        graphql_gate(config, scan),
        sql_gate(config, scan),
        typing_gate(config, scan),
        crate::contract::gate(config, scan),
    ]
}

// ---------------------------------------------------------------- G1 宿主契约

/// JS 内置全局（按字节序排好，供二分）。
///
/// 语料里 `parseInt` / `String` / `Number` 这类调用到处都有，它们由引擎自带、
/// 不需要 `[host.funcs]` 声明。不摘掉就会被报成「未声明宿主」——真语料里
/// 这类误判曾经占 306 个未声明名字里的一大半。
///
/// 只收**确实由 QuickJS 提供**的（`Buffer`、`require` 之类宿主是自己补的，不在此列，
/// 它们该由 `[host.funcs]` 或 `[host].ignore` 交代）。
const JS_BUILTINS: [&str; 33] = [
    "Array",
    "ArrayBuffer",
    "BigInt",
    "Boolean",
    "Date",
    "Error",
    "Function",
    "JSON",
    "Map",
    "Math",
    "Number",
    "Object",
    "Promise",
    "Proxy",
    "RangeError",
    "ReferenceError",
    "Reflect",
    "RegExp",
    "Set",
    "String",
    "Symbol",
    "SyntaxError",
    "TypeError",
    "URL",
    "URLSearchParams",
    "WeakMap",
    "WeakSet",
    "decodeURIComponent",
    "encodeURIComponent",
    "isFinite",
    "isNaN",
    "parseFloat",
    "parseInt",
];

fn is_js_builtin(name: &str) -> bool {
    JS_BUILTINS.binary_search(&name).is_ok()
}

fn host_gate(config: &Config, scan: &Scan) -> GateReport {
    let mut report = GateReport::new(Gate::Host, config.gates.host);
    if config.gates.host == Level::Off {
        return report;
    }

    // 未声明的名字：按调用点计数，报告里只出 Top 20，全量在清单里。
    // 先摘掉**本地绑定**（`import` 进来的、本文件顶层 `function`/`const`/`class`）：
    // 它们不是宿主全局，报成「未声明宿主」就是纯误判，`host=error` 会因此永远开不起来。
    let mut unknown: BTreeMap<&str, (usize, &Unit, usize)> = BTreeMap::new();
    let mut declared_seen = 0usize;
    let mut local_calls = 0usize;
    let mut builtin_calls = 0usize;

    for (unit, call) in scan.calls() {
        if config.host.ignored(&call.name) {
            continue;
        }
        if unit
            .bindings
            .binary_search_by(|bind| bind.as_str().cmp(call.name.as_str()))
            .is_ok()
        {
            local_calls += 1;
            continue;
        }
        if is_js_builtin(&call.name) {
            builtin_calls += 1;
            continue;
        }
        match config.host.lookup(&call.name) {
            Some(spec) => {
                declared_seen += 1;
                if let Some(message) = spec.arity_check(call.argc) {
                    report.findings.push(Finding {
                        path: unit.rel.clone(),
                        line: call.line,
                        message: format!("{}：{message}", call.name),
                    });
                }
                if spec.is_async && !call.awaited {
                    report.findings.push(Finding {
                        path: unit.rel.clone(),
                        line: call.line,
                        message: format!(
                            "{}：宿主是 async，调用点没有 await（拿到的是 Promise，不是结果）",
                            call.name
                        ),
                    });
                }
            }
            None => {
                let entry = unknown
                    .entry(call.name.as_str())
                    .or_insert((0, unit, call.line));
                entry.0 += 1;
            }
        }
    }

    report.notes.push(format!(
        "声明宿主调用 {} 处；本地/导入的调用 {} 处、引擎内置调用 {} 处（都不计未声明）；\
         未声明名字 {} 个（共 {} 处）",
        declared_seen,
        local_calls,
        builtin_calls,
        unknown.len(),
        unknown.values().map(|(n, _, _)| n).sum::<usize>()
    ));
    let mut top: Vec<(&str, usize)> = unknown
        .iter()
        .map(|(name, (n, _, _))| (*name, *n))
        .collect();
    top.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    if !top.is_empty() {
        report.notes.push(format!(
            "未声明 Top：{}",
            top.iter()
                .take(20)
                .map(|(name, n)| format!("{name}({n})"))
                .collect::<Vec<_>>()
                .join(" ")
        ));
    }

    if config.host.strict {
        for (name, (count, unit, line)) in &unknown {
            report.findings.push(Finding {
                path: unit.rel.clone(),
                line: *line,
                message: format!("{name}：不是声明过的宿主函数（共 {count} 处调用）"),
            });
        }
    }
    report.findings.sort_by(|a, b| {
        a.path
            .cmp(&b.path)
            .then(a.line.cmp(&b.line))
            .then(a.message.cmp(&b.message))
    });
    report
}

// ------------------------------------------------------------------ G2 / G3

/// G2 内联 GraphQL：把每一处内联串对一份 SDL 校验（字段 / 必填参数 / 叶子与选择集 / 枚举 / 变量）。
///
/// 两条「不假装」的规则：
///
/// 1. **没配 `[graphql].schema` 就打 `[PEND]`**，不假装校验过；
/// 2. **含插值的串按骨架校验**：把插值从骨架里摘掉（在引号内换成 `x`、在引号外直接删），
///    解析得过就照常判字段；解析不过只记账不报——插值可能代表整段字段/参数，
///    摘不干净是正常的，报出来就是误判。
fn graphql_gate(config: &Config, scan: &Scan) -> GateReport {
    let mut report = GateReport::new(Gate::Graphql, config.gates.graphql);
    if config.gates.graphql == Level::Off {
        return report;
    }

    let Some(path) = config.schema_path() else {
        report.pending = true;
        report
            .notes
            .push("未配置 [graphql].schema，G2 未生效（报告打 [PEND]，不会静默放过）".to_string());
        return report;
    };

    let schema = match crate::graphql::Schema::load(&path) {
        Ok(schema) => schema,
        Err(err) => {
            // schema 读不到/读不懂是配置错误，不该被档位 warn 藏起来。
            report.findings.push(Finding {
                path: path.display().to_string(),
                line: 0,
                message: err,
            });
            report
                .notes
                .push("schema 不可用，本轮没有任何内联串被校验".to_string());
            return report;
        }
    };

    let allow: std::collections::BTreeSet<&str> =
        config.graphql.allow.iter().map(String::as_str).collect();

    let mut static_sites = 0usize;
    let mut dynamic_sites = 0usize;
    let mut checked = 0usize;
    let mut skipped = 0usize;
    let mut allowed = 0usize;

    for unit in &scan.units {
        for site in unit
            .strings
            .iter()
            .filter(|site| site.kind == StrKind::Graphql)
        {
            let at = format!("{}:{}", unit.rel, site.line);
            if allow.contains(at.as_str()) {
                allowed += 1;
                continue;
            }
            if site.dynamic {
                dynamic_sites += 1;
            } else {
                static_sites += 1;
            }

            let text = if site.dynamic {
                skeleton(&site.text)
            } else {
                site.text.clone()
            };
            match crate::graphql::validate(&schema, &text) {
                Ok(errors) => {
                    checked += 1;
                    let hint = if site.dynamic {
                        "（动态拼接，按骨架校验）"
                    } else {
                        ""
                    };
                    for error in errors {
                        report.findings.push(Finding {
                            path: unit.rel.clone(),
                            line: site.line,
                            message: format!("内联 GraphQL 不合{hint}：{error}"),
                        });
                    }
                }
                Err(err) => {
                    // 解析不了只在「确定是 GraphQL」时报错：`classify` 会把 `{ ... }`
                    // 这种对象字面量也算成候选站点，把它当语法错报出来就是误判。
                    if site.dynamic || !certain_graphql(&site.text) {
                        skipped += 1;
                    } else {
                        checked += 1;
                        report.findings.push(Finding {
                            path: unit.rel.clone(),
                            line: site.line,
                            message: format!("内联 GraphQL 不合：{err}"),
                        });
                    }
                }
            }
        }
    }

    report.notes.push(format!(
        "内联 GraphQL 站点 {} 处（静态 {static_sites} / 动态 {dynamic_sites}）；\
         schema {} 个类型，校验 {checked} 处，跳过 {skipped} 处，已放行 {allowed} 处",
        static_sites + dynamic_sites,
        schema.type_count
    ));
    if schema.extensions > 0 {
        report.notes.push(format!(
            "schema 里有 {} 处 `extend type`：本实现不合并扩展，靠扩展加出来的字段会被判成 \
             「不在类型上」。请把扩展并进原类型定义，或把该站点加进 [graphql].allow",
            schema.extensions
        ));
    }

    report.findings.sort_by(|a, b| {
        a.path
            .cmp(&b.path)
            .then(a.line.cmp(&b.line))
            .then(a.message.cmp(&b.message))
    });
    report
}

/// 「确定是 GraphQL」：以显式操作关键字开头。裸 `{ ... }` 只是候选，不作断言。
fn certain_graphql(text: &str) -> bool {
    let head = text.trim_start().to_ascii_lowercase();
    ["query", "mutation", "subscription", "fragment"]
        .iter()
        .any(|keyword| {
            head.strip_prefix(keyword)
                .is_some_and(|rest| rest.starts_with(|c: char| c.is_whitespace() || c == '{'))
        })
}

/// 把 `${…}` 这类插值从 GraphQL 骨架里摘掉，尽量让骨架仍是合法文档：
///
/// - 引号内（`code: "${…}"`）→ 换成 `x`；
/// - 参数值位或列表项（前一个非空字符是 `:` `,` `(` `[`）→ 换成 `0`
///   （`input: [${…}]` → `input: [0]`）；
/// - 其余（典型是整段字段 `${fields}`）→ 直接删，删完若语法不成立就按动态站点跳过。
fn skeleton(text: &str) -> String {
    const MARK: &str = "${…}";
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(index) = rest.find(MARK) {
        out.push_str(&rest[..index]);
        match out.trim_end().chars().last() {
            Some('"') | Some('\'') | Some('`') => out.push('x'),
            Some(':' | ',' | '(' | '[') => out.push('0'),
            _ => {}
        }
        rest = &rest[index + MARK.len()..];
    }
    out.push_str(rest);
    out
}

/// G3 内联 SQL：只判一件事——**这条 SQL 是不是拼出来的**（`${…}` 插值或 `+` 拼串）。
///
/// 为什么只留这一条：JS 侧执行 SQL 的唯一通道是宿主 `rows(sql)`，它只收一个字符串、
/// 没有参数位，所以「拼」在这条路径上是唯一写法，也就成了唯一稳定可判的风险。
/// 表名/列名/语句结构不在这里判——静态 SQL 改由 Rust 宿主函数封装后（`sqlx::query!`
/// 那一侧），sqlx 的编译期校验会把表名、类型、列名一次管干净，比在这里维护第二份
/// DDL 快照更可靠。
fn sql_gate(config: &Config, scan: &Scan) -> GateReport {
    let mut report = GateReport::new(Gate::Sql, config.gates.sql);
    if config.gates.sql == Level::Off {
        return report;
    }

    let allow: std::collections::BTreeSet<&str> =
        config.sql.allow.iter().map(String::as_str).collect();

    let mut sites = 0usize;
    let mut dynamic = 0usize;
    let mut allowed = 0usize;

    for unit in &scan.units {
        for site in unit.strings.iter().filter(|site| site.kind == StrKind::Sql) {
            sites += 1;
            if allow.contains(format!("{}:{}", unit.rel, site.line).as_str()) {
                allowed += 1;
                continue;
            }
            if site.dynamic {
                dynamic += 1;
                report.findings.push(Finding {
                    path: unit.rel.clone(),
                    line: site.line,
                    message: format!("SQL 是拼出来的（注入面）：{}", head(&site.text)),
                });
            }
        }
    }

    report.notes.push(format!(
        "内联 SQL 站点 {sites} 处（拼接 {dynamic} 处，已放行 {allowed} 处）"
    ));

    report.findings.sort_by(|a, b| {
        a.path
            .cmp(&b.path)
            .then(a.line.cmp(&b.line))
            .then(a.message.cmp(&b.message))
    });
    report
}

fn head(text: &str) -> &str {
    text.lines().next().unwrap_or("").trim()
}

// ------------------------------------------------------------- G4 类型债务

/// G4 基线：`{ "total": n, "files": { "routes/a.js": n } }`。
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct Baseline {
    pub total: usize,
    pub files: BTreeMap<String, usize>,
}

/// 从扫描结果算基线（只统计有 `any` 债务的文件）。
pub fn baseline_of(scan: &Scan) -> Baseline {
    let mut files = BTreeMap::new();
    let mut total = 0;
    for unit in &scan.units {
        if unit.any_types > 0 {
            files.insert(unit.rel.clone(), unit.any_types);
            total += unit.any_types;
        }
    }
    Baseline { total, files }
}

fn typing_gate(config: &Config, scan: &Scan) -> GateReport {
    let mut report = GateReport::new(Gate::Typing, config.gates.typing);
    if config.gates.typing == Level::Off {
        return report;
    }
    let actual = baseline_of(scan);
    report.notes.push(format!(
        "any 债务 {} 处 / {} 个文件；JSDoc 标签 {} 个",
        actual.total,
        actual.files.len(),
        scan.units.iter().map(|unit| unit.doc_tags).sum::<usize>()
    ));

    let path: PathBuf = config.baseline_path();
    let baseline = match std::fs::read_to_string(&path) {
        Ok(text) => match serde_json::from_str::<Baseline>(&text) {
            Ok(baseline) => Some(baseline),
            Err(err) => {
                // 基线存在但读不懂 ≠ 没有基线：静默降级等于把这门关掉了。
                report.findings.push(Finding {
                    path: path.display().to_string(),
                    line: 0,
                    message: format!(
                        "基线读不懂（{err}）；先修好它或删掉重跑 `cargo js2rust baseline`"
                    ),
                });
                return report;
            }
        },
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) => {
            report.findings.push(Finding {
                path: path.display().to_string(),
                line: 0,
                message: format!(
                    "基线读不到（{err}）；先修好它或删掉重跑 `cargo js2rust baseline`"
                ),
            });
            return report;
        }
    };

    let Some(baseline) = baseline else {
        report.notes.push(format!(
            "还没有基线（{}），先跑 `cargo js2rust baseline` 落盘再纳入门禁",
            path.display()
        ));
        return report;
    };

    if actual.total > baseline.total {
        report.findings.push(Finding {
            path: path.display().to_string(),
            line: 0,
            message: format!(
                "any 债务从 {} 涨到 {}（只许降不许升）",
                baseline.total, actual.total
            ),
        });
    }
    for (rel, count) in &actual.files {
        match baseline.files.get(rel) {
            Some(allowed) if count > allowed => report.findings.push(Finding {
                path: rel.clone(),
                line: 0,
                message: format!("any 债务 {count} > 基线 {allowed}"),
            }),
            None => report.findings.push(Finding {
                path: rel.clone(),
                line: 0,
                message: format!("基线里没有这个文件，新增 any 债务 {count} 处"),
            }),
            _ => {}
        }
    }
    // 降下来的要报出来（这是正向信号，也是下次收紧基线的依据）。
    let dropped: usize = baseline
        .files
        .iter()
        .filter(|(rel, allowed)| actual.files.get(*rel).copied().unwrap_or(0) < **allowed)
        .count();
    if dropped > 0 {
        report.notes.push(format!(
            "{dropped} 个文件债务下降，可用 `cargo js2rust baseline` 收紧基线"
        ));
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::FnSpec;
    use crate::scan::scan_unit;

    fn config(tag: &str, host: bool, strict: bool) -> Config {
        let dir = std::env::temp_dir().join(format!("js2rust-gate-{}-{tag}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("建目录");
        let mut config = Config::load(&{
            let path = dir.join("js2rust.toml");
            std::fs::write(&path, "schema = \"v4\"\n\n[gates]\ntyping = \"off\"\n")
                .expect("写配置");
            path
        })
        .expect("读配置");
        if host {
            config.host.funcs.insert(
                "gql".to_string(),
                FnSpec {
                    params: Some(2),
                    is_async: true,
                    ..FnSpec::default()
                },
            );
        }
        config.host.strict = strict;
        config
    }

    fn scanned(body: &str) -> Scan {
        Scan {
            units: vec![scan_unit("routes/a.js", "route", body)],
            failures: Vec::new(),
        }
    }

    #[test]
    fn skeleton_keeps_quoted_values_and_drops_list_placeholders() {
        assert_eq!(
            skeleton("query Q { order(code: \"${…}\") { id } }"),
            "query Q { order(code: \"x\") { id } }"
        );
        assert_eq!(
            skeleton("mutation M { upsert(input: [${…}]) { id } }"),
            "mutation M { upsert(input: [0]) { id } }"
        );
        assert_eq!(
            skeleton("query Q { order(id: ${…}) { id } }"),
            "query Q { order(id: 0) { id } }"
        );
    }

    #[test]
    fn arity_and_await_are_caught() {
        let scan = scanned(
            "export async function main(req) {\n  const a = await gql(\"q\", req);\n  const b = gql(\"q\", req, 3);\n  return a;\n}\n",
        );
        let reports = run(&config("arity", true, false), &scan);
        let host = &reports[0];
        assert_eq!(host.findings.len(), 2, "{:?}", host.findings);
        let text = host
            .findings
            .iter()
            .map(|f| f.message.as_str())
            .collect::<Vec<_>>()
            .join(" | ");
        assert!(text.contains("实际传 3 个"), "{text}");
        assert!(text.contains("没有 await"), "{text}");
        assert!(!host.passed());
    }

    #[test]
    fn builtin_list_is_byte_sorted() {
        // `binary_search` 的唯一前提：表按**字节序**排好（大写在前、小写在后）。
        let mut sorted = JS_BUILTINS;
        sorted.sort();
        assert_eq!(JS_BUILTINS, sorted, "JS_BUILTINS 必须按字节序排");
        assert!(is_js_builtin("parseInt"));
        assert!(is_js_builtin("String"));
        assert!(!is_js_builtin("gql"));
    }

    #[test]
    fn builtins_are_not_reported_as_undeclared_hosts() {
        let scan = scanned(
            "export function main(req) { const n = parseInt(req) + Number(1); return String(n); }\n",
        );
        let reports = run(&config("builtin", true, true), &scan);
        let host = &reports[0];
        assert!(
            host.findings.is_empty(),
            "内置全局不是未声明宿主：{:?}",
            host.findings
        );
        assert!(
            host.notes.join(" ").contains("引擎内置"),
            "{:?}",
            host.notes
        );
    }

    #[test]
    fn local_bindings_are_not_reported_as_undeclared_hosts() {
        // 导入的 `double`、本文件声明的 `helper`、`export const calc`，都不是宿主函数。
        // 只有真正没来处的 `debug` 才算「未声明」。
        let scan = scanned(
            "import { double } from \"../js/util.js\";\n\
             function helper(n) { return n + 1; }\n\
             export const calc = (n) => helper(double(n));\n\
             export function main(req) { debug(req); return calc(1); }\n",
        );
        let config = config("local", true, true);
        let reports = run(&config, &scan);
        let host = &reports[0];
        let text = host
            .findings
            .iter()
            .map(|f| f.message.as_str())
            .collect::<Vec<_>>()
            .join(" | ");
        assert!(text.contains("debug"), "真未声明的要报：{text}");
        assert!(!text.contains("double"), "导入的本地名不许报：{text}");
        assert!(!text.contains("helper"), "本文件函数不许报：{text}");
        assert!(!text.contains("calc"), "本文件 const 不许报：{text}");
        let note = host.notes.join(" | ");
        assert!(note.contains("本地/导入的调用"), "{note}");
    }

    #[test]
    fn undeclared_is_only_fatal_in_strict_mode() {
        let scan = scanned("export function main(req) { debug(req); }\n");
        let loose = run(&config("loose", true, false), &scan);
        assert!(loose[0].passed(), "非 strict 下未声明不拦");
        assert!(loose[0].notes.iter().any(|note| note.contains("debug(1)")));

        let strict = run(&config("strict", true, true), &scan);
        assert!(!strict[0].passed());
        assert_eq!(strict[0].findings.len(), 1);
    }

    #[test]
    fn pending_gate_says_so() {
        let reports = run(
            &config("pending", true, false),
            &scanned("export const a = 1;\n"),
        );
        assert!(reports[1].pending, "没配 schema 时 G2 应标 pending");
        assert!(!reports[2].pending, "G3 已实现，不该再 pending");
        assert!(reports[1].passed(), "pending 不算失败（档位 warn）");
    }

    /// G2：配了 schema 就真校验；字段写错要报，`allow` 精确到行才放行。
    #[test]
    fn graphql_gate_checks_fields_and_honours_allow() {
        let dir = std::env::temp_dir().join(format!("js2rust-g2-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("建目录");
        std::fs::write(
            dir.join("schema.graphql"),
            "type Query { order(id: ID!): Order }\ntype Order { id: ID! code: String! }\n",
        )
        .expect("写 schema");
        let path = dir.join("js2rust.toml");
        std::fs::write(
            &path,
            "schema = \"v4\"\n\n[gates]\nhost = \"off\"\nsql = \"off\"\ntyping = \"off\"\ngraphql = \"error\"\n\n[graphql]\nschema = \"schema.graphql\"\n",
        )
        .expect("写配置");
        let config = Config::load(&path).expect("读配置");

        let scan = scanned(
            "export function main(id) {\n\
             const a = \"query { order(id: 1) { id code } }\";\n\
             const b = `query { order(id: ${id}) { id nope } }`;\n\
             return [a, b];\n}\n",
        );
        let report = graphql_gate(&config, &scan);
        assert!(!report.passed(), "error 档有不合就必须不过");
        let text = report
            .findings
            .iter()
            .map(|f| format!("{}:{} {}", f.path, f.line, f.message))
            .collect::<Vec<_>>()
            .join(" | ");
        assert!(text.contains("nope"), "{text}");
        assert!(!text.contains("字段 id 不在"), "合法字段不该报：{text}");
        assert!(
            report.notes[0].contains("静态 1 / 动态 1"),
            "{:?}",
            report.notes
        );

        let path2 = dir.join("js2rust-allow.toml");
        std::fs::write(
            &path2,
            "schema = \"v4\"\n\n[gates]\nhost = \"off\"\nsql = \"off\"\ntyping = \"off\"\ngraphql = \"error\"\n\n[graphql]\nschema = \"schema.graphql\"\nallow = [\"routes/a.js:3\"]\n",
        )
        .expect("写配置");
        let relaxed = graphql_gate(&Config::load(&path2).expect("读配置"), &scan);
        assert!(relaxed.findings.is_empty(), "{:?}", relaxed.findings);
        assert!(
            relaxed.notes[0].contains("已放行 1 处"),
            "{:?}",
            relaxed.notes
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// G3 只判拼串：模板插值与 `+` 拼接都要拦，纯静态串放过；`allow` 精确到行才生效。
    #[test]
    fn sql_gate_blocks_concat_only() {
        let dir = std::env::temp_dir().join(format!("js2rust-g3-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("建目录");
        let path = dir.join("js2rust.toml");
        std::fs::write(
            &path,
            "schema = \"v4\"\n\n[gates]\nhost = \"off\"\ngraphql = \"off\"\ntyping = \"off\"\nsql = \"error\"\n",
        )
        .expect("写配置");
        let config = Config::load(&path).expect("读配置");

        let scan = scanned(
            "export function main(id, col) {\n\
             const a = `select id from orders where id = ${id}`;\n\
             const b = \"select code from legacy_orders\";\n\
             const c = \"select \" + col + \" from orders\";\n\
             return [a, b, c];\n}\n",
        );
        let report = sql_gate(&config, &scan);
        assert!(!report.passed(), "error 档有不合就必须不过");
        assert_eq!(report.findings.len(), 2, "{:?}", report.findings);
        let text = report
            .findings
            .iter()
            .map(|f| f.message.as_str())
            .collect::<Vec<_>>()
            .join(" | ");
        assert!(text.contains("拼出来"), "{text}");
        assert!(!text.contains("legacy_orders"), "静态串不该报：{text}");

        // 放行第 2、4 行后应当通过（第 3 行是静态串，本来就不报）。
        let path2 = dir.join("js2rust-allow.toml");
        std::fs::write(
            &path2,
            "schema = \"v4\"\n\n[gates]\nhost = \"off\"\ngraphql = \"off\"\ntyping = \"off\"\nsql = \"error\"\n\n[sql]\nallow = [\"routes/a.js:2\", \"routes/a.js:4\"]\n",
        )
        .expect("写配置");
        let relaxed = sql_gate(&Config::load(&path2).expect("读配置"), &scan);
        assert!(relaxed.findings.is_empty(), "{:?}", relaxed.findings);
        assert!(relaxed.passed(), "全放行后应通过");
        assert!(
            relaxed.notes[0].contains("已放行 2 处"),
            "{:?}",
            relaxed.notes
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
