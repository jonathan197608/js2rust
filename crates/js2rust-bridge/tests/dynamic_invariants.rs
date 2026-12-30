//! 动态表的两个不变量，靠并发与「退化配置」压出来：
//!
//! 1. **总预算永不越界**：8 个线程各登记 40 条、`max_total` 只够放几条，跑完仍须
//!    `total_bytes() <= max_total`（淘汰必须赶在超之前，而不是事后补删）；
//! 2. **一次调用最多自愈一次**：`max_entries = 1` 时 A/B 互相挤掉，
//!    `call` 里只许补编一次、不许在库内循环重试（否则请求会被自己的重试拖死）。

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use js2rust_bridge::Registry;
use js2rust_bridge::bundle::{self, EntryData};
use js2rust_bridge::dynamic::Dynamic;

fn container() -> &'static [u8] {
    let sources = vec![(
        "js/util.js".to_string(),
        "export function noop(){ return 1; }\n".to_string(),
    )];
    let compiled = js2rust_bridge::compile::compile_sources(&sources, true, false).expect("编译");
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

#[test]
fn total_budget_is_never_exceeded_under_concurrency() {
    // 一条动态脚本的字节码约几 KB；`max_total` 定成 4 KiB，让淘汰一直在发生。
    let dynamic = Dynamic::with_budgets(64, 64 * 1024, 4 * 1024);
    let registry =
        Arc::new(Registry::parse_with_dynamic(container(), dynamic.clone()).expect("解析容器"));
    let mut handles = Vec::new();
    for thread in 0..8 {
        let dynamic = dynamic.clone();
        let registry = Arc::clone(&registry);
        handles.push(std::thread::spawn(move || {
            for index in 0..40 {
                let name = format!("dyn/t{thread}-{index}.js");
                let source = format!("export function value(){{ return {index}; }}\n");
                match dynamic.define(&registry, &name, &source) {
                    Ok(()) => {}
                    // 单条比整表预算还大、或总预算里腾不出位置，都是正当拒绝。
                    Err(js2rust_bridge::DefineError::Budget { .. }) => {}
                    Err(other) => panic!("不该出现的登记错误：{other}"),
                }
                assert!(
                    dynamic.total_bytes() <= 4 * 1024,
                    "总预算越界：{} B",
                    dynamic.total_bytes()
                );
            }
        }));
    }
    for handle in handles {
        handle.join().expect("线程不能 panic");
    }
    assert!(dynamic.len() <= 64, "条数也要守住");
    assert!(dynamic.total_bytes() <= 4 * 1024);
}

#[test]
fn one_call_refills_at_most_once() {
    let dynamic = Dynamic::with_budgets(1, 64 * 1024, 1024 * 1024);
    let registry =
        Arc::new(Registry::parse_with_dynamic(container(), dynamic.clone()).expect("解析容器"));
    let provider_calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&provider_calls);
    dynamic.set_source_provider(move |name: &str| {
        counter.fetch_add(1, Ordering::SeqCst);
        name.starts_with("dyn/").then(|| {
            let index = name
                .trim_start_matches("dyn/")
                .trim_end_matches(".js")
                .len();
            format!("export function value(){{ return {index}; }}\n")
        })
    });

    let runtime = rquickjs::Runtime::new().expect("运行期");
    registry.install(&runtime);
    let context = rquickjs::Context::full(&runtime).expect("上下文");

    // A、B 交替调用：每次都会把对方挤掉，于是每次恰好补编一次。
    for round in 0..6 {
        let name = if round % 2 == 0 {
            "dyn/a.js"
        } else {
            "dyn/b.js"
        };
        let before = provider_calls.load(Ordering::SeqCst);
        let out: i64 = context
            .with(|ctx| registry.call(&ctx, name, "value", ()))
            .expect("自愈后要能调到");
        assert_eq!(out, 1);
        let used = provider_calls.load(Ordering::SeqCst) - before;
        assert_eq!(used, 1, "一次调用只许问一次来源（实际 {used} 次）：{name}");
    }
    assert_eq!(dynamic.len(), 1, "max_entries=1 时表里就是一条");
}
