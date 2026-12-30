//! 淘汰自愈的验收：动态脚本被 FIFO/预算淘汰后，同名再调**不该**让业务侧看见
//! `MissingScript`——只要挂了源码来源（`Dynamic::set_source_provider`），
//! 装载器会先问一次源码、补编一次，然后照常执行。
//!
//! 反过来，来源说「我这儿没有」时必须老老实实报 `MissingScript`：自愈不能变成
//! 「什么都当成有」，那样拼错的脚本名会被吞成一次无意义的补编尝试。

use std::sync::Arc;

use js2rust_bridge::bundle::{self, EntryData};
use js2rust_bridge::dynamic::Dynamic;
use js2rust_bridge::{CallError, Registry};

/// 一个只有静态库 `js/util.js` 的空容器 + 挂好的动态表。
fn registry_with(dynamic: Dynamic) -> Arc<Registry> {
    let sources = vec![(
        "js/util.js".to_string(),
        "export function double(n){ return n * 2; }\n".to_string(),
    )];
    let compiled = js2rust_bridge::compile::compile_sources_with_aliases(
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
    Arc::new(Registry::parse_with_dynamic(bytes, dynamic).expect("解析容器"))
}

#[test]
fn evicted_script_self_heals_on_the_next_call() {
    // 预算只装得下一条：登记 b 会把 a 顶掉。
    let dynamic = Dynamic::with_budgets(1, 64 * 1024, 16 * 1024 * 1024);
    dynamic.set_source_provider(|name| match name {
        "dyn/a.js" => Some("export function route(){ return 1; }\n".to_string()),
        "dyn/b.js" => Some("export function route(){ return 2; }\n".to_string()),
        _ => None,
    });
    let registry = registry_with(dynamic.clone());

    dynamic
        .define(
            &registry,
            "dyn/a.js",
            "export function route(){ return 1; }\n",
        )
        .expect("登记 a");
    dynamic
        .define(
            &registry,
            "dyn/b.js",
            "export function route(){ return 2; }\n",
        )
        .expect("登记 b");
    assert!(dynamic.get("dyn/a.js").is_none(), "a 应已被淘汰");

    let runtime = rquickjs::Runtime::new().expect("运行期");
    let context = rquickjs::Context::full(&runtime).expect("上下文");
    registry.install(&runtime);

    // 业务侧就这一次 call —— 补编发生在库里，不需要 catch MissingScript 再重试。
    let out: i64 = context
        .with(|ctx| registry.call(&ctx, "dyn/a.js", "route", ()))
        .expect("被淘汰的脚本应当自愈");
    assert_eq!(out, 1);
    assert!(dynamic.get("dyn/a.js").is_some(), "自愈后应回到表里");
    assert!(
        dynamic.get("dyn/b.js").is_none(),
        "预算只装一条，b 被顶掉才合理"
    );

    // 再来一次，走的是已补好的字节码，不再问来源。
    let again: i64 = context
        .with(|ctx| registry.call(&ctx, "dyn/a.js", "route", ()))
        .expect("再调");
    assert_eq!(again, 1);
}

#[test]
fn unknown_name_still_reports_missing_script() {
    let dynamic = Dynamic::new();
    // 来源只认得 dyn/known.js，别的名字回 None。
    dynamic.set_source_provider(|name| {
        (name == "dyn/known.js").then(|| "export function route(){ return 1; }\n".to_string())
    });
    let registry = registry_with(dynamic.clone());
    let runtime = rquickjs::Runtime::new().expect("运行期");
    let context = rquickjs::Context::full(&runtime).expect("上下文");
    registry.install(&runtime);

    let err = context
        .with(|ctx| registry.call::<_, i64>(&ctx, "dyn/other.js", "route", ()))
        .expect_err("来源说没有，就必须报 MissingScript");
    assert!(
        matches!(&err, CallError::MissingScript(name) if name == "dyn/other.js"),
        "{err}"
    );
    assert!(dynamic.is_empty());
}

#[test]
fn broken_source_from_provider_surfaces_a_refill_error() {
    let dynamic = Dynamic::new();
    dynamic.set_source_provider(|_| Some("export function route( { ;\n".to_string()));
    let registry = registry_with(dynamic.clone());
    let runtime = rquickjs::Runtime::new().expect("运行期");
    let context = rquickjs::Context::full(&runtime).expect("上下文");
    registry.install(&runtime);

    let err = context
        .with(|ctx| registry.call::<_, i64>(&ctx, "dyn/broken.js", "route", ()))
        .expect_err("源码编不过要如实报");
    match err {
        CallError::Refill { name, error } => {
            assert_eq!(name, "dyn/broken.js");
            assert!(format!("{error}").contains("dyn/broken.js"), "{error}");
        }
        other => panic!("期望 Refill，得到 {other}"),
    }
    assert!(dynamic.is_empty(), "编不过的不该留在表里");
}

#[test]
fn static_entries_never_go_through_the_provider() {
    let dynamic = Dynamic::new();
    dynamic.set_source_provider(|_| panic!("静态条目不该问来源"));
    let registry = registry_with(dynamic);
    let runtime = rquickjs::Runtime::new().expect("运行期");
    let context = rquickjs::Context::full(&runtime).expect("上下文");
    registry.install(&runtime);
    let out: i64 = context
        .with(|ctx| registry.call(&ctx, "js/util.js", "double", (21,)))
        .expect("静态条目照常调");
    assert_eq!(out, 42);
}
