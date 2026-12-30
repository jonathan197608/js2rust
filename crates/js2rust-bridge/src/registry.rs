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
//! 关于 `import`：语料里的 `import "../js/util.js"` 由 `BundleResolver` 规范化成
//! 容器内的同名条目，再由 `BundleLoader` 从字节码加载——运行期**不读磁盘**。

use std::collections::HashMap;
use std::sync::Arc;

use rquickjs::loader::{ImportAttributes, Loader, Resolver};
use rquickjs::{Ctx, Error as JsError, FromJs, Function, Module, Runtime, Value};

use crate::bundle::{Bundle, BundleError};
use crate::contract::{self, ContractError};
use crate::dynamic::{DefineError, Dynamic};

/// 容器里「脚本名 → 字节码」的表（借用容器自身的字节，零拷贝）。
///
/// 用 `HashMap` + `Arc` 而不是 `Vec<(String, …)>`，理由都是**每请求一次**的：装配
/// （`install`）要把表交给运行期的解析器与装载器，原先各自 `clone()` 一遍 433 条字符串
/// = 每请求 ~870 次分配；而且每次 `import` 都在这 433 条上线性扫描。
///
/// 改成共享 `Arc` + 哈希查找后：装配只剩两次引用计数自增，解析/加载是 O(1)。
/// 真语料（433 条容器）实测 `Runtime::new + install` 500 轮：**42.6 µs → 15.0 µs/请求**。
type Entries = Arc<HashMap<&'static str, &'static [u8]>>;

/// 裸模块名 → 条目名（条数很少，保留有序表；共享 `Arc` 的理由同上）。
type AliasTable = Arc<Vec<(&'static str, &'static str)>>;

/// 安装阶段的错误：容器本身不对，或装配对不上。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallError {
    /// 容器结构/引擎指纹不对。
    Bundle(BundleError),
    /// 容器自身条目重复/为空。
    Contract(ContractError),
    /// 引擎侧失败（建 `Context` 之类，消息已展开成文本）。
    Engine(String),
}

impl std::fmt::Display for InstallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            InstallError::Bundle(err) => write!(f, "{err}"),
            InstallError::Contract(err) => write!(f, "{err}"),
            InstallError::Engine(text) => write!(f, "引擎侧失败：{text}"),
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
        /// 该脚本**真实**的导出名（取自求值后的命名空间键）。
        exports: Vec<String>,
    },
    /// 导出存在，但不是函数（比如导出的是常量），照 `MissingExport` 报会误诊。
    NotCallable { script: String, function: String },
    /// JS 侧抛异常（消息已展开成文本）。
    Js(String),
    /// 模块体/导出函数停在未完成的 promise 上（`await` 了真正的异步：定时器、IO 等）。
    Pending(&'static str),
    /// 字节码加载失败（结构损坏等）。
    Bundle(BundleError),
    /// 按需补编失败：源码来源给了源码，但编不过（语法错、`import` 解析不到）。
    ///
    /// 这条**不能**并进 [`CallError::Js`]：它是「脚本本身坏了」，不是运行时异常，
    /// 调用方该把它当配置/代码问题打日志并告警，而不是重试。
    Refill { name: String, error: DefineError },
    /// 脚本跑过单次调用预算（默认 300 秒）被中断。
    ///
    /// 这条**不能**并进 [`CallError::Js`]：它不是脚本抛的异常，而是宿主主动掐断的。
    /// 中断之后该运行期不再可信（模块可能停在半求值），业务形状是每请求一个新运行期，
    /// 丢掉即可；共用运行期的宿主必须自己丢弃它。
    Timeout {
        /// 脚本名。
        script: String,
        /// 被调导出（`eval` 只求值模块体时为 `None`）。
        function: Option<String>,
        /// 预算时长。
        limit: std::time::Duration,
    },
}

impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CallError::MissingScript(name) => {
                write!(f, "静态容器与动态表里都没有这个脚本：{name}")
            }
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
            CallError::NotCallable { script, function } => {
                write!(
                    f,
                    "{script} 的 {function} 不是函数（导出的常量不能当函数调）"
                )
            }
            CallError::Js(text) => write!(f, "{text}"),
            CallError::Pending(what) => write!(
                f,
                "{what}停在未完成的 promise 上：同步 `call` 只驱动 QuickJS 的 job 队列、不 poll 真异步；\
                 宿主函数是 `Async(f)` 时请改用 `install_async` + `call_async`"
            ),
            CallError::Bundle(err) => write!(f, "{err}"),
            CallError::Refill { name, error } => {
                write!(f, "按需补编 {name} 失败：{error}")
            }
            CallError::Timeout {
                script,
                function,
                limit,
            } => {
                let what = match function {
                    Some(function) => format!("{script} 的 {function}"),
                    None => script.clone(),
                };
                write!(
                    f,
                    "{what} 跑过单次调用预算（{} 秒）已被中断：脚本里有死循环/无界递归，\
                     或宿主函数卡住了（宿主函数在 Rust 里，中断处理器掐不到它）",
                    limit.as_secs_f64()
                )
            }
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
    /// 容器本体也 `Arc` 包起来：`Registry: Clone` 是公开能力，若每次 clone 都复制
    /// 433 条的 `Entry`（含导出名 `Vec<String>`），一次「顺手 clone」就是几百次分配。
    /// 包装后 clone 只多一次引用计数。
    bundle: Arc<Bundle<'static>>,
    entries: Entries,
    aliases: AliasTable,
    /// 动态脚本的字节码表（`None` = 这个容器只管静态语料）。
    dynamic: Option<Dynamic>,
    /// 单次调用的墙钟预算（`None` = 不限）。默认 [`crate::timeout::DEFAULT_TIMEOUT`]。
    timeout: Option<std::time::Duration>,
}

impl Registry {
    /// 解析容器并自校验（magic/格式/引擎指纹/条目唯一/别名表/逐条摘要）。
    ///
    /// 只管静态语料。要同时接动态脚本，用 [`Registry::parse_with_dynamic`]。
    pub fn parse(bytes: &'static [u8]) -> Result<Self, InstallError> {
        Self::parse_inner(bytes, None)
    }

    /// 解析容器，并挂上一张动态脚本字节码表：自此静态与动态在**同一条执行腿**上
    /// （`install` 之后的装载器既能从容器取字节码，也能从 `dynamic` 取）。
    pub fn parse_with_dynamic(
        bytes: &'static [u8],
        dynamic: Dynamic,
    ) -> Result<Self, InstallError> {
        Self::parse_inner(bytes, Some(dynamic))
    }

    fn parse_inner(bytes: &'static [u8], dynamic: Option<Dynamic>) -> Result<Self, InstallError> {
        let bundle = Bundle::parse(bytes)?;
        bundle.verify_engine()?;
        bundle.verify_digests()?;
        contract::check_bundle(&bundle)?;
        // 一次性建表（O(n)），之后每请求只 Arc 克隆。
        let entries: Entries = Arc::new(
            bundle
                .entries
                .iter()
                .map(|entry| (entry.name, entry.qbc))
                .collect(),
        );
        let aliases: AliasTable = Arc::new(bundle.aliases.clone());
        Ok(Self {
            bundle: Arc::new(bundle),
            entries,
            aliases,
            dynamic,
            timeout: Some(crate::timeout::DEFAULT_TIMEOUT),
        })
    }

    /// 改单次调用的墙钟预算（`None` = 不限，`Some(0)` 等同不限）。
    ///
    /// 预算由运行期上的 QuickJS 中断处理器执行：脚本跑过 300 秒（默认）就被中断，
    /// `call` / `call_async` 返回 [`CallError::Timeout`]。**必须在 `install` 之前设**，
    /// 处理器是在 `install` 时挂上去的。
    pub fn with_timeout(mut self, limit: Option<std::time::Duration>) -> Self {
        self.timeout = limit.filter(|limit| !limit.is_zero());
        self
    }

    /// 当前的单次调用预算。
    pub fn timeout(&self) -> Option<std::time::Duration> {
        self.timeout
    }

    /// 动态脚本表的句柄（没挂就是 `None`）。
    pub fn dynamic(&self) -> Option<&Dynamic> {
        self.dynamic.as_ref()
    }

