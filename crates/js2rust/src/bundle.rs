//! 生成期：把整片语料编成一个 `.jshb` 容器。
//!
//! 三件事，顺序不能换：
//!
//! 1. **整批读源码**：容器必须装下被 `import` 的库脚本，否则运行期解析不到
//!    （`[corpus].libs` 那条 glob 存在的唯一理由就是这个）；
//! 2. **整批编译**：QuickJS 在编译期就要解析 `import`，单文件编不出带依赖的模块，
//!    所以全部交给 [`js2rust_bridge::compile::compile_sources`] 一次编完（同一 Runtime，
//!    比逐文件快得多）；
//! 3. **按容器格式落盘**：条目顺序 = 扫描顺序（按路径排序），同一棵树字节一致。
//!
//! 容器里**不含源码文本**（`strip_source` 缺省为真）：字节码仍可被反编译，不是代码保护，
//! 只是别把明文业务代码塞进二进制。

use std::path::Path;

use js2rust_bridge::bundle::{EntryData, FLAG_STRIP_DEBUG, FLAG_STRIP_SOURCE};
use js2rust_bridge::compile;

use crate::config::Config;
use crate::scan::Scan;

/// 容器文件名（build.rs 固定写 `$OUT_DIR/<这个名字>`，宏靠它定位）。
pub const FILE_NAME: &str = "js2rust.jshb";

/// 容器摘要写进的编译期变量。
pub const SHA_ENV: &str = "JS2RUST_BUNDLE_SHA256";

/// 一次编译的结果。
#[derive(Debug, Clone)]
pub struct Built {
    /// 容器字节。
    pub bytes: Vec<u8>,
    /// 装进去的脚本数。
    pub entries: usize,
    /// 全部字节码的原始大小（不含容器头与索引）。
    pub qbc_bytes: usize,
}

/// 编译整片语料成容器（不落盘）。
pub fn build(config: &Config, scan: &Scan) -> Result<Built, String> {
    let root = config.corpus_root();
    let mut sources: Vec<(String, String)> = Vec::with_capacity(scan.units.len());
    for unit in &scan.units {
        let path = root.join(&unit.rel);
        let source = std::fs::read_to_string(&path)
            .map_err(|err| format!("读不到 {}：{err}", path.display()))?;
        sources.push((unit.rel.clone(), source));
    }
    if sources.is_empty() {
        return Err(format!(
            "语料为空：{} 下没有可编的脚本（容器会是空的，这一定是配置错了）",
            root.display()
        ));
    }

    // 别名表先自检：指向的脚本必须真在语料里，否则运行期会变成「解析不到的模块」。
    let aliases = config.aliases();
    for (name, target) in &aliases {
        if !sources.iter().any(|(entry, _)| entry == target) {
            return Err(format!(
                "[alias] {name} = {target}：语料里没有 {target}（[corpus] glob 是否漏了它？别名值写相对语料根的路径，如 js/sync.js）"
            ));
        }
    }

    let compiled = compile::compile_sources_with_aliases(
        &sources,
        &aliases,
        config.bundle.strip_source,
        config.bundle.strip_debug,
    )?;

    let mut flags = 0u16;
    if config.bundle.strip_source {
        flags |= FLAG_STRIP_SOURCE;
    }
    if config.bundle.strip_debug {
        flags |= FLAG_STRIP_DEBUG;
    }
    let qbc_bytes = compiled.iter().map(|(_, qbc)| qbc.len()).sum();
    let entry_count = compiled.len();
    let entries: Vec<EntryData> = compiled
        .into_iter()
        .map(|(name, qbc)| EntryData {
            name,
            qbc,
            // 导出表留给后续静态校验用；运行期的「没有这个导出」用的是 JS 命名空间的
            // 真实键（比静态抽取更准）。
            exports: Vec::new(),
        })
        .collect();
    let bytes = js2rust_bridge::bundle::write_with_aliases(&entries, flags, &aliases);
    Ok(Built {
        entries: entry_count,
        qbc_bytes,
        bytes,
    })
}

