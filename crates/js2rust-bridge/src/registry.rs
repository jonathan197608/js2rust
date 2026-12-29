//! 运行期安装与调用：把 `.jshb` 容器接进**同一个** rquickjs 运行期。
//!
//! 一句话：
//!
//! ```rust,ignore
//! let rt = rquickjs::Runtime::new()?;
//! let ctx = rquickjs::Context::full(&rt)?;
//! // 宿主自己的函数照旧注册（那是既有资产，本 crate 不重写一遍）
//! globals.set("load", Func::from(my_load))?;
//! // 这一行把容器接上：验引擎指纹 → 注册模块解析器/加载器
//! let registry = js2rust_bridge::install(&rt, JS2RUST_BUNDLE)?;
//! // 按脚本名调导出（promise 会被就地驱动到完成）
//! let out: String = registry.call(&ctx, "routes/order.js", "main", (12,))?;
//! ```
//!
//! 为什么不是「宿主函数也由本 crate 注册」：语料里的宿主函数是宿主项目的既有实现
//! （它们本身就是 rquickjs 的 `Function`），本 crate 再包一层只会把调用语义重写一遍。
//! 本 crate 负责的是**取哪段字节码、装到哪、算什么**这三件宿主不必重复的事。
//!
//! 关于 `import`：语料里的 `import "../js/util.js"` 由 [`BundleResolver`] 规范化成
//! 容器内的同名条目，再由 [`BundleLoader`] 从字节码加载——运行期**不读磁盘**。

use relative_path::RelativePath;
use rquickjs::loader::{ImportAttributes, Loader, Resolver};
use rquickjs::{Ctx, Error as JsError, FromJs, Function, Module, Runtime, Value};

use crate::bundle::{Bundle, BundleError};
use crate::contract::{self, ContractError};

/// 容器里「脚本名 → 字节码」的表（借用容器自身的字节，零拷贝）。
type Entries = Vec<(String, &'static [u8])>;

/// 安装阶段的错误：容器本身不对，或装配对不上。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallError {
    /// 容器结构/引擎指纹不对。
    Bundle(BundleError),
    /// 容器自身条目重复/为空。
    Contract(ContractError),
}

