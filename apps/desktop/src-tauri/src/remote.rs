//! 远程协助（docs/modules/remote-desk.md）：把 PPDesk（AGPL-3.0-only，© 2026 prompt2app）的
//! Rust 实现接到 Workbench 的 Tauri 壳上。
//!
//! 七个上游 crate 以 path 依赖放在 `crates/`（认证 / 信令 / 抓屏编码 / 键鼠注入 / webrtc-rs 被控会话 /
//! 核心会话状态机），这里只做三件事：
//! 1. 把 [`ppdesk_core::Core`] 装进 Workbench（数据目录 `data/remote/`，日志 `data/remote/logs/ppdesk.log`）；
//! 2. 实现 [`ppdesk_core::Ui`]：把会话状态机产生的副作用落到 Tauri 窗口 / 事件 / 对话框 / 被控端管线；
//! 3. 暴露 `remote_*` 通道给主窗口（本机 ID / 验证码 / 连接别人）与控制端 viewer 窗口。
//!
//! 上游的会话状态机、SPAKE2 认证、fmac 与 DTLS 指纹核对、抓屏编码管线原样复用；控制端画面一律由
//! 原生控制端（`ppdesk-viewer` + D3D11 画面层）播放，没有 WebView 回退。

use ppdesk_core::session::{fmt_id, Effect};
use ppdesk_core::{AppInfo, Core, CoreConfig, Ui};
use ppdesk_host::{HostConfig, HostEnv, HostSession};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager, WebviewWindow, WebviewWindowBuilder, WebviewUrl};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

const MAIN: &str = "main";
const VIEWER_PAGE: &str = "remote-viewer.html";

// ---------------------------------------------------------------- 通道载荷（typed contract）

// @contract
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteSessionInfo {
    pub conn_id: String,
    pub role: String,
    pub peer_id: String,
    pub peer_name: String,
    pub started_at: u64,
}

// @contract
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteState {
    pub device_id: Option<String>,
    pub device_name: String,
    pub online: bool,
    pub server_url: String,
    pub server_insecure: bool,
    pub server_secure: bool,
    pub server_error: Option<String>,
    pub allow_remote: bool,
    pub verify_mode: String,
    pub temp_code: String,
    pub has_fixed_password: bool,
    pub refresh_after_session: bool,
    pub require_confirm: bool,
    pub default_quality: String,
    pub active_sessions: Vec<RemoteSessionInfo>,
    pub host_locked_until: u64,
    pub version: String,
}

// @contract
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteDevice {
    pub id: String,
    pub name: String,
    pub platform: String,
    pub remark: String,
    pub favorite: bool,
    pub last_connected_at: f64,
    pub saved_password: bool,
    pub online: Option<bool>,
}

// @contract
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteViewerSession {
    pub conn_id: String,
    pub peer_id: String,
    pub peer_name: String,
    pub peer_platform: String,
    pub ice_servers: Vec<Value>,
    pub relay_full: bool,
    pub default_quality: String,
}

// @contract
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemotePickedFile {
    pub id: String,
    pub name: String,
    pub size: u64,
}

// @contract
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteDropResult {
    pub files: Vec<RemotePickedFile>,
    pub dirs: usize,
}

/// 控制端「发送文件」：只在 Rust 里按不透明 id 记住用户选过 / 拖入的路径，页面读字节时按 id + 偏移取，
/// 不能自己传任意路径。为什么不让页面用 `<input type=file>`：发布版整个应用以管理员运行（app.manifest），
/// WebView2 在提权宿主里 `<input type=file>` 的系统选择框静默不弹（WebView2Feedback #802），所以选择框改由
/// 这里的 `plugin:dialog` 在应用进程里弹。
#[derive(Default)]
pub(crate) struct ViewerFiles {
    seq: AtomicU64,
    entries: Mutex<HashMap<String, ViewerFileEntry>>,
}

struct ViewerFileEntry {
    label: String,
    path: PathBuf,
    size: u64,
}

/// 单次读文件的上限：前端 `sendFile` 按 1MB 一块读，留 4MB 余量
const FILE_READ_MAX: u64 = 4 * 1024 * 1024;

