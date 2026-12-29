//! 一句话集成的验收：build.rs `emit()` → 宏 `bridge!()` → `install()` → `call()`。

use js2rust_consumer_smoke::{
    JS2RUST_BUNDLE, JS2RUST_BUNDLE_SHA256, JS2RUST_ENGINE_FP, install_registry, script_names,
};
use rquickjs::function::Func;
use rquickjs::{Context, Runtime};

#[test]
fn container_is_embedded_and_matches_its_reported_digest() {
    assert_eq!(&JS2RUST_BUNDLE[..4], b"JSRB", "容器 magic 不对");
    assert_eq!(
        js2rust_bridge::sha256::hex(JS2RUST_BUNDLE),
        JS2RUST_BUNDLE_SHA256,
        "编译期带的摘要必须与真实字节一致"
    );
    assert_eq!(
        JS2RUST_ENGINE_FP,
        js2rust_bridge::engine_fingerprint_hex(),
        "生成期写进容器头的引擎指纹必须等于运行期实测值"
    );
    assert_eq!(
        script_names().expect("解析容器"),
        vec!["js/util.js".to_string(), "routes/hello.js".to_string()],
        "路由与被 import 的库都要在容器里"
    );
}

#[test]
fn one_line_install_then_call_across_files() {
    let runtime = Runtime::new().expect("运行期");
    let context = Context::full(&runtime).expect("上下文");
    // 宿主自己的函数（真实项目里则是 `load` / `save` / `graphql` …）
    context.with(|ctx| {
        ctx.globals()
            .set("add", Func::from(|a: i32, b: i32| -> i32 { a + b }))
            .expect("注册宿主函数");
    });

    let registry = install_registry(&runtime).expect("装容器");

    context.with(|ctx| {
        // main(3) = double(3 + 1) + "smoke".len = 8 + 5 = 13
        let out: i64 = registry
            .call(&ctx, "routes/hello.js", "main", (3,))
            .expect("调 main");
        assert_eq!(out, 13);
    });
}