    /// 把一段源码编译成字节码（**不执行**）。
    ///
    /// 动态脚本登记走这里：用一次性运行期 + 本容器的装载器编译，所以脚本里的静态
    /// `import`（含 `[alias]` 裸名）都能解析；编不过就在登记阶段报错，不留到线上。
    pub(crate) fn compile_one(&self, name: &str, source: &str) -> Result<Vec<u8>, DefineError> {
        self.compile_snapshot().compile(name, source)
    }

    /// 编译一份动态脚本所需的全部东西：两张 `Arc` 表（静态条目 + 别名）。
    ///
    /// 之所以抽出来：`spawn_blocking` 要 `'static`，而 `&Registry` 借不到阻塞线程上去。
    /// 两张表本来就是 `Arc`，克隆只是两次引用计数自增——**装的是同一份数据**，
    /// 因此后台线程编出来的字节码与前台编的完全一致（装载器、别名解析都是同一套）。
    pub(crate) fn compile_snapshot(&self) -> CompileSnapshot {
        CompileSnapshot {
            entries: Arc::clone(&self.entries),
            aliases: Arc::clone(&self.aliases),
        }
    }

    /// 容器里的全部脚本名（容器顺序）。
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.bundle.entries.iter().map(|entry| entry.name)
    }

    /// 裸模块名 → 容器条目名的别名条数（fmt 1 容器恒为 0）。
    pub fn alias_count(&self) -> usize {
        self.aliases.len()
    }

    /// 容器里**登记**的导出名（生成期静态抽取的结果）。
    ///
    /// 静态结果：`export * from "…"` 的脚本登记为空（抽不全就不瞎猜），
    /// `export const x = …` 只登记名字不判可调。想拿**求值后**的真实导出键看
    /// `MissingExport` 里的列表——那是命名空间的活键，比静态抽取更准。
    pub fn exports(&self, script: &str) -> Option<&[&'static str]> {
        self.bundle
            .find(script)
            .map(|entry| entry.exports.as_slice())
    }

    /// 是不是**静态**容器里的条目（动态表不算）。
    pub fn is_static(&self, script: &str) -> bool {
        self.bundle.find(script).is_some()
    }

    /// 能不能取到这个脚本（静态容器里有，或动态表里已登记）。
    pub fn has(&self, script: &str) -> bool {
        self.bundle.find(script).is_some()
            || self
                .dynamic
                .as_ref()
                .map(|dynamic| dynamic.has(script))
                .unwrap_or(false)
    }

    /// 把解析器/加载器挂到运行期（重复挂载即替换，幂等）。
    ///
    /// 这两句是**每请求一次**的（每请求一个新运行期）：表用 `Arc` 共享，装配成本只剩
    /// 两次引用计数自增。
    ///
    /// 设了预算（默认有）时，这里会**覆盖**运行期上已有的 QuickJS 中断处理器：宿主如果
    /// 自己用中断处理器做别的事（停止标志、内存闸），需要把两套逻辑合并后再自己挂。
    pub fn install(&self, runtime: &Runtime) {
        if self.timeout.is_some() {
            runtime.set_interrupt_handler(Some(Box::new(crate::timeout::handler_fires)));
        }
        let (entries, aliases) = self.shared_tables();
        runtime.set_loader(
            BundleResolver {
                entries: Arc::clone(&entries),
                aliases,
                dynamic: self.dynamic.clone(),
            },
            BundleLoader {
                entries,
                dynamic: self.dynamic.clone(),
            },
        );
    }

    /// 挂到 [`rquickjs::AsyncRuntime`]：异步运行期的 `set_loader` 是 `async` 的，
    /// 同步版 `install` 拿不到锁，只能另开这一条。
    /// 同 [`Self::install`]：设了预算就会覆盖运行期上已有的中断处理器。
    pub async fn install_async(&self, runtime: &rquickjs::AsyncRuntime) {
        if self.timeout.is_some() {
            runtime
                .set_interrupt_handler(Some(Box::new(crate::timeout::handler_fires)))
                .await;
        }
        let (entries, aliases) = self.shared_tables();
        runtime
            .set_loader(
                BundleResolver {
                    entries: Arc::clone(&entries),
                    aliases,
                    dynamic: self.dynamic.clone(),
                },
                BundleLoader {
                    entries,
                    dynamic: self.dynamic.clone(),
                },
            )
            .await;
    }

    /// 只求值一个脚本（模块体跑一遍），不调导出（同步版）。
    pub fn eval(&self, ctx: &Ctx<'_>, script: &str) -> Result<(), CallError> {
        let guard = crate::timeout::arm(self.timeout);
        let outcome = self.namespace(ctx, script).map(|_| ());
        self.timeout_check(guard, script, None, outcome)
    }

    /// 只求值一个脚本，不调导出（异步版）。
    pub async fn eval_async(&self, ctx: &Ctx<'_>, script: &str) -> Result<(), CallError> {
        let guard = crate::timeout::arm(self.timeout);
        let outcome = crate::timeout::arm_on_poll(&guard, async {
            self.namespace_async(ctx, script).await.map(|_| ())
        })
        .await;
        self.timeout_check(guard, script, None, outcome)
    }

    /// 求值脚本并调它的一个导出（**同步版**）。`args` 是 rquickjs 的实参元组
    /// （`()` / `(1, 2)` / `(s,)`）。
    ///
    /// 导出若是 `async`，返回的 promise 会被 [`Promise::finish`] 驱动到完成——
    /// 前提是它 `await` 的东西都能同步出结果（同步宿主函数就是这种）。
    /// 宿主函数本身是 `async`（`Func::new(ctx, Async(f))`）时别用这个，用 [`Self::call_async`]。
    ///
    /// **颗粒是上下文，不是运行期**（实测钉在 `module_state_is_per_context`）：同一个
    /// 上下文里，同一脚本的模块体只求值一次、模块级状态跨 `call` 保留；换一个上下文
    /// （哪怕还挂在同一个运行期上）就重新求值、从干净状态开始。
    ///
    /// 所以「运行期常驻 + 每请求新建上下文」是安全的形状，「共用上下文」不安全
    /// （模块级状态与请求级 `task_local` 都会串到别的请求上）。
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
        let guard = crate::timeout::arm(self.timeout);
        let outcome = (|| {
            let namespace = self.namespace(ctx, script)?;
            let func = self.export_fn(ctx, &namespace, script, function)?;
            let value: Value<'js> = func.call(args).map_err(|err| js_error(ctx, err))?;
            let value = settle(ctx, value, "导出函数")?;
            R::from_js(ctx, value).map_err(|err| js_error(ctx, err))
        })();
        self.timeout_check(guard, script, Some(function), outcome)
    }

    /// 求值脚本并调它的一个导出（**异步版**）。
    ///
    /// 给 `AsyncRuntime` / `AsyncContext` 这条路上的宿主用：宿主函数是 `async`
    /// （真的 IO、`graphql` 转发、定时器）时，promise 只能交给执行器 poll，
    /// 同步的 `rquickjs::Promise::finish` 会直接回 `WouldBlock`。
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
        let guard = crate::timeout::arm(self.timeout);
        let outcome = crate::timeout::arm_on_poll(&guard, async {
            let namespace = self.namespace_async(ctx, script).await?;
            let func = self.export_fn(ctx, &namespace, script, function)?;
            let value: Value<'js> = func.call(args).map_err(|err| js_error(ctx, err))?;
            let value = settle_async(value)
                .await
                .map_err(|err| js_error(ctx, err))?;
            R::from_js(ctx, value).map_err(|err| js_error(ctx, err))
        })
        .await;
        self.timeout_check(guard, script, Some(function), outcome)
    }

    /// 异步求值脚本，返回它的命名空间（导出随取随用）。
    ///
    /// 和 [`Self::eval_async`] 一样带墙钟预算：模块体在 `await` 之前跑的那一段是死循环的
    /// 高发区，这条公开入口不设预算就会成为唯一一个「掐不断」的口子。
    pub async fn namespace_async<'js>(
        &self,
        ctx: &Ctx<'js>,
        script: &str,
    ) -> Result<rquickjs::Object<'js>, CallError> {
        let guard = crate::timeout::arm(self.timeout);
        let outcome = crate::timeout::arm_on_poll(&guard, async {
            self.ensure_registered_async(script).await?;
            let promise = Module::import(ctx, script).map_err(|err| js_error(ctx, err))?;
            let value: Value = promise
                .into_future()
                .await
                .map_err(|err| js_error(ctx, err))?;
            into_namespace(script, value)
        })
        .await;
        self.timeout_check(guard, script, None, outcome)
    }

    /// 加载 + 求值 + 取命名空间（**同步版**）。走 [`Module::import`]，模块按名字进**上下文**
    /// 的模块表：同一个上下文里重复调用不会重复求值模块体（实测钉在
    /// `module_state_is_per_context`）。要干净状态就给每次调用新建上下文。
    fn namespace<'js>(
        &self,
        ctx: &Ctx<'js>,
        script: &str,
    ) -> Result<rquickjs::Object<'js>, CallError> {
        self.ensure_registered(script)?;
        let promise = Module::import(ctx, script).map_err(|err| js_error(ctx, err))?;
        let value: Value = promise.finish().map_err(|err| match err {
            JsError::WouldBlock => CallError::Pending("模块体"),
            other => js_error(ctx, other),
        })?;
        into_namespace(script, value)
    }

    /// 从**求值后的命名空间**取导出函数。
    ///
    /// 三种情况必须分开报，混成一个「没有这个导出」就会误诊：
    /// 键不存在 → `MissingExport`（附上真实导出名）；存在但不是函数 → `NotCallable`；
    /// 取键本身抛错 → 按 JS 异常。
    fn export_fn<'js>(
        &self,
        ctx: &Ctx<'js>,
        namespace: &rquickjs::Object<'js>,
        script: &str,
        function: &str,
    ) -> Result<Function<'js>, CallError> {
        let value: Value<'js> = namespace.get(function).map_err(|err| js_error(ctx, err))?;
        if value.is_function() {
            return Ok(value
                .into_function()
                .expect("is_function 之后必有 function"));
        }
        if value.is_undefined() {
            return Err(CallError::MissingExport {
                script: script.to_string(),
                function: function.to_string(),
                exports: namespace.keys::<String>().filter_map(Result::ok).collect(),
            });
        }
        Err(CallError::NotCallable {
            script: script.to_string(),
            function: function.to_string(),
        })
    }

    /// 异步侧的「确保在表里」：miss 时把补编挪到阻塞线程池（开了 `tokio` feature 时）。
    ///
    /// 若这里直接调同步版，补编会在这个 async 任务所在的 worker 上编 QuickJS——
    /// 语料一大就是几百微秒到几毫秒，Busy worker 会连带把同线程上的其它请求一起拖住。
    #[cfg(feature = "tokio")]
    async fn ensure_registered_async(&self, script: &str) -> Result<(), CallError> {
        if self.has(script) {
            return Ok(());
        }
        let Some(dynamic) = self.dynamic.as_ref() else {
            return Err(CallError::MissingScript(script.to_string()));
        };
        dynamic
            .refill_async(self, script)
            .await
            .map_err(|error| CallError::Refill {
                name: script.to_string(),
                error,
            })?;
        if self.has(script) {
            Ok(())
        } else {
            Err(CallError::MissingScript(script.to_string()))
        }
    }

    /// 没开 `tokio` feature 时的异步侧：退回同步补编（没有阻塞线程池可用）。
    #[cfg(not(feature = "tokio"))]
    async fn ensure_registered_async(&self, script: &str) -> Result<(), CallError> {
        self.ensure_registered(script)
    }

    /// 收口超时判定：结果出错且预算已耗尽，就换成 [`CallError::Timeout`]。
    ///
    /// 只在出错时判：正常返回的调用哪怕刚好压着预算跑完，也不该被标成超时。
    fn timeout_check<T>(
        &self,
        guard: crate::timeout::Guard,
        script: &str,
        function: Option<&str>,
        outcome: Result<T, CallError>,
    ) -> Result<T, CallError> {
        let expired = guard.expired();
        let limit = self.timeout;
        drop(guard);
        match outcome {
            Err(_) if expired => Err(CallError::Timeout {
                script: script.to_string(),
                function: function.map(str::to_string),
                limit: limit.unwrap_or_default(),
            }),
            other => other,
        }
    }

    /// 取脚本前先确保它在表里：静态容器里有就过；没有则**问一次源码来源**补编
    /// （`Dynamic::set_source_provider`），仍然没有才报 `MissingScript`。
    ///
    /// 为什么自愈放在这里：淘汰是按条数/字节数被动发生的，调用方无从预知；把重登记
    /// 塞回业务侧，等于每个调用点都要写一遍「catch MissingScript → define → 重试」。
    /// 只试一次、不循环：来源说没有就是没有，反复问只会把错误放大成超时。
    fn ensure_registered(&self, script: &str) -> Result<(), CallError> {
        if self.has(script) {
            return Ok(());
        }
        let Some(dynamic) = self.dynamic.as_ref() else {
            return Err(CallError::MissingScript(script.to_string()));
        };
        // 并发补编同名脚本是安全的：`refill` 撞上别人抢先登记（`AlreadyRegistered`）时
        // 按「已就位」处理（见 `Dynamic::refill`），自愈不会因为抢输而报错。
        dynamic
            .refill(self, script)
            .map_err(|error| CallError::Refill {
                name: script.to_string(),
                error,
            })?;
        if self.has(script) {
            Ok(())
        } else {
            Err(CallError::MissingScript(script.to_string()))
        }
    }
}