impl std::fmt::Display for InstallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            InstallError::Bundle(err) => write!(f, "{err}"),
            InstallError::Contract(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for InstallError {}

impl From<BundleError> for InstallError {
    fn from(err: BundleError) -> Self {
        InstallError::Bundle(err)
    }
}

impl From<ContractError> for InstallError {
    fn from(err: ContractError) -> Self {
        InstallError::Contract(err)
    }
}

/// 调用阶段的错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallError {
    /// 容器里没有这个脚本。
    MissingScript(String),
    /// 脚本里没有这个导出。
    MissingExport {
        script: String,
        function: String,
        exports: Vec<String>,
    },
    /// JS 侧抛异常（消息已展开成文本）。
    Js(String),
    /// 模块体/导出函数停在未完成的 promise 上（`await` 了真正的异步：定时器、IO 等）。
    Pending(&'static str),
    /// 字节码加载失败（结构损坏等）。
    Bundle(BundleError),
}

impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CallError::MissingScript(name) => write!(f, "容器里没有脚本：{name}"),
            CallError::MissingExport {
                script,
                function,
                exports,
            } => write!(
                f,
                "{script} 没有导出 {function}（该脚本导出：{}）",
                if exports.is_empty() {
                    "（无）".to_string()
                } else {
                    exports.join(", ")
                }
            ),
            CallError::Js(text) => write!(f, "{text}"),
            CallError::Pending(what) => write!(
                f,
                "{what}停在未完成的 promise 上：宿主函数必须同步返回，本 crate 只驱动 QuickJS 的 job 队列，不 poll 真异步"
            ),
            CallError::Bundle(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for CallError {}

/// 装好容器的运行期句柄。
///
/// 必须在任何模块求值**之前** `install`：解析器/加载器是挂在 `Runtime` 上的，
/// 第一次 `eval` 之后才装就晚了（import 已经解析失败过）。
#[derive(Debug, Clone)]
pub struct Registry {
    bundle: Bundle<'static>,
    entries: Entries,
    aliases: Vec<(&'static str, &'static str)>,
}

impl Registry {
    /// 解析容器并自校验（magic/格式/引擎指纹/条目唯一）。
    pub fn parse(bytes: &'static [u8]) -> Result<Self, InstallError> {
        let bundle = Bundle::parse(bytes)?;
        bundle.verify_engine()?;
        contract::check_bundle(&bundle)?;
        let entries = bundle
            .entries
            .iter()
            .map(|entry| (entry.name.to_string(), entry.qbc))
            .collect();
        let aliases = bundle.aliases.clone();
        Ok(Self {
            bundle,
            entries,
            aliases,
        })
    }

    /// 容器里的全部脚本名（容器顺序）。
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.bundle.entries.iter().map(|entry| entry.name)
    }

    /// 裸模块名 → 容器条目名的别名条数（fmt 1 容器恒为 0）。
    pub fn alias_count(&self) -> usize {
        self.aliases.len()
    }

    /// 某个脚本声明的导出名。
    pub fn exports(&self, script: &str) -> Option<&[&'static str]> {
        self.bundle
            .find(script)
            .map(|entry| entry.exports.as_slice())
    }

    /// 容器里是否有这个脚本。
    pub fn has(&self, script: &str) -> bool {
        self.bundle.find(script).is_some()
    }

    /// 把解析器/加载器挂到运行期（重复挂载即替换，幂等）。
    pub fn install(&self, runtime: &Runtime) {
        runtime.set_loader(
            BundleResolver {
                entries: self.entries.clone(),
                aliases: self.aliases.clone(),
            },
            BundleLoader {
                entries: self.entries.clone(),
            },
        );
    }

    /// 挂到 [`rquickjs::AsyncRuntime`]：异步运行期的 `set_loader` 是 `async` 的，
    /// 同步版 `install` 拿不到锁，只能另开这一条。
    pub async fn install_async(&self, runtime: &rquickjs::AsyncRuntime) {
        runtime
            .set_loader(
                BundleResolver {
                    entries: self.entries.clone(),
                    aliases: self.aliases.clone(),
                },
                BundleLoader {
                    entries: self.entries.clone(),
                },
            )
            .await;
    }

    /// 只求值一个脚本（模块体跑一遍），不调导出（同步版）。
    pub fn eval(&self, ctx: &Ctx<'_>, script: &str) -> Result<(), CallError> {
        let (_namespace, promise) = self.instantiate(ctx, script)?;
        promise.finish::<Value>().map_err(|err| match err {
            JsError::WouldBlock => CallError::Pending("模块体"),
            other => js_error(ctx, other),
        })?;
        Ok(())
    }

    /// 只求值一个脚本，不调导出（异步版）。
    pub async fn eval_async(&self, ctx: &Ctx<'_>, script: &str) -> Result<(), CallError> {
        self.namespace_async(ctx, script).await.map(|_| ())
    }

    /// 求值脚本并调它的一个导出（**同步版**）。`args` 是 rquickjs 的实参元组
    /// （`()` / `(1, 2)` / `(s,)`）。
    ///
    /// 导出若是 `async`，返回的 promise 会被 [`Promise::finish`] 驱动到完成——
    /// 前提是它 `await` 的东西都能同步出结果（同步宿主函数就是这种）。
    /// 宿主函数本身是 `async`（`Func::new(ctx, Async(f))`）时别用这个，用 [`Self::call_async`]。
    ///
    /// [`Promise::finish`]: rquickjs::Promise::finish
    pub fn call<'js, A, R>(
        &self,
        ctx: &Ctx<'js>,
        script: &str,
        function: &str,
        args: A,
    ) -> Result<R, CallError>
    where
        A: rquickjs::function::IntoArgs<'js>,
        R: FromJs<'js>,
    {
        let (namespace, promise) = self.instantiate(ctx, script)?;
        // 模块体里的 `await` 若都是同步出结果的宿主调用，这里一次就收敛。
        promise.finish::<Value>().map_err(|err| match err {
            JsError::WouldBlock => CallError::Pending("模块体"),
            other => js_error(ctx, other),
        })?;
        let func: Function<'js> = namespace
            .get(function)
            .map_err(|_| self.missing_export(script, function))?;
        let value: Value<'js> = func.call(args).map_err(|err| js_error(ctx, err))?;
        let value = settle(ctx, value, "导出函数")?;
        R::from_js(ctx, value).map_err(|err| js_error(ctx, err))
    }

    /// 求值脚本并调它的一个导出（**异步版**）。
    ///
    /// 给 `AsyncRuntime` / `AsyncContext` 这条路上的宿主用：宿主函数是 `async`
    /// （真的 IO、`graphql` 转发、定时器）时，promise 只能交给执行器 poll，
    /// 同步的 [`Promise::finish`] 会直接回 `WouldBlock`。
    ///
    /// 用法（在 `AsyncContext::async_with` 里）：
    ///
    /// ```rust,ignore
    /// let out: Route = ctx
    ///     .async_with(async |ctx| registry.call_async(&ctx, "routes/a.js", "main", (arg,)).await)
    ///     .await?;
    /// ```
    pub async fn call_async<'js, A, R>(
        &self,
        ctx: &Ctx<'js>,
        script: &str,
        function: &str,
        args: A,
    ) -> Result<R, CallError>
    where
        A: rquickjs::function::IntoArgs<'js>,
        R: FromJs<'js>,
    {
        let namespace = self.namespace_async(ctx, script).await?;
        let func: Function<'js> = namespace
            .get(function)
            .map_err(|_| self.missing_export(script, function))?;
        let value: Value<'js> = func.call(args).map_err(|err| js_error(ctx, err))?;
        let value = settle_async(value)
            .await
            .map_err(|err| js_error(ctx, err))?;
        R::from_js(ctx, value).map_err(|err| js_error(ctx, err))
    }

    /// 异步求值脚本，返回它的命名空间（导出随取随用）。
    pub async fn namespace_async<'js>(
        &self,
        ctx: &Ctx<'js>,
        script: &str,
    ) -> Result<rquickjs::Object<'js>, CallError> {
        let (namespace, promise) = self.instantiate(ctx, script)?;
        promise
            .into_future::<Value>()
            .await
            .map_err(|err| js_error(ctx, err))?;
        Ok(namespace)
    }

    /// 加载字节码 + 求值 + 取命名空间。命名空间在 `eval` 之后立刻可用（活绑定），
    /// 模块体是否已经跑完由返回的 promise 表示——同步/异步两条路各自决定怎么等。
    fn instantiate<'js>(
        &self,
        ctx: &Ctx<'js>,
        script: &str,
    ) -> Result<(rquickjs::Object<'js>, rquickjs::Promise<'js>), CallError> {
        let entry = self
            .bundle
            .find(script)
            .ok_or_else(|| CallError::MissingScript(script.to_string()))?;
        let module =
            unsafe { Module::load(ctx.clone(), entry.qbc) }.map_err(|err| js_error(ctx, err))?;
        let (module, promise) = module.eval().map_err(|err| js_error(ctx, err))?;
        let namespace = module.namespace().map_err(|err| js_error(ctx, err))?;
        Ok((namespace, promise))
    }

    fn missing_export(&self, script: &str, function: &str) -> CallError {
        CallError::MissingExport {
            script: script.to_string(),
            function: function.to_string(),
            exports: self
                .exports(script)
                .map(|names| names.iter().map(|name| (*name).to_string()).collect())
                .unwrap_or_default(),
        }
    }
}

