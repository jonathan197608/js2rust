//! `build.rs` 一句话：`js2rust::build::emit();`
//!
//! 这一层负责八件事，缺一件清单或容器就会陈旧、不可复现（口径照搬同族
//! `js2rust-predicate/xcheck-core` 的 `build::emit`，那套已经在生产里跑了一年）：
//!
//! 1. **根目录推导**：从 `CARGO_MANIFEST_DIR` 向上找最近的 `[workspace]`，不硬编码 `..`；
//! 2. **`rerun-if-changed`**：盯住配置、`JS2RUST_CONFIG`、语料根目录（目录递归监视，
//!    不再逐文件刷日志）、workspace 的 `Cargo.toml`/`Cargo.lock`，以及 `[graphql].schema`
//!    与 `[typing].baseline` 这两个同样决定结论的文件；
//! 3. **五道门在构建期跑**：error 档不合即 `panic`，构建脚本里没有比「门禁静默失效」
//!    更贵的处理方式；
//! 4. **清单写前比对**：内容不变不落盘，避免 mtime 抖动引发下游无谓重编；
//! 5. **容器落盘**：整片语料编成 `$OUT_DIR/js2rust.jshb`（编译不执行，见 `bundle` 模块）；
//! 6. **宿主声明落盘**：`[host.funcs]` → `$OUT_DIR/js2rust.d.ts`（见 `dts` 模块）；
//! 7. **指纹外带**：`cargo:rustc-env` 注入清单摘要、容器摘要与引擎指纹，二进制里能自证；
//! 8. **成功安静**：build script 的 stdout 会被 cargo 缓存重放，每次打一行「已更新」
//!    只会误导；只有零语料才发 `cargo:warning`。

use std::path::{Path, PathBuf};

use crate::config::Config;
use crate::gate;
use crate::manifest;
use crate::scan;

/// 生成的文件名（相对 `OUT_DIR`）。
pub const FILE_NAME: &str = "js2rust_manifest.txt";

/// 清单摘要写进的编译期变量。
pub const SHA_ENV: &str = "JS2RUST_MANIFEST_SHA256";

/// 引擎指纹写进的编译期变量。
pub const ENGINE_ENV: &str = "JS2RUST_ENGINE_FP";

/// 导出表的落盘文件名（相对 `OUT_DIR`）：`bridge!` 读它在编译期生成「一函数一方法」。
pub const EXPORTS_FILE: &str = "js2rust.exports.txt";

/// 配置文件路径覆盖（不给就用 workspace 根下的 `js2rust.toml`）。
pub const CONFIG_ENV: &str = "JS2RUST_CONFIG";

/// 一句话。
pub fn emit() {
    finish(Options::new().and_then(|options| options.run()));
}

/// 一句话 + 定制。
///
/// ```rust,ignore
/// // 语料在子目录、配置另放一处
/// js2rust::build::emit_with(|options| options.root("..").config("../conf/js2rust.toml"));
/// ```
pub fn emit_with(configure: impl FnOnce(Options) -> Options) {
    finish(Options::new().and_then(|options| configure(options).run()));
}

fn finish(result: Result<Summary, String>) {
    if let Err(err) = result {
        panic!("js2rust 门禁失败：\n{err}");
    }
}

/// 生成结果（测试与 `report` 子命令想拿计数时用）。
#[derive(Debug, Clone)]
pub struct Summary {
    pub path: PathBuf,
    pub files: usize,
    pub sha256: String,
    pub changed: bool,
    /// 容器落盘路径（`$OUT_DIR/js2rust.jshb`）。
    pub bundle_path: PathBuf,
    /// 容器字节的 sha256（编译期变量 `JS2RUST_BUNDLE_SHA256` 的值）。
    pub bundle_sha256: String,
    /// 容器里的脚本数。
    pub bundle_entries: usize,
    /// 全部字节码的原始大小。
    pub bundle_qbc_bytes: usize,
    /// 宿主声明落盘路径（`$OUT_DIR/js2rust.d.ts`）。
    pub dts_path: PathBuf,
    /// 导出表落盘路径（`$OUT_DIR/js2rust.exports.txt`，`bridge!` 编译期读）。
    pub exports_path: PathBuf,
}

