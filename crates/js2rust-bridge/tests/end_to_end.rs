//! 端到端：源码 → 字节码 → 容器 → 装进 rquickjs → 调导出。
//!
//! 这个测试是 M1 的验收：它同时证明了四件事——
//!
//! 1. 生成期编译**不执行** JS（[`compile::to_bytecode`] 只做 `Module::declare` + `write`）；
//! 2. 字节码能被运行期读回来（`Module::load`）；
//! 3. 跨文件 `import` 走容器而不是磁盘（`../js/util.js` 命中容器条目）；
//! 4. `async` 导出里 `await` 同步宿主函数可以被就地驱动到完成。

use js2rust_bridge::bundle::{EntryData, FLAG_STRIP_SOURCE};
use js2rust_bridge::{CallError, Registry, compile, install};

const UTIL: &str = r#"
export function double(n) { return n * 2; }
export const tag = "util";
"#;

const ROUTE: &str = r#"
import { double, tag } from "../js/util.js";

export async function main(n) {
  const got = await host_add(n, 7);
  return double(got) + tag.length;
}

export function sync(n) {
  return double(n);
}
"#;

fn bundle_bytes() -> &'static [u8] {
    let sources = vec![
        ("js/util.js".to_string(), UTIL.to_string()),
        ("routes/demo.js".to_string(), ROUTE.to_string()),
    ];
    let compiled = compile::compile_sources(&sources, true, false).expect("编译字节码");
    let entries: Vec<EntryData> = compiled
        .into_iter()
        .map(|(name, qbc)| EntryData {
            name,
            qbc,
            exports: Vec::new(),
        })
        .collect();
    let bytes = js2rust_bridge::bundle::write(&entries, FLAG_STRIP_SOURCE);
    Box::leak(bytes.into_boxed_slice())
}

fn harness() -> (rquickjs::Runtime, rquickjs::Context) {
    let runtime = rquickjs::Runtime::new().expect("运行期");
    let context = rquickjs::Context::full(&runtime).expect("上下文");
    // 宿主函数：同步返回结果，这正是宿主项目的真实形态。
    context.with(|ctx| {
        ctx.globals()
            .set(
                "host_add",
                rquickjs::function::Func::from(|a: i32, b: i32| -> i32 { a + b }),
            )
            .expect("注册宿主函数");
    });
    (runtime, context)
}

#[test]
fn async_export_with_cross_file_import_runs_from_bytecode() {
    let (runtime, context) = harness();
    let registry = install(&runtime, bundle_bytes()).expect("装容器");
    assert!(registry.has("routes/demo.js"));
    assert!(registry.has("js/util.js"));

    context.with(|ctx| {
        // main(5) = double(5 + 7) + "util".len = 24 + 4 = 28
        let out: i64 = registry
            .call(&ctx, "routes/demo.js", "main", (5,))
            .expect("调用 main");
        assert_eq!(out, 28);

        // 同步导出同一套路径也走得通
        let sync: i64 = registry
            .call(&ctx, "routes/demo.js", "sync", (21,))
            .expect("调用 sync");
        assert_eq!(sync, 42);

        // 库脚本单独调也可以
        let doubled: i64 = registry
            .call(&ctx, "js/util.js", "double", (8,))
            .expect("调用 double");
        assert_eq!(doubled, 16);
    });
}

#[test]
fn missing_script_and_missing_export_are_explicit() {
    let (runtime, context) = harness();
    let registry = install(&runtime, bundle_bytes()).expect("装容器");
    context.with(|ctx| {
        let err = registry
            .call::<_, i64>(&ctx, "routes/nope.js", "main", ())
            .expect_err("没有这个脚本");
        assert_eq!(err, CallError::MissingScript("routes/nope.js".to_string()));

        match registry.call::<_, i64>(&ctx, "routes/demo.js", "nope", ()) {
            Err(CallError::MissingExport {
                script,
                function,
                exports,
            }) => {
                assert_eq!(script, "routes/demo.js");
                assert_eq!(function, "nope");
                // 导出名取自求值后的活命名空间（容器里的导出表是空的，不能拿它报）。
                assert!(
                    exports.contains(&"main".to_string()) && exports.contains(&"sync".to_string()),
                    "必须列出真实导出：{exports:?}"
                );
            }
            other => panic!("应为 MissingExport，实得 {other:?}"),
        }

        // 导出存在但不是函数：不能报成「没有这个导出」。
        match registry.call::<_, i64>(&ctx, "js/util.js", "tag", ()) {
            Err(CallError::NotCallable { script, function }) => {
                assert_eq!(script, "js/util.js");
                assert_eq!(function, "tag");
            }
            other => panic!("应为 NotCallable，实得 {other:?}"),
        }
    });
}

