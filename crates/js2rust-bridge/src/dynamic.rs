//! 动态脚本的字节码缓存：源码**只在登记时编译一次**，之后每次调用都走字节码。
//!
//! 为什么需要它：静态与动态在同一条执行腿上（每调用一个新上下文 + `Module::load(字节码)`），
//! 而 QuickJS 的模块表按上下文算——同一个脚本每换一个上下文就要重新编译一遍（实测：
//! 200 轮新上下文，装载器被调 200 次）。动态脚本若每次调用都拿源码去 `declare`，等于
//! 把编译成本摊进每个请求；先编成字节码存起来，就只剩 `JS_ReadObject`（见方案 §十二 的实测）。
//!
//! 两条约束写死在这里：
//!
//! 1. **动态脚本只能 `import` 静态语料**（含 `[alias]` 裸名）。编译在一次性运行期里做，
//!    那个运行期只装了静态容器的装载器——动态脚本互相 `import` 在登记阶段就会失败，
//!    不会留到线上才发现；
//! 2. **登记是一次性的**：同名再登记（不管源码是否相同、并发与否）直接报
//!    [`DefineError::AlreadyRegistered`] —— 脚本在运行期里独占，不允许重新登记。
//!    内容相同就是同一个脚本（推荐用 [`Dynamic::define_hashed`] 按内容哈希命名），
//!    内容不同请换名字。
//!
//! 淘汰之后同名再调会 `MissingScript`——本 crate 只存字节码、不存源码，补不回来。
//! 想要「被淘汰也能自己长回来」，就把源码来源挂上去（[`Dynamic::set_source_provider`]）：
//! 装载器查不到时先问业务要源码，补编一次再重试，业务侧只写一次 `call`。

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, RwLock};

use crate::registry::Registry;

/// 默认最多缓存 256 个动态脚本。
pub const DEFAULT_MAX_ENTRIES: usize = 256;
/// 单个动态脚本的源码上限：512 KiB（超过通常说明这不是「测试脚本」，该走静态语料）。
pub const DEFAULT_MAX_SOURCE: usize = 512 * 1024;
/// 整张表的字节码总预算：16 MiB。
///
/// 只按条数限流是不够的：`strip_source = false`（为保住行号与 `toString`）时条目里带着
/// 源码，256 条 × 512 KiB 就是 128 MiB——一个反复改脚本的调用方能在几分钟里把内存吃干。
/// 所以条数与字节数两道门都要有，超了按登记顺序淘汰最旧的。
pub const DEFAULT_MAX_TOTAL: usize = 16 * 1024 * 1024;

/// 登记阶段可能出的问题。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DefineError {
    /// 源码编不过（语法错、`import` 解析不到）。消息里带脚本名与 JS 侧原文。
    Compile(String),
    /// 源码超过单个上限。
    TooLarge {
        name: String,
        bytes: usize,
        limit: usize,
    },
    /// 名字与静态容器条目重名：装载器永远优先给静态条目，动态那份存进去也不会被用到。
    NameTaken { name: String },
    /// 这条字节码本身就超过整张表的总预算（淘汰谁都不够放下）。
    Budget {
        name: String,
        bytes: usize,
        limit: usize,
    },
    /// 同名脚本已经登记过：运行期独占，不允许重新登记（含并发抢同一个名字）。
    AlreadyRegistered { name: String },
}