/// 生成参数，缺省全部从 cargo 环境变量推导。
#[derive(Debug, Clone)]
pub struct Options {
    root: PathBuf,
    config: PathBuf,
    out: PathBuf,
}

impl Options {
    /// 从 `CARGO_MANIFEST_DIR` / `OUT_DIR` 推导。
    pub fn new() -> Result<Self, String> {
        let manifest_dir = std::env::var_os("CARGO_MANIFEST_DIR")
            .ok_or("缺少 CARGO_MANIFEST_DIR，本函数只能在 build.rs 里调用")?;
        let out_dir =
            std::env::var_os("OUT_DIR").ok_or("缺少 OUT_DIR，本函数只能在 build.rs 里调用")?;
        let manifest_dir = PathBuf::from(manifest_dir);
        let root = workspace_root(&manifest_dir);
        let config = match std::env::var_os(CONFIG_ENV) {
            Some(path) => PathBuf::from(path),
            None => root.join("js2rust.toml"),
        };
        Ok(Self {
            root,
            config,
            out: PathBuf::from(out_dir).join(FILE_NAME),
        })
    }

    /// 直接给根目录与输出路径（测试、自定义入口用）。
    pub fn at(root: impl Into<PathBuf>, out: impl Into<PathBuf>) -> Self {
        let root = root.into();
        Self {
            config: root.join("js2rust.toml"),
            root,
            out: out.into(),
        }
    }

    pub fn root(mut self, root: impl Into<PathBuf>) -> Self {
        self.root = root.into();
        self
    }

    pub fn config(mut self, config: impl Into<PathBuf>) -> Self {
        self.config = config.into();
        self
    }

    pub fn out(mut self, out: impl Into<PathBuf>) -> Self {
        self.out = out.into();
        self
    }

