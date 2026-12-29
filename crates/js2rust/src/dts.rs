//! 把 `[host.funcs]` 投影成一份 `js2rust.d.ts`。
//!
//! 只做一件事：让编辑器知道**有哪些宿主全局、各要几个参数、是不是 Promise**。
//! 这不是完整的类型系统（`jsdoc2ts` 那条路已暂停），参数与返回值一律 `any`，
//! 因为 `[host]` 里没有更细的类型信息——凭空生成 `interface` 只会给出假提示。
//!
//! 生成的声明是**全局**的（对应 `ctx.globals().set(name, …)`），文件里不放 `export {}`，
//! 否则整份文件会被当成模块、声明全失效。

use crate::config::{Config, FnSpec};

/// 生成的文件名（相对 `OUT_DIR`）。
pub const FILE_NAME: &str = "js2rust.d.ts";

/// 渲染整份声明。
pub fn text(config: &Config) -> String {
    let mut out = String::new();
    out.push_str("// 由 js2rust 生成（源：js2rust.toml 的 [host.funcs]），请勿手改。\n");
    out.push_str(
        "// 用法：把它 include 进 tsconfig（或放进 types/ 目录），编辑器即可识别宿主全局。\n",
    );
    out.push_str("// 参数与返回值都是 any：类型细则在 Rust 宿主里，[host] 不重复描述一遍。\n\n");

    if config.host.funcs.is_empty() {
        out.push_str("// [host.funcs] 为空：本工程没有声明任何宿主函数。\n");
        return out;
    }

    for (name, spec) in &config.host.funcs {
        if !ident(name) {
            out.push_str(&format!(
                "// 跳过 {name}：不是合法 JS 标识符，没法 `declare function`。\n"
            ));
            continue;
        }
        out.push_str(&declaration(name, spec));
        for alias in &spec.alias {
            if ident(alias) {
                out.push_str(&declaration(alias, spec));
            } else {
                out.push_str(&format!("// 跳过别名 {alias}：不是合法 JS 标识符。\n"));
            }
        }
    }
    out
}

fn declaration(name: &str, spec: &FnSpec) -> String {
    format!(
        "declare function {name}({}): {};\n",
        params(spec),
        returns(spec)
    )
}

fn params(spec: &FnSpec) -> String {
    if let Some(exact) = spec.params {
        let list: Vec<String> = (0..exact).map(|index| format!("p{index}: any")).collect();
        return list.join(", ");
    }
    if let Some(min) = spec.min_params {
        let mut list: Vec<String> = (0..min).map(|index| format!("p{index}: any")).collect();
        list.push("...rest: any[]".to_string());
        return list.join(", ");
    }
    "...args: any[]".to_string()
}

fn returns(spec: &FnSpec) -> String {
    let inner = spec.returns.as_deref().map_or("any", |text| match text {
        "string" => "string",
        "number" | "int" | "integer" => "number",
        "boolean" | "bool" => "boolean",
        "object" | "json" | "slot" => "any",
        "void" | "undefined" => "void",
        _ => "any",
    });
    if spec.is_async {
        format!("Promise<{inner}>")
    } else {
        inner.to_string()
    }
}

/// 合法 JS 标识符（够用即可：ASCII 字母数字下划线，不以数字开头）。
fn ident(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphabetic() || first == '_' || first == '$' => {}
        _ => return false,
    }
    chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '$')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use std::path::Path;

    fn load_config(body: &str, tag: &str) -> Config {
        let dir = std::env::temp_dir().join(format!("js2rust-dts-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("建目录");
        let path = dir.join("js2rust.toml");
        std::fs::write(&path, body).expect("写配置");
        Config::load(&path).expect("读配置")
    }

    #[test]
    fn async_and_sync_are_declared_with_arity() {
        let config = load_config(
            "schema = \"v4\"\n\n[host.funcs.gql]\nparams = 2\nasync = true\nreturns = \"object\"\n\n[host.funcs.debug]\nparams = 1\nreturns = \"void\"\nalias = [\"pushLog\"]\n",
            "decl",
        );
        let text = text(&config);
        assert!(
            text.contains("declare function gql(p0: any, p1: any): Promise<any>;"),
            "{text}"
        );
        assert!(
            text.contains("declare function debug(p0: any): void;"),
            "{text}"
        );
        assert!(
            text.contains("declare function pushLog(p0: any): void;"),
            "{text}"
        );
        assert!(!text.contains("export {}"), "全局声明不能变成模块：{text}");
    }

    #[test]
    fn open_arity_and_typed_returns() {
        let config = load_config(
            "schema = \"v4\"\n\n[host.funcs.min]\nmin_params = 1\nreturns = \"string\"\n\n[host.funcs.anyway]\n",
            "arity",
        );
        let text = text(&config);
        assert!(
            text.contains("declare function min(p0: any, ...rest: any[]): string;"),
            "{text}"
        );
        assert!(
            text.contains("declare function anyway(...args: any[]): any;"),
            "{text}"
        );
    }

    #[test]
    fn empty_host_says_so_and_bad_names_are_skipped() {
        let config = load_config("schema = \"v4\"\n", "empty");
        assert!(text(&config).contains("本工程没有声明任何宿主函数"));

        let config = load_config(
            "schema = \"v4\"\n\n[host.funcs.\"1bad\"]\nparams = 0\n",
            "bad",
        );
        let text = text(&config);
        assert!(text.contains("跳过 1bad"), "{text}");
        assert!(!text.contains("declare function 1bad"), "{text}");
    }

    #[test]
    fn file_name_is_fixed() {
        assert_eq!(
            Path::new(FILE_NAME)
                .extension()
                .and_then(|ext| ext.to_str()),
            Some("ts")
        );
    }
}

