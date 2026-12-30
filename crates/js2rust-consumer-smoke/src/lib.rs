//! 消费方（也是本仓库的集成样例）：一句宏 + 一句 `boot()`。
//!
//! 真实项目里，宿主函数（`load` / `save` / `graphql` / …）由宿主自己的代码注册进
//! `rquickjs`；本 crate 只负责把生成的字节码容器挂上去，然后按脚本名/按生成的包装调导出。
//!
//! `bridge!(host = …)` 那句就是全部接线，宏展开出：
//!
//! - 五个 `JS2RUST_*` 常量（清单/容器/摘要/引擎指纹）；
//! - `pub fn boot(&Runtime, &Ctx)`：先跑 [`register_hosts`]、再装容器（顺序不能反）；
//! - `pub mod exports`：按导出表生成的一脚本一结构包装（如 `exports::routes_hello_js`）。

js2rust_bridge_macro::bridge!(host = register_hosts);

/// 宿主函数注册：本 crate 的「既有资产」。
///
/// 真实项目里这里会有 `load` / `save` / `graphql` 一整套（其中一部分是
/// `Func::new(ctx, Async(f))`）；样例只放一个加法，够证明「注册在加载之前」。
pub fn register_hosts(ctx: &rquickjs::Ctx<'_>) -> Result<(), rquickjs::Error> {
    ctx.globals().set(
        "add",
        rquickjs::function::Func::from(|a: i32, b: i32| -> i32 { a + b }),
    )
}

/// 只装容器、不注册宿主（宿主另行注册时用；等价于 `boot` 的后半句）。
///
/// 必须在任何模块求值之前调用（解析器/加载器是挂在 `Runtime` 上的）。
pub fn install_registry(
    runtime: &rquickjs::Runtime,
) -> Result<js2rust_bridge::Registry, js2rust_bridge::InstallError> {
    js2rust_bridge::install(runtime, JS2RUST_BUNDLE)
}

/// 容器里的脚本名（排查「这条路由为什么没装上」时用）。
pub fn script_names() -> Result<Vec<String>, js2rust_bridge::InstallError> {
    let registry = js2rust_bridge::Registry::parse(JS2RUST_BUNDLE)?;
    Ok(registry.names().map(str::to_string).collect())
}
