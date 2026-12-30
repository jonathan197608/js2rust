//! `js2rust-bridge-macro` —— 编译期把生成期产物接进消费方 crate。
//!
//! 一个宏 [`bridge!`]，做五件事，全部在**编译期**完成，运行期零开销：
//!
//! 1. 把 build.rs 写进 `OUT_DIR` 的清单 `include_str!` 进来（`JS2RUST_MANIFEST`）；
//! 2. 把清单指纹变成常量（`JS2RUST_MANIFEST_SHA256`），启动日志可自证装的是哪一版；
//! 3. 把 `.jshb` 容器 `include_bytes!` 进来（`JS2RUST_BUNDLE`）与其摘要
//!    （`JS2RUST_BUNDLE_SHA256`）——编译期不解析二进制，结构错误留给运行期
//!    `Bundle::parse` 报，免得把错误埋在 rustc 的报错里；
//! 4. 把引擎指纹带成常量（`JS2RUST_ENGINE_FP`），与运行期实测值比对的是同一个字符串；
//! 5. 按导出表（`$OUT_DIR/js2rust.exports.txt`）生成**一脚本一结构、一导出一方法**的
//!    包装：`exports::Routes118::new(&registry).route(&ctx, (arg,))`——名字拼错在编译期就报，
//!    不用等运行期 `MissingExport`。
//!
//! ```rust,ignore
//! // 消费方 lib.rs（模块层）
//! js2rust_bridge_macro::bridge!(host = crate::js::register_hosts);
//!
//! // 于是有了：
//! // const JS2RUST_MANIFEST: &str / JS2RUST_MANIFEST_SHA256 / JS2RUST_BUNDLE
//! //     / JS2RUST_BUNDLE_SHA256 / JS2RUST_ENGINE_FP
//! // pub fn boot(&Runtime, &Ctx) -> Result<Registry, InstallError>   ← 带 host 参数时
//! // pub mod exports { pub struct Routes118<'r> { … } }              ← 导出表非空时
//! ```
//!
//! `host = 路径` 的那个路径必须是一个 `fn(&Ctx<'_>) -> Result<(), rquickjs::Error>`：
//! 宏只知道「有哪几个宿主函数」（生成期清单里的名字/参数个数），**不知道它们的实现**——
//! 宿主函数的闭包、`Async` 与否、捕获的状态都在宿主自己手里，宏不可能凭空造出来。
//! 所以宏负责**调用时机与顺序**（先注册宿主、再加载容器），实现交给宿主的那一个函数。
//!
//! 依赖方向单向：本 crate 不依赖 `js2rust`（生成期逻辑不参与宏展开），也不依赖
//! `js2rust-bridge`（宏只搬文件名与名字表，不搬类型）——三边只共享 `.jshb`、
//! 清单与导出表这三个**文件格式**。
//!
//! 三个使用前提，写清楚省得踩：
//!
//! 1. **必须放在模块层**（`lib.rs` / 任意 `mod` 的顶层），不能放进函数体：展开的是
//!    `pub const` / `pub fn` / `pub mod` 项，块作用域里放 `pub` 没意义；
//! 2. **同一 crate 的 `build.rs` 必须先跑过 `js2rust::build::emit()`**：`JS2RUST_*` 环境变量
//!    与三个 `include_*!` 的文件都靠它写出来。少了 build.rs，rustc 报的是
//!    `environment variable ... not defined` / 找不到文件——那不是宏坏了，是生成期没接线；
//! 3. 用 `host = …` 或 `exports::*` 时，消费方 crate 必须自己依赖 `rquickjs` 与
//!    `js2rust-bridge`（宏展开出来的代码用的是这两个 crate 的**真名**，不支持改名）。

use proc_macro::TokenStream;
use proc_macro2::Span;
use quote::{format_ident, quote};
use std::collections::BTreeSet;
use syn::parse::{Parse, ParseStream};
use syn::{Ident, Path, Token};

