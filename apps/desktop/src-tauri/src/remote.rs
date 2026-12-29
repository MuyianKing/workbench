//! 远程协助：把上游 Rust 分支（AGPL-3.0-only，© 2026 prompt2app）的
//! Rust 实现接到 Workbench 的 Tauri 壳上。
//!
//! 七个上游 crate 以 path 依赖放在 `crates/`（认证 / 信令 / 抓屏编码 / 键鼠注入 / webrtc-rs 被控会话 /
//! 核心会话状态机），这里只做三件事：
//! 1. 把 [`mudesk_core::Core`] 装进 Workbench（数据目录 `data/remote/`，日志 `data/remote/logs/mudesk.log`）；
//! 2. 实现 [`mudesk_core::Ui`]：把会话状态机产生的副作用落到 Tauri 窗口 / 事件 / 对话框 / 被控端管线；
//! 3. 暴露 `remote_*` 通道给主窗口（本机 ID / 验证码 / 连接别人）与控制端 viewer 窗口。
//!
//! 上游的会话状态机、SPAKE2 认证、fmac 与 DTLS 指纹核对、抓屏编码管线原样复用；控制端画面一律由
//! 原生控制端（`mudesk-viewer` + D3D11 画面层）播放，没有 WebView 回退。

use mudesk_core::session::Effect;
use mudesk_core::{AppInfo, Core, CoreConfig, Ui};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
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
    /// 用户在最近连接里给这台设备起的备注名（空串 = 没改过）
    pub peer_remark: String,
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

// @contract
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteClipProbe {
    pub seq: u64,
    pub kind: String,
}

// @contract
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteClipItem {
    pub name: String,
    pub size: u64,
}

