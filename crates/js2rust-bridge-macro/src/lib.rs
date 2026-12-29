//! `js2rust-bridge-macro` —— 编译期把生成期产物接进消费方 crate。
//!
//! 只提供一个宏 [`bridge!`]，做四件事，全部在**编译期**完成，运行期零开销：
//!
//! 1. 把 build.rs 写进 `OUT_DIR` 的清单 `include_str!` 进来（`JS2RUST_MANIFEST`）；
//! 2. 把清单指纹变成常量（`JS2RUST_MANIFEST_SHA256`），启动日志可自证装的是哪一版；
//! 3. 把 `.jshb` 容器 `include_bytes!` 进来（`JS2RUST_BUNDLE`）与其摘要
//!    （`JS2RUST_BUNDLE_SHA256`）——编译期不解析二进制，结构错误留给运行期
//!    `Bundle::parse` 报，免得把错误埋在 rustc 的报错里；
//! 4. 把引擎指纹带成常量（`JS2RUST_ENGINE_FP`），与运行期实测值比对的是同一个字符串。
//!
//! ```rust,ignore
//! // 消费方 lib.rs
//! js2rust_bridge_macro::bridge!();
//!
//! // 于是有了：
//! // const JS2RUST_MANIFEST: &str
//! // const JS2RUST_MANIFEST_SHA256: &str
//! // const JS2RUST_BUNDLE: &[u8]
//! // const JS2RUST_BUNDLE_SHA256: &str
//! // const JS2RUST_ENGINE_FP: &str
//!
//! // 运行期一句话：
//! // let registry = js2rust_bridge::install(&rt, JS2RUST_BUNDLE)?;
//! ```
//!
//! 依赖方向单向：本 crate 不依赖 `js2rust`（生成期逻辑不参与宏展开），也不依赖
//! `js2rust-bridge`（宏只搬文件名，不搬类型）——三边只共享 `.jshb` 与清单这两个**文件格式**。

use proc_macro::TokenStream;
use quote::quote;

/// 见 crate 文档。
#[proc_macro]
pub fn bridge(input: TokenStream) -> TokenStream {
    if !input.is_empty() {
        return syn_error("bridge! 不接受参数：清单与容器路径由 build.rs 写进 OUT_DIR");
    }
    quote! {
        /// 生成期清单全文（含头行指纹），只读。
        pub const JS2RUST_MANIFEST: &str =
            include_str!(concat!(env!("OUT_DIR"), "/js2rust_manifest.txt"));

        /// 清单正文的 sha256（build.rs 用 `cargo:rustc-env` 带出来）。
        pub const JS2RUST_MANIFEST_SHA256: &str = env!("JS2RUST_MANIFEST_SHA256");

        /// 字节码容器（`.jshb`）。`js2rust_bridge::Bundle::parse` 解析。
        pub const JS2RUST_BUNDLE: &[u8] =
            include_bytes!(concat!(env!("OUT_DIR"), "/js2rust.jshb"));

        /// 容器字节的 sha256，启动日志与告警里自证「装的是哪一版字节码」。
        pub const JS2RUST_BUNDLE_SHA256: &str = env!("JS2RUST_BUNDLE_SHA256");

        /// 编译这批字节码的引擎指纹。运行期 `install` 会实测一遍与它比对。
        pub const JS2RUST_ENGINE_FP: &str = env!("JS2RUST_ENGINE_FP");
    }
    .into()
}

fn syn_error(message: &str) -> TokenStream {
    let message = message.to_string();
    quote! { compile_error!(#message); }.into()
}

// 本 crate 不做单测：`proc_macro` API 在测试进程里不可用（会 panic
// "procedural macro API is used outside of a procedural macro"）。宏展开的正确性由
// `crates/js2rust-consumer-smoke` 那个真实消费方 crate 端到端覆盖。
