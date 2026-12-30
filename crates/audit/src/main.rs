//! `js2rust-audit` —— 仓库级红线检查（`publish = false`，只在本仓库跑）。
//!
//! 五条断言，任一条不过就以 1 退出：
//!
//! 1. **引擎指纹一致**：生成期与运行期算出的指纹必须相等。两者可能分别落在
//!    「构建图」和「依赖图」两个 feature 集合里，一旦分裂，字节码就读不出来。
//! 2. **版本同步**：四个包同一条版本线，装的是哪一版只能有一个答案；根 `Cargo.toml`
//!    里三个内部依赖的 `version` 也必须跟着走（漏改只有到发布那天才会炸）。
//! 3. **仓库里不许出现业务语料**：判据是 **git 索引**，不是工作区——
//!    语料可以躺在本地被 `.gitignore` 忽略的目录里，但只要进了索引就会被公库带走。
//!    索引里的 `.js` 只允许出现在 `examples/` 与 `crates/*/tests/`，
//!    且总量有上限；`data.zip`、`znpt_graphql/`、`corpus/` 出现在索引里即判失败。
//! 4. **`.gitignore` 仍挡着语料目录**：这条是在守第 3 条的门——有人删掉那几行，
//!    第 3 条只会在语料真的被 `git add` 之后才响。
//! 5. **历史里也没有语料路径**（查所有引用，不只 `main`）：索引干净挡不住
//!    `git push --all` / `--mirror` 把陈旧分支（比如老 `origin/master`）连带语料推出去。
//! 6. **内部依赖的版本与 workspace 一致**（见第 2 条后半句）。

use std::path::{Path, PathBuf};
use std::process::Command;

/// 索引里 `.js` 的总字节上限（脱敏样例够用，业务语料远不止这个量级）。
const JS_BYTE_LIMIT: u64 = 512 * 1024;

/// 索引里不许出现的路径片段。
const BANNED: [&str; 4] = ["data.zip", "znpt_graphql/", "corpus/", "corpus-private/"];