// @contract
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteClipPrepare {
    pub bid: String,
    pub kind: String,
    pub items: Vec<RemoteClipItem>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skipped: Option<usize>,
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
        // 文件在传输途中被截断 / 改写：报错让前端结束这次传输，不能返回少一截的字节
        if got < want {
            return Err(format!("文件内容已变化（应读 {want} 字节，实际 {got} 字节），请重新选择文件"));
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

/// 控制端剪贴板图片 / 文件同步的暂存：
/// - 发方向（控制端→被控端）：`clipPrepare` 按当前剪贴板拍下一批（文件路径或 PNG 字节），`clipReadRange` 按 bid + 序号取字节；
/// - 收方向（被控端→控制端）：`clipPut` 把分片写进 `data/remote/clip-staging/<bid>/<index>.part`，`clipApply` 改名并放进系统剪贴板。
///
/// 每个 viewer 窗口只保留最新一批发送批次；接收暂存目录只留最新一批（剪贴板里的文件路径要一直有效，不在粘贴前删）。
#[derive(Default)]
pub(crate) struct ViewerClip {
    batches: Mutex<HashMap<String, mudesk_host::clip::OutBatch>>,
    /// 每个窗口当前正在接收的批次号（按窗口隔离，避免多窗口互相删掉暂存目录）
    recv_bid: Mutex<HashMap<String, String>>,
}

/// 接收暂存根目录：与 mudesk-host 被控端同一位置（`data/remote/clip-staging`）
fn clip_staging_root() -> PathBuf {
    crate::paths::data_dir().join("remote").join(mudesk_host::clip::STAGING_DIR)
}

/// 每个控制端窗口独立的暂存目录（`clip-staging/<label>`），`clean_stale` 只清本窗口的旧批次
fn clip_staging_root_for(label: &str) -> PathBuf {
    clip_staging_root().join(label)
}

impl ViewerClip {
    fn set_batch(&self, label: &str, batch: mudesk_host::clip::OutBatch) {
        self.batches
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(label.to_string(), batch);
    }

    fn take_item(&self, label: &str, bid: &str, index: usize) -> Result<mudesk_host::clip::OutItem, String> {
        let guard = self.batches.lock().unwrap_or_else(|p| p.into_inner());
        let batch = guard
            .get(label)
            .filter(|b| b.bid == bid)
            .ok_or_else(|| "文件已失效，请重新选择".to_string())?;
        batch.items.get(index).cloned().ok_or_else(|| "文件序号无效".to_string())
    }

    fn clear_label(&self, label: &str) {
        self.batches
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(label);
        self.recv_bid
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(label);
    }

    /// 收到新一批的第一个分片：校验 bid，并清掉本窗口更早的批次目录
    fn begin_recv(&self, label: &str, bid: &str) -> Result<(), String> {
        if !mudesk_host::clip::valid_bid(bid) {
            return Err("批次号无效".into());
        }
        let mut cur = self.recv_bid.lock().unwrap_or_else(|p| p.into_inner());
        if cur.get(label).map(String::as_str) != Some(bid) {
            let root = clip_staging_root_for(label);
            let _ = std::fs::create_dir_all(&root);
            mudesk_host::clip::clean_stale(&root, bid);
            cur.insert(label.to_string(), bid.to_string());
        }
        Ok(())
    }

    /// 批次号是否就是本窗口当前正在接收的那一批
    fn is_active_recv(&self, label: &str, bid: &str) -> bool {
        self.recv_bid
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(label)
            .is_some_and(|b| b == bid)
    }
}

/// 把控制端收到的分片写到 `root/<bid>/<index>.part`（offset 是写入位置，0 时截断重写）
fn clip_put_chunk(root: &Path, bid: &str, index: usize, offset: u64, data: &[u8]) -> Result<(), String> {
    if !mudesk_host::clip::valid_bid(bid) {
        return Err("批次号无效".into());
    }
    if index >= mudesk_host::clip::FILES_COUNT_MAX {
        return Err("文件序号无效".into());
    }
    let end = offset.checked_add(data.len() as u64).ok_or("偏移无效")?;
    if end > mudesk_host::clip::FILES_MAX {
        return Err("剪贴板文件过大，未同步".into());
    }
    let dir = root.join(bid);
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建暂存目录失败：{e}"))?;
    let path = dir.join(format!("{index}.part"));
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(offset == 0)
        .open(&path)
        .map_err(|e| format!("创建暂存文件失败：{e}"))?;
    file.seek(SeekFrom::Start(offset))
        .map_err(|e| format!("写入暂存文件失败：{e}"))?;
    file.write_all(data)
        .map_err(|e| format!("写入暂存文件失败：{e}"))?;
    Ok(())
}

/// 一批文件收齐后把 `<index>.part` 按剪贴板里的文件名（清理非法字符、重名加序号）改名，返回最终路径
fn clip_materialize_files(root: &Path, bid: &str, names: &[String]) -> Result<Vec<PathBuf>, String> {
    use mudesk_host::files::{extname, sanitize_file_name};
    if !mudesk_host::clip::valid_bid(bid) {
        return Err("批次号无效".into());
    }
    if names.is_empty() || names.len() > mudesk_host::clip::FILES_COUNT_MAX {
        return Err("文件数量无效".into());
    }
    let dir = root.join(bid);
    let mut out = Vec::with_capacity(names.len());
    for (i, raw) in names.iter().enumerate() {
        let src = dir.join(format!("{i}.part"));
        if !src.is_file() {
            return Err(format!("缺少第 {} 个文件", i + 1));
        }
        let safe = sanitize_file_name(raw);
        let ext = extname(&safe);
        let base = &safe[..safe.len() - ext.len()];
        let mut n = 0usize;
        let target = loop {
            let candidate = if n == 0 {
                dir.join(&safe)
            } else {
                dir.join(format!("{base} ({n}){ext}"))
            };
            if !candidate.exists() {
                break candidate;
            }
            n += 1;
            if n > 1000 {
                return Err("无法生成文件名".into());
            }
        };
        std::fs::rename(&src, &target).map_err(|e| format!("保存剪贴板文件失败：{e}"))?;
        out.push(target);
    }
    Ok(out)
}

/// 控制端接收被控端发来的普通文件（`hfile-start` → 二进制分片 → `hfile-end`）：按窗口 + 文件 id
/// 维护打开的文件句柄，边收边落盘到本机「下载」目录，不在内存里攒整份文件。
#[derive(Default)]
pub(crate) struct ViewerRecv {
    entries: Mutex<HashMap<(String, String), RecvEntry>>,
}

struct RecvEntry {
    path: PathBuf,
    file: Option<std::fs::File>,
    size: u64,
    received: u64,
    done: bool,
}

/// 控制端接收文件的保存目录：用户系统「下载」文件夹
fn viewer_download_dir() -> PathBuf {
    let dir = crate::remote_host::user_downloads_dir()
        .or_else(|| std::env::var_os("USERPROFILE").map(|h| PathBuf::from(h).join("Downloads")))
        .unwrap_or_else(|| crate::paths::data_dir().join("downloads"));
    let _ = std::fs::create_dir_all(&dir);
    dir
}

impl ViewerRecv {
    fn start(&self, label: &str, id: &str, name: &str, size: u64) -> Result<(), String> {
        let dir = viewer_download_dir();
        self.start_in(&dir, label, id, name, size)
    }

    fn start_in(&self, dir: &Path, label: &str, id: &str, name: &str, size: u64) -> Result<(), String> {
        if id.is_empty() || id.chars().count() > 64 {
            return Err("文件编号无效".into());
        }
        if size > mudesk_host::files::MAX_FILE_SIZE {
            return Err("文件过大".into());
        }
        let key = (label.to_string(), id.to_string());
        let mut guard = self.entries.lock().unwrap_or_else(|p| p.into_inner());
        if guard.contains_key(&key) {
            return Err("重复的文件编号".into());
        }
        if guard.len() >= 200 {
            return Err("同时接收的文件过多".into());
        }
        let safe = mudesk_host::files::sanitize_file_name(name);
        let (file, path) = mudesk_host::files::create_unique(dir, &safe).map_err(|e| format!("创建文件失败：{e}"))?;
        guard.insert(
            key,
            RecvEntry { path, file: Some(file), size, received: 0, done: false },
        );
        Ok(())
    }

    fn write(&self, label: &str, id: &str, data: &[u8]) -> Result<u64, String> {
        let key = (label.to_string(), id.to_string());
        // 把条目从表里取出再写盘：阻塞的 write_all 不能持着 entries 锁（否则主线程 clear_label / 别的窗口都会被拖住）
        let mut entry = {
            let mut guard = self.entries.lock().unwrap_or_else(|p| p.into_inner());
            guard.remove(&key).ok_or_else(|| "文件传输已失效".to_string())?
        };
        let result = if entry.received.saturating_add(data.len() as u64) > entry.size {
            Err("收到的数据超过声明大小".into())
        } else if let Some(f) = entry.file.as_mut() {
            f.write_all(data).map_err(|e| format!("写入文件失败：{e}")).map(|_| {
                entry.received += data.len() as u64;
                entry.received
            })
        } else {
            Err("文件已结束".into())
        };
        // 无论成功失败都把条目放回去（失败由页面调 cancel 清理；不丢句柄避免半截文件无人删）
        let mut guard = self.entries.lock().unwrap_or_else(|p| p.into_inner());
        guard.insert(key, entry);
        result
    }

    fn finish(&self, label: &str, id: &str) -> Result<String, String> {
        let key = (label.to_string(), id.to_string());
        let mut entry = {
            let mut guard = self.entries.lock().unwrap_or_else(|p| p.into_inner());
            guard.remove(&key).ok_or_else(|| "文件传输已失效".to_string())?
        };
        let path = entry.path.clone();
        if entry.received != entry.size {
            drop(entry.file.take());
            let _ = std::fs::remove_file(&path);
            return Err("文件不完整".into());
        }
        let flushed = entry.file.take().map(|f| f.sync_all()).transpose().map_err(|e| format!("保存文件失败：{e}"));
        if let Err(e) = flushed {
            let _ = std::fs::remove_file(&path);
            return Err(e);
        }
        entry.done = true;
        let path_str = entry.path.to_string_lossy().into_owned();
        let mut guard = self.entries.lock().unwrap_or_else(|p| p.into_inner());
        guard.insert(key, entry);
        Ok(path_str)
    }

    fn cancel(&self, label: &str, id: &str) {
        let key = (label.to_string(), id.to_string());
        let entry = self.entries.lock().unwrap_or_else(|p| p.into_inner()).remove(&key);
        if let Some(mut entry) = entry {
            drop(entry.file.take());
            if !entry.done {
                let _ = std::fs::remove_file(entry.path);
            }
        }
    }

    fn reveal(&self, label: &str, id: &str) -> Result<(), String> {
        let key = (label.to_string(), id.to_string());
        let path = {
            let guard = self.entries.lock().unwrap_or_else(|p| p.into_inner());
            let entry = guard.get(&key).ok_or_else(|| "文件记录已失效".to_string())?;
            if !entry.done {
                return Err("文件尚未接收完成".into());
            }
            entry.path.clone()
        };
        if !path.is_file() {
            return Err("文件已不存在或已被移动".into());
        }
        crate::system::reveal(&path.to_string_lossy());
        Ok(())
    }

    /// 窗口销毁时清理它没收完的文件（已完成的保留）
    fn clear_label(&self, label: &str) {
        // 先在锁内把条目摘出来，删半截文件的阻塞 IO 放到锁外（这个方法在窗口 Destroyed 的主线程上调用）
        let removed: Vec<RecvEntry> = {
            let mut guard = self.entries.lock().unwrap_or_else(|p| p.into_inner());
            let keys: Vec<(String, String)> = guard.keys().filter(|(l, _)| l == label).cloned().collect();
            keys.into_iter().filter_map(|k| guard.remove(&k)).collect()
        };
        for mut entry in removed {
            drop(entry.file.take());
            if !entry.done {
                let _ = std::fs::remove_file(entry.path);
            }
        }
    }
}

// 被控端会话管理与宿主目录见 remote_host.rs（主界面与开机服务拉起的无界面宿主共用）
use crate::remote_host::{dev_flag, HostManager, HostPeer};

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
            tauri::WindowEvent::Destroyed => {
                core2.with(|a| a.sm.viewer_window_closed(&label_owned));
                app.state::<crate::native::NativeManager>().window_closed(&label_owned);
                app.state::<ViewerFiles>().clear_label(&label_owned);
                app.state::<ViewerClip>().clear_label(&label_owned);
                app.state::<ViewerRecv>().clear_label(&label_owned);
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
                peer_h265,
                ice_servers,
                quality,
            } => {
                self.app.state::<HostManager>().start(
                    core,
                    conn_id,
                    HostPeer { id: peer_id, platform: peer_platform, h265: peer_h265 },
                    ice_servers,
                    quality,
                );
            }
            Effect::HostAction { conn_id, action } => {
                let app = self.app.clone();
                let core = core.clone();
                let report_conn = conn_id.clone();
                if let Err(err) = crate::remote_action::execute_with_report(&action, move |action, active| {
                    app.state::<HostManager>().report_action_state(&core, &report_conn, action, active);
                }) {
                    log::warn!("[remote] 快捷指令 {action} 执行失败 {conn_id}：{err}");
                }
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
    let _ = mudesk_core::filelog::init(&user_data);
    // 开机服务拉起的无界面宿主在跑时先让它退出：同一设备 ID 不能同时连信令（互相顶号）
    crate::remote_service::wait_for_headless_host(&user_data, std::time::Duration::from_secs(6));
    // 上次被控时改过对方屏幕分辨率、程序没来得及恢复（崩溃 / 被强制结束）：启动时先恢复残留记录
    let restore_dir = user_data.clone();
    let _ = std::thread::Builder::new()
        .name("remote-restore-resolution".into())
        .spawn(move || mudesk_host::resolution::restore_all(&restore_dir, "启动时恢复上次残留"));
    // 原生控制端着色器编译约 1.6s：启动时后台预编译，首次连接不再多等
    #[cfg(windows)]
    mudesk_viewer::win::render::precompile_shaders();
    let version = app.package_info().version.to_string();
    let core = tauri::async_runtime::block_on(async {
        Core::new(CoreConfig {
            user_data: user_data.clone(),
            info: AppInfo {
                version,
                platform: mudesk_core::platform_name().into(),
                env_server: None,
            },
            auto_accept: dev_flag("MUDESK_AUTO_ACCEPT"),
            e2e_dir: None,
            vault: mudesk_core::vault::platform(),
        })
    });
    app.manage(core.clone());
    app.manage(HostManager::default());
    app.manage(crate::native::NativeManager::default());
    app.manage(ViewerFiles::default());
    app.manage(ViewerClip::default());
    app.manage(ViewerRecv::default());
    let ui = Arc::new(WorkbenchUi { app: app.clone() });
    core.start(ui);
    flush_pending_context_send(app);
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
pub fn remote_set_device_remark(
    w: WebviewWindow,
    core: tauri::State<'_, Core>,
    id: String,
    remark: String,
) -> Result<(), String> {
    require_main(&w)?;
    core.with(|a| a.set_device_remark(&json!(id), &json!(remark)))
}

#[tauri::command]
pub fn remote_remove_device(
    w: WebviewWindow,
    core: tauri::State<'_, Core>,
    id: String,
) -> Result<(), String> {
    require_main(&w)?;
    core.with(|a| a.remove_device(&json!(id)))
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
    files: tauri::State<'_, ViewerFiles>,
    recv: tauri::State<'_, ViewerRecv>,
    reason: Option<String>,
) -> Result<(), String> {
    require_viewer(&w)?;
    let label = w.label().to_string();
    let r = reason_arg(reason);
    // 会话结束：作废本次选过的文件登记、清理没收完的半截文件（窗口保留给「重新连接」）
    files.clear_label(&label);
    recv.clear_label(&label);
    let who = core.with(|a| {
        a.sm.controller_by_label(&label).map(|c| {
            // 提示里只显示设备名：优先取用户在最近连接里改过的备注，没有才退回对方报上来的主机名
            let remark = a.sm.store.find_device(&c.peer_id).map(|d| d.remark.as_str()).filter(|s| !s.is_empty());
            let name = remark.unwrap_or(c.peer_name.as_str());
            if name.is_empty() { "对方".to_string() } else { name.to_string() }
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
    files: tauri::State<'_, ViewerFiles>,
    recv: tauri::State<'_, ViewerRecv>,
    reason: Option<String>,
) -> Result<(), String> {
    require_viewer(&w)?;
    let label = w.label().to_string();
    let r = reason_arg(reason);
    files.clear_label(&label);
    recv.clear_label(&label);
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
    if !mudesk_core::store::is_device_id(id) {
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
        .set_title(mudesk_core::i18n::pick("选择要发送的文件", "Choose files to send"))
        .set_parent(&w)
        .pick_files(move |paths| {
            let _ = tx.send(paths);
        });
    // 文件框是 Windows 原生对话框；窗口在对话框打开期间被销毁时回调不一定再触发，加超时避免 IPC 永久挂起
    let picked = match tokio::time::timeout(std::time::Duration::from_secs(300), rx).await {
        Ok(Ok(Some(paths))) => paths,
        Ok(Ok(None)) => Vec::new(),
        Ok(Err(e)) => return Err(format!("选择文件失败：{e}")),
        Err(_) => return Err("选择文件超时".into()),
    };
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

/// 按不透明 id + 偏移读控制端要发送的文件（二进制 IPC，`sendFile` 按 1MB 一块取）。
/// `(async)`：每块最多 1MB 的磁盘读放到线程池，不占主线程（否则会话里每次取块都可能卡住 UI 与其它 IPC）
#[tauri::command(async)]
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

/// 剪贴板序号与媒体类型（`kind`：`''` 无 / `'img'` 图片 / `'files'` 文件），控制端每秒看有没有变化
#[tauri::command]
pub fn remote_clip_probe(w: WebviewWindow) -> Result<RemoteClipProbe, String> {
    require_viewer(&w)?;
    Ok(RemoteClipProbe {
        seq: crate::clipboard::sequence() as u64,
        kind: crate::clipboard::media_kind().wire().to_string(),
    })
}

/// 把控制端当前剪贴板里的图片 / 文件拍成一批（生成 bid，供 `clipReadRange` 按范围读字节）
#[tauri::command]
pub async fn remote_clip_prepare(
    w: WebviewWindow,
    clip: tauri::State<'_, ViewerClip>,
) -> Result<RemoteClipPrepare, String> {
    require_viewer(&w)?;
    use mudesk_host::clip::{plan_media, ClipMedia};
    let media = match crate::clipboard::media_kind() {
        crate::clipboard::MediaKind::Image => {
            let (width, height, rgba) = crate::clipboard::read_image()?;
            ClipMedia::Image { width, height, rgba }
        }
        crate::clipboard::MediaKind::None => return Err("剪贴板里没有图片".into()),
    };
    let (batch, skipped) = plan_media(media).map_err(|n| n.msg)?;
    let out = RemoteClipPrepare {
        bid: batch.bid.clone(),
        kind: batch.kind.wire().to_string(),
        items: batch
            .items
            .iter()
            .map(|it| RemoteClipItem { name: it.name.clone(), size: it.size })
            .collect(),
        skipped: (skipped > 0).then_some(skipped),
    };
    clip.set_batch(w.label(), batch);
    Ok(out)
}

/// 按 bid + 序号 + 范围读控制端剪贴板那一批的内容（`sendFile` 每次读 1MB）
#[tauri::command]
pub async fn remote_clip_read_range(
    w: WebviewWindow,
    clip: tauri::State<'_, ViewerClip>,
    bid: String,
    index: usize,
    offset: u64,
    len: u64,
) -> Result<tauri::ipc::Response, String> {
    require_viewer(&w)?;
    if len > 4 * 1024 * 1024 {
        return Err("读取范围过大".into());
    }
    let item = clip.take_item(w.label(), &bid, index)?;
    let data = mudesk_host::clip::read_range(&item, offset, len as usize)
        .map_err(|e| format!("读取文件失败：{e}"))?;
    Ok(tauri::ipc::Response::new(data))
}

/// 被控端发来的剪贴板文件的一个分片（请求体是原始字节，bid / index / offset 在请求头里）
#[tauri::command]
pub async fn remote_clip_put(
    w: WebviewWindow,
    clip: tauri::State<'_, ViewerClip>,
    request: tauri::ipc::Request<'_>,
) -> Result<(), String> {
    require_viewer(&w)?;
    let header = |name: &str| {
        request
            .headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
    };
    let bid = header("mudesk-bid").ok_or_else(|| "缺少批次号".to_string())?;
    let index: usize = header("mudesk-index")
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| "文件序号无效".to_string())?;
    let offset: u64 = header("mudesk-offset")
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| "偏移无效".to_string())?;
    let tauri::ipc::InvokeBody::Raw(data) = request.body() else {
        return Err("需要二进制请求体".into());
    };
    if data.len() > 4 * 1024 * 1024 {
        return Err("一次写入的数据过大".into());
    }
    clip.begin_recv(w.label(), &bid)?;
    clip_put_chunk(&clip_staging_root_for(w.label()), &bid, index, offset, data)
}

/// 被控端发来的剪贴板一批收齐：文件改名后写进系统剪贴板（文件列表 / PNG 图片），返回写入后的剪贴板序号
#[tauri::command]
pub async fn remote_clip_apply(
    w: WebviewWindow,
    clip: tauri::State<'_, ViewerClip>,
    bid: String,
    kind: String,
    names: Vec<String>,
) -> Result<u64, String> {
    require_viewer(&w)?;
    // 只允许把本窗口当前正在接收的那一批写进剪贴板（防止旧批 / 串窗口读到别的窗口的暂存内容）
    if !clip.is_active_recv(w.label(), &bid) {
        return Err("批次号已失效".into());
    }
    let root = clip_staging_root_for(w.label());
    match mudesk_host::clip::ClipKind::from_wire(&kind) {
        Some(mudesk_host::clip::ClipKind::Image) => {
            if !mudesk_host::clip::valid_bid(&bid) {
                return Err("批次号无效".into());
            }
            let path = root.join(&bid).join("0.part");
            let bytes = std::fs::read(&path).map_err(|e| format!("读取暂存的图片失败：{e}"))?;
            crate::clipboard::write_png(&bytes, 96)?;
        }
        Some(mudesk_host::clip::ClipKind::Files) => {
            let paths = clip_materialize_files(&root, &bid, &names)?;
            crate::clipboard::write_files(&paths)?;
        }
        _ => return Err("类型无效".into()),
    }
    Ok(crate::clipboard::sequence() as u64)
}

#[tauri::command]
pub async fn remote_clip_read(w: WebviewWindow) -> Result<String, String> {
    require_viewer(&w)?;
    Ok(crate::clipboard::read_text())
}

#[tauri::command]
pub fn remote_clip_write(w: WebviewWindow, text: String) -> Result<(), String> {
    require_viewer(&w)?;
    if text.chars().count() > 4 * 1024 * 1024 {
        return Err("剪贴板内容过大".into());
    }
    crate::clipboard::write_text(&text)
}

#[tauri::command]
pub async fn remote_viewer_recv_start(
    w: WebviewWindow,
    recv: tauri::State<'_, ViewerRecv>,
    id: String,
    name: String,
    size: u64,
) -> Result<(), String> {
    require_viewer(&w)?;
    let label = w.label().to_string();
    recv.start(&label, &id, &name, size)
}

/// 被控端发来的文件分片：原始字节请求体，文件 id 在请求头 `mudesk-id`
#[tauri::command]
pub async fn remote_viewer_recv_write(
    w: WebviewWindow,
    recv: tauri::State<'_, ViewerRecv>,
    request: tauri::ipc::Request<'_>,
) -> Result<u64, String> {
    require_viewer(&w)?;
    let id = request
        .headers()
        .get("mudesk-id")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
        .ok_or_else(|| "缺少文件编号".to_string())?;
    let tauri::ipc::InvokeBody::Raw(data) = request.body() else {
        return Err("需要二进制请求体".into());
    };
    if data.len() > 4 * 1024 * 1024 {
        return Err("一次写入的数据过大".into());
    }
    let label = w.label().to_string();
    recv.write(&label, &id, data)
}

#[tauri::command]
pub async fn remote_viewer_recv_finish(
    w: WebviewWindow,
    recv: tauri::State<'_, ViewerRecv>,
    id: String,
) -> Result<String, String> {
    require_viewer(&w)?;
    let label = w.label().to_string();
    recv.finish(&label, &id)
}

#[tauri::command]
pub async fn remote_viewer_recv_cancel(
    w: WebviewWindow,
    recv: tauri::State<'_, ViewerRecv>,
    id: String,
) -> Result<(), String> {
    require_viewer(&w)?;
    let label = w.label().to_string();
    recv.cancel(&label, &id);
    Ok(())
}

#[tauri::command]
pub async fn remote_viewer_recv_reveal(
    w: WebviewWindow,
    recv: tauri::State<'_, ViewerRecv>,
    id: String,
) -> Result<(), String> {
    require_viewer(&w)?;
    let label = w.label().to_string();
    recv.reveal(&label, &id)
}

// ---------------------------------------------------------------- 资源管理器右键「发送到远程」

/// 解析资源管理器右键菜单传进来的命令行：`--send-remote "<file>" ["<file>" ...]`。
/// 返回值存在即表示这次启动是右键菜单触发的（没有文件时为空 Vec），不应再按 Markdown 打开方式处理。
pub fn parse_send_remote_args(args: &[String]) -> Option<Vec<PathBuf>> {
    let pos = args.iter().position(|a| a == "--send-remote")?;
    Some(args[pos + 1..].iter().filter(|a| !a.is_empty()).map(PathBuf::from).collect())
}

fn message_box(title: &str, text: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONINFORMATION, MB_OK};
    let wide = |s: &str| -> Vec<u16> {
        let mut v: Vec<u16> = s.encode_utf16().collect();
        v.push(0);
        v
    };
    let text = wide(text);
    let title = wide(title);
    unsafe {
        MessageBoxW(std::ptr::null_mut(), text.as_ptr(), title.as_ptr(), MB_OK | MB_ICONINFORMATION);
    }
}

/// 当前最新的活动被控会话（同一个设备被多个控制端连着时取最近开始的）
#[cfg_attr(dev, allow(dead_code))]
fn active_host_session(core: &Core) -> Option<String> {
    let state = core.build_state();
    let list = state.get("activeSessions")?.as_array()?;
    list.iter()
        .filter(|s| s.get("role").and_then(|v| v.as_str()) == Some("host"))
        .max_by_key(|s| s.get("startedAt").and_then(|v| v.as_u64()).unwrap_or(0))
        .and_then(|s| s.get("connId").and_then(|v| v.as_str()).map(str::to_string))
}

/// 主界面还在 setup（remote::init 尚未登记 Core / HostManager）时收到的右键发送：先排队，初始化完成后再处理
static PENDING_CONTEXT_SEND: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
const PENDING_CONTEXT_SEND_MAX: usize = 200;

/// 右键菜单触发（已有主界面实例时由单实例回调调用）：直接把文件交给当前活动被控会话发送给控制端
#[cfg_attr(dev, allow(dead_code))]
pub fn queue_context_send(app: &AppHandle, paths: &[PathBuf]) {
    if app.try_state::<Core>().is_none() || app.try_state::<HostManager>().is_none() {
        // 进程还在启动中（或初始化失败）：先排队，不弹阻塞模态框；初始化完成后 `flush_pending_context_send` 再处理
        let mut q = PENDING_CONTEXT_SEND.lock().unwrap_or_else(|p| p.into_inner());
        for p in paths {
            if q.len() >= PENDING_CONTEXT_SEND_MAX {
                break;
            }
            q.push(p.clone());
        }
        return;
    }
    let Some(core) = app.try_state::<Core>() else { return };
    let Some(conn_id) = active_host_session(core.inner()) else {
        message_box("发送到远程", "当前没有正在控制本机的设备，无法发送文件。");
        return;
    };
    let mut files = Vec::new();
    let mut skipped_dirs = 0usize;
    for path in paths {
        match std::fs::metadata(path) {
            Ok(m) if m.is_file() => {
                let id = mudesk_host::clip::new_bid();
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "file".into());
                files.push(mudesk_host::HostSendFile { id, name, path: path.clone(), size: m.len() });
            }
            Ok(m) if m.is_dir() => skipped_dirs += 1,
            _ => {}
        }
    }
    if files.is_empty() {
        message_box(
            "发送到远程",
            if skipped_dirs > 0 { "暂不支持发送文件夹。" } else { "没有可发送的文件。" },
        );
        return;
    }
    if skipped_dirs > 0 {
        log::warn!("[remote] 右键发送跳过 {skipped_dirs} 个文件夹");
    }
    if let Some(manager) = app.try_state::<HostManager>() {
        if let Err(e) = manager.send_files(&conn_id, files) {
            message_box("发送到远程", &e);
        }
    }
}

/// 初始化完成（Core / HostManager 已登记）后处理启动期间排队的右键发送
fn flush_pending_context_send(app: &AppHandle) {
    let paths = std::mem::take(&mut *PENDING_CONTEXT_SEND.lock().unwrap_or_else(|p| p.into_inner()));
    if !paths.is_empty() {
        queue_context_send(app, &paths);
    }
}

/// 没有主界面实例时（右键启动的新进程）：没有可用的被控会话，提示后退出；
/// 后台服务无界面宿主在跑时尤其不能启动主界面（会顶掉它、结束正在进行的远程会话）
pub fn context_send_unavailable() {
    let headless = crate::paths::data_dir()
        .join("remote")
        .join(crate::remote_host::HOST_PID_FILE)
        .exists();
    message_box(
        "发送到远程",
        if headless {
            "当前远程协助由后台服务运行，无法从右键菜单发送文件。"
        } else {
            "当前没有正在进行的远程会话，无法发送文件。"
        },
    );
}

/// 控制端 viewer 页面的 console 日志落到本机 `data/remote/logs/mudesk.log`（PAGE 行），
/// 里面包含每 10 秒一行的 `[viewer] [视频] ...`（控制端解码统计 + 被控端回报的抓屏/编码统计）与 ICE 排障事件
#[tauri::command]
pub fn remote_log_page(level: String, msg: String) -> Result<(), String> {
    let level: String = level.chars().filter(|c| c.is_ascii_alphanumeric()).take(16).collect();
    let msg: String = msg.chars().filter(|c| !c.is_control()).take(4000).collect();
    mudesk_core::filelog::write_line("PAGE", &format!("[{}] {}", level, msg));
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

        // 文件被截断：报错而不是返回不足的字节（前端据此结束传输并提示重新选择）
        std::fs::write(&path, [1u8, 2]).unwrap();
        assert!(files.read("viewer-a", &f.id, 0, 5).is_err());

        files.clear_label("viewer-a");
        assert!(files.read("viewer-a", &f.id, 0, 5).is_err());
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn viewer_clip_batch_is_label_and_bid_scoped() {
        let dir = std::env::temp_dir().join(format!("wb-remote-clip-prepare-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.bin");
        std::fs::write(&path, [10u8, 11, 12, 13, 14]).unwrap();

        let batch = mudesk_host::clip::OutBatch {
            bid: "bid-1".into(),
            kind: mudesk_host::clip::ClipKind::Files,
            items: vec![mudesk_host::clip::OutItem {
                name: "a.bin".into(),
                size: 5,
                src: mudesk_host::clip::ItemSrc::Path(path.clone()),
            }],
        };
        let clip = ViewerClip::default();
        clip.set_batch("viewer-a", batch);

        let item = clip.take_item("viewer-a", "bid-1", 0).unwrap();
        assert_eq!(item.name, "a.bin");
        assert_eq!(mudesk_host::clip::read_range(&item, 1, 3).unwrap(), vec![11, 12, 13]);
        assert!(clip.take_item("viewer-b", "bid-1", 0).is_err(), "别的窗口取不到");
        assert!(clip.take_item("viewer-a", "bid-other", 0).is_err(), "bid 不对取不到");
        assert!(clip.take_item("viewer-a", "bid-1", 1).is_err(), "序号越界");

        clip.clear_label("viewer-a");
        assert!(clip.take_item("viewer-a", "bid-1", 0).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clip_receive_writes_parts_and_materializes_names() {
        let root = std::env::temp_dir().join(format!("wb-remote-clip-recv-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let bid = "abc-123";
        clip_put_chunk(&root, bid, 0, 0, b"hello ").unwrap();
        clip_put_chunk(&root, bid, 0, 6, b"world").unwrap();
        clip_put_chunk(&root, bid, 1, 0, b"second").unwrap();
        clip_put_chunk(&root, bid, 2, 0, b"third").unwrap();
        assert!(clip_put_chunk(&root, "../escape", 0, 0, b"x").is_err(), "非法批次号被拒");
        assert!(clip_put_chunk(&root, bid, mudesk_host::clip::FILES_COUNT_MAX, 0, b"x").is_err());
        assert!(clip_put_chunk(&root, bid, 0, mudesk_host::clip::FILES_MAX, b"x").is_err());

        let names = vec!["目录\\b.txt".to_string(), "目录/b.txt".to_string(), "c?.txt".to_string()];
        let paths = clip_materialize_files(&root, bid, &names).unwrap();
        assert_eq!(paths[0], root.join(bid).join("b.txt"));
        assert_eq!(paths[1], root.join(bid).join("b (1).txt"), "同名文件加序号");
        assert_eq!(paths[2], root.join(bid).join("c_.txt"), "非法字符被替换");
        assert_eq!(std::fs::read(&paths[0]).unwrap(), b"hello world", "分片按偏移拼起来");
        assert_eq!(std::fs::read(&paths[1]).unwrap(), b"second");
        assert_eq!(std::fs::read(&paths[2]).unwrap(), b"third");
        assert!(!root.join(bid).join("0.part").exists(), ".part 已改名");
        assert!(clip_materialize_files(&root, bid, &names).is_err(), "part 已不存在");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn viewer_recv_streams_to_dir_and_cleans_partial() {
        let dir = std::env::temp_dir().join(format!("wb-remote-recv-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let recv = ViewerRecv::default();

        recv.start_in(&dir, "viewer-a", "f1", "../a.txt", 5).unwrap();
        assert!(recv.write("viewer-b", "f1", b"x").is_err(), "别的窗口写不到");
        assert_eq!(recv.write("viewer-a", "f1", b"he").unwrap(), 2);
        assert!(recv.write("viewer-a", "f1", b"12345678").is_err(), "超过声明大小");
        assert_eq!(recv.write("viewer-a", "f1", b"llo").unwrap(), 5);
        let path = recv.finish("viewer-a", "f1").unwrap();
        assert!(path.ends_with("a.txt"), "路径去掉父目录：{path}");
        assert_eq!(std::fs::read(&path).unwrap(), b"hello");

        recv.start_in(&dir, "viewer-a", "f2", "a.txt", 3).unwrap();
        recv.write("viewer-a", "f2", b"abc").unwrap();
        let p2 = recv.finish("viewer-a", "f2").unwrap();
        assert!(p2.ends_with("a (1).txt"), "同名文件加序号：{p2}");
        assert_eq!(std::fs::read(&p2).unwrap(), b"abc");

        recv.start_in(&dir, "viewer-a", "f3", "part.bin", 10).unwrap();
        recv.write("viewer-a", "f3", b"xy").unwrap();
        assert_eq!(recv.finish("viewer-a", "f3"), Err("文件不完整".into()));
        assert!(!dir.join("part.bin").exists(), "不完整的半截文件删掉");

        recv.start_in(&dir, "viewer-a", "f4", "cancel.bin", 10).unwrap();
        recv.write("viewer-a", "f4", b"ab").unwrap();
        recv.cancel("viewer-a", "f4");
        assert!(!dir.join("cancel.bin").exists(), "取消时删掉半截文件");

        recv.start_in(&dir, "viewer-a", "f5", "open.bin", 10).unwrap();
        recv.write("viewer-a", "f5", b"ab").unwrap();
        recv.clear_label("viewer-a");
        assert!(!dir.join("open.bin").exists(), "窗口关闭删掉没收完的");
        assert!(std::path::Path::new(&path).is_file(), "已完成的本机文件保留");
        assert!(std::path::Path::new(&p2).is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn send_remote_args_parse() {
        let args = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            parse_send_remote_args(&args(&["workbench.exe", "--send-remote", "C:\\a.txt", "D:\\b c.txt"])),
            Some(vec![PathBuf::from("C:\\a.txt"), PathBuf::from("D:\\b c.txt")])
        );
        assert_eq!(parse_send_remote_args(&args(&["workbench.exe", "--send-remote"])), Some(vec![]));
        assert_eq!(parse_send_remote_args(&args(&["workbench.exe", "C:\\a.md"])), None);
        assert_eq!(parse_send_remote_args(&args(&["workbench.exe", "--hidden"])), None);
    }
}
