//! 四道门。
//!
//! | 门 | 查什么 | 为什么值这个钱 |
//! |----|--------|----------------|
//! | G1 宿主契约 | 名字存在 / 参数个数 / `async` 是否被 `await` | 宿主是 Rust 写的，JS 里写错一个名字、少一个参数、忘了 `await`，运行期就是静默 `null` 或形状错乱——这是本项目最容易踩且最难查的一类 bug |
//! | G2 GraphQL | 内联串对 `schema.graphql` | 内联串共 477 处，字段名写错在运行期只表现为「返回空」 |
//! | G3 SQL | 拼串 / 改删无 where / 表名对 `schema.sql` | SQL 是 JS 拼出来的，表名写错在运行期只表现为「查不到数据」；拼串则是注入面 |
//! | G4 类型债务 | JSDoc 里的 `any` 槽只许降不许升 | jsdoc2ts 已把告警压到「只剩必须改源码」，清零不现实，**只许降**是可持续的口径 |
//!
//! 本轮落地 G1 / G3 / G4；G2 的档位已在 [`crate::config::Gates`] 里留好，
//! 实现进 M1——不会静默跳过：报告里明确打 `[PENDING]`。

use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::config::{Config, Level};
use crate::scan::{Scan, StrKind, Unit};
use crate::schema::{self, Schema};

/// 门编号。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gate {
    Host,
    Graphql,
    Sql,
    Typing,
}

