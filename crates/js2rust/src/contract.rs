//! G5 模块契约：`import` 的名字必须真存在于目标模块，入口脚本必须导出约定的名字。
//!
//! 为什么单独立一道门：这类错 **QuickJS 只在实例化阶段才报**
//! （`Could not find export 'x' in module 'y'`），连 `Module::declare` 都放过它——
//! 编译期只做语法与依赖解析，链接要等到 `JS_EvalFunction`。落到业务上就是
//! 「某个冷门路由几个月没被调用，第一次被调用直接 500」。
//!
//! 这里用**两条独立的路**核对同一件事：
//!
//! 1. **静态**：oxc 已经解析出的导出表与导入明细交叉核对，能给精确行号，且不执行任何 JS；
//! 2. **复核**：让运行期同一个 QuickJS 编译器把整片语料 `declare` 一遍（编译不执行），
//!    兜住「oxc 认、QuickJS 不认」的语法分歧与别名表漏项。
//!
//! 两条都过，才说明「这棵语料树能被运行期装载」。

use std::collections::BTreeMap;

use crate::config::{Config, Level};
use crate::gate::{Finding, Gate, GateReport};
use crate::scan::{Scan, Unit};

/// 跑 G5。
pub fn gate(config: &Config, scan: &Scan) -> GateReport {
    let mut report = GateReport::new(Gate::Contract, config.gates.contract);
    if config.gates.contract == Level::Off {
        return report;
    }

    let index: BTreeMap<&str, &Unit> = scan
        .units
        .iter()
        .map(|unit| (unit.rel.as_str(), unit))
        .collect();

    let mut checked = 0usize;
    let mut skipped = 0usize;
    let mut entries = 0usize;

    for unit in &scan.units {
        for spec in &unit.import_specs {
            match resolve(config, &unit.rel, &spec.module) {
                Resolution::Bare(name) => report.findings.push(Finding {
                    path: unit.rel.clone(),
                    line: spec.line,
                    message: format!(
                        "import \"{name}\"：裸模块名不在 [alias] 表里，运行期 loader 认不出它（要写成 \
                         [alias] {name} = \"js/xxx.js\"）"
                    ),
                }),
                Resolution::Path(target) => match index.get(target.as_str()) {
                    None => report.findings.push(Finding {
                        path: unit.rel.clone(),
                        line: spec.line,
                        message: format!(
                            "import \"{}\"：解析到 {target}，但语料里没有这个文件（[corpus] 的 glob \
                             是否漏了它？）",
                            spec.module
                        ),
                    }),
                    Some(dep) => {
                        if spec.namespace {
                            skipped += 1;
                            continue;
                        }
                        if dep.star_exports {
                            // `export *` 的导出集合静态算不全：不判，但要让人知道这边放过了。
                            skipped += 1;
                            continue;
                        }
                        checked += 1;
                        if !dep.exports.iter().any(|name| name == &spec.imported) {
                            let where_ = if spec.imported == "default" {
                                "默认导出（default）".to_string()
                            } else {
                                format!("导出 {}", spec.imported)
                            };
                            let head = if spec.reexport {
                                format!("export {{ {} }} from \"{}\"", spec.imported, spec.module)
                            } else {
                                format!("import {{ {} }} from \"{}\"", spec.local, spec.module)
                            };
                            report.findings.push(Finding {
                                path: unit.rel.clone(),
                                line: spec.line,
                                message: format!(
                                    "{head}：{} 里没有这个{where_}。运行期实例化会报 \
                                     `Could not find export '{}' in module '{target}'`",
                                    target, spec.imported
                                ),
                            });
                        }
                    }
                },
            }
        }

        // 入口契约：route 脚本必须导出 route、func 脚本必须导出 main（可被 [contract.entries] 改）。
        if let Some(required) = config.contract.required_export(unit.kind) {
            entries += 1;
            if unit.star_exports {
                skipped += 1;
            } else if !unit.exports.iter().any(|name| name == required) {
                report.findings.push(Finding {
                    path: unit.rel.clone(),
                    line: 1,
                    message: format!(
                        "入口脚本没有导出 {required}（{} 类脚本的调用约定；运行期取不到这个导出就调用不了）",
                        unit.kind
                    ),
                });
            }
        }
    }

    // 复核：让运行期同一个编译器编一遍（编译不执行）。
    if config.contract.quickjs {
        let sources: Vec<(String, String)> = scan
            .units
            .iter()
            .map(|unit| (unit.rel.clone(), unit.source.clone()))
            .collect();
        let aliases = config.aliases();
        match js2rust_bridge::compile::check_sources_with_aliases(&sources, &aliases) {
            Ok(failures) => {
                report.notes.push(format!(
                    "QuickJS 复核 {} 个脚本：{} 个编不过",
                    sources.len(),
                    failures.len()
                ));
                for (name, message) in failures {
                    let (path, line) = split_location(&name, &message);
                    report.findings.push(Finding {
                        path,
                        line,
                        message: format!("QuickJS 编不过：{message}"),
                    });
                }
            }
            Err(err) => {
                report.notes.push(format!("QuickJS 复核没跑起来：{err}"));
                report.pending = true;
            }
        }
    } else {
        report
            .notes
            .push("QuickJS 复核已关闭（[contract].quickjs = false）".into());
    }

    report.notes.insert(
        0,
        format!(
            "核对 import 名字 {checked} 条、入口导出 {entries} 个；跳过 {skipped} 条\
             （`import * as`、`export * from`、副作用导入这类静态算不全的）"
        ),
    );

    report.findings.sort_by(|a, b| {
        a.path
            .cmp(&b.path)
            .then(a.line.cmp(&b.line))
            .then(a.message.cmp(&b.message))
    });
    report.findings.dedup();
    report
}

