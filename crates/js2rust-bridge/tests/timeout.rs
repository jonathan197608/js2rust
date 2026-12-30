//! 失控脚本的墙钟预算：跑过 `Registry::with_timeout(..)` 给的时长就被 QuickJS 中断。
//!
//! 三条必须成立：
//!
//! 1. 死循环**函数**在预算到时被掐断，报 `CallError::Timeout`（不是挂死、不是 `Js`）；
//! 2. 死循环**模块体**（`eval` 只求值）同样被掐断；
//! 3. 正常脚本在预算内照常返回 —— 预算不能变成"慢一点的脚本就报超时"。
//!
//! 第四条（异步运行期同一个预算）在文件末尾，验证中断处理器与预算在同一线程上可见。

use std::sync::Arc;
use std::time::{Duration, Instant};

use js2rust_bridge::Registry;
use js2rust_bridge::bundle::{self, EntryData};
use js2rust_bridge::registry::CallError;

fn container() -> &'static [u8] {
    let sources = vec![
        (
            "js/spin.js".to_string(),
            "export function spin(){ while (true) {} }\n".to_string(),
        ),
        (
            "js/body_spin.js".to_string(),
            "while (true) {}\nexport function noop(){ return 1; }\n".to_string(),
        ),
        (
            "js/quick.js".to_string(),
            "export function ok(n){ return n + 1; }\n".to_string(),
        ),
    ];
    let compiled =
        js2rust_bridge::compile::compile_sources(&sources, true, false).expect("编译测试语料");
    let entries: Vec<EntryData> = compiled
        .into_iter()
        .map(|(name, qbc)| EntryData {
            name,
            qbc,
            exports: Vec::new(),
        })
        .collect();
    Box::leak(bundle::write(&entries, 0).into_boxed_slice())
}

fn registry(limit: Option<Duration>) -> Arc<Registry> {
    Arc::new(
        Registry::parse(container())
            .expect("解析容器")
            .with_timeout(limit),
    )
}

#[test]
fn runaway_function_is_interrupted() {
    let registry = registry(Some(Duration::from_millis(50)));
    let runtime = rquickjs::Runtime::new().expect("运行期");
    registry.install(&runtime);
    let context = rquickjs::Context::full(&runtime).expect("上下文");
    let started = Instant::now();
    let err = context
        .with(|ctx| registry.call::<_, ()>(&ctx, "js/spin.js", "spin", ()))
        .expect_err("死循环必须被掐断");
    assert!(
        matches!(err, CallError::Timeout { .. }),
        "要报 Timeout，实际 {err:?}"
    );
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(5),
        "掐断得太慢：{elapsed:?}（预算 50 ms）"
    );
}

#[test]
fn runaway_module_body_is_interrupted() {
    let registry = registry(Some(Duration::from_millis(50)));
    let runtime = rquickjs::Runtime::new().expect("运行期");
    registry.install(&runtime);
    let context = rquickjs::Context::full(&runtime).expect("上下文");
    let err = context
        .with(|ctx| registry.eval(&ctx, "js/body_spin.js"))
        .expect_err("模块体死循环也要掐断");
    assert!(
        matches!(err, CallError::Timeout { function: None, .. }),
        "要报 Timeout{{function: None}}，实际 {err:?}"
    );
}

#[test]
fn runaway_module_body_is_interrupted_via_namespace_async() {
    // `namespace_async` 是唯一一条公开的「只求值」异步入口，同样得带预算。
    use rquickjs::{AsyncContext, AsyncRuntime};

    let registry = registry(Some(Duration::from_millis(50)));
    let runtime = AsyncRuntime::new().expect("异步运行期");
    futures::executor::block_on(async {
        registry.install_async(&runtime).await;
        let ctx = AsyncContext::full(&runtime).await.expect("上下文");
        // 命名空间对象借用 ctx，不能穿出 `async_with`；这里只关心错误面，丢掉返回值。
        let err = ctx
            .async_with(async |ctx| {
                registry
                    .namespace_async(&ctx, "js/body_spin.js")
                    .await
                    .map(|_| ())
            })
            .await
            .expect_err("模块体死循环也要掐断");
        assert!(
            matches!(err, CallError::Timeout { function: None, .. }),
            "要报 Timeout{{function: None}}，实际 {err:?}"
        );
    });
}