impl ViewerFiles {
    fn register(&self, label: &str, path: PathBuf, size: u64) -> RemotePickedFile {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "file".into());
        let id = (self.seq.fetch_add(1, Ordering::Relaxed) + 1).to_string();
        self.entries
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(
                id.clone(),
                ViewerFileEntry {
                    label: label.to_string(),
                    path,
                    size,
                },
            );
        RemotePickedFile { id, name, size }
    }

    fn read(&self, label: &str, id: &str, offset: u64, len: u64) -> Result<Vec<u8>, String> {
        let (path, size) = {
            let guard = self.entries.lock().unwrap_or_else(|p| p.into_inner());
            let entry = guard.get(id).ok_or_else(|| "文件已失效，请重新选择".to_string())?;
            if entry.label != label {
                return Err("文件已失效，请重新选择".into());
            }
            (entry.path.clone(), entry.size)
        };
        if offset >= size || len == 0 {
            return Ok(Vec::new());
        }
        let want = len.min(size - offset).min(FILE_READ_MAX) as usize;
        let mut file = std::fs::File::open(&path).map_err(|e| format!("打开文件失败：{e}"))?;
        file.seek(SeekFrom::Start(offset))
            .map_err(|e| format!("读取文件失败：{e}"))?;
        let mut buf = vec![0u8; want];
        let mut got = 0;
        while got < buf.len() {
            match file.read(&mut buf[got..]) {
                Ok(0) => break,
                Ok(n) => got += n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(format!("读取文件失败：{e}")),
            }
        }
        buf.truncate(got);
        Ok(buf)
    }

    fn clear_label(&self, label: &str) {
        self.entries
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .retain(|_, entry| entry.label != label);
    }
}

// ---------------------------------------------------------------- 被控端会话管理

struct Env {
    core: Core,
}

impl HostEnv for Env {
    fn send_signal(&self, conn_id: &str, data: Value) {
        self.core.with(|a| a.sm.host_send_signal(conn_id, &data));
    }

    fn session_ready(&self, conn_id: &str) {
        self.core.with(|a| a.sm.host_session_ready(conn_id));
    }

    fn close(&self, conn_id: &str, reason: &str) {
        self.core.with(|a| a.sm.host_close(conn_id, reason));
    }

    fn read_clipboard(&self) -> String {
        // MVP 不同步剪贴板：被控端不上报本机剪贴板（控制端推到本机的文本仍走 write_clipboard 写入）
        String::new()
    }

    fn write_clipboard(&self, text: &str) {
        if let Err(e) = crate::clipboard::write_text(text) {
            log::warn!("[remote] 写剪贴板失败 {e}");
        }
    }

    fn download_dir(&self) -> PathBuf {
        // 用户系统「下载」文件夹（资源管理器里看到的那个，可能被重定向到别的盘 / OneDrive）；
        // 拿不到已知文件夹才退回 %USERPROFILE%\Downloads，再不行才落到数据目录下的 downloads
        let dir = user_downloads_dir()
            .or_else(|| std::env::var_os("USERPROFILE").map(|h| PathBuf::from(h).join("Downloads")))
            .unwrap_or_else(|| self.core.user_data().join("downloads"));
        let _ = std::fs::create_dir_all(&dir);
        dir
    }

    fn reveal_file(&self, _conn_id: &str, path: &str) {
        // 控制端传输卡片上的「打开所在目录」：只有真实存在的文件才交给资源管理器选中
        if std::path::Path::new(path).is_file() {
            crate::system::reveal(path);
        }
    }
}

/// Windows 用户的「下载」库（`FOLDERID_Downloads`，支持目录被重定向 / 改位置）
#[cfg(windows)]
fn user_downloads_dir() -> Option<PathBuf> {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{SHGetKnownFolderPath, FOLDERID_Downloads, KF_FLAG_DEFAULT};
    unsafe {
        let pw = SHGetKnownFolderPath(&FOLDERID_Downloads, KF_FLAG_DEFAULT, None).ok()?;
        let mut len = 0usize;
        while *pw.0.add(len) != 0 {
            len += 1;
        }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(pw.0, len));
        CoTaskMemFree(Some(pw.0 as _));
        if s.is_empty() { None } else { Some(PathBuf::from(s)) }
    }
}

#[cfg(not(windows))]
fn user_downloads_dir() -> Option<PathBuf> {
    None
}