/// 见 crate 文档。
#[proc_macro]
pub fn bridge(input: TokenStream) -> TokenStream {
    let args = match syn::parse::<Args>(input) {
        Ok(args) => args,
        Err(err) => return err.to_compile_error().into(),
    };

    let mut tokens = quote! {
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
    };

    if let Some(register) = args.host {
        tokens.extend(quote! {
            /// 一句话启动：挂容器 → 建上下文 → 注册宿主函数，交回 `(Registry, Context)`。
            ///
            /// 顺序由 `install_with` 内部固定（先 `set_loader` 再建 `Context`：`Runtime`
            /// 被 `Context` 借住后再挂 loader 会 `RefCell already borrowed`；宿主函数又必须
            /// 在任何模块求值之前注册）。
            #[allow(clippy::type_complexity)]
            pub fn boot(
                runtime: &rquickjs::Runtime,
            ) -> Result<
                (js2rust_bridge::Registry, rquickjs::Context),
                js2rust_bridge::InstallError,
            > {
                js2rust_bridge::install_with(runtime, JS2RUST_BUNDLE, #register)
            }
        });
    }

    match exports_table() {
        Ok(rows) => tokens.extend(wrappers(&rows)),
        Err(message) => return syn_error(&message),
    }

    tokens.into()
}

/// 宏参数：`bridge!()` 或 `bridge!(host = crate::js::register_hosts)`。
struct Args {
    host: Option<Path>,
}

impl Parse for Args {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        if input.is_empty() {
            return Ok(Self { host: None });
        }
        let key: Ident = input.parse()?;
        if key != "host" {
            return Err(syn::Error::new_spanned(
                key,
                "bridge! 只认一个参数：host = <注册宿主函数的路径>",
            ));
        }
        input.parse::<Token![=]>()?;
        let host: Path = input.parse()?;
        if !input.is_empty() {
            return Err(syn::Error::new(
                Span::call_site(),
                "bridge! 的参数只有 host = <路径>，多了会报这一条",
            ));
        }
        Ok(Self { host: Some(host) })
    }
}

/// 导出表一行：`脚本名<TAB>结构名<TAB>导出名,导出名,……`。
///
/// 结构名是生成期算好的（`js2rust::build::struct_name`）；老格式（只有两列，第二列是
/// 导出名）照样认，名字就退回宏里那套简易清洗——只为了不让旧产物一升级就全红。
struct Row {
    script: String,
    ident: String,
    names: Vec<String>,
}

/// 读导出表（顺序 = build.rs 写的顺序）。
fn exports_table() -> Result<Vec<Row>, String> {
    let out_dir = std::env::var("OUT_DIR")
        .map_err(|_| "读不到 OUT_DIR：bridge! 只能在有 build.rs 的 crate 里用".to_string())?;
    let path = std::path::Path::new(&out_dir).join("js2rust.exports.txt");
    let text = std::fs::read_to_string(&path).map_err(|err| {
        format!(
            "读不到导出表 {}：{err}（build.rs 里要调用 js2rust::build::emit()）",
            path.display()
        )
    })?;
    let mut rows = Vec::new();
    for line in text.lines() {
        let mut columns = line.split('\t');
        let (Some(script), Some(second)) = (columns.next(), columns.next()) else {
            continue;
        };
        if script.is_empty() {
            continue;
        }
        let (ident, names) = match columns.next() {
            Some(names) => (second.to_string(), names),
            None => (sanitize(script), second),
        };
        if names.is_empty() {
            continue;
        }
        rows.push(Row {
            script: script.to_string(),
            ident,
            names: names.split(',').map(str::to_string).collect(),
        });
    }
    Ok(rows)
}

