//! 应用内自动更新（tauri-plugin-updater）：检查版本、下载并静默安装新版。
//!
//! **配置在 `tauri.conf.json` 的 `plugins.updater`**：发布端点（GitHub Release 的 `latest.json`）、
//! minisign 公钥、`requireSignedVersion` 与 Windows 安装模式（passive，安装器显示进度条）。
//! 版本比较（semver）与安装包验签（minisign）都由插件完成，这一层只做三件事：
//! 1. 把 `check()` 的结果收成带 `// @contract` 的载荷（界面只关心版本号与更新说明）；
//! 2. 下载时把进度转成 `update:progress` 事件推给主窗口（按 64KB 节流，避免刷屏）；
//! 3. 安装前把防抖窗口里的数据落盘（插件在 Windows 上会直接结束进程交给安装器）。
//!
//! **开发版（`cfg(dev)`）拒绝检查与安装**：`tauri dev` 的可执行文件在 `target/debug`，更新器
//! 会把它当成安装目录去替换；界面在 `import.meta.env.DEV` 下也直接禁用入口（两边都兜住）。
//!
//! 发布链路的签名与 `latest.json` 生成在 `.github/workflows/release.yml`（见 docs/modules/update.md）：
//! 签名放在 SignPath 替换安装包**之后**，否则 Authenticode 改写过的字节会让 minisign 校验失败。

use std::time::Duration;

use serde::Serialize;
use tauri::{AppHandle, Emitter};
use tauri_plugin_updater::{Error as UpdaterError, UpdaterExt};

/// 检查更新的超时：网络卡住时尽快把失败交回界面，不让人干等。
const CHECK_TIMEOUT: Duration = Duration::from_secs(15);
/// 下载 + 安装的超时：12MB 级的安装包在慢网下也要能下完，给足十分钟。
const INSTALL_TIMEOUT: Duration = Duration::from_secs(600);
/// 下载进度事件名（主窗口监听，见适配层 `onUpdateProgress`）。
const PROGRESS_EVENT: &str = "update:progress";
/// 进度事件节流步长（字节）：每收 64KB 才推一条，下载十几兆也就两百来条。
const PROGRESS_STEP: u64 = 64 * 1024;

/// 可用的更新（`update_check` 的返回值；没有新版本时命令回 `None`）。
///
/// 版本号来自更新清单（不带 `v` 前缀）；`body` 是 Release 说明（`latest.json` 的 `notes`）。
// @contract
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateRelease {
    pub version: String,
    pub current_version: String,
    pub body: Option<String>,
}

/// 下载进度（事件 `update:progress` 的载荷）。
// @contract
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateProgress {
    /// 已下载字节数（累计）
    pub downloaded: u64,
    /// 响应头给出的总字节数；服务端没给时是 null
    pub total: Option<u64>,
}

/// 把插件的英文错误收成界面能直接显示的一句话（常见网络 / 验签错误给中文原因）。
fn describe(error: UpdaterError) -> String {
    match error {
        UpdaterError::EmptyEndpoints => "没有配置更新地址（tauri.conf.json 的 plugins.updater.endpoints）".into(),
        UpdaterError::ReleaseNotFound => "更新服务器没有返回可用的版本信息".into(),
        UpdaterError::TargetNotFound(target) => format!("这个版本没有提供当前平台的安装包（{target}）"),
        UpdaterError::TargetsNotFound(_) => "这个版本没有提供 Windows 安装包".into(),
        UpdaterError::Reqwest(err) => {
            if err.is_timeout() {
                "连接更新服务器超时，请稍后再试".into()
            } else if err.is_connect() {
                "连不上更新服务器（GitHub），请检查网络或代理".into()
            } else {
                format!("更新请求失败：{err}")
            }
        }
        UpdaterError::Network(message) => format!("下载更新失败：{message}"),
        UpdaterError::Minisign(_) => "更新包签名校验失败，已中止安装".into(),
        UpdaterError::SignedVersionMismatch { signed, announced } => {
            format!("更新包版本对不上（签名版本 {signed}，清单版本 {announced}）")
        }
        UpdaterError::MissingSignedVersion => "更新包签名缺少版本信息".into(),
        UpdaterError::InsecureTransportProtocol => "更新地址必须使用 https".into(),
        other => format!("更新失败：{other}"),
    }
}