#[test]
fn engine_mismatch_is_caught_before_any_eval() {
    let mut bytes = bundle_bytes().to_vec();
    // 容器头：magic4 + fmt2 + flags2 = 8 字节，指纹从第 8 字节起
    bytes[10] ^= 0xFF;
    let leaked: &'static [u8] = Box::leak(bytes.into_boxed_slice());
    match Registry::parse(leaked) {
        Err(js2rust_bridge::InstallError::Bundle(err)) => {
            assert!(
                err.to_string().contains("引擎指纹不符"),
                "错误要说人话：{err}"
            );
        }
        other => panic!("应为引擎指纹不符，实得 {other:?}"),
    }
}

#[test]
fn runtime_error_from_host_function_surfaces_as_js_exception() {
    let (runtime, context) = harness();
    let registry = install(&runtime, bundle_bytes()).expect("装容器");
    context.with(|ctx| {
        // 传字符串给只收 number 的宿主函数：QuickJS 会把异常抛出来
        let err = registry
            .call::<_, i64>(&ctx, "routes/demo.js", "main", ("x",))
            .expect_err("类型不对必须失败");
        match err {
            CallError::Js(text) => assert!(!text.is_empty(), "异常文本不能为空"),
            other => panic!("应为 JS 异常，实得 {other:?}"),
        }
    });
}

/// 业务里最常见的写法是 `throw "字符串"`（不是 `new Error`）。早期实现会把它渲染成
/// 「JS 异常（无 exception 对象）」，等于把原文丢掉；这里钉住「原文必须出来」。
#[test]
fn thrown_non_error_value_keeps_its_text() {
    let sources = vec![(
        "routes/throw.js".to_string(),
        "export function main(){ throw \"审批单不存在\"; }\n".to_string(),
    )];
    let compiled = compile::compile_sources(&sources, true, false).expect("编译字节码");
    let entries: Vec<EntryData> = compiled
        .into_iter()
        .map(|(name, qbc)| EntryData {
            name,
            qbc,
            exports: Vec::new(),
        })
        .collect();
    let bytes: &'static [u8] =
        Box::leak(js2rust_bridge::bundle::write(&entries, FLAG_STRIP_SOURCE).into_boxed_slice());

    let runtime = rquickjs::Runtime::new().expect("运行期");
    let registry = install(&runtime, bytes).expect("装容器");
    let context = rquickjs::Context::full(&runtime).expect("上下文");
    context.with(|ctx| {
        let err = registry
            .call::<_, i64>(&ctx, "routes/throw.js", "main", ())
            .expect_err("抛了就必须失败");
        match err {
            CallError::Js(text) => {
                assert!(text.contains("审批单不存在"), "抛出的原文不能丢：{text}")
            }
            other => panic!("应为 JS 异常，实得 {other:?}"),
        }
    });
}
/// 实测钉住的语义（两条，缺一不可）：
///
/// 1. **同一个上下文**里，同一脚本的模块体只求值一次 —— 模块级 `let n = 0` 跨 `call`
///    保留，两次 `bump()` 返回 1、2；
/// 2. **换一个上下文**（哪怕还挂在同一个运行期上），模块体重新求值 —— 新上下文第一次
///    `bump()` 又回到 1。
///
/// 第 2 条是关键：业务侧「运行期常驻 + 每请求新建上下文」是安全的（状态不串请求），
/// 而「共用上下文」不安全。想跨调用共享状态，放到宿主侧（Rust）里。
#[test]
fn module_state_is_per_context() {
    let sources = vec![(
        "js/counter.js".to_string(),
        "let n = 0;\nexport function bump(){ return ++n; }\n".to_string(),
    )];
    let compiled = compile::compile_sources(&sources, true, false).expect("编译字节码");
    let entries: Vec<EntryData> = compiled
        .into_iter()
        .map(|(name, qbc)| EntryData {
            name,
            qbc,
            exports: Vec::new(),
        })
        .collect();
    let bytes: &'static [u8] =
        Box::leak(js2rust_bridge::bundle::write(&entries, FLAG_STRIP_SOURCE).into_boxed_slice());

    let runtime = rquickjs::Runtime::new().expect("运行期");
    let registry = install(&runtime, bytes).expect("装容器");
    let context = rquickjs::Context::full(&runtime).expect("上下文");
    context.with(|ctx| {
        let first: i64 = registry
            .call(&ctx, "js/counter.js", "bump", ())
            .expect("第一次");
        let second: i64 = registry
            .call(&ctx, "js/counter.js", "bump", ())
            .expect("第二次");
        assert_eq!(first, 1);
        assert_eq!(
            second, 2,
            "同一上下文里模块体只求值一次：模块级状态跨调用保留（{first} / {second}）"
        );
    });

    let fresh = rquickjs::Context::full(&runtime).expect("新上下文");
    fresh.with(|ctx| {
        let first: i64 = registry
            .call(&ctx, "js/counter.js", "bump", ())
            .expect("新上下文第一次");
        assert_eq!(first, 1, "新上下文必须从干净的模块状态开始，实际 {first}");
    });
}