/// 测试开关（仅 debug 构建读取环境变量；正式包一律关着）。与上游 PPDesk dev-flags 同名。
fn dev_flag(name: &str) -> bool {
    cfg!(debug_assertions)
        && std::env::var(name)
            .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
            .unwrap_or(false)
}

fn dev_parse<T: std::str::FromStr>(name: &str) -> Option<T> {
    if !cfg!(debug_assertions) {
        return None;
    }
    std::env::var(name).ok().and_then(|v| v.trim().parse().ok())
}

/// PPDESK_FAKE_SCREEN=1 / 2：假显示器个数（0 = 抓真屏幕）
fn fake_screen_count() -> u32 {
    match dev_parse::<u32>("PPDESK_FAKE_SCREEN") {
        Some(n) => n,
        None if dev_flag("PPDESK_FAKE_SCREEN") => 1,
        None => 0,
    }
}

/// PPDESK_FAKE_SCREEN_MODE：cursor（把光标画进画面）/ probe（延迟探针块）
fn fake_screen_mode() -> String {
    if !cfg!(debug_assertions) {
        return String::new();
    }
    std::env::var("PPDESK_FAKE_SCREEN_MODE").unwrap_or_default()
}

fn fake_panic_mode() -> ppdesk_host::FakePanic {
    if !cfg!(debug_assertions) {
        return ppdesk_host::FakePanic::None;
    }
    std::env::var("PPDESK_FAKE_PANIC")
        .map(|v| ppdesk_host::FakePanic::parse(v.trim()))
        .unwrap_or(ppdesk_host::FakePanic::None)
}

#[derive(Default)]
pub struct HostManager {
    sessions: Mutex<HashMap<String, HostSession>>,
}

impl HostManager {
    fn start(
        &self,
        core: &Core,
        conn_id: String,
        peer_id: String,
        peer_platform: String,
        ice_servers: Value,
        quality: String,
    ) {
        let cfg = HostConfig {
            conn_id: conn_id.clone(),
            peer_id,
            peer_platform,
            ice_servers,
            quality,
            host_platform: ppdesk_core::platform_name().into(),
            fake_screens: fake_screen_count(),
            fake_input: dev_flag("PPDESK_FAKE_INPUT"),
            fake_loss: dev_parse::<f64>("PPDESK_FAKE_LOSS").unwrap_or(0.0).clamp(0.0, 0.5),
            fake_net_loss: dev_parse::<f64>("PPDESK_FAKE_NET_LOSS").unwrap_or(0.0).clamp(0.0, 0.5),
            fake_panic: fake_panic_mode(),
            fake_cursor_in_frame: fake_screen_mode() == "cursor",
            user_data: core.user_data().clone(),
        };
        ppdesk_host::set_fake_probe(fake_screen_mode() == "probe");
        let env = Arc::new(Env { core: core.clone() });
        let _guard = core.runtime().enter();
        let s = HostSession::start(cfg, env);
        if let Some(old) = self
            .sessions
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(conn_id, s)
        {
            old.stop();
        }
    }

    fn signal(&self, conn_id: &str, data: Value) {
        if let Some(s) = self
            .sessions
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(conn_id)
        {
            s.signal(data);
        }
    }

    fn stop(&self, conn_id: &str) {
        if let Some(s) = self
            .sessions
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(conn_id)
        {
            s.stop();
        }
    }
}

// ---------------------------------------------------------------- 会话状态机 → Tauri

struct WorkbenchUi {
    app: AppHandle,
}

