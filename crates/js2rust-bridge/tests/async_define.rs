//! 异步登记的验收：编译挪到阻塞线程池，语义与同步版一致。
//!
//! 三条：
//!
//! 1. `define_async` 能把脚本登记进表，之后 `call` 取得到；
//! 2. 幂等与三道门（撞静态条目 / 超单条体积）在异步路上**一样生效**；
//! 3. `refill_async` 与 `call_async` 里的自愈走的是异步补编（`set_source_provider` 后
//!    未登记的脚本能被 `call_async` 直接调到）。

use std::sync::Arc;
use std::time::Duration;

use js2rust_bridge::Registry;
use js2rust_bridge::bundle::{self, EntryData};
use js2rust_bridge::dynamic::{DefineError, Dynamic};

fn container() -> &'static [u8] {
    let sources = vec![(
        "js/util.js".to_string(),
        "export function double(n){ return n * 2; }\n".to_string(),
    )];
    let compiled =
        js2rust_bridge::compile::compile_sources(&sources, true, false).expect("编译静态条目");
    let entries: Vec<EntryData> = compiled
        .into_iter()
        .map(|(name, qbc)| EntryData {
            name,
            qbc,
            exports: vec!["double".to_string()],
        })
        .collect();
    Box::leak(bundle::write(&entries, 0).into_boxed_slice())
}

fn setup(dynamic: Dynamic) -> Arc<Registry> {
    Arc::new(
        Registry::parse_with_dynamic(container(), dynamic)
            .expect("解析容器")
            .with_timeout(Some(Duration::from_secs(5))),
    )
}

#[test]
fn define_async_registers_and_is_idempotent() {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio 运行期")
        .block_on(async {
            let dynamic = Dynamic::new();
            let registry = setup(dynamic.clone());
            let source = "export function hi(){ return 'hi'; }\n";

            let fresh = dynamic
                .define_async(&registry, "dyn/hi.js", source)
                .await
                .expect("异步登记");
            assert!(fresh, "第一次是新编译");
            assert!(registry.has("dyn/hi.js"));

            let again = dynamic
                .define_async(&registry, "dyn/hi.js", source)
                .await
                .expect("重复登记");
            assert!(!again, "同名幂等：不重复编译");

            // 登记出来的字节码能真跑
            let runtime = rquickjs::Runtime::new().expect("运行期");
            registry.install(&runtime);
            let context = rquickjs::Context::full(&runtime).expect("上下文");
            let out: String = context
                .with(|ctx| registry.call(&ctx, "dyn/hi.js", "hi", ()))
                .expect("调动态脚本");
            assert_eq!(out, "hi");
        });
}

#[test]
fn define_async_keeps_the_same_gates() {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio 运行期")
        .block_on(async {
            let dynamic = Dynamic::with_limits(8, 32);
            let registry = setup(dynamic.clone());

            // 撞静态条目
            let taken = dynamic
                .define_async(&registry, "js/util.js", "export function x(){}")
                .await;
            assert!(
                matches!(taken, Err(DefineError::NameTaken { .. })),
                "异步路也要拒撞静态条目：{taken:?}"
            );

            // 超单条源码体积
            let big = "export function big(){ return 1; }\n".repeat(4);
            let too_large = dynamic.define_async(&registry, "dyn/big.js", &big).await;
            assert!(
                matches!(too_large, Err(DefineError::TooLarge { .. })),
                "异步路也要收单条体积：{too_large:?}"
            );

            // 语法错：当场报，不留到线上
            let broken = dynamic
                .define_async(&registry, "dyn/broken.js", "export function (")
                .await;
            assert!(
                matches!(broken, Err(DefineError::Compile(_))),
                "语法错要在登记阶段报：{broken:?}"
            );
        });
}

#[test]
fn call_async_self_heals_through_the_blocking_pool() {
    use rquickjs::{AsyncContext, AsyncRuntime};

    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio 运行期")
        .block_on(async {
            let dynamic = Dynamic::new();
            let registry = setup(dynamic.clone());
            // 来源里预置一份源码，但**不预先登记**：取用路径必须自己补编。
            dynamic.set_source_provider(|name: &str| {
                (name == "dyn/heal.js").then(|| "export function ping(){ return 7; }\n".to_string())
            });

            let runtime = AsyncRuntime::new().expect("异步运行期");
            registry.install_async(&runtime).await;
            let ctx = AsyncContext::full(&runtime).await.expect("上下文");

            let out: i64 = ctx
                .async_with(async |ctx| registry.call_async(&ctx, "dyn/heal.js", "ping", ()).await)
                .await
                .expect("异步自愈后要能调到");
            assert_eq!(out, 7);
            assert!(registry.has("dyn/heal.js"), "自愈后应落到表里");

            // 来源里没有的脚本仍然报缺失，而不是无限重试
            let miss = ctx
                .async_with(async |ctx| {
                    registry
                        .call_async::<_, ()>(&ctx, "dyn/nope.js", "ping", ())
                        .await
                })
                .await;
            assert!(
                matches!(
                    miss,
                    Err(js2rust_bridge::registry::CallError::MissingScript(ref name))
                        if name == "dyn/nope.js"
                ),
                "来源说没有就是没有：{miss:?}"
            );
        });
}
