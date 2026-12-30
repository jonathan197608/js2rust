//! `.jshb` 容器：一份二进制里装多个脚本的字节码，运行期按名字取。
//!
//! 布局（全部小端，**fmt 2**）：
//!
//! ```text
//! magic      [u8;4]  = "JSRB"
//! fmt        u16     = 2（fmt 1 无别名表，仍可读）
//! flags      u16     bit0 去源码 / bit1 去调试信息
//! engine_fp  [u8;32] 编译这批字节码的引擎指纹
//! alias_n    u32     裸模块名别名条数（fmt 1 没有这一段）
//! alias × alias_n { name_len u32, name bytes, path_len u32, path bytes }
//! count      u32     条目数
//! 条目 × count {
//!   name_len u32, name bytes
//!   qbc_len  u32, qbc bytes
//!   sha256   [u8;32]  该条 qbc 的摘要（运行期可选校验）
//!   export_n u32, export × { len u32, bytes }
//! }
//! ```
//!
//! 别名表（`[alias]`）是「裸模块名 → 容器条目名」的桥：语料里
//! `import { x } from "SyncPub"` 的 `"SyncPub"` 不是路径，运行期 loader 只认
//! `js/sync.js` 这样的条目名，所以生成期把这层映射一并写进容器，运行期不读配置。
//!
//! 只放 `OUT_DIR`，不入库、不进发布包、不跨平台共享：字节码与引擎、
//! 与目标平台（指针宽度、端序）都绑定，跨平台唯一安全的做法是各自从源码重编。

use crate::engine::engine_fingerprint;
use crate::sha256;

/// 容器 magic。
pub const MAGIC: [u8; 4] = *b"JSRB";

/// 当前写出的容器格式版本。
pub const CONTAINER_FMT: u16 = 2;

/// 唯一还能读的旧格式版本：没有别名表（0.20.0–0.20.4 写出的容器）。
pub const LEGACY_FMT: u16 = 1;

/// flag 位：字节码里已去掉源码文本。
pub const FLAG_STRIP_SOURCE: u16 = 1 << 0;
/// flag 位：已去掉调试信息（行号表）。
pub const FLAG_STRIP_DEBUG: u16 = 1 << 1;

/// 容器里的一条脚本。
#[derive(Debug, Clone)]
pub struct Entry<'a> {
    /// 脚本名（相对语料根、无 `.js` 后缀），`call()` 用的就是它。
    pub name: &'a str,
    /// QuickJS 字节码。
    pub qbc: &'a [u8],
    /// 该条字节码的 sha256。
    pub sha256: [u8; 32],
    /// 该脚本导出的符号名。
    pub exports: Vec<&'a str>,
}

/// 解析后的容器（零拷贝，借用原始字节）。
#[derive(Debug, Clone)]
pub struct Bundle<'a> {
    /// 容器格式版本（1 或 2）。
    pub fmt: u16,
    pub flags: u16,
    pub engine_fp: [u8; 32],
    /// 裸模块名 → 容器条目名（fmt 1 的容器恒为空）。
    pub aliases: Vec<(&'a str, &'a str)>,
    pub entries: Vec<Entry<'a>>,
}

/// 容器错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BundleError {
    /// 字节不够（读到半截）。
    Short(&'static str),
    /// magic 不对。
    Magic,
    /// 格式版本不认识。
    Format(u16),
    /// 引擎指纹不符：字节码不是这台引擎编的。
    EngineMismatch { expected: [u8; 32], found: [u8; 32] },
    /// 某条字节码的摘要与其登记值不符（容器被截断/写坏/手工改过）。
    DigestMismatch { name: String },
    /// 名字/导出名不是 UTF-8。
    Utf8(&'static str),
    /// 尾部还有多余字节（多半是写坏了）。
    Trailing(usize),
    /// 计数与剩余字节不成比例：按这个数预分配会直接把内存打爆（损坏或恶意容器）。
    CountImplausible {
        what: &'static str,
        count: u32,
        remaining: usize,
        per_item: usize,
    },
    /// 同一个脚本名出现两次：后面那条会把前面那条静默遮蔽掉，必须拒绝。
    DuplicateName(String),
}

impl std::fmt::Display for BundleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BundleError::Short(what) => write!(f, "容器截断：读 {what} 时字节不够"),
            BundleError::Magic => write!(f, "不是 .jshb 容器（magic 不是 JSRB）"),
            BundleError::Format(fmt) => {
                write!(
                    f,
                    "容器格式版本 {fmt} 不认识（本版认 {CONTAINER_FMT}，也可读 {LEGACY_FMT}）"
                )
            }
            BundleError::EngineMismatch { expected, found } => write!(
                f,
                "引擎指纹不符：本进程 {}，容器 {}（字节码必须由同一构建的引擎编出）",
                crate::sha256::hex(expected),
                crate::sha256::hex(found)
            ),
            BundleError::DigestMismatch { name } => {
                write!(
                    f,
                    "{name} 的字节码摘要与容器登记值不符（容器被写坏或被改过）"
                )
            }
            BundleError::Utf8(what) => write!(f, "{what} 不是 UTF-8"),
            BundleError::CountImplausible {
                what,
                count,
                remaining,
                per_item,
            } => write!(
                f,
                "容器里 {what} 计数 {count} 与剩余 {remaining} B 不成比例（每项至少 {per_item} B，\
                 最多容纳 {} 项）：容器损坏或被人改过",
                *remaining / (*per_item).max(1)
            ),
            BundleError::Trailing(n) => write!(f, "容器尾部多出 {n} 字节"),
            BundleError::DuplicateName(name) => write!(
                f,
                "容器里 {name} 出现了两次（生成期两个语料根给出了同一个脚本名？）——\
                 装载表按名字建索引，后一条会静默遮蔽前一条"
            ),
        }
    }
}