/// 编译并落到 `path`（父目录会建）。
pub fn write(config: &Config, scan: &Scan, path: &Path) -> Result<(Built, String), String> {
    let built = build(config, scan)?;
    let digest = crate::sha256::hex(&built.bytes);
    if std::fs::read(path).ok().as_deref() != Some(built.bytes.as_slice()) {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)
                .map_err(|err| format!("创建 {} 失败：{err}", parent.display()))?;
        }
        std::fs::write(path, &built.bytes)
            .map_err(|err| format!("写入 {} 失败：{err}", path.display()))?;
    }
    Ok((built, digest))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    fn scratch(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("js2rust-bundle-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("routes")).expect("建目录");
        std::fs::create_dir_all(dir.join("js")).expect("建目录");
        std::fs::write(
            dir.join("js2rust.toml"),
            "schema = \"v4\"\n\n[corpus]\nroot = \".\"\n\n[host.funcs.host_add]\nparams = 2\n\n[gates]\ngraphql = \"off\"\nsql = \"off\"\ntyping = \"off\"\n",
        )
        .expect("写配置");
        std::fs::write(
            dir.join("js/util.js"),
            "export function double(n){ return n * 2; }\n",
        )
        .expect("写库脚本");
        std::fs::write(
            dir.join("routes/demo.js"),
            "import { double } from \"../js/util.js\";\nexport async function main(n){ return double(await host_add(n, 1)); }\n",
        )
        .expect("写路由脚本");
        dir
    }

    #[test]
    fn container_holds_entries_and_libs_and_is_deterministic() {
        let dir = scratch("ok");
        let config = Config::load(&dir.join("js2rust.toml")).expect("读配置");
        let scan = crate::scan::scan(&config);
        let first = build(&config, &scan).expect("编译");
        let second = build(&config, &scan).expect("编译");
        assert_eq!(first.entries, 2, "路由 + 被 import 的库都要进容器");
        assert!(first.qbc_bytes > 0);
        assert_eq!(first.bytes, second.bytes, "同一棵树必须字节一致");
        assert_eq!(&first.bytes[..4], b"JSRB");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn alias_pointing_nowhere_is_a_build_error() {
        let dir = scratch("alias-bad");
        // 把别名表写进配置，目标脚本不存在
        let cfg = dir.join("js2rust.toml");
        let text = std::fs::read_to_string(&cfg).expect("读配置");
        std::fs::write(&cfg, format!("{text}\n[alias]\nUtilPub = \"js/nope.js\"\n"))
            .expect("写配置");
        let config = Config::load(&cfg).expect("读配置");
        let scan = crate::scan::scan(&config);
        let err = build(&config, &scan).expect_err("别名指向不存在的脚本必须失败");
        assert!(err.contains("[alias]"), "{err}");
        assert!(err.contains("js/nope.js"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bare_specifier_resolves_through_alias_table() {
        let dir = scratch("alias-ok");
        let cfg = dir.join("js2rust.toml");
        let text = std::fs::read_to_string(&cfg).expect("读配置");
        std::fs::write(&cfg, format!("{text}\n[alias]\nUtilPub = \"js/util.js\"\n"))
            .expect("写配置");
        // 把相对 import 换成裸名：运行期/编译期都得靠别名表解析
        std::fs::write(
            dir.join("routes/demo.js"),
            "import { double } from \"UtilPub\";\nexport async function main(n){ return double(await host_add(n, 1)); }\n",
        )
        .expect("写路由脚本");
        let config = Config::load(&cfg).expect("读配置");
        let scan = crate::scan::scan(&config);
        let built = build(&config, &scan).expect("裸名 import 必须能编");
        assert_eq!(built.entries, 2);
        assert!(built.bytes.windows(7).any(|w| w == b"UtilPub"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_is_idempotent_and_reports_sha() {
        let dir = scratch("write");
        let config = Config::load(&dir.join("js2rust.toml")).expect("读配置");
        let scan = crate::scan::scan(&config);
        let target = dir.join("out/js2rust.jshb");
        let (built, digest) = write(&config, &scan, &target).expect("落盘");
        assert_eq!(
            std::fs::metadata(&target).expect("文件").len() as usize,
            built.bytes.len()
        );
        assert_eq!(digest.len(), 64);
        let (_, again) = write(&config, &scan, &target).expect("二次落盘");
        assert_eq!(digest, again);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