/// 一句话：解析 + 验指纹 + 挂载。
pub fn install(runtime: &Runtime, bytes: &'static [u8]) -> Result<Registry, InstallError> {
    let registry = Registry::parse(bytes)?;
    registry.install(runtime);
    Ok(registry)
}

/// 一句话（异步运行期版）：解析 + 验指纹 + 挂到 [`rquickjs::AsyncRuntime`]。
pub async fn install_async(
    runtime: &rquickjs::AsyncRuntime,
    bytes: &'static [u8],
) -> Result<Registry, InstallError> {
    let registry = Registry::parse(bytes)?;
    registry.install_async(runtime).await;
    Ok(registry)
}

/// 若值是 promise，驱动 job 队列到完成；否则原样返回。
fn settle<'js>(
    ctx: &Ctx<'js>,
    value: Value<'js>,
    what: &'static str,
) -> Result<Value<'js>, CallError> {
    if !value.is_promise() {
        return Ok(value);
    }
    let promise = value.into_promise().expect("is_promise 之后必有 promise");
    promise.finish::<Value>().map_err(|err| match err {
        JsError::WouldBlock => CallError::Pending(what),
        other => js_error(ctx, other),
    })
}

/// 异步版：交给执行器 poll（宿主的宿主函数是 `async` 时唯一能走的路）。
async fn settle_async<'js>(value: Value<'js>) -> Result<Value<'js>, JsError> {
    if !value.is_promise() {
        return Ok(value);
    }
    let promise = value.into_promise().expect("is_promise 之后必有 promise");
    promise.into_future::<Value>().await
}

