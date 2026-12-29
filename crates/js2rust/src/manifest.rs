//! 清单：把「这一次扫描看到了什么」写成可 diff、可自证的一行行文本。
//!
//! 格式（沿用 `js2rust-predicate/xcheck` 的三件套口径，便于团队里两套工具用同一套读法）：
//!
//! ```text
//! # js2rust-manifest v1 crate=<version> check=<配置指纹> engine=<引擎指纹> sha256=<正文摘要>
//! routes/a.js
//! func/b.js
//! ...
//! ```
//!
//! 正文每条 4 段，用 `\u{1e}`（记录分隔符）隔开，**末尾也带分隔符**，禁 trim：
//!
//! ```text
//! <相对路径> ␞ <route|func|lib> ␞ <payload> ␞ <payload 的 sha256> ␞
//! ```
//!
//! payload 是**每文件的契约面**，不是全量源码：
//! `lines/doc/any/calls/await/graphql/sql/host=<去重后的宿主名，+ 连接>`。
//! 这样 diff 出来的是「谁多了个宿主调用 / 少了个 await」，而不是整文件噪声。

use crate::config::Config;
use crate::scan::{Scan, Unit};

/// 记录分隔符（按字节切分，禁 trim）。
pub const SEP: char = '\u{1e}';

/// 头行里的格式标记。
pub const HEAD: &str = "# js2rust-manifest v1";

/// 清单正文。
pub fn body(config: &Config, scan: &Scan) -> String {
    let mut out = String::new();
    for unit in &scan.units {
        let payload = payload(config, unit);
        out.push_str(&unit.rel);
        out.push(SEP);
        out.push_str(unit.kind);
        out.push(SEP);
        out.push_str(&payload);
        out.push(SEP);
        out.push_str(&crate::sha256::hex(payload.as_bytes()));
        out.push(SEP);
        out.push('\n');
    }
    out
}

/// 整份清单（头行 + 正文）。
pub fn text(config: &Config, scan: &Scan) -> String {
    let body = body(config, scan);
    format!(
        "{HEAD} crate={} check={} engine={} sha256={}\n{body}",
        crate::VERSION,
        config.fingerprint(),
        js2rust_bridge::engine_fingerprint_hex(),
        crate::sha256::hex(body.as_bytes())
    )
}

/// 单个文件的契约面。
fn payload(config: &Config, unit: &Unit) -> String {
    let mut hosts: Vec<&str> = unit.calls.iter().map(|call| call.name.as_str()).collect();
    hosts.sort_unstable();
    hosts.dedup();
    let awaited = unit.calls.iter().filter(|call| call.awaited).count();
    let graphql = unit
        .strings
        .iter()
        .filter(|site| matches!(site.kind, crate::scan::StrKind::Graphql))
        .count();
    let sql = unit
        .strings
        .iter()
        .filter(|site| matches!(site.kind, crate::scan::StrKind::Sql))
        .count();
    // 声明过的名字前面加 `*`：一眼看出「这文件已经全部纳管」。
    let hosts: Vec<String> = hosts
        .into_iter()
        .map(|name| {
            if config.host.lookup(name).is_some() {
                format!("*{name}")
            } else {
                name.to_string()
            }
        })
        .collect();
    format!(
        "lines={};doc={};any={};calls={};await={};graphql={};sql={};host={}",
        unit.lines,
        unit.doc_tags,
        unit.any_types,
        unit.calls.len(),
        awaited,
        graphql,
        sql,
        hosts.join("+")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::scan_unit;

    fn config(tag: &str) -> Config {
        let dir =
            std::env::temp_dir().join(format!("js2rust-manifest-{}-{tag}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("建目录");
        let path = dir.join("js2rust.toml");
        std::fs::write(
            &path,
            "schema = \"v4\"\n\n[host.funcs.gql]\nparams = 2\nasync = true\n",
        )
        .expect("写配置");
        Config::load(&path).expect("读配置")
    }

    fn scan() -> Scan {
        Scan {
            units: vec![
                scan_unit(
                    "routes/b.js",
                    "route",
                    "export async function main(r){ const x = await gql(\"query Q{a}\", r); return x; }\n",
                ),
                scan_unit("func/a.js", "func", "export function main(){ return 1; }\n"),
            ],
            failures: Vec::new(),
        }
    }

    #[test]
    fn header_is_stable_and_body_is_line_per_file() {
        let text = text(&config("head"), &scan());
        let mut lines = text.lines();
        let head = lines.next().expect("头行");
        assert!(head.starts_with(HEAD), "{head}");
        assert!(
            head.contains(&format!("crate={}", env!("CARGO_PKG_VERSION"))),
            "{head}"
        );
        assert!(head.contains("engine="), "{head}");
        assert_eq!(lines.count(), 2, "两个文件两行");
    }

    #[test]
    fn body_split_by_sep_has_four_fields() {
        let body = body(&config("fields"), &scan());
        for line in body.lines() {
            let fields: Vec<&str> = line.split(SEP).collect();
            assert_eq!(fields.len(), 5, "四段 + 末尾一个换行段：{fields:?}");
            assert!(fields[4].trim().is_empty(), "末尾只留分隔符与换行");
            assert!(matches!(fields[1], "route" | "func"), "{}", fields[1]);
            assert!(fields[2].contains("host="), "{}", fields[2]);
        }
        assert!(body.contains("*gql"), "声明过的宿主加星号：{body}");
    }

    #[test]
    fn deterministic() {
        let a = text(&config("det"), &scan());
        let b = text(&config("det"), &scan());
        assert_eq!(a, b, "同一棵树必须字节一致");
    }
}
