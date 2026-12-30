//! 生成期：把 JS 源码编成 QuickJS 字节码（**不执行**）。
//!
//! 这里是全仓唯一一处「源码 → 字节码」的实现，生成期（`js2rust` 的 build.rs / `cargo
//! js2rust bundle`）与运行期（引擎指纹探针）都走它，避免两份 WriteOptions 悄悄跑偏。
//!
//! 关键点一：`Module::declare` 只做编译，返回的是未求值模块；`write` 对未求值模块同样有效
//! （rquickjs 自己的 `loader::Compile` 就是这么干的）。所以生成期**不会执行任何业务 JS**——
//! 语料里有顶层副作用也不会在构建机上跑起来。
//!
//! 关键点二：QuickJS 在**编译**阶段就要解析 `import`（不装 loader，`Module::declare` 直接
//! 抛 `could not load module`）。所以这里给编译期装一个「内存源码解析器」：
//! 语料里谁 import 谁，全都从传入的源码表里取，**不读磁盘、不执行**。也因此必须整批编，
//! 单文件编不出带 import 的模块。
//!
//! 字节码与引擎强绑定（BC 格式、指针宽度、端序、编译开关），所以：
//!
//! - 只进 `OUT_DIR`，不入库、不进发布包；
//! - 容器头里写引擎指纹，运行期 [`crate::Bundle::verify_engine`] 先比指纹再读字节码。

use std::collections::HashMap;

use relative_path::RelativePath;
use rquickjs::loader::{ImportAttributes, Loader, Resolver};
use rquickjs::{
    Context, Ctx, Error as JsError, Module, Runtime, WriteOptions, WriteOptionsEndianness,
};

/// 引擎探针源码：内容无关紧要，只要**固定**。
///
/// 它的字节码被拿去算引擎指纹——同一台引擎编出来字节一致，换引擎/换架构/换格式就变。
/// 用一段极小的 ESM（含导出、字符串、数字、函数），让指纹同时覆盖模块字节码头、
/// 常量池编码与函数字节码。
pub const CANARY_SOURCE: &str = r#"export const canary = 0x9e3779b1;
export const label = "js2rust-canary";
export function probe(n) { return n + canary; }
"#;

/// 引擎探针的脚本名。
pub const CANARY_NAME: &str = "js2rust-canary.js";

/// 字节码写选项：**固定值**，与 `[bundle].strip_source/strip_debug` 无关。
///
/// 这两个开关只影响字节码里带不带源码/行号，不影响格式；指纹必须与用户配置无关，
/// 否则「同一引擎、不同配置」会被判成两个引擎。
pub fn canary_write_options() -> WriteOptions {
    write_options(true, false)
}

/// 运行期登记**动态脚本**时用的写选项：源码与行号都留着。
///
/// 静态语料由 `[bundle].strip_source/strip_debug` 决定；动态脚本不一样——它由人在页面上
/// 现写，报错必须能指到 `dyn/x.js:12`，strip 掉就只剩字节码偏移，写脚本的人看不懂。
pub fn runtime_write_options() -> WriteOptions {
    write_options(false, false)
}

/// 批量编译：`sources` 是 `(脚本名, 源码)`，名字用相对语料根的路径（`routes/demo.js`）。
///
/// 返回顺序与输入一致。失败信息带文件名与 JS 侧消息，构建期直接可读。
pub fn compile_sources(
    sources: &[(String, String)],
    strip_source: bool,
    strip_debug: bool,
) -> Result<Vec<(String, Vec<u8>)>, String> {
    compile_sources_with_aliases(sources, &[], strip_source, strip_debug)
}