impl std::fmt::Display for DefineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DefineError::Compile(text) => write!(f, "{text}"),
            DefineError::NameTaken { name } => write!(
                f,
                "{name} 与静态语料里的条目重名（装载器优先静态容器，动态那份永远取不到）；\
                 动态脚本请用 `dyn/` 前缀"
            ),
            DefineError::TooLarge { name, bytes, limit } => write!(
                f,
                "{name} 的源码 {bytes} B 超过动态脚本上限 {limit} B（这么大的脚本请进静态语料）"
            ),
            DefineError::AlreadyRegistered { name } => write!(
                f,
                "{name} 已经登记过，运行期里独占、不允许重新登记；\
                 内容没变就用原来的字节码，内容变了请换名字（推荐 `define_hashed` 按内容哈希命名）"
            ),
            DefineError::Budget { name, bytes, limit } => write!(
                f,
                "{name} 的字节码 {bytes} B 超过动态表总预算 {limit} B（淘汰其他脚本也放不下，\
                 这么大的脚本请进静态语料）"
            ),
        }
    }
}

impl std::error::Error for DefineError {}

#[derive(Default)]
struct Inner {
    /// 脚本名 → 字节码。
    entries: HashMap<String, Arc<Vec<u8>>>,
    /// 登记顺序，满了按先进先出淘汰（谁先登记谁先走）。
    order: VecDeque<String>,
    /// 当前所有字节码的字节数之和（含源码，见 [`DEFAULT_MAX_TOTAL`]）。
    total_bytes: usize,
    /// 源码来源：命中淘汰后再被调用时用它补编（不挂就是「淘汰即失效」）。
    provider: Option<SourceProvider>,
}

/// 源码来源：给脚本名，回源码；回 `None` 表示「我这儿没有这个脚本」。
pub type SourceProvider = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// 动态脚本的字节码表。可克隆（内部 `Arc`），装进装载器与调用方共享同一份。
#[derive(Clone)]
pub struct Dynamic {
    inner: Arc<RwLock<Inner>>,
    max_entries: usize,
    max_source: usize,
    max_total: usize,
}

impl Default for Dynamic {
    /// 与 [`Dynamic::new`] 同义。**不要用 `derive(Default)`**：那样上限是 0，一次登记都收不下。
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for Dynamic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Dynamic({} 个已登记)", self.len())
    }
}

impl Dynamic {
    /// 用默认上限建一张表。
    pub fn new() -> Self {
        Self::with_limits(DEFAULT_MAX_ENTRIES, DEFAULT_MAX_SOURCE)
    }

    /// 自定上限（`max_entries` 与单条源码字节数）。总预算沿用 [`DEFAULT_MAX_TOTAL`]。
    pub fn with_limits(max_entries: usize, max_source: usize) -> Self {
        Self::with_budgets(max_entries, max_source, DEFAULT_MAX_TOTAL)
    }

    /// 三道门都自定：条数、单条源码字节、整表字节码总预算。
    ///
    /// 三个值都只保证「不为 0」——**不做「低于某值就悄悄抬上去」的兜底**：那样调用方
    /// 设的预算与你实际生效的预算不一致，排查内存问题时会被误导。
    pub fn with_budgets(max_entries: usize, max_source: usize, max_total: usize) -> Self {
        Self {
            inner: Arc::new(RwLock::new(Inner::default())),
            max_entries: max_entries.max(1),
            max_source: max_source.max(1),
            max_total: max_total.max(1),
        }
    }

    /// 当前占用的字节码字节数（含源码）。
    pub fn total_bytes(&self) -> usize {
        self.read().total_bytes
    }

    /// 已经登记了多少个。
    pub fn len(&self) -> usize {
        self.read().entries.len()
    }

    /// 是不是空表。
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 有没有这个名字。
    pub fn has(&self, name: &str) -> bool {
        self.read().entries.contains_key(name)
    }

    /// 取字节码（装载器用）。
    pub fn get(&self, name: &str) -> Option<Arc<Vec<u8>>> {
        self.read().entries.get(name).cloned()
    }