/// 编一份动态脚本用的「快照」：静态条目表 + 别名表（都是 `Arc`，可搬去别的线程）。
///
/// 生产代码不直接用它——`Dynamic::define` / `define_async` 内部会取一份。
/// 它存在的唯一理由是让 `spawn_blocking` 拿到 `'static` 的入参。
#[derive(Clone)]
pub(crate) struct CompileSnapshot {
    entries: Entries,
    aliases: AliasTable,
}

impl CompileSnapshot {
    /// 编译（**不执行**）：用一次性运行期 + 本容器的装载器，所以脚本里的静态 `import`
    /// （含 `[alias]` 裸名）都能解析；编不过就在这里报，不留到线上。
    pub(crate) fn compile(&self, name: &str, source: &str) -> Result<Vec<u8>, DefineError> {
        let fail = |text: String| DefineError::Compile(format!("{name} 编译失败：{text}"));
        let runtime =
            Runtime::new().map_err(|err| fail(format!("起 QuickJS 运行期失败：{err}")))?;
        runtime.set_loader(
            BundleResolver {
                entries: Arc::clone(&self.entries),
                aliases: Arc::clone(&self.aliases),
                dynamic: None,
            },
            BundleLoader {
                entries: Arc::clone(&self.entries),
                dynamic: None,
            },
        );
        let context = rquickjs::Context::full(&runtime)
            .map_err(|err| fail(format!("建上下文失败：{err}")))?;
        context.with(|ctx| {
            let module = Module::declare(ctx.clone(), name, source)
                .map_err(|err| fail(crate::render::describe(&ctx, err)))?;
            module
                .write(crate::compile::runtime_write_options())
                .map_err(|err| fail(crate::render::describe(&ctx, err)))
        })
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

/// 模块命名空间必须是对象（`Module::import` 解析出来的就是它）。
fn into_namespace<'js>(
    script: &str,
    value: Value<'js>,
) -> Result<rquickjs::Object<'js>, CallError> {
    value
        .into_object()
        .ok_or_else(|| CallError::Js(format!("{script} 的模块命名空间不是对象")))
}

