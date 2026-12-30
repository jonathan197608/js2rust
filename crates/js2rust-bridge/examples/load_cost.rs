//! 加载/调用成本对照（不是测试，是量尺）。
//!
//! 三种走法，同一份脚本、同一个导出，只有「什么时候付什么代价」不同：
//!
//! 1. `fresh`：旧宿主的形态——每次调用新建 `Runtime` + `Context` + `install` + 求值 + 调；
//! 2. `first`：共享运行期上的**第一次**调用（含模块加载 + 模块体求值）；
//! 3. `cached`：共享运行期上的**后续**调用（走运行期模块表，只有函数调用本身）。
//!
//! 另外量一下「旧实现」的等价成本：每调一次 `Module::load` + `eval`（`Registry::call`
//! 在 0.20.5 之前就是这么做的，不带缓存）。
//!
//! ```text
//! cargo run --release -p js2rust-bridge --example load_cost
//! cargo run --release -p js2rust-bridge --example load_cost -- <某个 .jshb>
//! ```

use std::time::Instant;

use js2rust_bridge::bundle::{EntryData, FLAG_STRIP_SOURCE};
use js2rust_bridge::{compile, install};

/// 造一份「像真路由」的脚本：若干 helper + 一个导出，体量按 `helpers` 控制。
fn route_source(helpers: usize) -> String {
    let mut text = String::from("let acc = 0;\n");
    for index in 0..helpers {
        text.push_str(&format!(
            "function helper{index}(n) {{ return n + {index} + acc; }}\n"
        ));
    }
    text.push_str("export function main(n) {\n  let r = n;\n");
    for index in 0..helpers {
        text.push_str(&format!("  r = helper{index}(r) % 1000003;\n"));
    }
    text.push_str("  acc = (acc + 1) % 7;\n  return r;\n}\n");
    text
}

fn build_bundle(sources: Vec<(String, String)>) -> &'static [u8] {
    let compiled = compile::compile_sources(&sources, true, false).expect("编译字节码");
    let entries: Vec<EntryData> = compiled
        .into_iter()
        .map(|(name, qbc)| EntryData {
            name,
            qbc,
            exports: Vec::new(),
        })
        .collect();
    Box::leak(js2rust_bridge::bundle::write(&entries, FLAG_STRIP_SOURCE).into_boxed_slice())
}

/// 旧实现：每调一次都 `Module::load` + `eval`，不走运行期模块表。
fn legacy_call(runtime: &rquickjs::Runtime, qbc: &'static [u8], rounds: usize) -> f64 {
    let context = rquickjs::Context::full(runtime).expect("上下文");
    let start = Instant::now();
    context.with(|ctx| {
        for _ in 0..rounds {
            let module = unsafe { rquickjs::Module::load(ctx.clone(), qbc) }.expect("load");
            let (module, promise) = module.eval().expect("eval");
            let _: rquickjs::Value = promise.finish().expect("模块体");
            let namespace = module.namespace().expect("命名空间");
            let func: rquickjs::Function = namespace.get("main").expect("取导出");
            let _: rquickjs::Value = func.call((1,)).expect("调导出");
        }
    });
    start.elapsed().as_secs_f64() * 1e3 / rounds as f64
}