impl std::error::Error for BundleError {}

impl<'a> Bundle<'a> {
    /// 按名字找条目。
    pub fn find(&self, name: &str) -> Option<&Entry<'a>> {
        self.entries.iter().find(|entry| entry.name == name)
    }

    /// 按裸模块名查别名（`"SyncPub"` → `"js/sync.js"`）。
    pub fn alias(&self, name: &str) -> Option<&'a str> {
        self.aliases
            .iter()
            .find(|(alias, _)| *alias == name)
            .map(|(_, path)| *path)
    }

    /// 校验引擎指纹；不同即错。
    pub fn verify_engine(&self) -> Result<(), BundleError> {
        let expected = engine_fingerprint();
        if self.engine_fp == expected {
            Ok(())
        } else {
            Err(BundleError::EngineMismatch {
                expected,
                found: self.engine_fp,
            })
        }
    }

    /// 校验每条字节码的摘要（生成期写进容器的 `sha256` 字段）。
    ///
    /// 容器是被 `include_bytes!` 编进二进制的，正常情况下不会坏；但一旦坏了
    /// （半截写入、产物被手工替换、跨版本混用），QuickJS 读字节码的行为是**未定义**的，
    /// 与其等它读出垃圾值，不如启动时用一次 sha256 把它挡住。
    pub fn verify_digests(&self) -> Result<(), BundleError> {
        for entry in &self.entries {
            if sha256::digest(entry.qbc) != entry.sha256 {
                return Err(BundleError::DigestMismatch {
                    name: entry.name.to_string(),
                });
            }
        }
        Ok(())
    }

    /// 解析容器字节。
    pub fn parse(bytes: &'a [u8]) -> Result<Self, BundleError> {
        let mut cursor = Cursor { bytes, at: 0 };
        let magic = cursor.take(4, "magic")?;
        if magic != MAGIC {
            return Err(BundleError::Magic);
        }
        let fmt = cursor.u16("fmt")?;
        if fmt != CONTAINER_FMT && fmt != LEGACY_FMT {
            return Err(BundleError::Format(fmt));
        }
        let flags = cursor.u16("flags")?;
        let mut engine_fp = [0u8; 32];
        engine_fp.copy_from_slice(cursor.take(32, "engine_fp")?);

        // fmt 1 没有这一段（0.20.0–0.20.4 的容器）。
        let mut aliases = Vec::new();
        if fmt >= CONTAINER_FMT {
            // 一条别名最小 8 B（两个 4 B 长度前缀，两个空串）。
            let alias_n = cursor.count("别名数", 8)?;
            aliases.reserve(alias_n);
            for _ in 0..alias_n {
                let name = cursor.string("别名")?;
                let path = cursor.string("别名目标")?;
                aliases.push((name, path));
            }
        }

        // 一条条目最小 44 B（脚本名前缀 4 + qbc 长度 4 + sha256 32 + 导出数 4）。
        let count = cursor.count("条目数", 44)?;

        let mut entries = Vec::with_capacity(count);
        for _ in 0..count {
            let name = cursor.string("脚本名")?;
            let qbc_len = cursor.u32("qbc_len")? as usize;
            let qbc = cursor.take(qbc_len, "qbc")?;
            let mut digest = [0u8; 32];
            digest.copy_from_slice(cursor.take(32, "sha256")?);
            // 一个导出名最小 4 B（长度前缀，空串）。
            let export_n = cursor.count("导出名数", 4)?;
            let mut exports = Vec::with_capacity(export_n);
            for _ in 0..export_n {
                exports.push(cursor.string("导出名")?);
            }
            entries.push(Entry {
                name,
                qbc,
                sha256: digest,
                exports,
            });
        }
        if cursor.at != bytes.len() {
            return Err(BundleError::Trailing(bytes.len() - cursor.at));
        }
        // 重名条目必须当场拒：`Registry` 把条目建成 `名字 → 字节码` 的表，重名会静默
        // 让后一条盖掉前一条；而导出表来自扫描结果，两份名单还会互相打架。
        let mut seen = std::collections::HashSet::with_capacity(entries.len());
        for entry in &entries {
            if !seen.insert(entry.name) {
                return Err(BundleError::DuplicateName(entry.name.to_string()));
            }
        }
        Ok(Bundle {
            fmt,
            flags,
            engine_fp,
            aliases,
            entries,
        })
    }
}