/// 一句话启动：建上下文 → 注册宿主函数 → 装容器，交回 `(Registry, Context)`。
///
/// 顺序是硬的，不能调换：
///
/// 1. **先 `set_loader` 再建 `Context`**：`Runtime::set_loader` 要独占 `Runtime`，
///    一旦有了 `Context`（它借住 `Runtime`），再挂 loader 就是 `RefCell already borrowed`；
/// 2. **宿主函数必须在任何模块求值之前注册**：模块体一跑就会去 `globals` 上取宿主函数，
///    晚一步就是 `undefined`。
///
/// `register` 拿到的是宿主的 `Context`，宿主的既有资产照原样 `globals.set(…)`——
/// 本 crate 不知道也不该知道宿主函数长什么样（签名/闭包/是否 `Async` 都在宿主手里）。
///
/// ```rust,ignore
/// let (registry, context) = js2rust_bridge::install_with(&rt, JS2RUST_BUNDLE, |ctx| {
///     ctx.globals().set("load", Func::from(my_load))?;
///     Ok(())
/// })?;
/// ```
pub fn install_with<F>(
    runtime: &Runtime,
    bytes: &'static [u8],
    register: F,
) -> Result<(Registry, rquickjs::Context), InstallError>
where
    F: FnOnce(&Ctx<'_>) -> Result<(), rquickjs::Error>,
{
    let registry = Registry::parse(bytes)?;
    registry.install(runtime);
    let context = rquickjs::Context::full(runtime)
        .map_err(|err| InstallError::Engine(crate::render::describe_static(err)))?;
    context.with(|ctx| {
        // 注册失败是宿主自己的错误（签名写错、globals 不可写），按契约错误报出来。
        register(&ctx).map_err(|err| {
            InstallError::Contract(contract::ContractError::HostRegister(
                crate::render::describe(&ctx, err),
            ))
        })
    })?;
    Ok((registry, context))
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

/// 把 `rquickjs::Error` 换成 [`CallError`]：`Exception` 的渲染与生成期共用一份
/// （见 `render` 模块，`throw "字符串"` 的原文不会丢）。
fn js_error(ctx: &Ctx<'_>, err: JsError) -> CallError {
    CallError::Js(crate::render::describe(ctx, err))
}

/// 把 `import "x"` 规范化成容器里的条目名：裸名先查别名表，相对路径按「当前模块所在目录」展开。
struct BundleResolver {
    entries: Entries,
    aliases: AliasTable,
    dynamic: Option<Dynamic>,
}

impl Registry {
    /// 内部用：构造一对「解析器 + 装载器」要的表（`Arc` 克隆，不复制条目）。
    fn shared_tables(&self) -> (Entries, AliasTable) {
        (Arc::clone(&self.entries), Arc::clone(&self.aliases))
    }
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
        let known = self.entries.contains_key(path.as_str())
            || self
                .dynamic
                .as_ref()
                .map(|dynamic| dynamic.has(&path))
                .unwrap_or(false);
        if known {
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
    dynamic: Option<Dynamic>,
}

impl Loader for BundleLoader {
    fn load<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> Result<Module<'js>, JsError> {
        // SAFETY（两处 `Module::load` 同理）：`unsafe` 是 rquickjs 的接口约定——它无法
        // 证明「这段字节真是一份 QuickJS 字节码」，只能由调用方保证。这里的三条保证：
        // ① 静态条目来自容器，`Registry::parse` 已验 magic/格式/引擎指纹/逐条 sha256；
        // ② 动态条目来自本进程 `Module::write` 的产物，只存在内存里、不经磁盘；
        // ③ 两者都不来自外部输入，且引擎指纹与当前引擎一致（不一致在装配阶段就失败）。
        // 传错字节的后果不是 UB 而是引擎侧报错（QuickJS 会拒读非法字节码），但这不是
        // 放松这里的理由：契约仍然是「调用方保证」。
        if let Some(bytes) = self.entries.get(name) {
            return unsafe { Module::load(ctx.clone(), bytes) };
        }
        match self.dynamic.as_ref().and_then(|dynamic| dynamic.get(name)) {
            Some(bytes) => unsafe { Module::load(ctx.clone(), bytes.as_slice()) },
            None => Err(JsError::new_loading(name)),
        }
    }
}

/// 相对路径归一化：与 rquickjs 自己的 `loader::bundle` 同一套规则（`../` 会被压掉）。
fn resolve(base: &str, name: &str) -> String {
    // 归一化口径只有一份：生成期 G5 契约门用的是同一个函数（见 `crate::modules`）。
    crate::modules::resolve(base, name)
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
