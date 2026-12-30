//! `js2rust` —— 生成期工具：扫描 JS 语料、跑五道门、出清单与字节码容器。
//!
//! 两个使用面共用同一份实现（不允许出现第二份，否则 CI 与 build.rs 会给出两种结论）：
//!
//! - **命令行**：`cargo js2rust check|manifest|sites|report|baseline|bundle|dts|version`；
//! - **build.rs**：`js2rust::build::emit();` 一句话把门禁、清单与 `.jshb` 容器接进消费方的构建。
//!
//! 这个 crate **不执行任何 JS**：0.5.x 时代那条「把 JS 翻译成 Rust」的路线已废弃
//! （旧版本已 yank）。现在只做静态检查 + 编译字节码，运行期交给 `js2rust-bridge`。
//! 注意「编译字节码」不等于「执行」——`Module::declare` 只做语法与依赖解析，
//! 语料里的顶层副作用不会在构建机上跑。

pub mod build;
pub mod bundle;
pub mod config;
pub mod contract;
pub mod dts;
mod fsutil;
pub mod gate;
pub mod graphql;
pub mod manifest;
pub mod scan;

pub use js2rust_bridge::sha256;
// 运行期两个指纹在生成期也要能读到（build.rs 要注入、`cargo js2rust version` 要打印），
// 从 bridge 透出来而不是各算一遍——同一个值只能有一个来源。
pub use js2rust_bridge::{ENGINE_SPEC, VERSION as BRIDGE_VERSION, engine_fingerprint_hex};

/// 本工具版本（与 `js2rust-bridge`、`js2rust-bridge-macro` 同一条线）。
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// 清单记录分隔符。
pub const SEP: char = manifest::SEP;

/// 一次检查的完整结果。
#[derive(Debug, Clone)]
pub struct Report {
    /// 语料文件数。
    pub files: usize,
    /// 语料总行数。
    pub lines: usize,
    /// 宿主调用点总数。
    pub calls: usize,
    /// 内联文本站点数（GraphQL + SQL）。
    pub sites: usize,
    /// 解析失败（有的话 `passed()` 必为 false）。
    pub failures: Vec<String>,
    /// 五道门的结果。
    pub gates: Vec<gate::GateReport>,
    /// 清单全文。
    pub manifest: String,
}

impl Report {
    /// 是否通过：没有解析失败，且所有 error 档的门都通过。
    pub fn passed(&self) -> bool {
        self.failures.is_empty() && self.gates.iter().all(gate::GateReport::passed)
    }

    /// 所有 error 档门的不合，按文件行号排好。
    pub fn failures_of_gates(&self) -> Vec<&gate::Finding> {
        let mut out: Vec<&gate::Finding> = self
            .gates
            .iter()
            .filter(|report| report.level.fails())
            .flat_map(|report| report.findings.iter())
            .collect();
        out.sort_by(|a, b| a.path.cmp(&b.path).then(a.line.cmp(&b.line)));
        out
    }
}

/// 跑一次完整体检：读配置 → 扫描 → 五道门 → 出清单。
pub fn check(config_path: &std::path::Path) -> Result<Report, String> {
    let config = config::Config::load(config_path)?;
    let scan = scan::scan(&config);
    let gates = gate::run(&config, &scan);
    let manifest = manifest::text(&config, &scan);
    Ok(Report {
        files: scan.units.len(),
        lines: scan.total_lines(),
        calls: scan.units.iter().map(|unit| unit.calls.len()).sum(),
        sites: scan.units.iter().map(|unit| unit.strings.len()).sum(),
        failures: scan.failures.clone(),
        gates,
        manifest,
    })
}

/// 写 G4 基线（`cargo js2rust baseline`）。
pub fn write_baseline(config_path: &std::path::Path) -> Result<std::path::PathBuf, String> {
    let config = config::Config::load(config_path)?;
    let scan = scan::scan(&config);
    let baseline = gate::baseline_of(&scan);
    let path = config.baseline_path();
    let text =
        serde_json::to_string_pretty(&baseline).map_err(|err| format!("基线序列化失败：{err}"))?;
    std::fs::write(&path, format!("{text}\n"))
        .map_err(|err| format!("写 {} 失败：{err}", path.display()))?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_matches_bridge() {
        // 同一条版本线：装的是哪一版必须只有一个答案。
        assert_eq!(VERSION, js2rust_bridge::VERSION);
    }

    #[test]
    fn check_runs_end_to_end_on_synthetic_corpus() {
        let dir = std::env::temp_dir().join(format!("js2rust-lib-e2e-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("routes")).expect("建目录");
        std::fs::write(
            dir.join("js2rust.toml"),
            "schema = \"v4\"\n\n[corpus]\nroot = \".\"\n\n[host.funcs.gql]\nparams = 1\nasync = true\n\n[gates]\ngraphql = \"off\"\nsql = \"off\"\ntyping = \"off\"\n",
        )
        .expect("写配置");
        std::fs::write(
            dir.join("routes/demo.js"),
            "export async function main(req){ const r = await gql(req); return r; }\n",
        )
        .expect("写脚本");

        let report = check(&dir.join("js2rust.toml")).expect("体检");
        assert_eq!(report.files, 1);
        assert!(report.passed(), "{:?}", report.failures_of_gates());
        assert!(report.manifest.starts_with(manifest::HEAD));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