fn main() {
    let arg = std::env::args().nth(1);
    let real = arg.is_some();
    let (label, bytes, script) = match arg {
        Some(path) => {
            let bytes: &'static [u8] =
                Box::leak(std::fs::read(&path).expect("读容器").into_boxed_slice());
            let bundle = js2rust_bridge::Bundle::parse(bytes).expect("解析容器");
            // 真实语料的模块体一跑就要宿主函数（gql/load/…）。这里没法把整个宿主搬进来，
            // 所以按字节码从大到小试：挑**模块体自己能跑完**的那条来量「加载 + 求值」成本。
            let mut candidates: Vec<&str> = bundle.entries.iter().map(|e| e.name).collect();
            candidates
                .sort_by_key(|name| std::cmp::Reverse(bundle.find(name).expect("条目").qbc.len()));
            let probe_runtime = rquickjs::Runtime::new().expect("运行期");
            install(&probe_runtime, bytes).expect("装容器");
            let probe_ctx = rquickjs::Context::full(&probe_runtime).expect("上下文");
            let script = probe_ctx
                .with(|ctx| {
                    candidates.into_iter().find(|name| {
                        let Ok(promise) = rquickjs::Module::import(&ctx, *name) else {
                            return false;
                        };
                        promise.finish::<rquickjs::Value>().is_ok()
                    })
                })
                .expect("容器里没有能独立求值的脚本")
                .to_string();
            println!(
                "（该条字节码 {} KB，且不含宿主调用）",
                bundle.find(&script).expect("条目").qbc.len() / 1024
            );
            (format!("真实容器 {path}"), bytes, script)
        }
        None => {
            let source = route_source(120);
            let qbc_bytes = source.len();
            println!("合成脚本：{} 字节源码（≈ 120 个 helper）", qbc_bytes);
            (
                "合成脚本".to_string(),
                build_bundle(vec![("routes/hot.js".to_string(), source)]),
                "routes/hot.js".to_string(),
            )
        }
    };
    println!("=== {label}，脚本 {script} ===\n");

    if real {
        // 真实容器只看「加载 + 求值」：那条脚本的 `main` 要宿主函数（gql/load/…），
        // 这个量尺里没有整个宿主，所以不调导出。
        let rounds = 20;
        let start = Instant::now();
        for _ in 0..rounds {
            let runtime = rquickjs::Runtime::new().expect("运行期");
            install(&runtime, bytes).expect("装容器");
            let context = rquickjs::Context::full(&runtime).expect("上下文");
            context.with(|ctx| {
                let promise = rquickjs::Module::import(&ctx, script.as_str()).expect("import");
                let _: rquickjs::Value = promise.finish().expect("模块体");
            });
        }
        let fresh = start.elapsed().as_secs_f64() * 1e3 / rounds as f64;

        let runtime = rquickjs::Runtime::new().expect("运行期");
        install(&runtime, bytes).expect("装容器");
        let context = rquickjs::Context::full(&runtime).expect("上下文");
        let rounds = 2000;
        let (first, cached) = context.with(|ctx| {
            let start = Instant::now();
            let promise = rquickjs::Module::import(&ctx, script.as_str()).expect("import");
            let _: rquickjs::Value = promise.finish().expect("模块体");
            let first = start.elapsed().as_secs_f64() * 1e3;
            let start = Instant::now();
            for _ in 0..rounds {
                let promise = rquickjs::Module::import(&ctx, script.as_str()).expect("import");
                let _: rquickjs::Value = promise.finish().expect("模块体");
            }
            (first, start.elapsed().as_secs_f64() * 1e3 / rounds as f64)
        });

        let qbc = registry_entry(bytes, &script);
        let legacy_rounds = 200;
        let legacy_runtime = rquickjs::Runtime::new().expect("运行期");
        // 旧实现也要宿主先 `install`（模块里的 import 得有人解析），否则 load 就失败。
        install(&legacy_runtime, bytes).expect("装容器");
        let legacy_context = rquickjs::Context::full(&legacy_runtime).expect("上下文");
        let legacy_start = Instant::now();
        legacy_context.with(|ctx| {
            for _ in 0..legacy_rounds {
                let module = unsafe { rquickjs::Module::load(ctx.clone(), qbc) }.expect("load");
                let (_module, promise) = module.eval().expect("eval");
                let _: rquickjs::Value = promise.finish().expect("模块体");
            }
        });
        let legacy = legacy_start.elapsed().as_secs_f64() * 1e3 / legacy_rounds as f64;

        println!("每次新建运行期（含 install + 求值） : {fresh:8.3} ms/次");
        println!("共享运行期·第一次（加载+求值）      : {first:8.3} ms/次");
        println!("共享运行期·后续（走模块表）        : {cached:8.3} ms/次");
        println!("旧实现（每调 load+eval，无缓存）    : {legacy:8.3} ms/次");
        println!("\n后续相对旧实现：{:.0}× 快", legacy / cached);
        println!("共享相对每次新建：{:.0}× 快", fresh / cached);
        return;
    }

    // 1. 旧宿主形态：每调用新建运行期（含 install）
    let rounds = 20;
    let start = Instant::now();
    for _ in 0..rounds {
        let runtime = rquickjs::Runtime::new().expect("运行期");
        let registry = install(&runtime, bytes).expect("装容器");
        let context = rquickjs::Context::full(&runtime).expect("上下文");
        context.with(|ctx| {
            let _: rquickjs::Value = registry.call(&ctx, &script, "main", (1,)).expect("调");
        });
    }
    let fresh = start.elapsed().as_secs_f64() * 1e3 / rounds as f64;

    // 2/3. 共享运行期：第一次 vs 后续
    let runtime = rquickjs::Runtime::new().expect("运行期");
    let registry = install(&runtime, bytes).expect("装容器");
    let context = rquickjs::Context::full(&runtime).expect("上下文");
    let rounds = 2000;
    let (first, cached) = context.with(|ctx| {
        let start = Instant::now();
        let _: rquickjs::Value = registry.call(&ctx, &script, "main", (1,)).expect("第一次");
        let first = start.elapsed().as_secs_f64() * 1e3;
        let start = Instant::now();
        for _ in 0..rounds {
            let _: rquickjs::Value = registry.call(&ctx, &script, "main", (1,)).expect("后续");
        }
        (first, start.elapsed().as_secs_f64() * 1e3 / rounds as f64)
    });

    // 4. 旧实现等价成本：每调一次 Module::load + eval（同容器同一脚本）
    let qbc = registry_entry(bytes, &script);
    let legacy_rounds = 500;
    let legacy_runtime = rquickjs::Runtime::new().expect("运行期");
    let legacy = legacy_call(&legacy_runtime, qbc, legacy_rounds);

    println!("每次新建运行期（含 install + 求值） : {fresh:8.3} ms/次");
    println!("共享运行期·第一次（加载+求值）      : {first:8.3} ms/次");
    println!("共享运行期·后续（走模块表）        : {cached:8.3} ms/次");
    println!("旧实现（每调 load+eval，无缓存）    : {legacy:8.3} ms/次");
    println!("\n后续调用相对旧实现：{:.0}× 快", legacy / cached);
    println!("共享相对每次新建：{:.0}× 快", fresh / cached);
}

/// 从容器里取一条的字节码（旧实现对照用）。
fn registry_entry(bytes: &'static [u8], script: &str) -> &'static [u8] {
    let bundle = js2rust_bridge::Bundle::parse(bytes).expect("解析");
    let entry = bundle.find(script).expect("脚本");
    entry.qbc
}
