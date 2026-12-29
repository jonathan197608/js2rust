//! 引擎指纹：字节码与「编译它的那台引擎」强绑定，指纹就是这条绑定的凭证。
//!
//! QuickJS 的字节码不是稳定格式：BC 版本变一次、`CONFIG_BIGNUM` / `CONFIG_SHORT_OPCODES`
//! 任一开关不同、指针宽度或端序不同，同一份源码编出来的 `.qbc` 就可能读不了。所以指纹
//! **不能**手写成一串版本号——那只是自我声明，真换了引擎照样对得上。
//!
//! 这里用的是**实测**：拿一段固定的探针源码（[`crate::compile::CANARY_SOURCE`]）用当前
//! 引擎编成字节码，对字节码取 sha256。生成期写容器时算一次、运行期读容器前再算一次，
//! 两个值必须相等，否则直接 [`crate::BundleError::EngineMismatch`]——宁可启动即失败，
//! 也不要在某个分支上悄悄读出垃圾值。
//!
//! 代价：进程内首次调用要起一个 QuickJS 运行期（约 1 ms），之后走 [`OnceLock`] 缓存。

use std::sync::OnceLock;

use crate::compile;
use crate::sha256;

/// 指纹格式版本：本 crate 与 `js2rust` 必须同一个值。
pub const FINGERPRINT_FMT: u16 = 1;

/// 引擎规格（人读的一行；真正的判据是下面那段实测摘要）。
pub const ENGINE_SPEC: &str =
    "rquickjs 0.14 | quickjs build default | bc fingerprint = sha256(canary bytecode)";

/// 引擎指纹（32 字节）：`sha256("js2rust-engine/1|" + 探针字节码)`。
///
/// 探针编译不出来就 `panic`——构建期拿不到引擎指纹属于环境损坏，静默降级只会让
/// 一份对不上的字节码混进产物，那比构建失败贵得多。
pub fn engine_fingerprint() -> [u8; 32] {
    static FINGERPRINT: OnceLock<[u8; 32]> = OnceLock::new();
    *FINGERPRINT.get_or_init(|| {
        let canary = compile::canary_bytecode().unwrap_or_else(|err| {
            panic!("引擎探针编译失败，无法确定引擎指纹（构建环境里的 QuickJS 起不来）：{err}")
        });
        let mut material = format!("js2rust-engine/{FINGERPRINT_FMT}|").into_bytes();
        material.extend_from_slice(&canary);
        sha256::digest(&material)
    })
}

/// 引擎指纹的十六进制形态（写进清单头行、打日志用）。
pub fn engine_fingerprint_hex() -> String {
    sha256::hex_of(engine_fingerprint())
}

/// 探针字节码长度（审计与日志用：同一指纹下长度也必须一致）。
pub fn canary_len() -> usize {
    compile::canary_bytecode()
        .map(|bytes| bytes.len())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprint_is_stable_and_hex_is_64() {
        let a = engine_fingerprint();
        let b = engine_fingerprint();
        assert_eq!(a, b, "同一次构建必须恒定");
        assert_eq!(engine_fingerprint_hex().len(), 64);
        assert_eq!(engine_fingerprint_hex(), sha256::hex_of(a));
    }

    #[test]
    fn canary_is_deterministic_and_nonempty() {
        let first = compile::canary_bytecode().expect("探针编译");
        let second = compile::canary_bytecode().expect("探针编译");
        assert!(!first.is_empty(), "字节码不能为空");
        assert_eq!(first, second, "同一引擎两次编译必须字节一致");
        assert_eq!(canary_len(), first.len());
    }
}