impl WorkbenchUi {
    fn open_viewer(&self, label: &str, title: &str) {
        let core = self.app.state::<Core>().inner().clone();
        let app = self.app.clone();
        let label_owned = label.to_string();
        let window = WebviewWindowBuilder::new(
            &self.app,
            label,
            WebviewUrl::App(VIEWER_PAGE.into()),
        )
        .title(title)
        .inner_size(1280.0, 800.0)
        .min_inner_size(480.0, 320.0)
        .background_color(tauri::window::Color(0, 0, 0, 255))
        // 不接 Tauri 的窗口拖放处理器：wry 会把 WebView2 的外部拖放关掉（SetAllowExternalDrop(false)）并在
        // 提权进程里装自己的 OLE drop target——UIPI 会拦掉普通权限资源管理器的拖入。关掉后由 WebView2
        // 自己（浏览器进程是中等完整性，实测 S-1-16-8192）接客户区的拖放并派发 DOM drag/drop 给页面。
        .disable_drag_drop_handler()
        .initialization_script(
            "window.__WB_REMOTE__ = Object.freeze({ kind: 'viewer', platform: 'win' });",
        )
        .on_navigation(crate::handle_navigation)
        .on_page_load(move |window, payload| {
            let label = window.label().to_string();
            if !label.starts_with("viewer-") {
                return;
            }
            match payload.event() {
                tauri::webview::PageLoadEvent::Started => {
                    core.with(|a| a.sm.viewer_page_load_started(&label));
                }
                tauri::webview::PageLoadEvent::Finished => {
                    core.with(|a| a.sm.viewer_page_loaded(&label));
                }
            }
        })
        .build();
        let window = match window {
            Ok(w) => w,
            Err(e) => {
                log::error!("[remote] 创建控制端窗口失败 {e}");
                return;
            }
        };
        // 提权运行时 UIPI 会拦掉跨完整性级别的 OLE 拖放：改用 WM_DROPFILES 接资源管理器拖入的文件
        if let Ok(h) = window.hwnd() {
            let raw = h.0 as isize;
            let drop_app = self.app.clone();
            let drop_label = label_owned.clone();
            let _ = window.run_on_main_thread(move || {
                crate::viewer_drop::setup(raw, drop_app, drop_label);
            });
        }
        let core2 = self.app.state::<Core>().inner().clone();
        window.on_window_event(move |event| match event {
            tauri::WindowEvent::CloseRequested { api, .. } => {
                if core2.with(|a| a.sm.viewer_close_requested(&label_owned)) {
                    api.prevent_close();
                }
            }
            tauri::WindowEvent::Destroyed => {
                core2.with(|a| a.sm.viewer_window_closed(&label_owned));
                app.state::<crate::native::NativeManager>().window_closed(&label_owned);
                app.state::<ViewerFiles>().clear_label(&label_owned);
                crate::viewer_drop::teardown(&label_owned);
            }
            tauri::WindowEvent::Focused(focused) => {
                let _ = app.emit_to(label_owned.as_str(), "remote:focus", *focused);
            }
            _ => {}
        });
    }
}

impl Ui for WorkbenchUi {
    fn push_state(&self, _core: &Core, state: Value) {
        if self.app.get_webview_window(MAIN).is_some() {
            let _ = self.app.emit_to(MAIN, "remote:state", state);
        }
    }

    fn apply(&self, core: &Core, effect: Effect) {
        match effect {
            Effect::ViewerSignal { label, data } => {
                let _ = self.app.emit_to(label.as_str(), "remote:signal", data);
            }
            Effect::OpenViewer { label, title, .. } => self.open_viewer(&label, &title),
            Effect::FocusViewer { label } => {
                if let Some(w) = self.app.get_webview_window(&label) {
                    let _ = w.unminimize();
                    let _ = w.show();
                    let _ = w.set_focus();
                }
            }
            Effect::ReloadViewer { label } => {
                if let Some(w) = self.app.get_webview_window(&label) {
                    if let Err(e) = w.eval("window.location.reload()") {
                        log::warn!("[remote] 重新加载控制端窗口失败 {e}");
                    }
                }
            }
            Effect::CloseViewerWindow { label } => {
                if let Some(w) = self.app.get_webview_window(&label) {
                    let _ = w.close();
                }
            }
            Effect::AskViewerClose {
                label,
                message,
                detail,
            } => {
                let core = core.clone();
                let mut d = self
                    .app
                    .dialog()
                    .message(if detail.is_empty() {
                        message
                    } else {
                        format!("{message}\n\n{detail}")
                    })
                    .title("断开远程控制")
                    .kind(MessageDialogKind::Info)
                    .buttons(MessageDialogButtons::OkCancelCustom(
                        "断开".into(),
                        "取消".into(),
                    ));
                if let Some(w) = self.app.get_webview_window(&label) {
                    d = d.parent(&w);
                }
                d.show(move |disconnect| {
                    core.with(|a| a.sm.viewer_close_prompt_result(&label, disconnect));
                });
            }
            Effect::AskConfirm {
                conn_id,
                seq,
                title,
                message,
                detail,
            } => {
                let core = core.clone();
                self.app
                    .dialog()
                    .message(format!("{message}\n\n{detail}"))
                    .title(title)
                    .kind(MessageDialogKind::Warning)
                    .buttons(MessageDialogButtons::OkCancelCustom(
                        "允许".into(),
                        "拒绝".into(),
                    ))
                    .show(move |allowed| {
                        core.with(|a| a.sm.confirm_result(&conn_id, seq, allowed));
                    });
            }
            Effect::CancelConfirm { conn_id } => log::info!("[remote] 确认已取消 {conn_id}"),
            Effect::HostStart {
                conn_id,
                peer_id,
                peer_platform,
                ice_servers,
                quality,
            } => {
                self.app.state::<HostManager>().start(
                    core,
                    conn_id,
                    peer_id,
                    peer_platform,
                    ice_servers,
                    quality,
                );
            }
            Effect::HostSignal { conn_id, data } => {
                self.app.state::<HostManager>().signal(&conn_id, data);
            }
            Effect::HostStop { conn_id } => {
                log::info!("[remote] 停止会话 {conn_id}");
                self.app.state::<HostManager>().stop(&conn_id);
            }
            // 被控端悬浮条本项目不做；原生控制端画面由 Rust 收流 + H.264 硬解 + D3D11 呈现在
            // 透明 WebView2 下面（native.rs），工具栏 / 键鼠事件仍由 viewer 页面处理。
            Effect::Overlay(_) => {}
            Effect::NativeOffer { label, conn_id, sdp, ice_servers } => {
                self.app.state::<crate::native::NativeManager>().start(&self.app, core, label, conn_id, sdp, ice_servers);
            }
            Effect::NativeSignal { label, data } => {
                self.app.state::<crate::native::NativeManager>().signal(&label, data);
            }
            Effect::NativeStop { label, conn_id } => {
                self.app.state::<crate::native::NativeManager>().stop(&label, Some(&conn_id));
            }
            Effect::Schedule(..) | Effect::Changed | Effect::Devices => {}
        }
    }
}