/// 生成期写入的一条（拥有数据）。
#[derive(Debug, Clone)]
pub struct EntryData {
    pub name: String,
    pub qbc: Vec<u8>,
    pub exports: Vec<String>,
}

/// 生成期：把条目写成一个 `.jshb`（引擎指纹取本 crate 的当前值，无别名表）。
pub fn write(entries: &[EntryData], flags: u16) -> Vec<u8> {
    write_with_aliases(entries, flags, &[])
}

/// 生成期：把条目与别名表写成 `.jshb`（`aliases` 会被按名字排序，保证字节可复现）。
pub fn write_with_aliases(
    entries: &[EntryData],
    flags: u16,
    aliases: &[(String, String)],
) -> Vec<u8> {
    let mut sorted: Vec<&(String, String)> = aliases.iter().collect();
    sorted.sort_by(|a, b| a.0.cmp(&b.0));

    let mut out = Vec::with_capacity(64 + entries.iter().map(|e| e.qbc.len() + 64).sum::<usize>());
    out.extend_from_slice(&MAGIC);
    out.extend_from_slice(&CONTAINER_FMT.to_le_bytes());
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&engine_fingerprint());
    out.extend_from_slice(&(sorted.len() as u32).to_le_bytes());
    for (name, path) in sorted {
        push_string(&mut out, name);
        push_string(&mut out, path);
    }
    out.extend_from_slice(&(entries.len() as u32).to_le_bytes());
    for entry in entries {
        push_string(&mut out, &entry.name);
        out.extend_from_slice(&(entry.qbc.len() as u32).to_le_bytes());
        out.extend_from_slice(&entry.qbc);
        out.extend_from_slice(&sha256::digest(&entry.qbc));
        out.extend_from_slice(&(entry.exports.len() as u32).to_le_bytes());
        for name in &entry.exports {
            push_string(&mut out, name);
        }
    }
    out
}

fn push_string(out: &mut Vec<u8>, text: &str) {
    out.extend_from_slice(&(text.len() as u32).to_le_bytes());
    out.extend_from_slice(text.as_bytes());
}