/// 检查有没有新版本。已是最新回 `Ok(None)`，出错回 `Err(原因)`（网络失败与「没有新版」分开）。
#[tauri::command]
pub async fn update_check(app: AppHandle) -> Result<Option<UpdateRelease>, String> {
    if cfg!(dev) {
        return Err("开发版不检查更新".into());
    }

    let updater = app
        .updater_builder()
        .timeout(CHECK_TIMEOUT)
        .build()
        .map_err(describe)?;
    let update = updater.check().await.map_err(describe)?;

    Ok(update.map(|update| UpdateRelease {
        version: update.version.clone(),
        current_version: update.current_version.clone(),
        body: update.body.clone(),
    }))
}

/// 下载并安装最新版本。
///
/// 会重新 `check()` 一次拿到 `Update`（插件不跨命令保存状态），再下载、验签并安装。
/// Windows 上安装器成功拉起后插件会结束当前进程，NSIS 安装完成会自动重启应用（`/R`）——
/// 所以成功时这条命令的 Promise 通常不会回到渲染层；失败时回 `Err(原因)`。
#[tauri::command]
pub async fn update_install(app: AppHandle) -> Result<(), String> {
    if cfg!(dev) {
        return Err("开发版不支持应用内更新".into());
    }

    let updater = app
        .updater_builder()
        .timeout(INSTALL_TIMEOUT)
        .build()
        .map_err(describe)?;
    let Some(update) = updater.check().await.map_err(describe)? else {
        return Err("当前已是最新版本，没有可安装的更新".into());
    };

    let handle = app.clone();
    let mut downloaded: u64 = 0;
    let mut last_emitted: u64 = 0;

    update
        .download_and_install(
            |chunk_length, content_length| {
                downloaded += chunk_length as u64;
                if downloaded - last_emitted >= PROGRESS_STEP || content_length == Some(downloaded) {
                    last_emitted = downloaded;
                    let _ = handle.emit(
                        PROGRESS_EVENT,
                        UpdateProgress {
                            downloaded,
                            total: content_length,
                        },
                    );
                }
            },
            || {
                // 安装器拉起后进程就结束了（Windows 上是 std::process::exit(0)），
                // 不经过 RunEvent::ExitRequested —— 防抖窗口里的数据在这里先落盘
                crate::commands::flush_all();
            },
        )
        .await
        .map_err(describe)?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describes_common_errors_in_chinese() {
        assert_eq!(
            describe(UpdaterError::ReleaseNotFound),
            "更新服务器没有返回可用的版本信息"
        );
        assert_eq!(
            describe(UpdaterError::TargetsNotFound(vec!["windows-x86_64".into()])),
            "这个版本没有提供 Windows 安装包"
        );
        assert_eq!(
            describe(UpdaterError::Network("HTTP 404".into())),
            "下载更新失败：HTTP 404"
        );
        assert_eq!(
            describe(UpdaterError::SignedVersionMismatch {
                signed: "0.6.1".into(),
                announced: "0.6.2".into(),
            }),
            "更新包版本对不上（签名版本 0.6.1，清单版本 0.6.2）"
        );
    }

    #[test]
    fn static_manifest_shape_matches_release_workflow() {
        // 与 release.yml 写出的 latest.json 同一形状：插件要能从 platforms 里按
        // windows-x86_64 取到 url 与 signature（键名 / 字段名写错会在这里拦住）
        let manifest = serde_json::json!({
            "version": "0.7.0",
            "notes": "更新说明",
            "pub_date": "2026-12-21T00:00:00Z",
            "platforms": {
                "windows-x86_64": {
                    "signature": "c2lnbmF0dXJl",
                    "url": "https://github.com/MuyianKing/workbench/releases/download/v0.7.0/Workbench_0.7.0_x64-setup.exe"
                }
            }
        });
        let release: tauri_plugin_updater::RemoteRelease =
            serde_json::from_value(manifest).expect("latest.json 应能解析成插件的 RemoteRelease");
        assert_eq!(release.version.to_string(), "0.7.0");
        assert_eq!(release.notes.as_deref(), Some("更新说明"));
        assert!(release.download_url("windows-x86_64").is_ok());
        assert!(release.signature("windows-x86_64").is_ok());
    }
}
