//! 公开面的可移植性与错误类型契约。
//!
//! 两条都不是「功能」，但都是调用方真正依赖的东西：
//!
//! 1. `Registry` / `Dynamic` 必须 `Send + Sync`（宿主会把它们放进 `Arc` 跨请求、跨线程共享；
//!    一旦哪个字段不是，业务侧编译到一半才发现）；
//! 2. 所有对外错误类型都必须 `std::error::Error + Send + Sync + 'static`（能塞进
//!    `anyhow`/`Box<dyn Error>`、能跨 `await` 存活）。

use js2rust_bridge::{
    BundleError, CallError, ContractError, DefineError, Dynamic, InstallError, Registry,
};

fn assert_send_sync<T: Send + Sync + 'static>() {}

fn assert_error<T: std::error::Error + Send + Sync + 'static>() {}

#[test]
fn handles_are_send_and_sync() {
    assert_send_sync::<Registry>();
    assert_send_sync::<Dynamic>();
}

#[test]
fn error_types_are_std_errors() {
    assert_error::<CallError>();
    assert_error::<DefineError>();
    assert_error::<BundleError>();
    assert_error::<ContractError>();
    assert_error::<InstallError>();
}

#[test]
fn error_display_is_non_empty_and_not_a_variant_name() {
    let samples: Vec<Box<dyn std::error::Error>> = vec![
        Box::new(CallError::MissingScript("routes/118.js".into())),
        Box::new(CallError::MissingExport {
            script: "routes/118.js".into(),
            function: "route".into(),
            exports: vec!["main".into()],
        }),
        Box::new(CallError::NotCallable {
            script: "routes/118.js".into(),
            function: "main".into(),
        }),
        Box::new(CallError::Pending("导出函数")),
        Box::new(CallError::Refill {
            name: "dyn/a.js".into(),
            error: DefineError::Compile("语法错".into()),
        }),
        Box::new(DefineError::NameTaken {
            name: "js/util.js".into(),
        }),
        Box::new(DefineError::Budget {
            name: "dyn/big.js".into(),
            bytes: 17,
            limit: 16,
        }),
        Box::new(DefineError::AlreadyRegistered {
            name: "dyn/a.js".into(),
        }),
    ];
    for err in samples {
        let text = err.to_string();
        assert!(!text.trim().is_empty(), "空消息：{err:?}");
        assert!(
            !text.contains("MissingScript") && !text.contains("AlreadyRegistered"),
            "把变体名漏给业务了：{text}"
        );
    }
}