/// 生成 `exports` 模块：一脚本一结构，一导出一方法。
fn wrappers(rows: &[Row]) -> proc_macro2::TokenStream {
    let mut structs = Vec::new();
    let mut used: BTreeSet<String> = BTreeSet::new();
    for Row {
        script,
        ident,
        names,
    } in rows
    {
        // 生成期给的名字若不能当标识符（有人手工改过表、或老格式），退回简易清洗，
        // 别让整棵编译树因为一个坏名字全红。
        let base = if syn::parse_str::<Ident>(ident).is_ok() {
            ident.clone()
        } else {
            sanitize(ident)
        };
        // 两个脚本清洗后撞名（`a-b.js` 与 `a_b.js`）时加序号，别让 rustc 报重复定义。
        // 加的序号还可能撞上「本来就叫这个名字」的脚本（`a-b.js` 与 `a_b2.js`），
        // 所以拿集合一路试到没被占为止。
        let mut candidate = base.clone();
        let mut serial = 1;
        while !used.insert(candidate.clone()) {
            serial += 1;
            candidate = format!("{base}{serial}");
        }
        let ident = format_ident!("{}", candidate);

        let mut methods = Vec::new();
        for name in names {
            if !is_rust_ident(name) {
                continue;
            }
            // `new` 是生成结构体的构造函数名（`Self::new(&Registry)`），同名方法会撞成
            // E0592。`export function new(){}` 本身是语法错误（`new` 是保留字），只有
            // `export { f as new }` 这种别名导出才可能撞上——真撞上时按名字调
            // `Registry::call` 即可，这里不生成方法、也不报错。
            if name == "new" {
                continue;
            }
            let method = format_ident!("r#{}", name);
            methods.push(quote! {
                /// 调这个名字的导出（名字由生成期导出表给出，拼错在编译期就报）。
                pub fn #method<'js, R>(
                    &self,
                    ctx: &rquickjs::Ctx<'js>,
                    args: impl rquickjs::function::IntoArgs<'js>,
                ) -> Result<R, js2rust_bridge::CallError>
                where
                    R: rquickjs::FromJs<'js>,
                {
                    self.registry.call(ctx, #script, #name, args)
                }
            });
        }
        if methods.is_empty() {
            continue;
        }
        structs.push(quote! {
            #[doc = concat!("`", #script, "` 的导出包装（名字来自生成期导出表）")]
            pub struct #ident<'r> {
                registry: &'r js2rust_bridge::Registry,
            }

            impl<'r> #ident<'r> {
                pub fn new(registry: &'r js2rust_bridge::Registry) -> Self {
                    Self { registry }
                }

                #(#methods)*
            }
        });
    }

    quote! {
        /// 按导出表生成的包装（一脚本一结构、一导出一方法）。
        ///
        /// 名字来自生成期静态抽取，`export *` 的脚本不在这里（那种脚本按名字调即可）。
        pub mod exports {
            #(#structs)*
        }
    }
}

/// 路径 → Rust 标识符：非字母数字换 `_`，数字开头补 `S`。
fn sanitize(path: &str) -> String {
    let mut out = String::with_capacity(path.len() + 1);
    for ch in path.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.starts_with(|ch: char| ch.is_ascii_digit()) {
        out.insert(0, 'S');
    }
    if out.is_empty() {
        out.push_str("Script");
    }
    out
}

/// 能不能当 Rust 方法名：ASCII 标识符，且不是 `self`/`Self`/`crate`/`super` 这四个
/// （它们连 `r#` 都救不回来）。
fn is_rust_ident(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphabetic() || first == '_' => {}
        _ => return false,
    }
    if !chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_') {
        return false;
    }
    // `_` 也不能当方法名：`r#_` 不是合法标识符（它只是通配符，加了 `r#` 更不行）。
    !matches!(name, "self" | "Self" | "crate" | "super" | "_")
}

fn syn_error(message: &str) -> TokenStream {
    let message = message.to_string();
    quote! { compile_error!(#message); }.into()
}

// 本 crate 不做单测：`proc_macro` API 在测试进程里不可用（会 panic
// "procedural macro API is used outside of a procedural macro"）。宏展开的正确性由
// `crates/js2rust-consumer-smoke` 那个真实消费方 crate 端到端覆盖。
