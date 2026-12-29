//! 引擎指纹：字节码与「编译它的那台引擎」强绑定，指纹就是这条绑定的凭证。
//!
//! QuickJS 的字节码不是稳定格式：`BC_VERSION` 变一次、`CONFIG_BIGNUM` /
//! `CONFIG_SHORT_OPCODES` 任一开关不同，同一份源码编出来的 `.qbc` 就可能读不了。
//! 生成期（`js2rust`）把指纹写进 `.jshb` 头，运行期（本 crate）算一次自己的，
//! 不等就直接 [`crate::BundleError::EngineMismatch`] —— 宁可启动即失败，也不要
//! 在某个分支上悄悄读出垃圾值。
//!
//! 当前是指纹的**声明式**形态（0.20.0）：引擎版本与开关都是本 crate 的常量，
//! 与 `[workspace.dependencies]` 里那一条 `rquickjs` 一一对应。M1 接入真实引擎后，
//! 同一函数改为创建一次 `rquickjs::Runtime` 实测 (`typeof BigInt` 探 BIGNUM)，
//! 函数签名与写入容器的位置不变——调用方无需改动。

use crate::sha256;

/// 指纹格式版本：本 crate 与 `js2rust` 必须同一个值。
pub const FINGERPRINT_FMT: u16 = 1;

/// 引擎规格（人读的一行；指纹是它的摘要）。
pub const ENGINE_SPEC: &str =
    "rquickjs 0.14 | quickjs BC_VERSION=default | bignum=0 | short-opcodes=1 | intrinsics=default";

/// 引擎指纹（32 字节）。
pub fn engine_fingerprint() -> [u8; 32] {
    sha256::digest(format!("js2rust-engine/{FINGERPRINT_FMT}|{ENGINE_SPEC}").as_bytes())
}

/// 引擎指纹的十六进制形态（写进清单头行、打日志用）。
pub fn engine_fingerprint_hex() -> String {
    sha256::hex_of(engine_fingerprint())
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
}