/// 在 `setup` 里调用：创建 Core、登记 HostManager、开始连接信令。
pub fn init(app: &AppHandle) {
    let user_data = crate::paths::data_dir().join("remote");
    if let Err(e) = std::fs::create_dir_all(&user_data) {
        crate::error_log::error("远程协助", format!("创建数据目录失败：{e}"));
        return;
    }
    let _ = ppdesk_core::filelog::init(&user_data);
    // 上次被控时改过对方屏幕分辨率、程序没来得及恢复（崩溃 / 被强制结束）：启动时先恢复残留记录
    let restore_dir = user_data.clone();
    let _ = std::thread::Builder::new()
        .name("remote-restore-resolution".into())
        .spawn(move || ppdesk_host::resolution::restore_all(&restore_dir, "启动时恢复上次残留"));
    let version = app.package_info().version.to_string();
    let core = tauri::async_runtime::block_on(async {
        Core::new(CoreConfig {
            user_data: user_data.clone(),
            info: AppInfo {
                version,
                platform: ppdesk_core::platform_name().into(),
                env_server: None,
            },
            auto_accept: dev_flag("PPDESK_AUTO_ACCEPT"),
            e2e_dir: None,
            vault: ppdesk_core::vault::platform(),
        })
    });
    app.manage(core.clone());
    app.manage(HostManager::default());
    app.manage(crate::native::NativeManager::default());
    app.manage(ViewerFiles::default());
    let ui = Arc::new(WorkbenchUi { app: app.clone() });
    core.start(ui);
}

// ---------------------------------------------------------------- Tauri 命令：主窗口

fn require_main(w: &WebviewWindow) -> Result<(), String> {
    if w.label() == MAIN {
        Ok(())
    } else {
        Err("禁止访问".into())
    }
}

pub(crate) fn require_viewer(w: &WebviewWindow) -> Result<(), String> {
    if w.label().starts_with("viewer-") {
        Ok(())
    } else {
        Err("禁止访问".into())
    }
}

#[tauri::command]
pub fn remote_get_state(w: WebviewWindow, core: tauri::State<'_, Core>) -> Result<RemoteState, String> {
    require_main(&w)?;
    let v = core.build_state();
    serde_json::from_value(v).map_err(|e| format!("状态解析失败：{e}"))
}