    /// 执行：声明监视 → 扫描 → 五道门 → 渲染 → 写盘 → 注入指纹。
    pub fn run(&self) -> Result<Summary, String> {
        // 监视先声明：哪怕后面失败，改了源码也能触发重跑。
        println!("cargo:rerun-if-changed={}", self.config.display());
        println!("cargo:rerun-if-env-changed={CONFIG_ENV}");
        let config = Config::load(&self.config)?;
        let corpus = config.corpus_root();
        if corpus.is_dir() {
            println!("cargo:rerun-if-changed={}", corpus.display());
        } else {
            return Err(format!(
                "语料根目录不存在：{}（配置 {} 的 [corpus].root）",
                corpus.display(),
                self.config.display()
            ));
        }
        for name in ["Cargo.toml", "Cargo.lock"] {
            let path = self.root.join(name);
            if path.is_file() {
                println!("cargo:rerun-if-changed={}", path.display());
            }
        }
        // 这两个文件也决定门的结论，但不是语料：schema 改一个字段、基线被 exec 重写，
        // 门禁都必须重跑，否则清单会拿旧结论冒充新结论。
        if let Some(schema) = config.schema_path() {
            println!("cargo:rerun-if-changed={}", schema.display());
        }
        println!(
            "cargo:rerun-if-changed={}",
            config.baseline_path().display()
        );

        let scanned = scan::scan(&config);
        if !scanned.failures.is_empty() {
            let mut detail = String::new();
            for failure in scanned.failures.iter().take(40) {
                detail.push_str(&format!("  {failure}\n"));
            }
            return Err(format!(
                "{} 个文件解析失败（先修源码，禁止绕过）：\n{detail}",
                scanned.failures.len()
            ));
        }
        // 语料根是**目录**：cargo 对目录声明会递归监视（含新增/删除文件），
        // 再逐个文件声明就是纯噪声（真语料 433 行构建日志），所以只声明目录。

        let gates = gate::run(&config, &scanned);
        let mut blocked = String::new();
        for report in &gates {
            if !report.level.fails() {
                continue;
            }
            for finding in report.findings.iter().take(40) {
                blocked.push_str(&format!("  [{}] {finding}\n", report.gate.label()));
            }
        }
        if !blocked.is_empty() {
            return Err(format!(
                "{} 条不合（error 档；改源码或下调 [gates] 档位）：\n{blocked}",
                gates
                    .iter()
                    .filter(|report| report.level.fails())
                    .map(|report| report.findings.len())
                    .sum::<usize>()
            ));
        }
        for report in &gates {
            // 每门的前两条 note 都要露出来（第一条常是计数，第二条才是「没配 schema」这类
            // 关键说明），再多就是噪声。
            for note in report.notes.iter().take(2) {
                println!("cargo:warning={} {}", report.gate.label(), note);
            }
        }

        let text = manifest::text(&config, &scanned);
        let digest = crate::sha256::hex(manifest::body(&config, &scanned).as_bytes());
        let changed = std::fs::read(&self.out).ok().as_deref() != Some(text.as_bytes());
        if changed {
            if let Some(parent) = self.out.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|err| format!("创建 {} 失败：{err}", parent.display()))?;
            }
            std::fs::write(&self.out, text.as_bytes())
                .map_err(|err| format!("写入 {} 失败：{err}", self.out.display()))?;
        }

        if scanned.units.is_empty() {
            println!(
                "cargo:warning=js2rust 语料为空：{} 下没有匹配 [corpus] glob 的 .js（路径推错？）",
                corpus.display()
            );
        }

        // 宿主声明：`[host.funcs]` → `$OUT_DIR/js2rust.d.ts`（编辑器识别宿主全局用）。
        let dts_path = self.out.with_file_name(crate::dts::FILE_NAME);
        let dts_text = crate::dts::text(&config);
        let dts_changed = std::fs::read(&dts_path).ok().as_deref() != Some(dts_text.as_bytes());
        if dts_changed {
            std::fs::write(&dts_path, dts_text.as_bytes())
                .map_err(|err| format!("写入 {} 失败：{err}", dts_path.display()))?;
        }

        // 容器：与清单同一份扫描结果，避免「清单说 100 个文件、容器里 99 个」。
        let bundle_path = self.out.with_file_name(crate::bundle::FILE_NAME);
        let (built, bundle_digest) = crate::bundle::write(&config, &scanned, &bundle_path)?;

        // 导出表：给 `bridge!` 在编译期生成「一脚本一结构、一导出一方法」的包装。
        // 只写静态算得全的脚本（`export *` 整条不写），空表脚本也不写。
        let exports_path = self.out.with_file_name(EXPORTS_FILE);
        let exports_text = exports_text(&scanned);
        if std::fs::read(&exports_path).ok().as_deref() != Some(exports_text.as_bytes()) {
            std::fs::write(&exports_path, exports_text.as_bytes())
                .map_err(|err| format!("写入 {} 失败：{err}", exports_path.display()))?;
        }

        println!("cargo:rustc-env={SHA_ENV}={digest}");
        println!(
            "cargo:rustc-env={ENGINE_ENV}={}",
            js2rust_bridge::engine_fingerprint_hex()
        );
        println!("cargo:rustc-env={}={bundle_digest}", crate::bundle::SHA_ENV);

        Ok(Summary {
            path: self.out.clone(),
            files: scanned.units.len(),
            sha256: digest,
            changed,
            bundle_path,
            bundle_sha256: bundle_digest,
            bundle_entries: built.entries,
            bundle_qbc_bytes: built.qbc_bytes,
            dts_path,
            exports_path,
        })
    }
}

/// 导出表文本：一行一个脚本，三列 `脚本名<TAB>结构名<TAB>导出名,导出名,……`。
///
/// 只登记**静态算得全**的脚本：`export *` 的文件整条不写（宏不给它生成包装；
/// 运行期照样能按名字调，名字写错会得到 `MissingExport` 并列出真实键）。
///
/// 结构名由生成期算好（见 [`struct_name`]）：宏只是照着拼 `pub struct`，两边不会
/// 各写一套清洗规则、也就不会各自漂移。
pub fn exports_text(scan: &scan::Scan) -> String {
    let mut text = String::new();
    for unit in &scan.units {
        if unit.star_exports || unit.exports.is_empty() {
            continue;
        }
        text.push_str(&unit.rel);
        text.push('\t');
        text.push_str(&struct_name(&unit.rel));
        text.push('\t');
        text.push_str(&unit.exports.join(","));
        text.push('\n');
    }
    text
}

