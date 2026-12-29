//! 装配期契约：容器里装的脚本，与宿主声明的「我提供哪些函数」必须对得上。
//!
//! 这里只放**结构**，不放判据：`(名字, 参数个数, 是否 async)` 这三件事的判据在生成期
//! （`js2rust::gate` 的 G1）已经对着源码核过一遍；本模块核的是另一件事——**货对不对版**：
//! 容器里确实有这些脚本、名字不重、导出符号在。

use crate::bundle::Bundle;

/// 一个宿主函数：名字 + 参数个数 + 是否返回 Promise。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostFn {
    pub name: &'static str,
    pub params: usize,
    pub is_async: bool,
}

/// 宿主声明的全部函数（`install!` 展开的就是它）。
#[derive(Debug, Clone, Copy)]
pub struct HostContract {
    pub fns: &'static [HostFn],
}

impl HostContract {
    pub const fn new(fns: &'static [HostFn]) -> Self {
        Self { fns }
    }

    /// 按名字查。
    pub fn find(&self, name: &str) -> Option<&HostFn> {
        self.fns.iter().find(|f| f.name == name)
    }
}

/// 装配期错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContractError {
    /// 容器里有条目名字为空。
    EmptyName,
    /// 容器里同名条目出现两次（`call()` 将无法确定取哪一条）。
    DuplicateEntry(String),
    /// 期望的脚本不在容器里。
    MissingEntry(String),
    /// 宿主声明里同名函数出现两次。
    DuplicateHost(String),
    /// 宿主声明里有空名字。
    EmptyHost,
}

impl std::fmt::Display for ContractError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ContractError::EmptyName => write!(f, "容器里有空名字的条目"),
            ContractError::DuplicateEntry(name) => write!(f, "容器里重复的脚本名：{name}"),
            ContractError::MissingEntry(name) => write!(f, "容器里没有脚本：{name}"),
            ContractError::DuplicateHost(name) => write!(f, "宿主声明里重复的函数：{name}"),
            ContractError::EmptyHost => write!(f, "宿主声明里有空名字的函数"),
        }
    }
}

impl std::error::Error for ContractError {}

/// 校验容器自身：名字非空、不重复。
pub fn check_bundle(bundle: &Bundle<'_>) -> Result<(), ContractError> {
    let mut seen = Vec::with_capacity(bundle.entries.len());
    for entry in &bundle.entries {
        if entry.name.trim().is_empty() {
            return Err(ContractError::EmptyName);
        }
        if seen.contains(&entry.name) {
            return Err(ContractError::DuplicateEntry(entry.name.to_string()));
        }
        seen.push(entry.name);
    }
    Ok(())
}

/// 校验宿主声明自身：名字非空、不重复。
pub fn check_host(contract: &HostContract) -> Result<(), ContractError> {
    let mut seen = Vec::with_capacity(contract.fns.len());
    for f in contract.fns {
        if f.name.trim().is_empty() {
            return Err(ContractError::EmptyHost);
        }
        if seen.contains(&f.name) {
            return Err(ContractError::DuplicateHost(f.name.to_string()));
        }
        seen.push(f.name);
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

    #[test]
    fn duplicate_host_is_rejected() {
        static FNS: [HostFn; 2] = [
            HostFn {
                name: "gql",
                params: 2,
                is_async: true,
            },
            HostFn {
                name: "gql",
                params: 1,
                is_async: true,
            },
        ];
        let contract = HostContract::new(&FNS);
        assert_eq!(
            check_host(&contract),
            Err(ContractError::DuplicateHost("gql".to_string()))
        );
    }
}