struct Cursor<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize, what: &'static str) -> Result<&'a [u8], BundleError> {
        let end = self.at.checked_add(n).ok_or(BundleError::Short(what))?;
        if end > self.bytes.len() {
            return Err(BundleError::Short(what));
        }
        let slice = &self.bytes[self.at..end];
        self.at = end;
        Ok(slice)
    }

    fn u16(&mut self, what: &'static str) -> Result<u16, BundleError> {
        let bytes = self.take(2, what)?;
        Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
    }

    fn u32(&mut self, what: &'static str) -> Result<u32, BundleError> {
        let bytes = self.take(4, what)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn remaining(&self) -> usize {
        self.bytes.len() - self.at
    }

    /// 读一个计数并核对「按剩余字节最多能有几个」：先校验再 `with_capacity`，
    /// 不让一个坏掉的 u32 直接把内存撑爆。
    fn count(&mut self, what: &'static str, per_item: usize) -> Result<usize, BundleError> {
        let raw = self.u32(what)?;
        let remaining = self.remaining();
        let per_item = per_item.max(1);
        if raw as usize > remaining / per_item {
            return Err(BundleError::CountImplausible {
                what,
                count: raw,
                remaining,
                per_item,
            });
        }
        Ok(raw as usize)
    }

    fn string(&mut self, what: &'static str) -> Result<&'a str, BundleError> {
        let n = self.u32(what)? as usize;
        let bytes = self.take(n, what)?;
        std::str::from_utf8(bytes).map_err(|_| BundleError::Utf8(what))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Vec<EntryData> {
        vec![
            EntryData {
                name: "routes/demo".to_string(),
                qbc: vec![1, 2, 3, 4, 5],
                exports: vec!["main".to_string()],
            },
            EntryData {
                name: "func/other".to_string(),
                qbc: vec![9, 9],
                exports: vec![],
            },
        ]
    }

    #[test]
    fn duplicate_entry_names_are_rejected() {
        // 生成期两个语料根给出同一个脚本名时，装载表会静默让后一条盖掉前一条；
        // 而导出表来自扫描结果，两份名单还会互相打架 —— 所以在解析处就拒。
        let mut entries = sample();
        entries.push(EntryData {
            name: "routes/demo".to_string(),
            qbc: vec![7, 7, 7],
            exports: vec![],
        });
        let bytes = write(&entries, 0);
        match Bundle::parse(&bytes) {
            Err(BundleError::DuplicateName(name)) => assert_eq!(name, "routes/demo"),
            other => panic!("该报重名，实际 {other:?}"),
        }
    }

    #[test]
    fn round_trip() {
        let bytes = write(&sample(), FLAG_STRIP_SOURCE);
        let bundle = Bundle::parse(&bytes).expect("解析");
        assert_eq!(bundle.flags, FLAG_STRIP_SOURCE);
        assert_eq!(bundle.entries.len(), 2);
        assert_eq!(
            bundle.find("routes/demo").expect("条目").qbc,
            [1, 2, 3, 4, 5]
        );
        assert_eq!(
            bundle.find("routes/demo").expect("条目").exports,
            vec!["main"]
        );
        assert_eq!(bundle.find("func/other").expect("条目").exports.len(), 0);
        assert!(bundle.verify_engine().is_ok());
        assert!(bundle.verify_digests().is_ok());
    }

    /// 容器里登记的摘要必须真的被校验：改一个字节就要拦。
    #[test]
    fn corrupted_bytecode_is_caught_by_digest() {
        let mut bytes = write(&sample(), FLAG_STRIP_SOURCE);
        // 头 44 = magic4 + fmt2 + flags2 + fp32 + alias_n4；之后 count u32 = 4；
        // 第 1 条：名字长度 4 + "routes/demo"(11) + qbc 长度 4 = 19 → qbc 从 44+4+19 = 67 起。
        bytes[68] ^= 0xFF; // 只动 qbc 里的字节，不动后面登记的摘要
        let bundle = Bundle::parse(&bytes).expect("结构仍然完整");
        assert_eq!(
            bundle.verify_digests(),
            Err(BundleError::DigestMismatch {
                name: "routes/demo".to_string()
            })
        );
    }

    #[test]
    fn aliases_round_trip_and_are_sorted() {
        let aliases = vec![
            ("SyncPub".to_string(), "js/sync.js".to_string()),
            ("AsyncPub".to_string(), "js/async.js".to_string()),
        ];
        let bytes = write_with_aliases(&sample(), 0, &aliases);
        let bundle = Bundle::parse(&bytes).expect("解析");
        assert_eq!(bundle.fmt, CONTAINER_FMT);
        assert_eq!(
            bundle.aliases,
            vec![("AsyncPub", "js/async.js"), ("SyncPub", "js/sync.js")],
            "别名表按裸名排序"
        );
        assert_eq!(bundle.alias("SyncPub"), Some("js/sync.js"));
        assert_eq!(bundle.alias("Nope"), None);
    }

    #[test]
    fn legacy_fmt1_without_aliases_is_still_readable() {
        // 手工拼一个 fmt 1 容器（0.20.0–0.20.4 的布局），确认老容器还能装。
        let mut bytes = write(&sample(), 0);
        bytes[4..6].copy_from_slice(&LEGACY_FMT.to_le_bytes());
        // fmt 1 没有 alias_n：把 fmt 2 的 alias_n(4 字节 0) 摘掉。
        bytes.drain(40..44);
        let bundle = Bundle::parse(&bytes).expect("老容器仍可解析");
        assert_eq!(bundle.fmt, LEGACY_FMT);
        assert!(bundle.aliases.is_empty());
        assert_eq!(bundle.entries.len(), 2);
    }

    #[test]
    fn truncated_is_rejected() {
        let bytes = write(&sample(), 0);
        let cut = &bytes[..bytes.len() - 3];
        assert!(matches!(
            Bundle::parse(cut),
            Err(BundleError::Short(_)) | Err(BundleError::Trailing(_))
        ));
    }

    #[test]
    fn bad_magic_and_engine_mismatch() {
        let mut bytes = write(&sample(), 0);
        let mut broken = bytes.clone();
        broken[0] = b'X';
        assert_eq!(Bundle::parse(&broken).err(), Some(BundleError::Magic));

        // 改掉引擎指纹的第 40 字节（fmt2 + flags2 + magic4 = 8，fingerprint 起于第 8 字节）
        bytes[12] ^= 0xFF;
        let bundle = Bundle::parse(&bytes).expect("结构仍合法");
        assert!(matches!(
            bundle.verify_engine(),
            Err(BundleError::EngineMismatch { .. })
        ));
    }

    #[test]
    fn trailing_bytes_are_rejected() {
        let mut bytes = write(&sample(), 0);
        bytes.push(0);
        assert!(matches!(
            Bundle::parse(&bytes),
            Err(BundleError::Trailing(1))
        ));
    }
}