impl Gate {
    pub fn label(self) -> &'static str {
        match self {
            Gate::Host => "G1 宿主契约",
            Gate::Graphql => "G2 GraphQL",
            Gate::Sql => "G3 SQL",
            Gate::Typing => "G4 类型债务",
        }
    }

    /// 清单里这类记录的 `kind` 字段。
    pub fn key(self) -> &'static str {
        match self {
            Gate::Host => "host",
            Gate::Graphql => "graphql",
            Gate::Sql => "sql",
            Gate::Typing => "typing",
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
    fn new(gate: Gate, level: Level) -> Self {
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

/// 跑四道门。
pub fn run(config: &Config, scan: &Scan) -> Vec<GateReport> {
    vec![
        host_gate(config, scan),
        pending_gate(config, Gate::Graphql),
        sql_gate(config, scan),
        typing_gate(config, scan),
    ]
}

// ---------------------------------------------------------------- G1 宿主契约

fn host_gate(config: &Config, scan: &Scan) -> GateReport {
    let mut report = GateReport::new(Gate::Host, config.gates.host);
    if config.gates.host == Level::Off {
        return report;
    }

    // 未声明的名字：按调用点计数，报告里只出 Top 20，全量在清单里。
    let mut unknown: BTreeMap<&str, (usize, &Unit, usize)> = BTreeMap::new();
    let mut declared_seen = 0usize;

    for (unit, call) in scan.calls() {
        if config.host.ignored(&call.name) {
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
        "声明宿主调用 {} 处；未声明名字 {} 个（共 {} 处）",
        declared_seen,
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

fn pending_gate(config: &Config, gate: Gate) -> GateReport {
    let level = match gate {
        Gate::Graphql => config.gates.graphql,
        Gate::Sql => config.gates.sql,
        _ => Level::Off,
    };
    let mut report = GateReport::new(gate, level);
    if level == Level::Off {
        return report;
    }
    report.pending = true;
    report
        .notes
        .push("本轮未实现（M1 接 schema.graphql）；档位已生效但只占位，不会静默放过".to_string());
    report
}

/// G3 内联 SQL：三条判据，都不需要「读懂业务」。
///
/// 1. **拼串**：`+` 链或 `${…}` 拼出来的 SQL —— 注入面，永远算不合；
/// 2. **改删无 where**：`update` / `delete` 不带 `where` —— 全表改动的写法错误；
/// 3. **表名**：`from` / `join` / `into` / `update` 后的表必须能在 DDL 里找到
///    （`[sql].extra_tables` 可以对数仓外表开口子）。
fn sql_gate(config: &Config, scan: &Scan) -> GateReport {
    let mut report = GateReport::new(Gate::Sql, config.gates.sql);
    if config.gates.sql == Level::Off {
        return report;
    }

    let paths = config.sql_schema_paths();
    let mut schema: Option<Schema> = None;
    if !paths.is_empty() {
        match Schema::load(&paths) {
            Ok(loaded) => {
                report.notes.push(format!(
                    "schema 字典：{} 张表（{}）",
                    loaded.table_count(),
                    loaded.sources().join(" + ")
                ));
                if loaded.is_empty() {
                    report.notes.push(
                        "schema 里没解析出任何 CREATE TABLE，表名校验实际上没起作用".to_string(),
                    );
                }
                schema = Some(loaded);
            }
            Err(err) => {
                // 配置说要用字典却读不到：这是配置错，必须拦。
                report.findings.push(Finding {
                    path: "js2rust.toml".to_string(),
                    line: 0,
                    message: err,
                });
            }
        }
    }

    let allow: std::collections::BTreeSet<&str> =
        config.sql.allow.iter().map(String::as_str).collect();
    let extra: std::collections::BTreeSet<&str> =
        config.sql.extra_tables.iter().map(String::as_str).collect();

    let mut sites = 0usize;
    let mut dynamic = 0usize;
    let mut allowed = 0usize;
    let mut unknown: BTreeMap<String, usize> = BTreeMap::new();

    for unit in &scan.units {
        for site in unit.strings.iter().filter(|site| site.kind == StrKind::Sql) {
            sites += 1;
            let key = format!("{}:{}", unit.rel, site.line);
            let waived = allow.contains(key.as_str());
            if waived {
                allowed += 1;
                continue;
            }
            if site.dynamic {
                dynamic += 1;
                report.findings.push(Finding {
                    path: unit.rel.clone(),
                    line: site.line,
                    message: format!("动态拼接的 SQL（注入面）：{}", head(&site.text)),
                });
            }
            let facts = schema::analyze(&site.text);
            if let Some(verb) = facts.verb.as_deref()
                && matches!(verb, "update" | "delete")
                && !facts.has_where
            {
                report.findings.push(Finding {
                    path: unit.rel.clone(),
                    line: site.line,
                    message: format!("`{verb}` 没有 where：会改到整张表"),
                });
            }
            if let Some(schema) = &schema {
                for table in &facts.tables {
                    if schema.has_table(table) || extra.contains(table.as_str()) {
                        continue;
                    }
                    *unknown.entry(table.clone()).or_insert(0) += 1;
                    report.findings.push(Finding {
                        path: unit.rel.clone(),
                        line: site.line,
                        message: format!("表 `{table}` 不在 schema 里（改表名/写错表名在此暴露）"),
                    });
                }
            }
        }
    }

    report.notes.push(format!(
        "内联 SQL 站点 {sites} 处（动态拼接 {dynamic} 处，已放行 {allowed} 处）"
    ));
    if !unknown.is_empty() {
        let mut top: Vec<(String, usize)> = unknown.into_iter().collect();
        top.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        report.notes.push(format!(
            "schema 里没有的表 {} 张：{}",
            top.len(),
            top.iter()
                .take(20)
                .map(|(name, count)| format!("{name}({count})"))
                .collect::<Vec<_>>()
                .join(" ")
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
                report
                    .notes
                    .push(format!("基线 {} 读不懂：{err}", path.display()));
                None
            }
        },
        Err(_) => None,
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
        assert!(reports[1].pending, "G2 应标 pending");
        assert!(!reports[2].pending, "G3 已实现，不该再 pending");
        assert!(reports[1].passed(), "pending 不算失败（档位 warn）");
    }

    /// G3 三条判据各自都要能拦住，且 allow / extra_tables 要真能放行。
    #[test]
    fn sql_gate_blocks_concat_and_schema_drift() {
        let dir = std::env::temp_dir().join(format!("js2rust-g3-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("建目录");
        std::fs::write(
            dir.join("schema.sql"),
            "CREATE TABLE orders (\n  id bigint,\n  code text\n);\n",
        )
        .expect("写 DDL");
        let path = dir.join("js2rust.toml");
        std::fs::write(
            &path,
            "schema = \"v4\"\n\n[gates]\nhost = \"off\"\ngraphql = \"off\"\ntyping = \"off\"\nsql = \"error\"\n\n[sql]\nschema = [\"schema.sql\"]\n",
        )
        .expect("写配置");
        let config = Config::load(&path).expect("读配置");

        let scan = scanned(
            "export function main(id) {\n\
             const a = `select id from orders where id = ${id}`;\n\
             const b = \"select code from legacy_orders\";\n\
             const c = \"delete from orders\";\n\
             return [a, b, c];\n}\n",
        );
        let report = sql_gate(&config, &scan);
        assert!(!report.passed(), "error 档有不合就必须不过");
        let text = report
            .findings
            .iter()
            .map(|f| f.message.as_str())
            .collect::<Vec<_>>()
            .join(" | ");
        assert!(text.contains("动态拼接"), "{text}");
        assert!(text.contains("legacy_orders"), "{text}");
        assert!(text.contains("没有 where"), "{text}");

        // 放行一个站点、补一张外表后，只剩没放行的那几条。
        let path2 = dir.join("js2rust-allow.toml");
        std::fs::write(
            &path2,
            "schema = \"v4\"\n\n[gates]\nhost = \"off\"\ngraphql = \"off\"\ntyping = \"off\"\nsql = \"error\"\n\n[sql]\nschema = [\"schema.sql\"]\nextra_tables = [\"legacy_orders\"]\nallow = [\"routes/a.js:2\", \"routes/a.js:4\"]\n",
        )
        .expect("写配置");
        let config2 = Config::load(&path2).expect("读配置");
        let relaxed = sql_gate(&config2, &scan);
        assert!(relaxed.findings.is_empty(), "{:?}", relaxed.findings);
        assert!(relaxed.passed(), "全放行后应通过");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_ddl_is_a_finding() {
        let dir = std::env::temp_dir().join(format!("js2rust-g3-miss-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("建目录");
        let path = dir.join("js2rust.toml");
        std::fs::write(
            &path,
            "schema = \"v4\"\n\n[gates]\nhost = \"off\"\ngraphql = \"off\"\ntyping = \"off\"\n\n[sql]\nschema = [\"nope.sql\"]\n",
        )
        .expect("写配置");
        let config = Config::load(&path).expect("读配置");
        let report = sql_gate(&config, &scanned("export const a = 1;\n"));
        assert!(!report.passed(), "字典读不到必须拦");
        assert!(
            report.findings[0].message.contains("读不到"),
            "{:?}",
            report.findings
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