#[tauri::command]
pub fn remote_set_allow_remote(
    w: WebviewWindow,
    core: tauri::State<'_, Core>,
    v: bool,
) -> Result<(), String> {
    require_main(&w)?;
    core.with(|a| a.set_allow_remote(&json!(v)))?;
    core.push_state();
    Ok(())
}

#[tauri::command]
pub fn remote_set_verify_mode(
    w: WebviewWindow,
    core: tauri::State<'_, Core>,
    mode: String,
) -> Result<(), String> {
    require_main(&w)?;
    core.with(|a| a.set_verify_mode(&json!(mode)))?;
    core.push_state();
    Ok(())
}

#[tauri::command]
pub fn remote_refresh_temp_code(
    w: WebviewWindow,
    core: tauri::State<'_, Core>,
) -> Result<(), String> {
    require_main(&w)?;
    core.with(|a| a.refresh_temp_code());
    core.push_state();
    Ok(())
}

#[tauri::command]
pub fn remote_set_fixed_password(
    w: WebviewWindow,
    core: tauri::State<'_, Core>,
    pw: String,
) -> Result<(), String> {
    require_main(&w)?;
    let r = core.with(|a| a.set_fixed_password(&json!(pw)));
    core.push_state();
    if r.get("ok") == Some(&Value::Bool(true)) {
        Ok(())
    } else {
        Err(r
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("设置固定密码失败")
            .to_string())
    }
}

#[tauri::command]
pub fn remote_set_settings(
    w: WebviewWindow,
    core: tauri::State<'_, Core>,
    partial: Value,
) -> Result<(), String> {
    require_main(&w)?;
    let online = core.signal().online();
    let out = core.with(|a| a.set_settings(&partial, online))?;
    if let Some(name) = out.rename {
        core.signal().send(&json!({"type": "rename", "name": name}));
    }
    if out.restart_signaling {
        core.signal().restart();
    }
    core.push_state();
    Ok(())
}

#[tauri::command]
pub fn remote_connect(
    w: WebviewWindow,
    core: tauri::State<'_, Core>,
    target: String,
) -> Result<(), String> {
    require_main(&w)?;
    let r = core.with(|a| a.connect(&json!(target)));
    if r.get("ok") == Some(&Value::Bool(true)) {
        Ok(())
    } else {
        Err(r
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("发起连接失败")
            .to_string())
    }
}

#[tauri::command]
pub async fn remote_get_devices(
    w: WebviewWindow,
    core: tauri::State<'_, Core>,
) -> Result<Vec<RemoteDevice>, String> {
    require_main(&w)?;
    let v = core.get_devices().await;
    serde_json::from_value(v).map_err(|e| format!("设备列表解析失败：{e}"))
}

#[tauri::command]
pub fn remote_copy_text(w: WebviewWindow, text: String) -> Result<(), String> {
    require_main(&w)?;
    crate::clipboard::write_text(&text)
}

// ---------------------------------------------------------------- Tauri 命令：控制端 viewer

#[tauri::command]
pub fn remote_viewer_get_session(
    w: WebviewWindow,
    core: tauri::State<'_, Core>,
) -> Result<RemoteViewerSession, String> {
    require_viewer(&w)?;
    let label = w.label().to_string();
    let v = core
        .with(|a| a.sm.viewer_get_session(&label))
        .ok_or_else(|| "会话不存在".to_string())?;
    serde_json::from_value(v).map_err(|e| format!("会话解析失败：{e}"))
}

#[tauri::command]
pub fn remote_session_subscribe(w: WebviewWindow, core: tauri::State<'_, Core>) -> Result<(), String> {
    require_viewer(&w)?;
    let label = w.label().to_string();
    core.with(|a| a.sm.viewer_subscribe(&label));
    Ok(())
}

#[tauri::command]
pub fn remote_session_send_signal(
    w: WebviewWindow,
    core: tauri::State<'_, Core>,
    v: Value,
) -> Result<(), String> {
    require_viewer(&w)?;
    let label = w.label().to_string();
    core.with(|a| a.sm.viewer_send_signal(&label, &v));
    Ok(())
}

#[tauri::command]
pub fn remote_viewer_submit_code(
    w: WebviewWindow,
    core: tauri::State<'_, Core>,
    code: String,
    remember: bool,
) -> Result<(), String> {
    require_viewer(&w)?;
    let len = code.chars().map(char::len_utf16).sum::<usize>();
    if len > 64 || code.trim().is_empty() {
        return Ok(());
    }
    let label = w.label().to_string();
    core.with(|a| a.sm.viewer_submit_code(&label, &code, remember));
    Ok(())
}