/// 脚本路径 → Rust 结构名（`bridge!` 展开出的 `exports::<结构名>`）。
///
/// 规则，就三条：
/// 1. ASCII 字母数字保留；其余字符（含 `/`、`.`、`-`、中文）**连续一串**换成一个 `_`
///    —— `routes/118.js` → `routes_118_js`。所以「只差分隔符」的两个路径（`a-b.js` 与
///    `a_b.js`）会落到同一个名字上，这种情况由宏按导出表顺序加序号去重（表序 = 扫描序，
///    结果稳定可复现）；
/// 2. 这条映射丢了信息（原文里有非 ASCII 字符）时，追加 `_` + 原文 FNV-1a 低 16 位的
///    4 位十六进制 —— `routes/63开始测试.js` → `routes_63_js_9f3a`，中文名不靠撞号区分；
/// 3. 数字开头补 `S`（Rust 标识符不能以数字开头），空串给 `Script`。
///
/// 结果只保证「同一个路径永远同名、不同路径极难同名」，最终去重（极端撞名加序号）
/// 仍在宏里做——宏看得见整张表，生成期只看得见一个路径。
pub fn struct_name(rel: &str) -> String {
    let mut out = String::with_capacity(rel.len() + 6);
    let mut gap = false;
    let mut lossy = false;
    for ch in rel.chars() {
        if ch.is_ascii_alphanumeric() {
            if gap && !out.is_empty() {
                out.push('_');
            }
            gap = false;
            out.push(ch);
        } else {
            if !ch.is_ascii() {
                lossy = true;
            }
            gap = true;
        }
    }
    if out.is_empty() {
        out.push_str("Script");
    }
    if lossy {
        let mut hash: u32 = 0x811c_9dc5;
        for byte in rel.as_bytes() {
            hash ^= u32::from(*byte);
            hash = hash.wrapping_mul(0x0100_0193);
        }
        out.push_str(&format!("_{:04x}", (hash >> 16) as u16));
    }
    if out.starts_with(|ch: char| ch.is_ascii_digit()) {
        out.insert(0, 'S');
    }
    out
}

