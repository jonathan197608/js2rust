//! `js2rust-bridge` —— 运行期只有一件事：把生成期产出的字节码容器装进 rquickjs 运行。
//!
//! 设计边界（0.20.0 起）：
//!
//! - **不换引擎**：宿主项目用 rquickjs 跑了多年，语义稳定性是资产。本 crate 只负责
//!   「按名字取一段 QuickJS 字节码 → 喂给同一个引擎 → 拿回 JSON 结果」。
//! - **不做全量转译**：JS 在业务里主要是「调用 Rust 宿主函数的编排层」，转成 Rust 收益低、
//!   风险高；静态价值的 90% 在**契约检查**（宿主函数名/参数/await、GraphQL 串、SQL 串），
//!   这部分在生成期做完（`js2rust` 的五道门）。
//! - **字节码只活在 `OUT_DIR`**：与引擎指纹绑定（见 [`engine`]），不入库、不跨平台共享。
//!
//! 模块分工：
//!
//! - [`compile`]：源码 → 字节码（**不执行**，生成期与引擎探针共用）；
//! - [`bundle`]：`.jshb` 容器的读写与自校验（纯 Rust，无引擎依赖，可单测）；
//! - [`engine`]：引擎指纹（探针字节码的 sha256，实测而非声明）；
//! - [`contract`]：装配期检查（容器脚本/别名表自洽、宿主函数能注册）；
//! - [`dynamic`]：动态脚本的字节码表（登记时编译一次，之后每调用都走字节码）；
//! - [`registry`]：`install()` / `install_with()`（带宿主注入）/ `call()`（同步运行期）、\n//!   `install_async()` / `call_async()`
//!   （`AsyncRuntime` + 异步宿主函数）——把容器挂到 `rquickjs` 的模块解析/加载上；
//! - [`sha256`]：全家唯一的摘要实现（生成期直接复用）；
//! - `render`（内部）：把 JS 异常渲染成人话，生成期与运行期共用一份。
//!
//! 两条路**不能混搭**：只要有一个宿主函数是 `Function::new(ctx, Async(f))`，运行期就
//! 必须是 `AsyncRuntime`，调用就必须走 `call_async`；同步 `Runtime` 上 JS 真调到这种
//! 函数会把 rquickjs 的内部 panic 变成 JS 异常，只在 JS 侧可见。

pub mod bundle;
pub mod compile;
pub mod contract;
pub mod dynamic;
pub mod engine;
pub mod modules;
pub mod registry;
mod render;
pub mod sha256;
/// 失控脚本的硬超时。
pub mod timeout;

pub use bundle::{Bundle, BundleError, Entry, EntryData, FLAG_STRIP_DEBUG, FLAG_STRIP_SOURCE};
pub use contract::ContractError;
pub use dynamic::{DefineError, Dynamic};
pub use engine::{
    ENGINE_SPEC, FINGERPRINT_FMT, canary_len, engine_fingerprint, engine_fingerprint_hex,
};
pub use registry::{CallError, InstallError, Registry, install, install_async, install_with};

/// 本 crate 的版本（与 `js2rust` 同一条版本线，`audit` 里有相等断言）。
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