/// 批量编译（带**裸模块名别名表**）。
///
/// `aliases` 是 `(裸模块名, 容器条目名)`，例如 `("SyncPub", "js/sync.js")`。语料里
/// `import { x } from "SyncPub"` 在 QuickJS 眼里模块名就是 `SyncPub`，不给映射表这里
/// 直接报 `语料里没有这个模块`。
pub fn compile_sources_with_aliases(
    sources: &[(String, String)],
    aliases: &[(String, String)],
    strip_source: bool,
    strip_debug: bool,
) -> Result<Vec<(String, Vec<u8>)>, String> {
    let runtime = Runtime::new().map_err(|err| format!("起 QuickJS 运行期失败：{err}"))?;
    let table: HashMap<String, String> = sources.iter().cloned().collect();
    if table.len() != sources.len() {
        // 同名两次 = 后一条静默覆盖前一条：容器里出现两个同名条目，运行期一定取错脚本。
        return Err("源码表里有重复的脚本名（容器条目名必须唯一）".to_string());
    }
    let alias_table: HashMap<String, String> = aliases.iter().cloned().collect();
    runtime.set_loader(
        SourceResolver {
            sources: table.clone(),
            aliases: alias_table.clone(),
        },
        SourceLoader { sources: table },
    );
    let context = Context::full(&runtime).map_err(|err| format!("建 JS 上下文失败：{err}"))?;

    let mut out = Vec::with_capacity(sources.len());
    context.with(|ctx| -> Result<(), String> {
        for (name, source) in sources {
            let module = Module::declare(ctx.clone(), name.clone(), source.clone())
                .map_err(|err| format!("{name} 编译失败：{}", describe(&ctx, err)))?;
            let bytecode = module
                .write(write_options(strip_source, strip_debug))
                .map_err(|err| format!("{name} 写字节码失败：{}", describe(&ctx, err)))?;
            out.push((name.clone(), bytecode));
        }
        Ok(())
    })?;
    Ok(out)
}

/// 只**编译**不写字节码：给门禁做「用运行期同一个编译器」的复核。
///
/// 与 [`compile_sources_with_aliases`] 共用同一套装载器与别名表，区别只有一处：
/// **不产出字节码**。因此它既能查「oxc 认、QuickJS 不认」的语法分歧，也能查
/// `import` 的模块名解析不到（别名表漏了、相对路径写错），又完全不执行脚本。
///
/// 返回值是失败清单 `(脚本名, 失败信息)`；空 `Vec` 表示全部通过。
pub fn check_sources_with_aliases(
    sources: &[(String, String)],
    aliases: &[(String, String)],
) -> Result<Vec<(String, String)>, String> {
    let runtime = Runtime::new().map_err(|err| format!("起 QuickJS 运行期失败：{err}"))?;
    let table: HashMap<String, String> = sources.iter().cloned().collect();
    if table.len() != sources.len() {
        return Err("源码表里有重复的脚本名（容器条目名必须唯一）".to_string());
    }
    let alias_table: HashMap<String, String> = aliases.iter().cloned().collect();
    runtime.set_loader(
        SourceResolver {
            sources: table.clone(),
            aliases: alias_table,
        },
        SourceLoader { sources: table },
    );
    let context = Context::full(&runtime).map_err(|err| format!("建 JS 上下文失败：{err}"))?;

    let mut failures: Vec<(String, String)> = Vec::new();
    context.with(|ctx| {
        for (name, source) in sources {
            if let Err(err) = Module::declare(ctx.clone(), name.clone(), source.clone()) {
                failures.push((name.clone(), describe(&ctx, err)));
            }
        }
    });
    Ok(failures)
}

/// 编一份**不带 import** 的源码（探针与单文件示例用）。
pub fn to_bytecode(
    name: &str,
    source: &str,
    strip_source: bool,
    strip_debug: bool,
) -> Result<Vec<u8>, String> {
    let mut compiled = compile_sources(
        &[(name.to_string(), source.to_string())],
        strip_source,
        strip_debug,
    )?;
    Ok(compiled.remove(0).1)
}