    /// 已登记的名字（集齐一份快照，便于报错时列出来）。
    pub fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.read().entries.keys().cloned().collect();
        names.sort();
        names
    }

    /// 清空（调试用）。
    pub fn clear(&self) {
        let mut inner = self.write();
        inner.entries.clear();
        inner.order.clear();
        inner.total_bytes = 0;
    }

    /// 登记一个动态脚本：**编译一次**成字节码存进来。
    ///
    /// - 返回 `Ok(())` 表示新编译并存入；同名已在表里则 [`DefineError::AlreadyRegistered`]。
    /// - 编译在一次性运行期里做，装载器用 `registry` 的静态条目表——所以脚本里的
    ///   `import "UtilPub"` 这类**静态**依赖都能解析，编不过直接在登记阶段报错。
    pub fn define(&self, registry: &Registry, name: &str, source: &str) -> Result<(), DefineError> {
        self.precheck(registry, name, source)?;
        let bytecode = registry.compile_one(name, source)?;
        self.insert(name, bytecode)
    }

    /// 登记前的三道门：单条源码体积、同名已登记、撞静态条目。
    ///
    /// 抽出来是为了让同步与异步两条路走**完全一样**的门，异步版不会因为换了个线程
    /// 就漏掉某道检查。
    fn precheck(&self, registry: &Registry, name: &str, source: &str) -> Result<(), DefineError> {
        if source.len() > self.max_source {
            return Err(DefineError::TooLarge {
                name: name.to_string(),
                bytes: source.len(),
                limit: self.max_source,
            });
        }
        if self.has(name) {
            return Err(DefineError::AlreadyRegistered {
                name: name.to_string(),
            });
        }
        if registry.is_static(name) {
            return Err(DefineError::NameTaken {
                name: name.to_string(),
            });
        }
        Ok(())
    }

    /// 编译产物入库：总预算门、并发查重、按登记顺序淘汰。
    ///
    /// **并发抢同一个名字只有一个能成**：谁先落谁算，后到的报
    /// [`DefineError::AlreadyRegistered`]。这不是「幂等」，是「独占」——业务侧若想
    /// 容错，只需在拿到这个错误时认为「别人已经装好了」，不能指望自己再写一遍。
    fn insert(&self, name: &str, bytecode: Vec<u8>) -> Result<(), DefineError> {
        if bytecode.len() > self.max_total {
            return Err(DefineError::Budget {
                name: name.to_string(),
                bytes: bytecode.len(),
                limit: self.max_total,
            });
        }
        let bytecode = Arc::new(bytecode);
        let bytes = bytecode.len();

        let mut inner = self.write();
        if inner.entries.contains_key(name) {
            // 编译期间别人抢先登记了同名：报独占冲突，不静默当成功。
            return Err(DefineError::AlreadyRegistered {
                name: name.to_string(),
            });
        }
        inner.entries.insert(name.to_string(), bytecode);
        inner.order.push_back(name.to_string());
        inner.total_bytes += bytes;
        // 两道门一起收：条数超了、或总字节超了，都按登记顺序淘汰最旧的。
        while !inner.order.is_empty()
            && (inner.order.len() > self.max_entries || inner.total_bytes > self.max_total)
        {
            if let Some(oldest) = inner.order.pop_front()
                && let Some(dropped) = inner.entries.remove(&oldest)
            {
                inner.total_bytes -= dropped.len();
            }
        }
        Ok(())
    }

    /// 按**源码内容哈希**登记：名字取 `dyn/<sha256 前 16 位>.js`，返回这个名字。
    ///
    /// 动态脚本的**身份就是内容哈希**：改一个字就是另一个脚本（另一个名字），内容不变
    /// 就是同一个脚本。所以「同名不同源」在哈希命名下根本不存在——这也是业务表按内容
    /// 哈希存的理由：表里一行 = 一份源码 + 它编出来的字节码，两者同生命周期。
    ///
    /// 已登记过同一份内容时会拿到 [`DefineError::AlreadyRegistered`]（独占，不重登记）；
    /// 业务侧当「已经装好了」处理即可，名字是确定的。
    pub fn define_hashed(&self, registry: &Registry, source: &str) -> Result<String, DefineError> {
        let name = format!("dyn/{}.js", &crate::sha256::hex(source.as_bytes())[..16]);
        self.define(registry, &name, source)?;
        Ok(name)
    }

    /// 登记一个动态脚本（**异步版**）：编译挪到阻塞线程池，不占 async worker。
    ///
    /// 与 [`Self::define`] 的差别只有一个：编译发生在 `spawn_blocking` 的线程上。
    /// 三道门、总预算门、并发淘汰全部共用同一份代码（`precheck` / `insert`），
    /// 所以两条路的语义一模一样，只有「谁来干这几十微秒的活」不同。
    ///
    /// 为什么需要它：编译要新建一个 QuickJS 运行期（≈几十微秒到毫秒，语料大的更久），
    /// 直接在 `async` 上下文里跑会把 tokio worker 占住——那正是「同步 API 用在异步里」
    /// 的经典坑。
    ///
    /// ```rust,ignore
    /// dynamic.define_async(&registry, "dyn/x.js", source).await?;
    /// ```
    #[cfg(feature = "tokio")]
    pub async fn define_async(
        &self,
        registry: &Registry,
        name: &str,
        source: &str,
    ) -> Result<(), DefineError> {
        self.precheck(registry, name, source)?;
        let bytecode = compile_off_thread(
            registry.compile_snapshot(),
            name.to_string(),
            source.to_string(),
        )
        .await?;
        self.insert(name, bytecode)
    }

    /// 按源码哈希登记（**异步版**），语义同 [`Self::define_hashed`]。
    #[cfg(feature = "tokio")]
    pub async fn define_hashed_async(
        &self,
        registry: &Registry,
        source: &str,
    ) -> Result<String, DefineError> {
        let name = format!("dyn/{}.js", &crate::sha256::hex(source.as_bytes())[..16]);
        self.define_async(registry, &name, source).await?;
        Ok(name)
    }

    /// 挂上源码来源：脚本被淘汰（或被直接按名字调用但还没登记）时，装载器先问它要源码，
    /// 补编一次再重试。传 `None` 撤掉。
    ///
    /// 为什么需要这一步：本 crate 里只有编译产物，源码在业务库里。没有来源时，淘汰之后
    /// 同名再调只能是 [`crate::CallError::MissingScript`]，调用方得自己重新
    /// `define` + 重试；有了来源，自愈沉在库里，业务侧只写一次 `call`。
    ///
    /// 契约（与业务表口径对齐）：
    ///
    /// - **来源与字节码同生命周期**。本库不缓存源码、也不延长源码的寿命；业务表里那份
    ///   什么时候过期，来源就该什么时候回 `None`（回 `None` = 这个脚本已经整体失效，
    ///   于是调用得到 [`crate::CallError::MissingScript`]，而不是把死脚本救活）。
    /// - 其余门与 [`Self::define`] 完全相同（撞静态条目拒、编不过当场报、单条体积上限），
    ///   所以「自愈」不会绕开任何校验。
    /// - 自愈撞上**并发抢同一个名字**（别人也在补编）时按「已就位」处理，不报错——
    ///   这是 [`Self::define`] 独占语义在自愈路径上的唯一放宽处（见
    ///   [`crate::Registry::ensure_registered`]）。
    pub fn set_source_provider(
        &self,
        provider: impl Fn(&str) -> Option<String> + Send + Sync + 'static,
    ) {
        self.write().provider = Some(Arc::new(provider));
    }

    /// 撤掉源码来源（之后淘汰即失效）。
    pub fn clear_source_provider(&self) {
        self.write().provider = None;
    }

    /// 按需补编：没登记时问一次源码来源，问到就编译登记。
    ///
    /// 返回 `Ok(true)` = 这次真的补上了；`Ok(false)` = 表里本来就有，或没有来源 / 来源说没有；
    /// `Err(_)` = 来源给了源码但编不过（语法错、import 解析不到），必须让调用方看见。
    pub fn refill(&self, registry: &Registry, name: &str) -> Result<bool, DefineError> {
        if self.has(name) {
            return Ok(false);
        }
        // 取到 provider 就放锁：编译要几十微秒到毫秒量级，不能攥着写锁做。
        let Some(provider) = self.read().provider.clone() else {
            return Ok(false);
        };
        let Some(source) = provider(name) else {
            return Ok(false);
        };
        match self.define(registry, name, &source) {
            Ok(()) => Ok(true),
            // 自愈路上撞并发（别的线程刚好补编了同名）：目标「已就位」已经达到，不算失败。
            Err(DefineError::AlreadyRegistered { .. }) => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// 按需补编（**异步版**）：编译走阻塞线程池，其余与 [`Self::refill`] 一致。
    ///
    /// 取源码来源那一步是**同步回调**（业务侧通常是查库或查内存表）。它不得不在当前线程
    /// 上跑，但那是业务自己的选择；能不能挪也是业务的事——本库只保证「编译不占 worker」。
    #[cfg(feature = "tokio")]
    pub async fn refill_async(&self, registry: &Registry, name: &str) -> Result<bool, DefineError> {
        if self.has(name) {
            return Ok(false);
        }
        let Some(provider) = self.read().provider.clone() else {
            return Ok(false);
        };
        let Some(source) = provider(name) else {
            return Ok(false);
        };
        match self.define_async(registry, name, &source).await {
            Ok(()) => Ok(true),
            // 同上：并发自愈撞车按「已就位」处理。
            Err(DefineError::AlreadyRegistered { .. }) => Ok(false),
            Err(error) => Err(error),
        }
    }

    fn read(&self) -> std::sync::RwLockReadGuard<'_, Inner> {
        self.inner.read().unwrap_or_else(|err| err.into_inner())
    }

    fn write(&self) -> std::sync::RwLockWriteGuard<'_, Inner> {
        self.inner.write().unwrap_or_else(|err| err.into_inner())
    }
}