fn reason_arg(reason: Option<String>) -> String {
    match reason {
        Some(s) if s.chars().count() <= 64 => s,
        _ => "closed".into(),
    }
}

#[tauri::command]
pub fn remote_viewer_close(
    w: WebviewWindow,
    core: tauri::State<'_, Core>,
    reason: Option<String>,
) -> Result<(), String> {
    require_viewer(&w)?;
    let label = w.label().to_string();
    let r = reason_arg(reason);
    let who = core.with(|a| {
        a.sm.controller_by_label(&label).map(|c| {
            if c.peer_name.is_empty() {
                format!("设备 {}", fmt_id(&c.peer_id))
            } else {
                format!("设备 {}（{}）", fmt_id(&c.peer_id), c.peer_name)
            }
        })
    });
    core.with(|a| a.sm.viewer_close(&label, &r));
    if let (Some(who), true) = (who, r != "ended") {
        crate::show_main_window(w.app_handle());
        let _ = w
            .app_handle()
            .emit_to(MAIN, "remote:toast", json!({ "text": format!("已结束与{who}的远程控制") }));
    }
    Ok(())
}

#[tauri::command]
pub fn remote_viewer_ended(
    w: WebviewWindow,
    core: tauri::State<'_, Core>,
    reason: Option<String>,
) -> Result<(), String> {
    require_viewer(&w)?;
    let label = w.label().to_string();
    let r = reason_arg(reason);
    core.with(|a| a.sm.viewer_ended(&label, &r));
    Ok(())
}

#[tauri::command]
pub fn remote_viewer_set_capture_keys(w: WebviewWindow, v: bool) -> Result<(), String> {
    require_viewer(&w)?;
    let _ = v;
    Ok(())
}

#[tauri::command]
pub fn remote_viewer_set_title(
    w: WebviewWindow,
    title: String,
) -> Result<(), String> {
    require_viewer(&w)?;
    if title.chars().count() <= 200 {
        let _ = w.set_title(&title);
    }
    Ok(())
}

#[tauri::command]
pub fn remote_viewer_set_full_screen(w: WebviewWindow, v: bool) -> Result<(), String> {
    require_viewer(&w)?;
    let _ = w.set_fullscreen(v);
    Ok(())
}

#[tauri::command]
pub fn remote_viewer_is_full_screen(w: WebviewWindow) -> Result<bool, String> {
    require_viewer(&w)?;
    Ok(w.is_fullscreen().unwrap_or(false))
}

#[tauri::command]
pub fn remote_viewer_remember(
    w: WebviewWindow,
    core: tauri::State<'_, Core>,
    device: Value,
) -> Result<(), String> {
    require_viewer(&w)?;
    let id = device.get("id").and_then(|x| x.as_str()).unwrap_or("");
    if !ppdesk_core::store::is_device_id(id) {
        return Ok(());
    }
    let s = |k: &str, n: usize| {
        device
            .get(k)
            .and_then(|x| x.as_str())
            .filter(|x| x.chars().count() <= n)
            .unwrap_or("")
            .to_string()
    };
    let dev = json!({
        "id": id,
        "name": s("name", 200),
        "platform": s("platform", 16),
    });
    let label = w.label().to_string();
    core.with(|a| a.sm.viewer_remember(&label, &dev));
    Ok(())
}

/// 控制端「发送文件」：在应用进程里弹系统文件选择框（提权下也可用），选中的路径登记成不透明 id 交给页面
#[tauri::command]
pub async fn remote_viewer_pick_files(
    w: WebviewWindow,
    files: tauri::State<'_, ViewerFiles>,
) -> Result<Vec<RemotePickedFile>, String> {
    require_viewer(&w)?;
    let (tx, rx) = tokio::sync::oneshot::channel();
    w.app_handle()
        .dialog()
        .file()
        .set_title(ppdesk_core::i18n::pick("选择要发送的文件", "Choose files to send"))
        .set_parent(&w)
        .pick_files(move |paths| {
            let _ = tx.send(paths);
        });
    let picked = rx
        .await
        .map_err(|e| format!("选择文件失败：{e}"))?
        .unwrap_or_default();
    let label = w.label().to_string();
    let mut out = Vec::new();
    for path in picked {
        let path = match path.into_path() {
            Ok(p) => p,
            Err(_) => continue,
        };
        let meta = match std::fs::metadata(&path) {
            Ok(m) if m.is_file() => m,
            _ => continue,
        };
        out.push(files.register(&label, path, meta.len()));
    }
    Ok(out)
}

