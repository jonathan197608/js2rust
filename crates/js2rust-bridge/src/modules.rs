//! 模块名的**唯一**归一化口径：生成期（G5 契约门）与运行期（装载器）都必须调这里。
//!
//! 为什么单独拎出来：两边各写一份「折叠 `./` 与 `..`、补不补 `.js`」的逻辑，迟早会漂。
//! 漂了以后两种错都很难查——生成期说「解析得到」（构建通过），运行期说「解析不到」
//! （线上 `ReferenceError`）；或者反过来，明明能跑却被门禁挡住。
//!
//! 口径按**运行期**定，因为运行期才是真相：
//!
//! - 只处理相对说明符（`.` / `..` 开头），裸名原样返回（裸名要靠 `[alias]` 表，本函数不管）；
//! - 折叠时**不越过语料根**（`relative_path` 的 `join_normalized` 语义）；
//! - **不补扩展名**：`import "./util"` 就解析成 `./util`，而容器条目叫 `js/util.js`，
//!   于是装载器查不到、生成期也报解析不到——两边一致地失败，而不是一边绿一边红。

use relative_path::RelativePath;

/// 把 `name` 按 `base`（引用方脚本名）归一化成容器条目名。
///
/// `base` 为空表示「无引用方」（`[alias]` 目标是相对语料根的路径）。
pub fn resolve(base: &str, name: &str) -> String {
    if !name.starts_with('.') {
        return name.to_string();
    }
    let path = RelativePath::new(base);
    match path.parent() {
        Some(dir) => dir.join_normalized(name).to_string(),
        None => name.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flattens_relative_specifiers() {
        assert_eq!(resolve("routes/a.js", "./b.js"), "routes/b.js");
        assert_eq!(resolve("routes/a.js", "../js/util.js"), "js/util.js");
        assert_eq!(
            resolve("routes/deep/a.js", "../../js/util.js"),
            "js/util.js"
        );
        assert_eq!(resolve("routes/a.js", "./deep/../b.js"), "routes/b.js");
    }

    #[test]
    fn never_invents_an_extension() {
        // 运行期装载器是按条目名精确查表的，补拓展名会让「生成期绿、运行期红」。
        assert_eq!(resolve("routes/a.js", "./util"), "routes/util");
        assert_eq!(resolve("routes/a.js", "./util.js"), "routes/util.js");
    }

    #[test]
    fn bare_names_are_left_alone() {
        assert_eq!(resolve("routes/a.js", "UtilPub"), "UtilPub");
        assert_eq!(resolve("", "js/util.js"), "js/util.js");
    }
}
