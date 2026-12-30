//! `cargo js2rust` —— 唯一入口。
//!
//! 只做 cargo 子命令，不另发独立二进制、不给短别名：一套实现、一个入口，
//! 免得「CI 跑的是哪个」又变成第二个真源。
//!
//! 子命令：
//!
//! | 命令 | 干什么 | 退出码 |
//! |------|--------|--------|
//! | `check` | 跑四道门，出结论（CI 主入口） | 通过 0 / error 档不合 1 / 配置或 IO 错 2 |
//! | `manifest` | 打印/落盘清单（CI 里 diff 用） | 同上（清单只对「过了的门」有意义） |
//! | `report` | 出 Markdown 体检报告（贴 PR 用） | 同上 |
//! | `sites` | 列出内联 GraphQL / SQL 站点（迁移排查用） | 总是 0；解析失败只在 stderr 提醒 |
//! | `baseline` | 重写 G4 的类型债务基线 | 0；配置或 IO 错 2 |
//! | `bundle` | 编出 `.jshb` 字节码容器（整片语料一次编完） | 0；编译/配置错 2 |
//! | `dts` | 写 `js2rust.d.ts`（宿主函数的 TS 声明） | 0；配置或 IO 错 2 |
//! | `version` | 版本 + 配置指纹 + 引擎指纹 | 0；配置或 IO 错 2 |

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use js2rust::{Report, check, config::Config, manifest, scan};

