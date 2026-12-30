//! 一句话集成的验收：build.rs `emit()` → 宏 `bridge!(host = …)` → `boot()` → 生成的包装。

use js2rust_consumer_smoke::{
    JS2RUST_BUNDLE, JS2RUST_BUNDLE_SHA256, JS2RUST_ENGINE_FP, boot, exports, script_names,
};
use rquickjs::Runtime;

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
        vec![
            "js/util.js".to_string(),
            "routes/63开始测试.js".to_string(),
            "routes/hello.js".to_string(),
        ],
        "路由与被 import 的库都要在容器里"
    );
}

#[test]
fn boot_registers_hosts_then_loads_container() {
    let runtime = Runtime::new().expect("运行期");

    // `boot` 自己挂容器、建上下文、跑 `register_hosts`——宿主不用记得顺序。
    let (registry, context) = boot(&runtime).expect("一句话启动");

    context.with(|ctx| {
        // main(3) = double(3 + 1) + "smoke".len = 8 + 5 = 13
        let out: i64 = registry
            .call(&ctx, "routes/hello.js", "main", (3,))
            .expect("调 main");
        assert_eq!(out, 13);
    });
}

#[test]
fn generated_wrapper_names_the_export_at_compile_time() {
    let runtime = Runtime::new().expect("运行期");
    let (registry, context) = boot(&runtime).expect("一句话启动");

    // 结构名与脚本路径一一对应；方法名来自导出表，拼错在编译期就报。
    let hello = exports::routes_hello_js::new(&registry);
    let out: i64 = context
        .with(|ctx| hello.r#main(&ctx, (3,)))
        .expect("按包装调 main");
    assert_eq!(out, 13);
}

/// 中文文件名的脚本：宏照样生成了包装（结构名带摘要、全 ASCII），这里按脚本名调，
/// 证明「真语料那种 63开始测试.js 形状」能一路走到运行期。
#[test]
fn chinese_script_name_survives_the_whole_pipeline() {
    let runtime = Runtime::new().expect("运行期");
    let (registry, context) = boot(&runtime).expect("一句话启动");
    let out: i64 = context
        .with(|ctx| registry.call(&ctx, "routes/63开始测试.js", "main", ()))
        .expect("调中文名脚本");
    assert_eq!(out, 63);
}

#[test]
fn missing_script_is_still_reported_by_name() {
    let runtime = Runtime::new().expect("运行期");
    let (registry, context) = boot(&runtime).expect("一句话启动");
    let err = context
        .with(|ctx| registry.call::<_, i64>(&ctx, "routes/nope.js", "main", ()))
        .expect_err("脚本不存在必须报");
    assert!(
        matches!(&err, js2rust_bridge::CallError::MissingScript(name) if name == "routes/nope.js"),
        "{err}"
    );
}
