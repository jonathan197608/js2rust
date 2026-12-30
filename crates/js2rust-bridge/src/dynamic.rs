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
//! 2. **登记是幂等的**：同一个名字重复登记直接返回 `Ok(false)`，不重复编译。

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, RwLock};

use crate::registry::Registry;

/// 默认最多缓存 256 个动态脚本。
pub const DEFAULT_MAX_ENTRIES: usize = 256;
/// 单个动态脚本的源码上限：512 KiB（超过通常说明这不是「测试脚本」，该走静态语料）。
pub const DEFAULT_MAX_SOURCE: usize = 512 * 1024;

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
}

/// 动态脚本的字节码表。可克隆（内部 `Arc`），装进装载器与调用方共享同一份。
#[derive(Clone)]
pub struct Dynamic {
    inner: Arc<RwLock<Inner>>,
    max_entries: usize,
    max_source: usize,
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

    /// 自定上限（`max_entries` 与单条源码字节数）。
    pub fn with_limits(max_entries: usize, max_source: usize) -> Self {
        Self {
            inner: Arc::new(RwLock::new(Inner::default())),
            max_entries: max_entries.max(1),
            max_source: max_source.max(1024),
        }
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
    }

    /// 登记一个动态脚本：**编译一次**成字节码存进来。
    ///
    /// - 返回 `Ok(true)` 表示新编译并存入；`Ok(false)` 表示同名的已经在表里（幂等，不重复编译）。
    /// - 编译在一次性运行期里做，装载器用 `registry` 的静态条目表——所以脚本里的
    ///   `import "UtilPub"` 这类**静态**依赖都能解析，编不过直接在登记阶段报错。
    pub fn define(
        &self,
        registry: &Registry,
        name: &str,
        source: &str,
    ) -> Result<bool, DefineError> {
        if source.len() > self.max_source {
            return Err(DefineError::TooLarge {
                name: name.to_string(),
                bytes: source.len(),
                limit: self.max_source,
            });
        }
        if self.has(name) {
            return Ok(false);
        }
        if registry.is_static(name) {
            return Err(DefineError::NameTaken {
                name: name.to_string(),
            });
        }
        let bytecode = registry.compile_one(name, source)?;
        let bytecode = Arc::new(bytecode);

        let mut inner = self.write();
        if inner.entries.contains_key(name) {
            // 并发登记同名：谁先落谁算，后到的按幂等处理。
            return Ok(false);
        }
        inner.entries.insert(name.to_string(), bytecode);
        inner.order.push_back(name.to_string());
        while inner.order.len() > self.max_entries {
            if let Some(oldest) = inner.order.pop_front() {
                inner.entries.remove(&oldest);
            }
        }
        Ok(true)
    }

    /// 按**源码内容哈希**登记：名字取 `dyn/<sha256 前 16 位>.js`，返回 `(名字, 是否新编译)`。
    ///
    /// 改一个字就是新脚本（新名字），不改就是缓存命中——调用方不必自己维护 id，
    /// 也不会因为「同名不同源」被 `define` 的幂等语义吞掉。
    pub fn define_hashed(
        &self,
        registry: &Registry,
        source: &str,
    ) -> Result<(String, bool), DefineError> {
        let name = format!("dyn/{}.js", &crate::sha256::hex(source.as_bytes())[..16]);
        let fresh = self.define(registry, &name, source)?;
        Ok((name, fresh))
    }

    fn read(&self) -> std::sync::RwLockReadGuard<'_, Inner> {
        self.inner.read().unwrap_or_else(|err| err.into_inner())
    }

    fn write(&self) -> std::sync::RwLockWriteGuard<'_, Inner> {
        self.inner.write().unwrap_or_else(|err| err.into_inner())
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
    fn define_compiles_once_and_is_idempotent() {
        let dynamic = Dynamic::new();
        let registry = tiny_registry(dynamic.clone());
        let src = "export function route(a){ return a + 1; }\n";
        assert!(dynamic.define(&registry, "dyn/a.js", src).expect("登记"));
        assert!(
            !dynamic
                .define(&registry, "dyn/a.js", src)
                .expect("重复登记")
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
    fn define_hashed_gives_distinct_names_and_hits_cache() {
        let dynamic = Dynamic::new();
        let registry = tiny_registry(dynamic.clone());
        let (first, fresh_a) = dynamic
            .define_hashed(&registry, "export function route(){ return 1; }\n")
            .expect("登记");
        let (again, fresh_b) = dynamic
            .define_hashed(&registry, "export function route(){ return 1; }\n")
            .expect("再登记");
        let (other, fresh_c) = dynamic
            .define_hashed(&registry, "export function route(){ return 2; }\n")
            .expect("改内容");
        assert!(fresh_a && !fresh_b && fresh_c);
        assert_eq!(first, again, "同源同名字（缓存命中）");
        assert_ne!(first, other, "改一个字就是新脚本");
        assert!(first.starts_with("dyn/") && first.ends_with(".js"));
        assert_eq!(dynamic.len(), 2);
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
