//! `.jshb` 容器：一份二进制里装多个脚本的字节码，运行期按名字取。
//!
//! 布局（全部小端）：
//!
//! ```text
//! magic      [u8;4]  = "JSRB"
//! fmt        u16     = 1
//! flags      u16     bit0 去源码 / bit1 去调试信息
//! engine_fp  [u8;32] 编译这批字节码的引擎指纹
//! count      u32     条目数
//! 条目 × count {
//!   name_len u32, name bytes
//!   qbc_len  u32, qbc bytes
//!   sha256   [u8;32]  该条 qbc 的摘要（运行期可选校验）
//!   export_n u32, export × { len u32, bytes }
//! }
//! ```
//!
//! 只放 `OUT_DIR`，不入库、不进发布包、不跨平台共享：字节码与引擎、
//! 与目标平台（指针宽度、端序）都绑定，跨平台唯一安全的做法是各自从源码重编。

use crate::engine::{FINGERPRINT_FMT, engine_fingerprint};
use crate::sha256;

/// 容器 magic。
pub const MAGIC: [u8; 4] = *b"JSRB";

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
    pub flags: u16,
    pub engine_fp: [u8; 32],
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
    /// 名字/导出名不是 UTF-8。
    Utf8(&'static str),
    /// 尾部还有多余字节（多半是写坏了）。
    Trailing(usize),
}

impl std::fmt::Display for BundleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BundleError::Short(what) => write!(f, "容器截断：读 {what} 时字节不够"),
            BundleError::Magic => write!(f, "不是 .jshb 容器（magic 不是 JSRB）"),
            BundleError::Format(fmt) => {
                write!(f, "容器格式版本 {fmt} 不认识（本版认 {FINGERPRINT_FMT}）")
            }
            BundleError::EngineMismatch { expected, found } => write!(
                f,
                "引擎指纹不符：本进程 {}，容器 {}（字节码必须由同一构建的引擎编出）",
                crate::sha256::hex(expected),
                crate::sha256::hex(found)
            ),
            BundleError::Utf8(what) => write!(f, "{what} 不是 UTF-8"),
            BundleError::Trailing(n) => write!(f, "容器尾部多出 {n} 字节"),
        }
    }
}

impl std::error::Error for BundleError {}

impl<'a> Bundle<'a> {
    /// 按名字找条目。
    pub fn find(&self, name: &str) -> Option<&Entry<'a>> {
        self.entries.iter().find(|entry| entry.name == name)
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

    /// 解析容器字节。
    pub fn parse(bytes: &'a [u8]) -> Result<Self, BundleError> {
        let mut cursor = Cursor { bytes, at: 0 };
        let magic = cursor.take(4, "magic")?;
        if magic != MAGIC {
            return Err(BundleError::Magic);
        }
        let fmt = cursor.u16("fmt")?;
        if fmt != FINGERPRINT_FMT {
            return Err(BundleError::Format(fmt));
        }
        let flags = cursor.u16("flags")?;
        let mut engine_fp = [0u8; 32];
        engine_fp.copy_from_slice(cursor.take(32, "engine_fp")?);
        let count = cursor.u32("count")?;

        let mut entries = Vec::with_capacity(count as usize);
        for _ in 0..count {
            let name = cursor.string("脚本名")?;
            let qbc_len = cursor.u32("qbc_len")? as usize;
            let qbc = cursor.take(qbc_len, "qbc")?;
            let mut digest = [0u8; 32];
            digest.copy_from_slice(cursor.take(32, "sha256")?);
            let export_n = cursor.u32("export_n")?;
            let mut exports = Vec::with_capacity(export_n as usize);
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
        Ok(Bundle {
            flags,
            engine_fp,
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

/// 生成期：把条目写成一个 `.jshb`（引擎指纹取本 crate 的当前值）。
pub fn write(entries: &[EntryData], flags: u16) -> Vec<u8> {
    let mut out = Vec::with_capacity(64 + entries.iter().map(|e| e.qbc.len() + 64).sum::<usize>());
    out.extend_from_slice(&MAGIC);
    out.extend_from_slice(&FINGERPRINT_FMT.to_le_bytes());
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&engine_fingerprint());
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
