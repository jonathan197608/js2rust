// 这一整个文件都依赖 `tokio` feature（`define_async` / `refill_async` 在 feature 关掉时
// 不存在）。没有这行的话，`cargo test --no-default-features` 连编都编不过——而「关掉
// tokio」正是非 tokio 宿主走的路，那条路也得能自测。
#![cfg(feature = "tokio")]

//! 异步登记的验收：编译挪到阻塞线程池，语义与同步版一致。
//!
//! 三条：
//!
//! 1. `define_async` 能把脚本登记进表，之后 `call` 取得到；
//! 2. 三道门（同名独占 / 撞静态条目 / 超单条体积）在异步路上**一样生效**；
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
fn define_async_registers_once_and_refuses_re_registration() {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio 运行期")
        .block_on(async {
            let dynamic = Dynamic::new();
            let registry = setup(dynamic.clone());
            let source = "export function hi(){ return 'hi'; }\n";

            dynamic
                .define_async(&registry, "dyn/hi.js", source)
                .await
                .expect("异步登记");
            assert!(registry.has("dyn/hi.js"));

            // 独占语义：同名再登记（同一份源码也一样）必须报错，不静默当成功。
            let err = dynamic
                .define_async(&registry, "dyn/hi.js", source)
                .await
                .expect_err("重复登记必须报错");
            assert!(
                matches!(err, DefineError::AlreadyRegistered { ref name } if name == "dyn/hi.js"),
                "该报 AlreadyRegistered，实际 {err:?}"
            );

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

/// `block_on` 里到底能不能 `spawn_blocking`？四种驱动方式逐个钉住。
///
/// 前三种可用，第四种（`futures::executor::block_on` 且没有 tokio 运行期）会让
/// `tokio::task::spawn_blocking` 直接 panic —— 所以库内**先问 `Handle::try_current()`**，
/// 没有运行期就在当前线程编，语义不变。
#[test]
fn block_on_without_tokio_runtime_does_not_panic() {
    let source = "export function ping(){ return 1; }\n";

    // 1) futures::executor::block_on，完全没有 tokio 运行期（本测试关键路径）
    let dynamic = Dynamic::new();
    let registry = setup(dynamic.clone());
    futures::executor::block_on(async {
        dynamic
            .define_async(&registry, "dyn/noruntime.js", source)
            .await
    })
    .expect("没有 tokio 运行期也要能登记（退回当前线程编译）");

    // 2) futures::executor::block_on + Handle::enter（运行期活在别处）
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio 运行期");
    let dynamic2 = Dynamic::new();
    let registry2 = setup(dynamic2.clone());
    let handle = runtime.handle().clone();
    let ok = futures::executor::block_on(async {
        let _guard = handle.enter();
        dynamic2
            .define_async(&registry2, "dyn/entered.js", source)
            .await
    });
    ok.expect("Handle::enter 下应走阻塞池");

    // 3) tokio 多线程 runtime 的 block_on
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("多线程运行期");
    let dynamic3 = Dynamic::new();
    let registry3 = setup(dynamic3.clone());
    let ok = runtime.block_on(async {
        dynamic3
            .define_async(&registry3, "dyn/multi.js", source)
            .await
    });
    ok.expect("多线程 runtime 下应走阻塞池");
}
