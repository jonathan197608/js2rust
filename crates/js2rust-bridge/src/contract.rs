//! 装配期契约：容器里装的脚本，与宿主声明「我提供哪些函数」必须对得上。
//!
//! 这里只放**结构**，不放判据：`(名字, 参数个数, 是否 async)` 这三件事的判据在生成期
//! （`js2rust::gate` 的 G1）已经对着源码核过一遍；本模块核的是另一件事——**货对不对版**：
//! 容器里确实有这些脚本、名字不重、别名表自洽、宿主函数能注册进 `globals`。

use crate::bundle::Bundle;

/// 装配期错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContractError {
    /// 容器里有条目名字为空。
    EmptyName,
    /// 容器里同名条目出现两次（`call()` 将无法确定取哪一条）。
    DuplicateEntry(String),
    /// 期望的脚本不在容器里。
    MissingEntry(String),
    /// 别名表里有空名字。
    EmptyAlias,
    /// 别名重复（同一个裸名映射到两个脚本，解析结果就取决于顺序了）。
    DuplicateAlias(String),
    /// 别名指向的脚本不在容器里（运行期只会得到 `MissingScript`，不如启动就报）。
    AliasTargetMissing { alias: String, target: String },
    /// 宿主函数注册进 `globals` 时失败（宿主自己的错误，消息已展开成文本）。
    HostRegister(String),
}

impl std::fmt::Display for ContractError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ContractError::EmptyName => write!(f, "容器里有空名字的条目"),
            ContractError::DuplicateEntry(name) => write!(f, "容器里重复的脚本名：{name}"),
            ContractError::MissingEntry(name) => write!(f, "容器里没有脚本：{name}"),
            ContractError::EmptyAlias => write!(f, "容器别名表里有空名字"),
            ContractError::DuplicateAlias(name) => write!(f, "容器别名表里重复的裸名：{name}"),
            ContractError::AliasTargetMissing { alias, target } => {
                write!(f, "别名 {alias} 指向的脚本不在容器里：{target}")
            }
            ContractError::HostRegister(text) => write!(f, "宿主函数注册失败：{text}"),
        }
    }
}

impl std::error::Error for ContractError {}

/// 校验容器自身：条目名字非空、不重复；别名非空、不重复、指向真实条目。
pub fn check_bundle(bundle: &Bundle<'_>) -> Result<(), ContractError> {
    // 重名在 `Bundle::parse` 已经拒过（`BundleError::DuplicateName`）；这里再查一遍是给
    // 直接构造 `Bundle` 的调用方兜底，顺手用 `HashSet` 把 O(n²) 的字符串比较去掉。
    let mut seen = std::collections::HashSet::with_capacity(bundle.entries.len());
    for entry in &bundle.entries {
        if entry.name.trim().is_empty() {
            return Err(ContractError::EmptyName);
        }
        if !seen.insert(entry.name) {
            return Err(ContractError::DuplicateEntry(entry.name.to_string()));
        }
    }
    let mut aliases: Vec<&str> = Vec::with_capacity(bundle.aliases.len());
    for (name, target) in &bundle.aliases {
        if name.trim().is_empty() || target.trim().is_empty() {
            return Err(ContractError::EmptyAlias);
        }
        if aliases.contains(name) {
            return Err(ContractError::DuplicateAlias((*name).to_string()));
        }
        aliases.push(name);
        if bundle.find(target).is_none() {
            return Err(ContractError::AliasTargetMissing {
                alias: (*name).to_string(),
                target: (*target).to_string(),
            });
        }
    }
    Ok(())
}

/// 校验「期望的脚本都在容器里」。
pub fn require_entries(bundle: &Bundle<'_>, names: &[&str]) -> Result<(), ContractError> {
    for name in names {
        if bundle.find(name).is_none() {
            return Err(ContractError::MissingEntry((*name).to_string()));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bundle::{EntryData, write};

    fn bundle_bytes() -> Vec<u8> {
        write(
            &[EntryData {
                name: "routes/demo".to_string(),
                qbc: vec![1],
                exports: vec!["main".to_string()],
            }],
            0,
        )
    }

    #[test]
    fn happy_path_and_missing_entry() {
        let bytes = bundle_bytes();
        let bundle = Bundle::parse(&bytes).expect("解析");
        assert!(check_bundle(&bundle).is_ok());
        assert!(require_entries(&bundle, &["routes/demo"]).is_ok());
        assert_eq!(
            require_entries(&bundle, &["routes/nope"]),
            Err(ContractError::MissingEntry("routes/nope".to_string()))
        );
    }

    /// 别名表：指向不存在脚本要拦（否则要等到 `call()` 才报 `MissingScript`）。
    #[test]
    fn alias_target_must_exist() {
        let bytes = crate::bundle::write_with_aliases(
            &[EntryData {
                name: "routes/demo".to_string(),
                qbc: vec![1],
                exports: vec!["main".to_string()],
            }],
            0,
            &[("UtilPub".to_string(), "js/util".to_string())],
        );
        let bundle = Bundle::parse(&bytes).expect("解析");
        assert_eq!(
            check_bundle(&bundle),
            Err(ContractError::AliasTargetMissing {
                alias: "UtilPub".to_string(),
                target: "js/util".to_string(),
            })
        );

        // 指对了就通过。
        let bytes = crate::bundle::write_with_aliases(
            &[EntryData {
                name: "routes/demo".to_string(),
                qbc: vec![1],
                exports: vec!["main".to_string()],
            }],
            0,
            &[("DemoPub".to_string(), "routes/demo".to_string())],
        );
        assert!(check_bundle(&Bundle::parse(&bytes).expect("解析")).is_ok());
    }
}