/// 把 `rquickjs::Error` 展开成人能读的文本；`Exception` 要带出 JS 侧消息与堆栈。
fn js_error(ctx: &Ctx<'_>, err: JsError) -> CallError {
    match err {
        JsError::Exception => match ctx.catch().as_exception() {
            Some(exception) => {
                let message: String = exception.message().unwrap_or_default();
                let stack: String = exception.stack().unwrap_or_default();
                CallError::Js(if stack.is_empty() {
                    format!("JS 异常：{message}")
                } else {
                    format!("JS 异常：{message}\n{stack}")
                })
            }
            None => CallError::Js("JS 异常（无 exception 对象）".to_string()),
        },
        other => CallError::Js(other.to_string()),
    }
}

/// 把 `import "x"` 规范化成容器里的条目名：裸名先查别名表，相对路径按「当前模块所在目录」展开。
struct BundleResolver {
    entries: Entries,
    aliases: Vec<(&'static str, &'static str)>,
}

impl Resolver for BundleResolver {
    fn resolve<'js>(
        &mut self,
        _ctx: &Ctx<'js>,
        base: &str,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> Result<String, JsError> {
        let path = match self.aliases.iter().find(|(alias, _)| *alias == name) {
            Some((_, target)) => target.to_string(),
            None => resolve(base, name),
        };
        if self.entries.iter().any(|(entry, _)| entry == &path) {
            Ok(path)
        } else {
            Err(JsError::new_resolving_message(
                base,
                name,
                format!("容器里没有这个模块（规范化后为 {path}）"),
            ))
        }
    }
}

struct BundleLoader {
    entries: Entries,
}

impl Loader for BundleLoader {
    fn load<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> Result<Module<'js>, JsError> {
        match self.entries.iter().find(|(entry, _)| entry == name) {
            Some((_, bytes)) => unsafe { Module::load(ctx.clone(), bytes) },
            None => Err(JsError::new_loading(name)),
        }
    }
}

/// 相对路径归一化：与 rquickjs 自己的 `loader::bundle` 同一套规则（`../` 会被压掉）。
fn resolve(base: &str, name: &str) -> String {
    if name.starts_with('.') {
        let path = RelativePath::new(base);
        if let Some(dir) = path.parent() {
            return dir.join_normalized(name).to_string();
        }
    }
    name.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_flattens_relative_imports() {
        assert_eq!(resolve("routes/a.js", "../js/util.js"), "js/util.js");
        assert_eq!(resolve("routes/deep/a.js", "./b.js"), "routes/deep/b.js");
        assert_eq!(resolve("routes/a.js", "../../js/x.js"), "../js/x.js");
        assert_eq!(resolve("routes/a.js", "js/x.js"), "js/x.js");
    }
}