#[test]
fn normal_script_keeps_working_under_budget() {
    let registry = registry(Some(Duration::from_millis(500)));
    let runtime = rquickjs::Runtime::new().expect("运行期");
    registry.install(&runtime);
    let context = rquickjs::Context::full(&runtime).expect("上下文");
    let out: i64 = context
        .with(|ctx| registry.call(&ctx, "js/quick.js", "ok", (41,)))
        .expect("正常脚本");
    assert_eq!(out, 42);

    // 预算在同一上下文里必须已经被清掉：再调一次，仍然正常（而不是立刻超时）。
    let again: i64 = context
        .with(|ctx| registry.call(&ctx, "js/quick.js", "ok", (1,)))
        .expect("第二次");
    assert_eq!(again, 2);
}

#[test]
fn budget_can_be_turned_off() {
    let registry = registry(None);
    assert_eq!(registry.timeout(), None, "None 就是不受限");
    let runtime = rquickjs::Runtime::new().expect("运行期");
    registry.install(&runtime);
    let context = rquickjs::Context::full(&runtime).expect("上下文");
    let out: i64 = context
        .with(|ctx| registry.call(&ctx, "js/quick.js", "ok", (7,)))
        .expect("不受限时照常");
    assert_eq!(out, 8);
}

/// 异步运行期：预算必须同样生效。这条同时验证「中断处理器与设预算的代码在同一条线程上」
/// —— 否则 `thread_local` 的截止时刻对处理器不可见，死循环会挂到底。
#[test]
fn runaway_function_is_interrupted_on_async_runtime() {
    use futures::executor::block_on;
    use rquickjs::{AsyncContext, AsyncRuntime};

    block_on(async {
        let registry = registry(Some(Duration::from_millis(50)));
        let runtime = AsyncRuntime::new().expect("异步运行期");
        registry.install_async(&runtime).await;
        let ctx = AsyncContext::full(&runtime).await.expect("上下文");
        let started = Instant::now();
        let err = ctx
            .async_with(async |ctx| {
                registry
                    .call_async::<_, ()>(&ctx, "js/spin.js", "spin", ())
                    .await
            })
            .await
            .expect_err("异步运行期上死循环同样要被掐断");
        assert!(
            matches!(err, CallError::Timeout { .. }),
            "要报 Timeout，实际 {err:?}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "异步运行期上掐断太慢：{:?}",
            started.elapsed()
        );
    });
}

/// JS 自己吞不掉预算：`try/catch`、`finally { return .. }`、catch 里继续死循环都不行。
///
/// 实测这三种写法都在预算到点时返回 `Timeout`（QuickJS 的中断异常不可被 JS 捕获），
/// 这条把它们钉住——如果有人把中断处理器换成「抛一个普通 JS 异常」，这里会立刻红。
#[test]
fn js_cannot_swallow_the_interrupt() {
    let sources = vec![
        (
            "js/swallow.js".to_string(),
            "export function sneak(){ try { while (true) {} } catch (e) { return 'caught'; } }\n"
                .to_string(),
        ),
        (
            "js/swallow_finally.js".to_string(),
            "export function sneak(){ try { while (true) {} } finally { return 7; } }\n"
                .to_string(),
        ),
        (
            "js/swallow_loop.js".to_string(),
            "export function sneak(){ for(;;){ try { while (true) {} } catch (e) { } } }\n"
                .to_string(),
        ),
    ];
    let compiled = js2rust_bridge::compile::compile_sources(&sources, true, false).expect("编译");
    let entries: Vec<EntryData> = compiled
        .into_iter()
        .map(|(name, qbc)| EntryData {
            name,
            qbc,
            exports: Vec::new(),
        })
        .collect();
    let bytes: &'static [u8] = Box::leak(bundle::write(&entries, 0).into_boxed_slice());

    for script in [
        "js/swallow.js",
        "js/swallow_finally.js",
        "js/swallow_loop.js",
    ] {
        let registry = Arc::new(
            Registry::parse(bytes)
                .expect("解析容器")
                .with_timeout(Some(Duration::from_millis(50))),
        );
        let runtime = rquickjs::Runtime::new().expect("运行期");
        registry.install(&runtime);
        let context = rquickjs::Context::full(&runtime).expect("上下文");
        let started = Instant::now();
        let out: Result<String, CallError> =
            context.with(|ctx| registry.call(&ctx, script, "sneak", ()));
        assert!(
            matches!(out, Err(CallError::Timeout { .. })),
            "{script} 的预算被 JS 吞了：{out:?}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "{script} 掐断太慢：{:?}",
            started.elapsed()
        );
    }
}