/// 拖进控制端窗口的文件（Tauri 窗口事件给的路径）：登记成不透明 id 交给页面；文件夹单独计数好提示
#[tauri::command]
pub fn remote_viewer_drop_files(
    w: WebviewWindow,
    files: tauri::State<'_, ViewerFiles>,
    paths: Vec<String>,
) -> Result<RemoteDropResult, String> {
    require_viewer(&w)?;
    let label = w.label().to_string();
    let mut out = Vec::new();
    let mut dirs = 0;
    for raw in paths.into_iter().take(200) {
        let path = PathBuf::from(raw);
        match std::fs::metadata(&path) {
            Ok(meta) if meta.is_file() => out.push(files.register(&label, path, meta.len())),
            Ok(meta) if meta.is_dir() => dirs += 1,
            _ => {}
        }
    }
    Ok(RemoteDropResult { files: out, dirs })
}

/// 按不透明 id + 偏移读控制端要发送的文件（二进制 IPC，`sendFile` 按 1MB 一块取）
#[tauri::command]
pub fn remote_viewer_read_file(
    w: WebviewWindow,
    files: tauri::State<'_, ViewerFiles>,
    id: String,
    offset: u64,
    len: u64,
) -> Result<tauri::ipc::Response, String> {
    require_viewer(&w)?;
    let label = w.label().to_string();
    Ok(tauri::ipc::Response::new(files.read(&label, &id, offset, len)?))
}

#[tauri::command]
pub fn remote_clip_read(w: WebviewWindow) -> Result<String, String> {
    require_viewer(&w)?;
    // MVP 不同步剪贴板：控制端读到的本机剪贴板为空（不把 Main 端剪贴板带到会话里）
    Ok(String::new())
}

#[tauri::command]
pub fn remote_clip_write(w: WebviewWindow, text: String) -> Result<(), String> {
    require_viewer(&w)?;
    if text.chars().count() > 4 * 1024 * 1024 {
        return Err("剪贴板内容过大".into());
    }
    crate::clipboard::write_text(&text)
}

/// 控制端 viewer 页面的 console 日志落到本机 `data/remote/logs/ppdesk.log`（PAGE 行），
/// 里面包含每 10 秒一行的 `[viewer] [视频] ...`（控制端解码统计 + 被控端回报的抓屏/编码统计）与 ICE 排障事件
#[tauri::command]
pub fn remote_log_page(level: String, msg: String) -> Result<(), String> {
    let level: String = level.chars().filter(|c| c.is_ascii_alphanumeric()).take(16).collect();
    let msg: String = msg.chars().filter(|c| !c.is_control()).take(4000).collect();
    ppdesk_core::filelog::write_line("PAGE", &format!("[{}] {}", level, msg));
    Ok(())
}

/// 退出前结束远程会话（发 bye、停止被控端管线）
pub fn shutdown(app: &AppHandle) {
    if let Some(core) = app.try_state::<Core>() {
        core.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewer_files_reads_chunks_and_is_label_scoped() {
        let dir = std::env::temp_dir().join(format!("wb-remote-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("chunk.bin");
        std::fs::write(&path, [1u8, 2, 3, 4, 5]).unwrap();

        let files = ViewerFiles::default();
        let f = files.register("viewer-a", path.clone(), 5);
        assert_eq!(f.name, "chunk.bin");
        assert_eq!(f.size, 5);
        assert_eq!(files.read("viewer-a", &f.id, 1, 3).unwrap(), vec![2, 3, 4]);
        assert_eq!(files.read("viewer-a", &f.id, 4, 10).unwrap(), vec![5]);
        assert!(files.read("viewer-a", &f.id, 5, 10).unwrap().is_empty());
        assert!(files.read("viewer-b", &f.id, 0, 5).is_err());

        files.clear_label("viewer-a");
        assert!(files.read("viewer-a", &f.id, 0, 5).is_err());
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_dir(&dir);
    }
}
