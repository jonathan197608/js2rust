//! 产物落盘：一律「先写 `.tmp` 再 rename」。
//!
//! 清单、容器、导出表都是**构建产物**：构建被 Ctrl-C / 杀进程 / 磁盘满打断时，
//! 直接 `fs::write` 会留下半截文件。半截文件有两种坏后果：
//!
//! - 容器半截：`include_bytes!` 把它编进二进制，运行期 `Bundle::parse` 报 magic/short；
//!   更坏的是 `cargo` 认 mtime 没变、以为产物是新的，于是**不重跑 build.rs**，坏产物一直留着；
//! - 清单半截：`bridge!` 读不到导出表，报错指向「build.rs 没跑 emit()」，把人带偏。
//!
//! rename 是原子的（同一目录同一文件系统），所以「要么旧产物、要么完整新产物」。

use std::path::Path;

/// 原子写：内容相同就不写（避免 mtime 抖动引发下游无谓重编）。
///
/// 返回是否真的写了盘。
pub fn write_if_changed(path: &Path, bytes: &[u8]) -> Result<bool, String> {
    if std::fs::read(path).ok().as_deref() == Some(bytes) {
        return Ok(false);
    }
    write_atomic(path, bytes)?;
    Ok(true)
}

/// 原子写：`.tmp` → fsync → rename。
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;

    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .map_err(|err| format!("创建 {} 失败：{err}", parent.display()))?;
    }
    let tmp = path.with_extension("tmp");
    let mut file =
        std::fs::File::create(&tmp).map_err(|err| format!("创建 {} 失败：{err}", tmp.display()))?;
    file.write_all(bytes)
        .map_err(|err| format!("写入 {} 失败：{err}", tmp.display()))?;
    // fsync：rename 只保证「名字指向完整文件」，不保证内容已经落盘；断电后可能读到空文件。
    file.sync_all()
        .map_err(|err| format!("落盘 {} 失败：{err}", tmp.display()))?;
    drop(file);
    std::fs::rename(&tmp, path)
        .map_err(|err| format!("把 {} 改名为 {} 失败：{err}", tmp.display(), path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_content_is_not_rewritten() {
        let dir = std::env::temp_dir().join(format!("js2rust-fsutil-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("建目录");
        let path = dir.join("out.bin");
        assert!(write_if_changed(&path, b"a").expect("首次"));
        assert!(!write_if_changed(&path, b"a").expect("同内容"));
        assert!(write_if_changed(&path, b"b").expect("换内容"));
        assert_eq!(std::fs::read(&path).expect("读回"), b"b");
        assert!(!dir.join("out.tmp").exists(), "临时文件必须被 rename 掉");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
