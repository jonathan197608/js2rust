//! 四道门。
//!
//! | 门 | 查什么 | 为什么值这个钱 |
//! |----|--------|----------------|
//! | G1 宿主契约 | 名字存在 / 参数个数 / `async` 是否被 `await` | 宿主是 Rust 写的，JS 里写错一个名字、少一个参数、忘了 `await`，运行期就是静默 `null` 或形状错乱——这是本项目最容易踩且最难查的一类 bug |
//! | G2 GraphQL | 内联串对 `schema.graphql` | 内联串共 477 处，字段名写错在运行期只表现为「返回空」 |
//! | G3 SQL | 这条 SQL 是不是拼出来的 | SQL 在 JS 侧只能拼（`rows(sql:)` 没有参数位），拼串就是注入面；静态 SQL 由 Rust 宿主函数封装后，sqlx 的编译期校验自然覆盖 |
//! | G4 类型债务 | JSDoc 里的 `any` 槽只许降不许升 | jsdoc2ts 已把告警压到「只剩必须改源码」，清零不现实，**只许降**是可持续的口径 |
//!
//! 本轮落地 G1 / G3 / G4；G2 的档位已在 [`crate::config::Gates`] 里留好，
//! 实现进 M1——不会静默跳过：报告里明确打 `[PENDING]`。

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