#[derive(Parser)]
#[command(
    name = "cargo-js2rust",
    version,
    about = "js2rust 生成期工具：静态检查 + 清单 + 字节码容器",
    disable_help_subcommand = true
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// 跑四道门并出结论（CI 主入口）
    Check {
        /// 配置文件路径
        #[arg(long, default_value = "js2rust.toml")]
        config: PathBuf,
    },
    /// 打印清单（或写到文件），用于与 build.rs 产物比对
    Manifest {
        #[arg(long, default_value = "js2rust.toml")]
        config: PathBuf,
        /// 写到文件；不给则打到 stdout
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// 列出内联 Text 站点（GraphQL / SQL）
    Sites {
        #[arg(long, default_value = "js2rust.toml")]
        config: PathBuf,
        /// 只看某一类：graphql | sql
        #[arg(long)]
        kind: Option<String>,
    },
    /// 出 Markdown 体检报告
    Report {
        #[arg(long, default_value = "js2rust.toml")]
        config: PathBuf,
    },
    /// 重写 G4 类型债务基线
    Baseline {
        #[arg(long, default_value = "js2rust.toml")]
        config: PathBuf,
    },
    /// 编出字节码容器（整片语料一次编完，不执行 JS）
    Bundle {
        #[arg(long, default_value = "js2rust.toml")]
        config: PathBuf,
        /// 落盘路径；不给则用配置里的 `[bundle].out`（相对配置文件目录）
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// 生成宿主声明 `js2rust.d.ts`（`[host.funcs]` 的投影）
    Dts {
        #[arg(long, default_value = "js2rust.toml")]
        config: PathBuf,
        /// 落盘路径；不给则打到 stdout
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// 版本与两个指纹
    Version {
        /// 顺带读配置报指纹；不给则跳过
        #[arg(long)]
        config: Option<PathBuf>,
    },
}

fn main() -> ExitCode {
    // `cargo js2rust ...` 会把子命令名当 argv[1] 传进来，先剥掉。
    let mut args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    if args.len() > 1 && args[1] == "js2rust" {
        args.remove(1);
    }
    let cli = Cli::parse_from(args);
    match run(cli) {
        Ok(code) => code,
        Err(err) => {
            eprintln!("错误：{err}");
            ExitCode::from(2)
        }
    }
}

fn run(cli: Cli) -> Result<ExitCode, String> {
    match cli.command {
        Command::Check { config } => {
            let report = check(&config)?;
            print_report(&report);
            Ok(if report.passed() {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            })
        }
        Command::Manifest { config, out } => {
            let report = check(&config)?;
            match out {
                Some(path) => {
                    if let Some(parent) = path.parent()
                        && !parent.as_os_str().is_empty()
                    {
                        std::fs::create_dir_all(parent)
                            .map_err(|err| format!("创建 {} 失败：{err}", parent.display()))?;
                    }
                    std::fs::write(&path, report.manifest.as_bytes())
                        .map_err(|err| format!("写 {} 失败：{err}", path.display()))?;
                    println!("清单已写：{}", path.display());
                }
                None => print!("{}", report.manifest),
            }
            Ok(if report.passed() {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            })
        }
        Command::Sites { config, kind } => {
            let config = Config::load(&config)?;
            let scanned = scan::scan(&config);
            // 站点清单本身不判对错，但「扫了一半就列」会让人以为语料是干净的。
            if !scanned.failures.is_empty() {
                eprintln!(
                    "注意：{} 个文件解析失败，下面的清单不完整（先跑 `cargo js2rust check`）",
                    scanned.failures.len()
                );
                for failure in scanned.failures.iter().take(10) {
                    eprintln!("  {failure}");
                }
            }
            let filter = kind.as_deref();
            let mut total = 0usize;
            for unit in &scanned.units {
                for site in &unit.strings {
                    if let Some(filter) = filter
                        && site.kind.label() != filter
                    {
                        continue;
                    }
                    total += 1;
                    println!(
                        "{}:{} [{}]{} {}",
                        unit.rel,
                        site.line,
                        site.kind.label(),
                        if site.dynamic { " (含插值)" } else { "" },
                        first_line(&site.text)
                    );
                }
            }
            println!("共 {total} 个站点");
            Ok(ExitCode::SUCCESS)
        }
        Command::Report { config } => {
            let report = check(&config)?;
            println!("{}", markdown(&report));
            // 报告是「贴 PR 的产物」，同时也是 CI 里能读的第二入口：结论不一致就骗人了。
            Ok(if report.passed() {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            })
        }
        Command::Baseline { config } => {
            let path = js2rust::write_baseline(&config)?;
            println!("基线已写：{}", path.display());
            Ok(ExitCode::SUCCESS)
        }
        Command::Bundle { config, out } => {
            let config = Config::load(&config)?;
            let scanned = scan::scan(&config);
            if !scanned.failures.is_empty() {
                return Err(format!(
                    "{} 个文件解析失败（先修源码）：\n  {}",
                    scanned.failures.len(),
                    scanned.failures.join("\n  ")
                ));
            }
            let path = out.unwrap_or_else(|| config.base().join(&config.bundle.out));
            let (built, digest) = js2rust::bundle::write(&config, &scanned, &path)?;
            println!(
                "容器已写：{}（{} 个脚本 / 字节码 {} 字节 / 容器 {} 字节）",
                path.display(),
                built.entries,
                built.qbc_bytes,
                built.bytes.len()
            );
            println!("容器 sha256 {digest}");
            println!("引擎指纹 {}", js2rust::engine_fingerprint_hex());
            Ok(ExitCode::SUCCESS)
        }
        Command::Dts { config, out } => {
            let config = Config::load(&config)?;
            let text = js2rust::dts::text(&config);
            match out {
                Some(path) => {
                    // `--out foo.d.ts` 的 parent 是空串，`create_dir_all("")` 在 Windows 上必失败。
                    if let Some(parent) = path.parent()
                        && !parent.as_os_str().is_empty()
                    {
                        std::fs::create_dir_all(parent)
                            .map_err(|err| format!("创建 {} 失败：{err}", parent.display()))?;
                    }
                    std::fs::write(&path, text.as_bytes())
                        .map_err(|err| format!("写入 {} 失败：{err}", path.display()))?;
                    println!("宿主声明已写：{}", path.display());
                }
                None => print!("{text}"),
            }
            Ok(ExitCode::SUCCESS)
        }
        Command::Version { config } => {
            println!(
                "cargo-js2rust {} · js2rust-bridge {}",
                js2rust::VERSION,
                js2rust::BRIDGE_VERSION
            );
            println!("引擎指纹 {}", js2rust::engine_fingerprint_hex());
            println!("引擎规格 {}", js2rust::ENGINE_SPEC);
            if let Some(path) = config {
                let config = Config::load(&path)?;
                println!("配置指纹 {}", config.fingerprint());
            }
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or("").trim()
}

fn print_report(report: &Report) {
    println!(
        "       版本 {} · 语料 {} 个文件 / {} 行 · 宿主调用 {} 处 · 内联站点 {} 处",
        js2rust::VERSION,
        report.files,
        report.lines,
        report.calls,
        report.sites
    );

    if report.failures.is_empty() {
        println!("[OK]   解析");
    } else {
        println!("[FAIL] 解析：{} 个文件有语法错误", report.failures.len());
        for failure in report.failures.iter().take(20) {
            eprintln!("  {failure}");
        }
    }

    for gate in &report.gates {
        let tag = if gate.pending {
            "[PEND]"
        } else if gate.passed() {
            "[OK]  "
        } else if gate.level.fails() {
            "[FAIL]"
        } else {
            "[WARN]"
        };
        println!("{tag} {}", gate.gate.label());
        for note in &gate.notes {
            println!("        {note}");
        }
        let shown = if gate.level.fails() { 50 } else { 10 };
        for finding in gate.findings.iter().take(shown) {
            eprintln!("  {finding}");
        }
        if gate.findings.len() > shown {
            eprintln!(
                "  … 另有 {} 条（`cargo js2rust report` 出全量）",
                gate.findings.len() - shown
            );
        }
    }

    println!(
        "{}",
        if report.passed() {
            "结论：通过"
        } else {
            "结论：不通过"
        }
    );
}

fn markdown(report: &Report) -> String {
    let mut out = String::new();
    out.push_str("# js2rust 体检报告\n\n");
    out.push_str(&format!("- 版本：{}\n", js2rust::VERSION));
    out.push_str(&format!(
        "- 引擎指纹：`{}`\n",
        js2rust::engine_fingerprint_hex()
    ));
    out.push_str(&format!(
        "- 语料：{} 个文件 / {} 行\n- 宿主调用：{} 处\n- 内联站点：{} 处\n\n",
        report.files, report.lines, report.calls, report.sites
    ));
    out.push_str(&format!(
        "## 结论：{}\n\n",
        if report.passed() {
            "通过"
        } else {
            "不通过"
        }
    ));
    out.push_str("| 门 | 档位 | 结果 | 不合 |\n|---|---|---|---|\n");
    for gate in &report.gates {
        let state = if gate.pending {
            "待实现"
        } else if gate.passed() {
            "通过"
        } else if gate.level.fails() {
            "不通过"
        } else {
            "仅告警"
        };
        out.push_str(&format!(
            "| {} | {} | {} | {} |\n",
            gate.gate.label(),
            gate.level.label(),
            state,
            gate.findings.len()
        ));
    }
    for gate in &report.gates {
        if gate.findings.is_empty() && gate.notes.is_empty() {
            continue;
        }
        out.push_str(&format!("\n### {}\n\n", gate.gate.label()));
        for note in &gate.notes {
            out.push_str(&format!("- {note}\n"));
        }
        if !gate.findings.is_empty() {
            out.push_str("\n| 位置 | 问题 |\n|---|---|\n");
            for finding in gate.findings.iter().take(200) {
                out.push_str(&format!(
                    "| `{}:{}` | {} |\n",
                    finding.path, finding.line, finding.message
                ));
            }
        }
    }
    if !report.failures.is_empty() {
        out.push_str("\n### 解析失败\n\n");
        for failure in &report.failures {
            out.push_str(&format!("- {failure}\n"));
        }
    }
    out.push_str(&format!("\n---\n清单指纹：`{}`\n", manifest_sha(report)));
    out
}

fn manifest_sha(report: &Report) -> String {
    // 清单正文摘要：与 build.rs 注入的 `JS2RUST_MANIFEST_SHA256` 同一口径
    // （`manifest::text` = 头行 + `\n` + `manifest::body`，所以"切掉第一行"就是正文）。
    //
    // 先确认头行是认识的格式：万一以后清单头变了，"切第一行"照样能切，
    // 但切出来的东西可能已经不是正文了——那时摘要会和 build.rs 对不上。
    let head = report.manifest.lines().next().unwrap_or_default();
    assert!(
        head.starts_with(manifest::HEAD),
        "清单头不是 {} 格式，正文摘要口径不可信：{head}",
        manifest::HEAD
    );
    let body = report
        .manifest
        .split_once('\n')
        .map(|(_, body)| body)
        .unwrap_or("");
    js2rust::sha256::hex(body.as_bytes())
}