fn main() {
    let root = repo_root();
    let mut failures: Vec<String> = Vec::new();

    // 1. 引擎指纹
    let fp = js2rust::engine_fingerprint_hex();
    let rt_fp = js2rust_bridge::engine_fingerprint_hex();
    if fp != rt_fp {
        failures.push(format!("引擎指纹不一致：生成期 {fp} / 运行期 {rt_fp}"));
    }
    println!("[OK]   引擎指纹 {fp}");

    // 2. 版本同步
    if js2rust::VERSION != js2rust_bridge::VERSION {
        failures.push(format!(
            "版本不同步：js2rust {} / js2rust-bridge {}",
            js2rust::VERSION,
            js2rust_bridge::VERSION
        ));
    }
    println!(
        "[OK]   版本 {} / {}",
        js2rust::VERSION,
        js2rust_bridge::VERSION
    );

    // 2b. 根 Cargo.toml 里三个内部依赖的 version 必须跟着 workspace 版本走
    let root_manifest = root.join("Cargo.toml");
    match std::fs::read_to_string(&root_manifest) {
        Ok(text) => {
            for name in ["js2rust", "js2rust-bridge", "js2rust-bridge-macro"] {
                let needle = format!("{name} = {{ version = \"");
                match text.lines().find(|line| line.trim_start().starts_with(&needle)) {
                    Some(line) => {
                        let declared = line[needle.len()..].split('"').next().unwrap_or("");
                        if declared != js2rust::VERSION {
                            failures.push(format!(
                                "Cargo.toml 里 {name} 依赖写的是 {declared}，workspace 版本是 {}（发布时会拒）",
                                js2rust::VERSION
                            ));
                        }
                    }
                    None => failures.push(format!(
                        "Cargo.toml 里找不到 {name} = {{ version = … }}（内部依赖必须双写版本+路径）"
                    )),
                }
            }
        }
        Err(err) => failures.push(format!("读不到 {}：{err}", root_manifest.display())),
    }
    println!("[OK]   内部依赖版本同步 {}", js2rust::VERSION);

    // 2c. `.gitignore` 必须仍然挡着语料目录（守第 3 条的门）
    match std::fs::read_to_string(root.join(".gitignore")) {
        Ok(text) => {
            for pattern in ["/znpt_graphql/", "/corpus/", "/data.zip", "/.temp/"] {
                if !text.lines().any(|line| line.trim() == pattern) {
                    failures.push(format!(
                        ".gitignore 里缺 {pattern}：语料目录的忽略规则是语料红线的第一道门，不许删"
                    ));
                }
            }
        }
        Err(err) => failures.push(format!("读不到 .gitignore：{err}")),
    }
    println!("[OK]   .gitignore 仍挡着语料目录");

    // 3. 语料红线（看索引）
    let tracked = match tracked_files(&root) {
        Some(files) => files,
        None => {
            failures.push(
                "拿不到 git 索引（`git ls-files` 失败）：无法证明语料没进库，按失败处理"
                    .to_string(),
            );
            Vec::new()
        }
    };

    let mut js_files = 0usize;
    let mut js_bytes = 0u64;
    for rel in &tracked {
        if BANNED.iter().any(|bad| rel.contains(bad)) {
            failures.push(format!("{rel}：业务语料/内网数据不许进索引"));
            continue;
        }
        if !rel.ends_with(".js") {
            continue;
        }
        js_files += 1;
        js_bytes += std::fs::metadata(root.join(rel))
            .map(|meta| meta.len())
            .unwrap_or(0);
        let allowed =
            rel.starts_with("examples/") || (rel.starts_with("crates/") && rel.contains("/tests/"));
        if !allowed {
            failures.push(format!("{rel}：.js 只许放 examples/ 或 crates/*/tests/"));
        }
    }
    if js_bytes > JS_BYTE_LIMIT {
        failures.push(format!(
            "索引里的 .js 共 {js_bytes} 字节，超过 {JS_BYTE_LIMIT} 上限（业务语料不许进公库）"
        ));
    }
    println!(
        "[OK]   语料红线：索引 {} 个文件，其中 .js {js_files} 个 / {js_bytes} 字节（上限 {JS_BYTE_LIMIT}）",
        tracked.len()
    );

    // 3b. 历史里也不许有语料路径：只有索引干净是不够的——`git push --all` / `--mirror`
    //     会把陈旧分支（老 origin/master）连带语料一起推出去，克隆者照样能取到。
    match history_paths(&root) {
        Some(paths) => {
            let dirty: Vec<&String> = paths
                .iter()
                .filter(|rel| BANNED.iter().any(|bad| rel.contains(bad)))
                .collect();
            for rel in dirty.iter().take(10) {
                failures.push(format!(
                    "{rel}：出现在 git 历史（所有引用）里，`push --all/--mirror` 会带出去"
                ));
            }
            println!(
                "[OK]   历史红线：全部引用共 {} 个历史路径，无业务语料",
                paths.len()
            );
        }
        None => failures.push(
            "拿不到 git 历史（`git log --all --name-only` 失败）：无法证明历史里没有语料，按失败处理"
                .to_string(),
        ),
    }

    if failures.is_empty() {
        println!("结论：通过");
        return;
    }
    for failure in failures.iter().take(50) {
        eprintln!("[FAIL] {failure}");
    }
    if failures.len() > 50 {
        eprintln!("… 另有 {} 条", failures.len() - 50);
    }
    std::process::exit(1);
}

fn repo_root() -> PathBuf {
    // crates/audit -> crates -> 仓库根
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest
        .parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .unwrap_or(manifest)
}

/// 索引里的全部相对路径（正斜杠）。拿不到就返回 `None`，由调用方判失败。
fn tracked_files(root: &Path) -> Option<Vec<String>> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        // `-c core.quotepath=false`：别让 git 给非 ASCII 路径套引号+转义，否则路径比对全错。
        .args(["-c", "core.quotepath=false", "ls-files", "-z"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    Some(
        text.split('\0')
            .filter(|item| !item.is_empty())
            .map(|item| item.replace('\\', "/"))
            .collect(),
    )
}

/// 所有引用（分支 + tag + 远程跟踪）里出现过的路径。拿不到就返回 `None`。
fn history_paths(root: &Path) -> Option<Vec<String>> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args([
            "-c",
            "core.quotepath=false",
            "log",
            "--all",
            "--pretty=format:",
            "--name-only",
            "--no-renames",
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    let mut paths: Vec<String> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(|line| line.replace('\\', "/"))
        .collect();
    paths.sort();
    paths.dedup();
    Some(paths)
}