/// 引擎探针的字节码（指纹的原料）。
pub fn canary_bytecode() -> Result<Vec<u8>, String> {
    to_bytecode(CANARY_NAME, CANARY_SOURCE, true, false)
}

fn write_options(strip_source: bool, strip_debug: bool) -> WriteOptions {
    WriteOptions {
        endianness: WriteOptionsEndianness::Little,
        allow_shared_array_buffer: false,
        object_reference: false,
        strip_source,
        strip_debug,
    }
}

/// 编译期解析 `import`：先查裸名别名表，再按当前模块目录展开相对路径；只认源码表里的名字。
struct SourceResolver {
    sources: HashMap<String, String>,
    aliases: HashMap<String, String>,
}

impl Resolver for SourceResolver {
    fn resolve<'js>(
        &mut self,
        _ctx: &Ctx<'js>,
        base: &str,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> Result<String, JsError> {
        let path = if let Some(mapped) = self.aliases.get(name) {
            mapped.clone()
        } else {
            resolve(base, name)
        };
        if self.sources.contains_key(&path) {
            return Ok(path);
        }
        let hint = if self.aliases.contains_key(name) {
            format!("[alias] {name} = {path}：语料里没有 {path}（[corpus] glob 是否漏了它？）")
        } else {
            format!(
                "语料里没有这个模块（规范化后为 {path}）；[corpus] glob 是否漏了它？裸名要靠 [alias] 映射"
            )
        };
        Err(JsError::new_resolving_message(base, name, hint))
    }
}

/// 编译期加载：从源码表取源码再 `declare`，不执行。
struct SourceLoader {
    sources: HashMap<String, String>,
}

impl Loader for SourceLoader {
    fn load<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> Result<Module<'js>, JsError> {
        match self.sources.get(name) {
            Some(source) => Module::declare(ctx.clone(), name.to_string(), source.clone()),
            None => Err(JsError::new_loading(name)),
        }
    }
}

fn resolve(base: &str, name: &str) -> String {
    if name.starts_with('.') {
        let path = RelativePath::new(base);
        if let Some(dir) = path.parent() {
            return dir.join_normalized(name).to_string();
        }
    }
    name.to_string()
}

/// 把 `rquickjs::Error` 展开成人能读的一句话（与运行期共用 `render` 模块）。
fn describe(ctx: &Ctx<'_>, err: JsError) -> String {
    crate::render::describe(ctx, err)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compiles_with_cross_file_import_without_executing() {
        let sources = vec![
            (
                "js/util.js".to_string(),
                "export function double(n){ return n * 2; }\n".to_string(),
            ),
            (
                "routes/demo.js".to_string(),
                "import { double } from \"../js/util.js\";\n\
                 throw new Error(\"编译期不许执行我\");\n\
                 export function main(n){ return double(n); }\n"
                    .to_string(),
            ),
        ];
        // 顶层 `throw` 只会在求值时炸；编译期若执行了，这里就会失败。
        let compiled = compile_sources(&sources, true, false).expect("编译");
        assert_eq!(compiled.len(), 2);
        assert_eq!(compiled[1].0, "routes/demo.js");
        assert!(!compiled[1].1.is_empty());
    }

    #[test]
    fn missing_import_says_which_module_is_absent() {
        let sources = vec![(
            "routes/demo.js".to_string(),
            "import { x } from \"../js/nope.js\";\nexport const y = x;\n".to_string(),
        )];
        let err = compile_sources(&sources, true, false).expect_err("缺依赖必须失败");
        assert!(err.contains("js/nope.js"), "{err}");
        assert!(err.contains("[corpus]"), "错误要指向配置：{err}");
    }

    #[test]
    fn syntax_error_carries_file_and_message() {
        let sources = vec![(
            "routes/bad.js".to_string(),
            "export function ({\n".to_string(),
        )];
        let err = compile_sources(&sources, true, false).expect_err("语法错必须失败");
        assert!(err.contains("routes/bad.js"), "{err}");
    }
}