/// 向上找最近的带 `[workspace]` 的 `Cargo.toml`；找不到就用起点。
fn workspace_root(start: &Path) -> PathBuf {
    let mut dir = start.to_path_buf();
    loop {
        let manifest = dir.join("Cargo.toml");
        if let Ok(text) = std::fs::read_to_string(&manifest)
            && text.contains("[workspace]")
        {
            return dir;
        }
        match dir.parent() {
            Some(parent) => dir = parent.to_path_buf(),
            None => return start.to_path_buf(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Level;

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("js2rust-build-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("routes")).expect("建目录");
        std::fs::write(
            dir.join("js2rust.toml"),
            "schema = \"v4\"\n\n[corpus]\nroot = \".\"\n\n[host.funcs.gql]\nparams = 1\nasync = true\n\n[gates]\ngraphql = \"off\"\nsql = \"off\"\ntyping = \"off\"\n",
        )
        .expect("写配置");
        dir
    }

    #[test]
    fn struct_name_is_readable_and_distinct() {
        assert_eq!(struct_name("routes/118.js"), "routes_118_js");
        assert_eq!(
            struct_name("func/create_workbench531.js"),
            "func_create_workbench531_js"
        );
        assert_eq!(
            struct_name("63开始测试.js"),
            "S63_js_5c9b",
            "数字开头补 S，中文路径带摘要"
        );
        // 同一路径永远同名；两个中文名不能撞成一个（撞了就是编译期重复定义）
        assert_eq!(struct_name("63开始测试.js"), struct_name("63开始测试.js"));
        assert_ne!(struct_name("63开始测试.js"), struct_name("63反馈结果.js"));
        // 只差分隔符的路径必然撞名（分隔符都折成 `_`），去重交给宏按表序加序号。
        assert_eq!(struct_name("a-b.js"), struct_name("a_b.js"));
        assert_eq!(struct_name(""), "Script");
        assert!(struct_name("63开始测试.js").is_ascii());
    }

    #[test]
    fn exports_text_carries_struct_name() {
        let dir = scratch("exports");
        std::fs::write(
            dir.join("routes/a.js"),
            "export function main(){ return 1; }\nexport const x = 2;\n",
        )
        .expect("写脚本");
        let summary = Options::at(&dir, dir.join("out/js2rust_manifest.txt"))
            .run()
            .expect("跑");
        let text = std::fs::read_to_string(&summary.exports_path).expect("读导出表");
        assert_eq!(text, "routes/a.js\troutes_a_js\tmain,x\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn writes_once_and_is_deterministic() {
        let dir = scratch("ok");
        std::fs::write(
            dir.join("routes/a.js"),
            "export async function main(r){ return await gql(r); }\n",
        )
        .expect("写脚本");
        let out = dir.join("out/js2rust_manifest.txt");

        let first = Options::at(&dir, &out).run().expect("首次");
        assert!(first.changed, "首次必须落盘");
        assert_eq!(first.files, 1);
        assert!(
            first.dts_path.is_file(),
            "宿主声明应当落盘：{}",
            first.dts_path.display()
        );
        assert!(
            first.bundle_path.is_file(),
            "容器应当落盘：{}",
            first.bundle_path.display()
        );

        let second = Options::at(&dir, &out).run().expect("二次");
        assert!(!second.changed, "内容相同不应重写");
        assert_eq!(first.sha256, second.sha256);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn gate_violation_fails_loudly() {
        let dir = scratch("bad");
        std::fs::write(
            dir.join("routes/a.js"),
            "export function main(r){ return gql(r); }\n", // 少 await
        )
        .expect("写脚本");
        let err = Options::at(&dir, dir.join("out/js2rust_manifest.txt"))
            .run()
            .expect_err("少 await 必须失败");
        assert!(err.contains("没有 await"), "{err}");
        assert!(err.contains("routes/a.js:1"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_corpus_is_fatal() {
        let dir = scratch("nocorpus");
        std::fs::write(
            dir.join("js2rust.toml"),
            "schema = \"v4\"\n\n[corpus]\nroot = \"nope\"\n",
        )
        .expect("写配置");
        let err = Options::at(&dir, dir.join("out.txt"))
            .run()
            .expect_err("语料目录不存在必须失败");
        assert!(err.contains("语料根目录不存在"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn workspace_root_walks_up() {
        let dir = scratch("ws");
        let inner = dir.join("pkg/src");
        std::fs::create_dir_all(&inner).expect("建目录");
        std::fs::write(dir.join("Cargo.toml"), "[workspace]\nmembers = []\n")
            .expect("写 workspace");
        std::fs::write(dir.join("pkg/Cargo.toml"), "[package]\nname = \"pkg\"\n").expect("写包");
        assert_eq!(workspace_root(&inner), dir);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pending_gates_do_not_block_build() {
        let dir = scratch("pending");
        std::fs::write(dir.join("routes/a.js"), "export const a = 1;\n").expect("写脚本");
        std::fs::write(
            dir.join("js2rust.toml"),
            "schema = \"v4\"\n\n[corpus]\nroot = \".\"\n\n[gates]\ngraphql = \"error\"\ntyping = \"off\"\n",
        )
        .expect("写配置");
        // G2 没配 [graphql].schema 时只打 [PEND]：档位是 error 也不能把构建卡死
        // （报告里会 warning 说明「没配」，绝不假装校验过）。
        let summary = Options::at(&dir, dir.join("out.txt"))
            .run()
            .expect("pending 不阻塞");
        assert_eq!(summary.files, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn level_labels_and_off_skip() {
        assert_eq!(Level::Off.label(), "off");
        let dir = scratch("off");
        std::fs::write(dir.join("routes/a.js"), "export const a = 1;\n").expect("写脚本");
        std::fs::write(
            dir.join("js2rust.toml"),
            "schema = \"v4\"\n\n[corpus]\nroot = \".\"\n\n[gates]\nhost = \"off\"\ngraphql = \"off\"\nsql = \"off\"\ntyping = \"off\"\n",
        )
        .expect("写配置");
        Options::at(&dir, dir.join("out.txt"))
            .run()
            .expect("全关也能跑");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
