//! 消费方（也是本仓库的集成样例）：一句宏 + 一句 `install()`。
//!
//! 真实项目里，宿主函数（`load` / `save` / `graphql` / …）由宿主自己的代码注册进
//! `rquickjs`；本 crate 只负责把生成的字节码容器挂上去，然后按脚本名调导出。

js2rust_bridge_macro::bridge!();

/// 把内嵌的 `.jshb` 容器装到一个已建好的运行期上。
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