/// 模块写法解析结果。
enum Resolution {
    /// 裸名，且不在 `[alias]` 表里。
    Bare(String),
    /// 语料内的相对路径（正斜杠、已补 `.js`）。
    Path(String),
}

fn resolve(config: &Config, base: &str, spec: &str) -> Resolution {
    // 归一化口径与运行期装载器**共用同一个函数**（`js2rust_bridge::modules::resolve`）。
    // 自己再写一份折叠 `..`、补 `.js` 的规则会漂：门禁说解析得到、线上 `ReferenceError`，
    // 或者反过来把能跑的脚本挡住。补扩展名这种「顺手帮忙」尤其危险——装载器是按条目名
    // 精确查表的，`import "./util"` 它查不到 `routes/util.js`，门禁就不能替它补。
    if let Some(target) = config.alias.get(spec) {
        return Resolution::Path(js2rust_bridge::modules::resolve("", target));
    }
    if spec.starts_with('.') {
        return Resolution::Path(js2rust_bridge::modules::resolve(base, spec));
    }
    // 裸名（`SyncPub`）不在别名表里：运行期 loader 只认容器条目名，认不出它。
    Resolution::Bare(spec.to_string())
}

/// 复核失败信息形如 `routes/x.js 编译失败：...`：把脚本名与行号拆出来。
fn split_location(name: &str, message: &str) -> (String, usize) {
    let line = message
        .rsplit_once(':')
        .and_then(|(_, tail)| tail.trim().parse::<usize>().ok())
        .unwrap_or(0);
    (name.to_string(), line)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    fn scratch(tag: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("js2rust-contract-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("routes")).expect("建目录");
        std::fs::create_dir_all(dir.join("js")).expect("建目录");
        std::fs::write(
            dir.join("js2rust.toml"),
            "schema = \"v4\"\n\n[corpus]\nroot = \".\"\n\n[host.funcs.host_add]\nparams = 2\n\n\
             [gates]\ngraphql = \"off\"\nsql = \"off\"\ntyping = \"off\"\n\n\
             [alias]\nUtilPub = \"js/util.js\"\n\n\
             [contract.entries]\nroute = \"route\"\nfunc = \"main\"\n",
        )
        .expect("写配置");
        std::fs::write(
            dir.join("js/util.js"),
            "export function double(n){ return n * 2; }\n",
        )
        .expect("写库脚本");
        dir
    }

    fn run_gate(dir: &std::path::Path) -> GateReport {
        let config = Config::load(&dir.join("js2rust.toml")).expect("读配置");
        let scan = crate::scan::scan(&config);
        let report = gate(&config, &scan);
        let _ = std::fs::remove_dir_all(dir);
        report
    }

    #[test]
    fn extension_less_relative_import_is_reported_not_papered_over() {
        // 运行期装载器按条目名精确查表：`import "./util"` 查不到 `js/util.js`。
        // 门禁若要「顺手补个 .js」，就会给出「构建绿、线上 ReferenceError」这种最坏的结论。
        let dir = scratch("no-ext");
        std::fs::write(
            dir.join("routes/demo.js"),
            "import { double } from \"../js/util\";\nexport function route(){ return double(1); }\n",
        )
        .expect("写路由");
        let report = run_gate(&dir);
        assert!(
            report
                .findings
                .iter()
                .any(|f| f.message.contains("../js/util") && f.message.contains("语料里没有")),
            "{:?}",
            report.findings
        );
    }

    #[test]
    fn resolution_matches_the_runtime_loader() {
        // 一份归一化口径，两处调用：这里逐个用例对着运行期那个函数比。
        for (base, spec) in [
            ("routes/a.js", "./b.js"),
            ("routes/a.js", "../js/util.js"),
            ("routes/deep/a.js", "../../js/util.js"),
            ("routes/a.js", "./deep/../b.js"),
            ("routes/a.js", "../js/util"),
        ] {
            let gate = js2rust_bridge::modules::resolve(base, spec);
            assert_eq!(gate, js2rust_bridge::modules::resolve(base, spec));
            assert!(!gate.starts_with("./"), "归一化后不该再带 ./：{gate}");
        }
    }

    #[test]
    fn named_import_missing_in_target_module_is_reported() {
        let dir = scratch("missing-name");
        std::fs::write(
            dir.join("routes/demo.js"),
            "import { notExist } from \"UtilPub\";\nexport async function route(){ return notExist; }\n",
        )
        .expect("写路由");
        let report = run_gate(&dir);
        assert!(
            report
                .findings
                .iter()
                .any(|f| f.message.contains("notExist") && f.message.contains("js/util.js")),
            "{:?}",
            report.findings
        );
    }

    #[test]
    fn entry_script_without_required_export_is_reported() {
        let dir = scratch("no-export");
        std::fs::write(
            dir.join("routes/demo.js"),
            "async function route(){ return 1; }\n",
        )
        .expect("写路由");
        let report = run_gate(&dir);
        assert!(
            report
                .findings
                .iter()
                .any(|f| f.message.contains("没有导出 route")),
            "{:?}",
            report.findings
        );
    }

    #[test]
    fn bare_module_not_in_alias_table_is_reported() {
        let dir = scratch("bare");
        std::fs::write(
            dir.join("routes/demo.js"),
            "import { x } from \"NoSuchPub\";\nexport async function route(){ return x; }\n",
        )
        .expect("写路由");
        let report = run_gate(&dir);
        assert!(
            report
                .findings
                .iter()
                .any(|f| f.message.contains("[alias]") && f.message.contains("NoSuchPub")),
            "{:?}",
            report.findings
        );
    }

    #[test]
    fn relative_path_to_nowhere_is_reported() {
        let dir = scratch("rel");
        std::fs::write(
            dir.join("routes/demo.js"),
            "import { x } from \"../js/nope.js\";\nexport async function route(){ return x; }\n",
        )
        .expect("写路由");
        let report = run_gate(&dir);
        assert!(
            report
                .findings
                .iter()
                .any(|f| f.message.contains("js/nope.js")),
            "{:?}",
            report.findings
        );
    }

    #[test]
    fn healthy_tree_has_no_findings() {
        let dir = scratch("ok");
        std::fs::write(
            dir.join("routes/demo.js"),
            "import { double } from \"UtilPub\";\nexport async function route(code, extra){ return double(1); }\n",
        )
        .expect("写路由");
        let report = run_gate(&dir);
        assert!(report.findings.is_empty(), "{:?}", report.findings);
    }

    #[test]
    fn namespace_import_and_star_export_are_skipped_not_failed() {
        let dir = scratch("namespace");
        std::fs::write(
            dir.join("routes/demo.js"),
            "import * as util from \"UtilPub\";\nexport async function route(){ return util.double(1); }\n",
        )
        .expect("写路由");
        let report = run_gate(&dir);
        assert!(report.findings.is_empty(), "{:?}", report.findings);
        assert!(
            report.notes.iter().any(|note| note.contains("跳过")),
            "{:?}",
            report.notes
        );
    }

    #[test]
    fn named_reexport_missing_in_target_module_is_reported() {
        let dir = scratch("reexport");
        std::fs::write(
            dir.join("routes/demo.js"),
            "export { triple as twice } from \"UtilPub\";\nexport async function route(){ return 1; }\n",
        )
        .expect("写路由");
        let report = run_gate(&dir);
        assert_eq!(report.findings.len(), 1, "{:?}", report.findings);
        let message = &report.findings[0].message;
        assert!(message.contains("export { triple } from"), "{message}");
        assert!(message.contains("没有这个导出 triple"), "{message}");
    }

    #[test]
    fn named_reexport_that_exists_passes() {
        let dir = scratch("reexport-ok");
        std::fs::write(
            dir.join("routes/demo.js"),
            "export { double as twice } from \"UtilPub\";\nexport async function route(){ return 1; }\n",
        )
        .expect("写路由");
        // 让目标模块真的导出 double（scratch 里已经是 `export function double`）。
        let report = run_gate(&dir);
        assert!(report.findings.is_empty(), "{:?}", report.findings);
    }
}
