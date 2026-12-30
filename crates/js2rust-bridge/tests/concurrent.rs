//! 并发形态的验收：`Registry` + `Dynamic` 是**跨线程共享**的（生产里每请求一个
//! 运行期、多个 worker 共用一个容器），所以两件事必须成立：
//!
//! 1. 同一份 `Registry` 被 N 个线程各自装进自己的运行期，互不串台；
//! 2. 多个线程同时 `Dynamic::define` 不同脚本，全部成功、一个不丢。
//!
//! 反过来「共享运行期、只换上下文」那条路**故意不支持**：请求级 `task_local`
//! 会跨请求串（实测 req-a 读到 req-b），所以共享的粒度是容器，不是运行期。

use std::sync::Arc;

use js2rust_bridge::Registry;
use js2rust_bridge::bundle::{self, EntryData};
use js2rust_bridge::dynamic::Dynamic;

/// 静态条目 `js/util.js` + 别名 `UtilPub`，再挂一个空动态表。
fn shared_registry(dynamic: Dynamic) -> Arc<Registry> {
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
fn one_container_shared_by_many_threads_does_not_cross_talk() {
    let registry = shared_registry(Dynamic::new());

    let mut handles = Vec::new();
    for thread in 0..8u64 {
        let registry = Arc::clone(&registry);
        handles.push(std::thread::spawn(move || {
            // 每线程 25 轮、每轮一个新运行期（= 生产里每请求一个运行期的形状）。
            for round in 0..25u64 {
                let runtime = rquickjs::Runtime::new().expect("运行期");
                let context = rquickjs::Context::full(&runtime).expect("上下文");
                registry.install(&runtime);
                let input = thread * 1000 + round;
                let out: u64 = context
                    .with(|ctx| registry.call(&ctx, "js/util.js", "double", (input,)))
                    .expect("调 double");
                assert_eq!(out, input * 2, "线程 {thread} 第 {round} 轮串台");
            }
        }));
    }
    for handle in handles {
        handle.join().expect("线程不能 panic");
    }
}

#[test]
fn concurrent_define_registers_every_script() {
    let dynamic = Dynamic::new();
    let registry = shared_registry(dynamic.clone());

    let mut handles = Vec::new();
    for thread in 0..4u64 {
        let dynamic = dynamic.clone();
        let registry = Arc::clone(&registry);
        handles.push(std::thread::spawn(move || {
            for index in 0..5u64 {
                let name = format!("dyn/t{thread}-{index}.js");
                let source =
                    format!("export function route(){{ return {thread} * 10 + {index}; }}\n");
                dynamic
                    .define(&registry, &name, &source)
                    .unwrap_or_else(|err| panic!("登记 {name} 失败：{err}"));
            }
        }));
    }
    for handle in handles {
        handle.join().expect("线程不能 panic");
    }
    assert_eq!(dynamic.len(), 20, "20 个脚本一个都不能丢");

    // 登记完就能在自己的运行期里调到。
    let runtime = rquickjs::Runtime::new().expect("运行期");
    let context = rquickjs::Context::full(&runtime).expect("上下文");
    registry.install(&runtime);
    let out: u64 = context
        .with(|ctx| registry.call(&ctx, "dyn/t3-4.js", "route", ()))
        .expect("调动态脚本");
    assert_eq!(out, 34);
}

/// 同一个运行期上重复 `install` 不能把装载器搞坏：业务侧很容易在建好运行期之后
/// 又走一遍初始化路径。契约是「后一次覆盖前一次」，import 照旧可用。
#[test]
fn install_twice_on_same_runtime_keeps_working() {
    let registry = shared_registry(Dynamic::new());
    let runtime = rquickjs::Runtime::new().expect("运行期");
    registry.install(&runtime);
    registry.install(&runtime);
    let context = rquickjs::Context::full(&runtime).expect("上下文");
    let out: u64 = context
        .with(|ctx| registry.call(&ctx, "js/util.js", "double", (21u64,)))
        .expect("装两遍之后 import 仍然可用");
    assert_eq!(out, 42);
}
