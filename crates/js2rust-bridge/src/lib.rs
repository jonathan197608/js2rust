//! `js2rust-bridge` —— 运行期只有一件事：把生成期产出的字节码容器装进 rquickjs 运行。
//!
//! 设计边界（0.20.0 起）：
//!
//! - **不换引擎**：宿主项目用 rquickjs 跑了多年，语义稳定性是资产。本 crate 只负责
//!   「按名字取一段 QuickJS 字节码 → 喂给同一个引擎 → 拿回 JSON 结果」。
//! - **不做全量转译**：JS 在业务里主要是「调用 Rust 宿主函数的编排层」，转成 Rust 收益低、
//!   风险高；静态价值的 90% 在**契约检查**（宿主函数名/参数/await、GraphQL 串、SQL 串），
//!   这部分在生成期做完（`js2rust` 的四道门）。
//! - **字节码只活在 `OUT_DIR`**：与引擎指纹绑定（见 [`engine`]），不入库、不跨平台共享。
//!
//! 模块分工：
//!
//! - [`bundle`]：`.jshb` 容器的读写与自校验（纯 Rust，无引擎依赖，可单测）；
//! - [`engine`]：引擎指纹（字节码与编译它的引擎之间的唯一凭证）；
//! - [`contract`]：宿主契约的类型与「容器里每个脚本都在」的装配期检查；
//! - [`sha256`]：全家唯一的摘要实现（生成期直接复用）。
//!
//! 引擎相关的 `install!` / `call()` 在 M1 接进 `rquickjs`（见仓库 `docs/BYTECODE.md`）。

pub mod bundle;
pub mod contract;
pub mod engine;
pub mod sha256;

pub use bundle::{Bundle, BundleError, Entry, EntryData, FLAG_STRIP_DEBUG, FLAG_STRIP_SOURCE};
pub use contract::{ContractError, HostContract, HostFn};
pub use engine::{ENGINE_SPEC, FINGERPRINT_FMT, engine_fingerprint, engine_fingerprint_hex};

/// 本 crate 的版本（与 `js2rust` 同一条版本线，`audit` 里有相等断言）。
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
