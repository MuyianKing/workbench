//! Qoder 移除后的一次性残留清理。
//!
//! Qoder 功能整条下线后，磁盘上还会留三样东西：数据目录 `data/wb-qoder/`（含明文 token）、
//! 同步克隆里的 `qoder-earnings/` 分片、以及用户主目录下的 `~/.qoder-cn/`（外部 CLI 的数据）。
//! 这一层只做删：不迁移、不留备份，删完写一颗哨兵，下次启动不再碰。
//!
//! 由渲染层在 `initState()` 之后调用一次（带上同步仓库地址，登录门禁在渲染层的 `syncRepo()`），
//! 仓库地址为空时只删本机、不写哨兵 —— 等用户哪天登录了、地址有了，下次启动再补删远端。

use serde_json::{json, Value};
use std::path::{Path, PathBuf};

const QODER_DATA_DIR: &str = "wb-qoder";
const QODER_HOME_DIR: &str = ".qoder-cn";

/// 哨兵：写在数据目录里。它在且远端也清过，后续启动就完全跳过清理。
const SENTINEL_FILE: &str = "qoder-cleanup-done";

/// 一次性清理入口。目录可注入（单测用临时目录跑，不碰真实数据）。
///
/// `repo` 是当前登录账号的同步仓库地址，空串表示没登录 —— 那时只删本机目录，远端留到下次。
fn cleanup_at(data_dir: &Path, repo: &str) -> Result<Value, String> {
    let mut errors: Vec<String> = Vec::new();

    // 1. 应用数据目录（含明文 token）
    let app_data = data_dir.join(QODER_DATA_DIR);
    if app_data.is_dir() {
        if let Err(err) = std::fs::remove_dir_all(&app_data) {
            errors.push(format!("数据目录: {err}"));
        }
    }

    // 2. 用户主目录下的外部 CLI 数据
    if let Some(home) = std::env::var_os("USERPROFILE").map(PathBuf::from) {
        let cli_dir = home.join(QODER_HOME_DIR);
        if cli_dir.is_dir() {
            if let Err(err) = std::fs::remove_dir_all(&cli_dir) {
                errors.push(format!("CLI 数据: {err}"));
            }
        }
    }

    // 3. 同步仓库里的 qoder-earnings/（本地克隆 + 远端提交并推送）
    //    仓库地址为空是「没登录」，不是错误：本机已清，远端下次登录后再删
    let remote_ok = if repo.trim().is_empty() {
        false
    } else {
        match crate::sync::delete_qoder_earnings_all(repo) {
            Ok(_) => true,
            Err(err) => {
                errors.push(format!("同步仓库: {err}"));
                false
            }
        }
    };

    // 只有本机和远端都清干净了才写哨兵；否则下次启动再试（删除本身是幂等的）
    if remote_ok {
        let sentinel = data_dir.join(SENTINEL_FILE);
        if let Some(parent) = sentinel.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Err(err) = std::fs::write(&sentinel, b"done\n") {
            errors.push(format!("哨兵: {err}"));
        }
    }

    let done = sentinel_path_in(data_dir).exists();
    Ok(json!({ "done": done, "errors": errors }))
}

fn sentinel_path_in(data_dir: &Path) -> PathBuf {
    data_dir.join(SENTINEL_FILE)
}

/// Tauri 命令包装：已经清过就直接返回，不重复跑。
#[tauri::command(async)]
pub fn qoder_cleanup(repo: String) -> Result<Value, String> {
    let data_dir = crate::paths::data_dir();
    if sentinel_path_in(&data_dir).exists() {
        return Ok(json!({ "done": true, "errors": [] }));
    }
    cleanup_at(&data_dir, &repo)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 删除本机目录但未登录时不写哨兵() {
        let root = std::env::temp_dir().join(format!("wb-qoder-cleanup-{}", uuid::Uuid::new_v4()));
        let app_data = root.join(QODER_DATA_DIR);
        std::fs::create_dir_all(app_data.join("accounts")).unwrap();
        std::fs::write(app_data.join("accounts/u.json"), "{}").unwrap();

        let result = cleanup_at(&root, "").unwrap();
        assert!(!app_data.exists(), "Qoder 数据目录应已删除");
        assert_eq!(result["done"], json!(false), "没登录、远端没删，不应写哨兵");
        assert!(!sentinel_path_in(&root).exists());

        let _ = std::fs::remove_dir_all(&root);
    }
}