/// 把一次「编译动态脚本」挪到阻塞线程池；**没有 tokio 运行期时退回当前线程**。
///
/// 为什么要有这条路：`spawn_blocking` 必须有 tokio 运行期，否则直接 panic
/// （`there is no reactor running, must be called from the context of a Tokio 1.x runtime`，
/// 实测见 `tests/async_define.rs` 的 `block_on_without_tokio_runtime`）。而调用方完全可能用
/// `futures::executor::block_on` 驱动（测试、非 tokio 宿主），那是正当用法，不该因为本库的
/// 内部实现而炸。
///
/// 实测四种驱动方式（`block_on` 里能不能 `spawn_blocking`）：
///
/// | 驱动方式 | `spawn_blocking` |
/// | --- | --- |
/// | `tokio::runtime::Runtime::block_on`（多线程） | 可用 |
/// | `tokio::runtime::Runtime::block_on`（current_thread，只开 `rt`、不 `enable_*`） | 可用（运行期自带阻塞池） |
/// | `futures::executor::block_on` + `Handle::enter()` | 可用 |
/// | `futures::executor::block_on`（无 tokio 运行期） | **panic** → 这里退回当前线程编译 |
#[cfg(feature = "tokio")]
async fn compile_off_thread(
    snapshot: crate::registry::CompileSnapshot,
    name: String,
    source: String,
) -> Result<Vec<u8>, DefineError> {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => handle
            .spawn_blocking(move || snapshot.compile(&name, &source))
            .await
            .map_err(|err| {
                DefineError::Compile(format!("编译任务没跑完（阻塞线程池异常）：{err}"))
            })?,
        // 没有运行期可挪：就在当前线程编（语义不变，只是这一下会阻塞当前线程）。
        Err(_) => snapshot.compile(&name, &source),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bundle::{self, EntryData};
    use crate::compile;

    /// 造一个只含 `UtilPub`（别名 → `js/util.js`）的小容器。
    fn tiny_registry(dynamic: Dynamic) -> Registry {
        let sources = vec![(
            "js/util.js".to_string(),
            "export function double(n){ return n * 2; }\n".to_string(),
        )];
        let compiled = compile::compile_sources_with_aliases(
            &sources,
            &[("UtilPub".to_string(), "js/util.js".to_string())],
            false,
            false,
        )
        .expect("编译静态条目");
        let entries: Vec<EntryData> = compiled
            .into_iter()
            .map(|(name, qbc)| EntryData {
                name,
                qbc,
                exports: vec!["double".to_string()],
            })
            .collect();
        let bytes = bundle::write_with_aliases(
            &entries,
            0,
            &[("UtilPub".to_string(), "js/util.js".to_string())],
        );
        let bytes: &'static [u8] = Box::leak(bytes.into_boxed_slice());
        Registry::parse_with_dynamic(bytes, dynamic).expect("解析容器")
    }

    #[test]
    fn define_compiles_once_and_refuses_re_registration() {
        let dynamic = Dynamic::new();
        let registry = tiny_registry(dynamic.clone());
        let src = "export function route(a){ return a + 1; }\n";
        dynamic.define(&registry, "dyn/a.js", src).expect("登记");
        // 独占语义：同名再登记（哪怕源码一模一样）也要报错，不静默当成功。
        let err = dynamic
            .define(&registry, "dyn/a.js", src)
            .expect_err("重复登记必须报错");
        assert_eq!(
            err,
            DefineError::AlreadyRegistered {
                name: "dyn/a.js".to_string()
            }
        );
        assert_eq!(dynamic.len(), 1);
        assert!(dynamic.get("dyn/a.js").is_some());
    }

    #[test]
    fn define_reports_syntax_error_at_registration() {
        let dynamic = Dynamic::new();
        let registry = tiny_registry(dynamic.clone());
        let err = dynamic
            .define(&registry, "dyn/bad.js", "export function route( { ;\n")
            .expect_err("语法错必须当场报");
        match err {
            DefineError::Compile(text) => {
                assert!(text.contains("dyn/bad.js"), "{text}");
            }
            other => panic!("期望编译错误，得到 {other:?}"),
        }
        assert!(dynamic.is_empty());
    }

    #[test]
    fn define_resolves_static_imports() {
        let dynamic = Dynamic::new();
        let registry = tiny_registry(dynamic.clone());
        // 裸名走 [alias] 表，静态条目在容器里——动态脚本能 import 静态语料。
        dynamic
            .define(
                &registry,
                "dyn/with_import.js",
                "import { double } from \"UtilPub\";\nexport function route(n){ return double(n); }\n",
            )
            .expect("静态依赖应可解析");
    }

    #[test]
    fn define_rejects_import_of_another_dynamic_script() {
        let dynamic = Dynamic::new();
        let registry = tiny_registry(dynamic.clone());
        let err = dynamic
            .define(
                &registry,
                "dyn/x.js",
                "import { y } from \"./y.js\";\nexport function route(){ return y(); }\n",
            )
            .expect_err("动态之间互相 import 在登记阶段就该失败");
        assert!(matches!(err, DefineError::Compile(_)), "{err:?}");
    }

    #[test]
    fn too_large_source_is_refused() {
        let dynamic = Dynamic::with_limits(4, 1024);
        let registry = tiny_registry(dynamic.clone());
        let big = format!(
            "export function route(){{ return \"{}\"; }}\n",
            "x".repeat(2000)
        );
        let err = dynamic
            .define(&registry, "dyn/big.js", &big)
            .expect_err("超上限要拒");
        assert!(matches!(err, DefineError::TooLarge { .. }), "{err:?}");
    }

    #[test]
    fn dynamic_script_runs_through_the_same_loader() {
        use rquickjs::{Context, Runtime};

        let dynamic = Dynamic::new();
        let registry = tiny_registry(dynamic.clone());
        let runtime = Runtime::new().expect("起运行期");
        registry.install(&runtime);
        dynamic
            .define(
                &registry,
                "dyn/run.js",
                "export function route(n){ return n * 3; }\n",
            )
            .expect("登记");

        // 每调用一个新上下文（固化形态）：字节码从动态表取，模块每上下文重新装载。
        for _ in 0..3 {
            let ctx = Context::full(&runtime).expect("建上下文");
            let out: i64 = ctx.with(|ctx| {
                registry
                    .call(&ctx, "dyn/run.js", "route", (7,))
                    .expect("调用动态脚本")
            });
            assert_eq!(out, 21);
        }
    }

    #[test]
    fn dynamic_script_can_import_static_corpus() {
        use rquickjs::{Context, Runtime};

        let dynamic = Dynamic::new();
        let registry = tiny_registry(dynamic.clone());
        let runtime = Runtime::new().expect("起运行期");
        registry.install(&runtime);
        dynamic
            .define(
                &registry,
                "dyn/uses_static.js",
                "import { double } from \"UtilPub\";\nexport function route(n){ return double(n); }\n",
            )
            .expect("登记");
        let ctx = Context::full(&runtime).expect("建上下文");
        let out: i64 = ctx.with(|ctx| {
            registry
                .call(&ctx, "dyn/uses_static.js", "route", (21,))
                .expect("调用")
        });
        assert_eq!(out, 42);
    }

    #[test]
    fn static_entry_still_callable_alongside_dynamic() {
        use rquickjs::{Context, Runtime};

        let dynamic = Dynamic::new();
        let registry = tiny_registry(dynamic.clone());
        let runtime = Runtime::new().expect("起运行期");
        registry.install(&runtime);
        dynamic
            .define(
                &registry,
                "dyn/x.js",
                "export function route(){ return 1; }\n",
            )
            .expect("登记");
        let ctx = Context::full(&runtime).expect("建上下文");
        let static_out: i64 = ctx.with(|ctx| {
            registry
                .call(&ctx, "js/util.js", "double", (4,))
                .expect("静态条目照旧可调")
        });
        assert_eq!(static_out, 8);
        assert!(registry.has("js/util.js") && registry.has("dyn/x.js"));
        assert_eq!(registry.names().count(), 1, "静态条目数不因动态登记而变");
    }

    #[test]
    fn default_is_usable_not_a_zero_limit_table() {
        let dynamic = Dynamic::default();
        let registry = tiny_registry(dynamic.clone());
        dynamic
            .define(
                &registry,
                "dyn/ok.js",
                "export function route(){ return 1; }\n",
            )
            .expect("Default 出来的表必须能登记");
        assert_eq!(dynamic.len(), 1);
    }

    #[test]
    fn name_colliding_with_static_entry_is_refused() {
        let dynamic = Dynamic::new();
        let registry = tiny_registry(dynamic.clone());
        let err = dynamic
            .define(
                &registry,
                "js/util.js",
                "export function double(n){ return n; }\n",
            )
            .expect_err("撞静态条目必须拒");
        assert!(matches!(err, DefineError::NameTaken { .. }), "{err:?}");
        assert!(dynamic.is_empty(), "拒了就不该留在动态表里");
        assert!(registry.is_static("js/util.js"));
    }

    #[test]
    fn define_hashed_keys_identity_by_content() {
        let dynamic = Dynamic::new();
        let registry = tiny_registry(dynamic.clone());
        let first = dynamic
            .define_hashed(&registry, "export function route(){ return 1; }\n")
            .expect("登记");
        // 同一份内容第二次登记：名字一样（哈希就是身份），但独占语义下报错。
        let err = dynamic
            .define_hashed(&registry, "export function route(){ return 1; }\n")
            .expect_err("同一份内容再登记也报错");
        assert_eq!(
            err,
            DefineError::AlreadyRegistered {
                name: first.clone()
            }
        );
        // 改一个字就是另一个脚本（另一个名字）。
        let other = dynamic
            .define_hashed(&registry, "export function route(){ return 2; }\n")
            .expect("改内容");
        assert_ne!(first, other, "改一个字就是新脚本");
        assert!(first.starts_with("dyn/") && first.ends_with(".js"));
        assert_eq!(dynamic.len(), 2);
    }

    /// 一条脚本的字节码实测多大（测试自己量，不靠猜：不同引擎版本差得不少）。
    fn one_script_bytes(registry: &Registry, dynamic: &Dynamic, source: &str) -> usize {
        dynamic
            .define(registry, "dyn/measure.js", source)
            .expect("登记测身脚本");
        let bytes = dynamic.total_bytes();
        dynamic.clear();
        bytes
    }

    #[test]
    fn total_budget_evicts_oldest_and_never_overshoots() {
        // 先量一条多大，再按「3 条」的预算建表：这样预算与引擎版本无关，测的是淘汰逻辑本身。
        let probe = Dynamic::new();
        let probe_registry = tiny_registry(probe.clone());
        let source = |index: usize| format!("export function route(){{ return {index}; }}\n");
        let per_entry = one_script_bytes(&probe_registry, &probe, &source(0));
        assert!(per_entry > 0);

        let budget = per_entry * 3 + per_entry / 2;
        let dynamic = Dynamic::with_budgets(64, 64 * 1024, budget);
        let registry = tiny_registry(dynamic.clone());
        for index in 0..12 {
            dynamic
                .define(&registry, &format!("dyn/b{index}.js"), &source(index))
                .expect("登记");
            assert!(
                dynamic.total_bytes() <= budget,
                "第 {index} 次登记后总字节 {} 超预算 {budget}",
                dynamic.total_bytes()
            );
        }
        assert!(
            dynamic.len() < 12 && !dynamic.is_empty(),
            "预算只装得下 3 条，12 条不可能全留（实际 {}）",
            dynamic.len()
        );
        assert!(dynamic.get("dyn/b0.js").is_none(), "最旧的要先走");
        assert!(dynamic.get("dyn/b11.js").is_some(), "最新的要在");
    }

    #[test]
    fn a_single_script_over_the_total_budget_is_refused_outright() {
        let probe = Dynamic::new();
        let probe_registry = tiny_registry(probe.clone());
        let source = "export function route(){ return [1,2,3].map(n => n * 2).join('-'); }\n";
        let per_entry = one_script_bytes(&probe_registry, &probe, source);

        // 预算只有一条的一半：这条字节码本身放不下，淘汰谁都不够，必须当场拒。
        let dynamic = Dynamic::with_budgets(8, 64 * 1024, (per_entry / 2).max(1));
        let registry = tiny_registry(dynamic.clone());
        let err = dynamic
            .define(&registry, "dyn/huge.js", source)
            .expect_err("预算装不下这条");
        assert!(matches!(err, DefineError::Budget { .. }), "{err:?}");
        assert!(dynamic.is_empty());
        assert_eq!(dynamic.total_bytes(), 0);
    }

    #[test]
    fn oldest_entry_is_evicted_when_full() {
        let dynamic = Dynamic::with_limits(2, DEFAULT_MAX_SOURCE);
        let registry = tiny_registry(dynamic.clone());
        for name in ["dyn/1.js", "dyn/2.js", "dyn/3.js"] {
            dynamic
                .define(&registry, name, "export function route(){ return 1; }\n")
                .expect("登记");
        }
        assert_eq!(dynamic.len(), 2);
        assert!(!dynamic.has("dyn/1.js"), "最早的该被淘汰");
        assert!(dynamic.has("dyn/3.js"));
    }
}
