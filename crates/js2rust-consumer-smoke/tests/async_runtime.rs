//! 复刻业务侧形态的验收：**每请求一个 `AsyncRuntime`** + `AsyncContext` +
//! **异步宿主函数**（真 IO 的形状）+ 内嵌字节码。
//!
//! 这一条和 `smoke.rs` 的区别就是「异步」二字：业务里的 `gql` / `sleep` 都是
//! `Async(...)` 包装的 future，`Promise::finish` 那种同步驱动在这里直接回
//! `WouldBlock`，所以必须走 `install_async` + `call_async`。

use futures::executor::block_on;
use js2rust_consumer_smoke::{JS2RUST_BUNDLE, install_registry};
use rquickjs::function::Async;
use rquickjs::{AsyncContext, AsyncRuntime, Function};

#[test]
fn async_host_function_on_a_per_request_async_runtime() {
    block_on(async {
        let runtime = AsyncRuntime::new().expect("异步运行期");
        let registry = js2rust_bridge::install_async(&runtime, JS2RUST_BUNDLE)
            .await
            .expect("装容器");
        let ctx = AsyncContext::full(&runtime).await.expect("上下文");

        // 异步宿主函数：这里是加法，但形状和业务里的 `gql` 完全一样
        // （返回 future，QuickJS 里看到的是 Promise）。
        ctx.async_with(async |ctx| {
            let add = Function::new(
                ctx.clone(),
                Async(|a: i32, b: i32| async move { Ok::<i32, rquickjs::Error>(a + b) }),
            )
            .expect("建函数");
            ctx.globals().set("add", add).expect("注册宿主函数");
            Ok::<(), rquickjs::Error>(())
        })
        .await
        .expect("注册");

        // main(3) = double(3 + 1) + "smoke".len = 13
        let out: i64 = ctx
            .async_with(async |ctx| {
                registry
                    .call_async(&ctx, "routes/hello.js", "main", (3,))
                    .await
            })
            .await
            .expect("调 main");
        assert_eq!(out, 13);
    });
}

/// 一条硬边界的活文档：**只要有一个宿主函数是 `Async(...)`，运行期就必须是
/// `AsyncRuntime`**。同步 `Runtime` 上建这种函数不报错，但 JS 真正调到它时
/// rquickjs 内部 panic（`tried to use async function in non async runtime`），
/// 且 panic 被 FFI 边界吞掉、转成一个 JS 异常——上层拿到的是 `Err`，不是
/// `Pending`，也不会挂死。
///
/// 结论：要么整条路同步（`install` + `call`），要么整条路异步
/// （`install_async` + `call_async`），不存在混搭。
#[test]
fn async_host_function_needs_async_runtime() {
    let runtime = rquickjs::Runtime::new().expect("运行期");
    let registry = install_registry(&runtime).expect("装容器");
    let ctx = rquickjs::Context::full(&runtime).expect("上下文");
    ctx.with(|ctx| {
        let add = Function::new(
            ctx.clone(),
            Async(|a: i32, b: i32| async move { Ok::<i32, rquickjs::Error>(a + b) }),
        )
        .expect("建函数");
        ctx.globals().set("add", add).expect("注册");
        // routes/hello.js 的 main 会 await add(...)：同步运行期在这里翻车。
        let err = registry
            .call::<_, i64>(&ctx, "routes/hello.js", "main", (3,))
            .expect_err("异步宿主函数在同步运行期上必须失败");
        // rquickjs 的 panic 落到 JS 侧就是一个没有 exception 对象的 JS 异常，
        // 我们这边只能看到 `Js(_)`——所以别指望靠 `Pending` 区分这种配置错误。
        assert!(matches!(err, js2rust_bridge::CallError::Js(_)), "{err:?}");
    });
}
