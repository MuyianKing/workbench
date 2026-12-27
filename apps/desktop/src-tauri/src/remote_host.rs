//! 远程协助被控端的共享会话管理与无界面宿主。
//!
//! 主界面（`remote.rs`）与开机服务拉起的 `--remote-host` 模式共用 [`HostManager`] / [`Env`] / 会话参数：
//! 无界面宿主在交互会话里以 SYSTEM 运行，只做被控端（不建控制端窗口、不弹确认框），抓屏 / 编码 / 注入
//! 全走 `ppdesk-*`，不依赖 Tauri。服务与 GUI 的交接靠 `<user_data>/host.pid` 与 `host.stop` 两个文件。

use ppdesk_core::session::Effect;
use ppdesk_core::{AppInfo, Core, CoreConfig, Ui};
use ppdesk_host::{HostConfig, HostEnv, HostSendFile, HostSession};
use serde_json::Value;
use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// 无界面宿主写下的 PID（GUI 启动时据此等它退出；服务据此判断宿主是否在跑）
pub const HOST_PID_FILE: &str = "host.pid";
/// 服务 / GUI 请求无界面宿主优雅退出的标志文件（宿主每 200ms 查一次）
pub const HOST_STOP_FILE: &str = "host.stop";

// ---------------------------------------------------------------- 被控端会话管理

pub struct Env {
    core: Core,
    /// 无界面宿主用：由数据目录推出启用者用户自己的「下载」文件夹（不做固定 SYSTEM 的 profile）
    downloads: Option<PathBuf>,
}

impl Env {
    pub fn new(core: Core) -> Self {
        Env { core, downloads: None }
    }

    pub fn headless(core: Core, downloads: PathBuf) -> Self {
        Env { core, downloads: Some(downloads) }
    }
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
        crate::clipboard::read_text()
    }

    fn clip_probe(&self) -> (u64, ppdesk_host::clip::ClipKind) {
        let kind = match crate::clipboard::media_kind() {
            crate::clipboard::MediaKind::None => ppdesk_host::clip::ClipKind::None,
            crate::clipboard::MediaKind::Image => ppdesk_host::clip::ClipKind::Image,
        };
        (crate::clipboard::sequence() as u64, kind)
    }

    fn read_clip_media(&self, kind: ppdesk_host::clip::ClipKind) -> Result<ppdesk_host::clip::ClipMedia, String> {
        use ppdesk_host::clip::{ClipKind, ClipMedia};
        match kind {
            ClipKind::Image => {
                let (width, height, rgba) = crate::clipboard::read_image()?;
                Ok(ClipMedia::Image { width, height, rgba })
            }
            ClipKind::Files => Ok(ClipMedia::Files(crate::clipboard::read_files()?)),
            ClipKind::None => Err("剪贴板里没有内容".into()),
        }
    }

    fn write_clip_media(&self, m: ppdesk_host::clip::ClipMedia) -> Result<u64, String> {
        use ppdesk_host::clip::ClipMedia;
        match m {
            ClipMedia::Image { width, height, rgba } => {
                let png = ppdesk_host::clip::encode_png(width, height, &rgba)?;
                crate::clipboard::write_png(&png, 96)?;
            }
            ClipMedia::Files(paths) => crate::clipboard::write_files(&paths)?,
        }
        Ok(crate::clipboard::sequence() as u64)
    }

    fn write_clipboard(&self, text: &str) {
        if let Err(e) = crate::clipboard::write_text(text) {
            log::warn!("[remote] 写剪贴板失败 {e}");
        }
    }

    fn download_dir(&self) -> PathBuf {
        let dir = if let Some(d) = &self.downloads {
            d.clone()
        } else {
            // 用户系统「下载」文件夹（资源管理器里看到的那个，可能被重定向到别的盘 / OneDrive）；
            // 拿不到已知文件夹才退回 %USERPROFILE%\Downloads，再不行才落到数据目录下的 downloads
            user_downloads_dir()
                .or_else(|| std::env::var_os("USERPROFILE").map(|h| PathBuf::from(h).join("Downloads")))
                .unwrap_or_else(|| self.core.user_data().join("downloads"))
        };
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
pub(crate) fn user_downloads_dir() -> Option<PathBuf> {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{FOLDERID_Downloads, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
    unsafe {
        let pw = SHGetKnownFolderPath(&FOLDERID_Downloads, KF_FLAG_DEFAULT, None).ok()?;
        let mut len = 0usize;
        // 路径长度给个硬上限，不对未终止的字符串无界扫描
        while len < 32768 && *pw.0.add(len) != 0 {
            len += 1;
        }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(pw.0, len));
        CoTaskMemFree(Some(pw.0 as _));
        if s.is_empty() { None } else { Some(PathBuf::from(s)) }
    }
}

#[cfg(not(windows))]
pub(crate) fn user_downloads_dir() -> Option<PathBuf> {
    None
}

/// 测试开关（仅 debug 构建读取环境变量；正式包一律关着）。与上游 PPDesk dev-flags 同名。
pub(crate) fn dev_flag(name: &str) -> bool {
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

/// 启动被控会话所需的对端信息（对端 ID、平台与 H.265 能力）
pub struct HostPeer {
    pub id: String,
    pub platform: String,
    pub h265: bool,
}

#[derive(Default)]
pub struct HostManager {
    sessions: Mutex<HashMap<String, HostSession>>,
    /// 无界面宿主（SYSTEM）直接跟随输入桌面注入，不再转给 `--ppdesk-input-helper`
    privileged: bool,
    /// 无界面宿主的外部下载目录（GUI 为 None，走系统「下载」库）
    downloads: Option<PathBuf>,
}

impl HostManager {
    /// 开机服务拉起的无界面宿主用：SYSTEM 身份直注（普通桌面直注 + 安全桌面跟随输入桌面）
    pub fn privileged(downloads: PathBuf) -> Self {
        HostManager { sessions: Mutex::new(HashMap::new()), privileged: true, downloads: Some(downloads) }
    }

    pub fn start(
        &self,
        core: &Core,
        conn_id: String,
        peer: HostPeer,
        ice_servers: Value,
        quality: String,
    ) {
        let cfg = HostConfig {
            conn_id: conn_id.clone(),
            peer_id: peer.id,
            peer_platform: peer.platform,
            peer_h265: peer.h265,
            ice_servers,
            quality,
            host_platform: ppdesk_core::platform_name().into(),
            fake_screens: fake_screen_count(),
            fake_input: dev_flag("PPDESK_FAKE_INPUT"),
            fake_loss: dev_parse::<f64>("PPDESK_FAKE_LOSS").unwrap_or(0.0).clamp(0.0, 0.5),
            fake_net_loss: dev_parse::<f64>("PPDESK_FAKE_NET_LOSS").unwrap_or(0.0).clamp(0.0, 0.5),
            fake_panic: fake_panic_mode(),
            fake_cursor_in_frame: fake_screen_mode() == "cursor",
            privileged: self.privileged,
            user_data: core.user_data().clone(),
        };
        ppdesk_host::set_fake_probe(fake_screen_mode() == "probe");
        let env = Arc::new(match &self.downloads {
            Some(d) => Env::headless(core.clone(), d.clone()),
            None => Env::new(core.clone()),
        });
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

    /// 执行完手机端快捷指令后经信令回报状态（GUI 与无界面宿主都走这里）
    pub fn report_action_state(&self, core: &Core, conn_id: &str, action: &str, active: bool) {
        core.with(|a| a.sm.host_report_action_state(conn_id, action, active));
    }

    pub fn signal(&self, conn_id: &str, data: Value) {
        if let Some(s) = self
            .sessions
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(conn_id)
        {
            s.signal(data);
        }
    }

    pub fn send_files(&self, conn_id: &str, files: Vec<HostSendFile>) -> Result<(), String> {
        let guard = self.sessions.lock().unwrap_or_else(|p| p.into_inner());
        let s = guard.get(conn_id).ok_or_else(|| "远程会话已结束".to_string())?;
        s.send_files(files);
        Ok(())
    }

    pub fn stop(&self, conn_id: &str) {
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

// ---------------------------------------------------------------- 无界面被控端（--remote-host）

/// 无界面宿主：只实现被控端需要的副作用；没有窗口、没有控制端，确认框一律拒绝。
struct HeadlessUi {
    manager: Arc<HostManager>,
}

impl Ui for HeadlessUi {
    fn push_state(&self, _core: &Core, _state: Value) {}

    fn apply(&self, core: &Core, effect: Effect) {
        match effect {
            Effect::HostStart {
                conn_id,
                peer_id,
                peer_platform,
                peer_h265,
                ice_servers,
                quality,
            } => {
                self.manager.start(
                    core,
                    conn_id,
                    HostPeer { id: peer_id, platform: peer_platform, h265: peer_h265 },
                    ice_servers,
                    quality,
                );
            }
            Effect::HostAction { conn_id, action } => {
                let core = core.clone();
                let manager = self.manager.clone();
                if let Err(err) = crate::remote_action::execute_with_report(&action, move |action, active| {
                    manager.report_action_state(&core, &conn_id, action, active);
                }) {
                    log::warn!("[remote-host] 快捷指令 {action} 执行失败：{err}");
                }
            }
            Effect::HostSignal { conn_id, data } => self.manager.signal(&conn_id, data),
            Effect::HostStop { conn_id } => {
                log::info!("[remote-host] 停止会话 {conn_id}");
                self.manager.stop(&conn_id);
            }
            Effect::AskConfirm {
                conn_id,
                seq,
                message,
                ..
            } => {
                // 无人值守（开机未登录 / 无界面宿主）：没人能点确认框，直接拒绝并记日志
                log::warn!(
                    "[remote-host] 无人值守下收到确认请求 {conn_id}（{message}），自动拒绝；需自动同意请关闭「连接前确认」"
                );
                core.with(|a| a.sm.confirm_result(&conn_id, seq, false));
            }
            Effect::CancelConfirm { conn_id } => log::info!("[remote-host] 确认已取消 {conn_id}"),
            // 控制端窗口 / 原生画面只属于 GUI：无界面宿主不会发起连接，收到也忽略
            Effect::ViewerSignal { .. }
            | Effect::OpenViewer { .. }
            | Effect::FocusViewer { .. }
            | Effect::ReloadViewer { .. }
            | Effect::CloseViewerWindow { .. }
            | Effect::AskViewerClose { .. }
            | Effect::Overlay(_)
            | Effect::NativeOffer { .. }
            | Effect::NativeSignal { .. }
            | Effect::NativeStop { .. }
            | Effect::Schedule(..)
            | Effect::Changed
            | Effect::Devices => {}
        }
    }
}

/// 由数据目录推出启用者用户自己的「下载」文件夹：`<home>\AppData\Roaming\Workbench\data\remote` → `<home>\Downloads`；
/// 推不出来（数据目录被挪走）就退回 SYSTEM profile 的 Downloads / 数据目录下的 downloads
fn headless_downloads(user_data: &Path) -> PathBuf {
    let mut cur = Some(user_data);
    while let Some(p) = cur {
        if p.file_name().is_some_and(|n| n.eq_ignore_ascii_case("AppData")) {
            if let Some(home) = p.parent() {
                let d = home.join("Downloads");
                let _ = std::fs::create_dir_all(&d);
                return d;
            }
        }
        cur = p.parent();
    }
    let dir = std::env::var_os("USERPROFILE")
        .map(|h| PathBuf::from(h).join("Downloads"))
        .unwrap_or_else(|| user_data.join("downloads"));
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// `--remote-host <user_data>`：开机服务拉起的无界面被控端宿主（SYSTEM，交互会话内），
/// 不初始化 Tauri / WebView2；每 200ms 查 `host.stop`，收到后优雅结束全部会话、删 PID 文件退出。
pub fn run_headless_cli(args: &[OsString]) -> i32 {
    let Some(dir) = args.first() else {
        eprintln!("--remote-host 需要数据目录参数");
        return 2;
    };
    let user_data = PathBuf::from(dir);
    if let Err(e) = std::fs::create_dir_all(&user_data) {
        eprintln!("创建远程协助数据目录失败：{e}");
        return 3;
    }
    let _ = ppdesk_core::filelog::init(&user_data);
    // 上一轮（被强杀）留下的停止标志先清掉，免得一启动就退出
    let _ = std::fs::remove_file(user_data.join(HOST_STOP_FILE));
    let pid_path = user_data.join(HOST_PID_FILE);
    if let Err(e) = std::fs::write(&pid_path, std::process::id().to_string()) {
        log::error!("[remote-host] 写 PID 文件失败：{e}");
    }
    // 上次被控时改过对方屏幕分辨率、程序没来得及恢复：启动时先恢复残留记录
    let restore_dir = user_data.clone();
    let _ = std::thread::Builder::new()
        .name("remote-restore-resolution".into())
        .spawn(move || ppdesk_host::resolution::restore_all(&restore_dir, "启动时恢复上次残留"));

    // 隐私屏窗口线程：无界面宿主（SYSTEM）也要能响应手机端一键黑屏。
    // 启动时先还原上次异常退出留下的亮度，再起专用窗口线程，其它线程只投递消息。
    crate::privacy_brightness::recover_on_startup();
    let _ = std::thread::Builder::new()
        .name("privacy-screen".into())
        .spawn(crate::privacy_screen::run_message_loop);

    let rt = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            log::error!("[remote-host] 创建 tokio 运行时失败：{e}");
            let _ = std::fs::remove_file(&pid_path);
            return 4;
        }
    };
    let _guard = rt.enter();
    let core = Core::new(CoreConfig {
        user_data: user_data.clone(),
        info: AppInfo {
            version: env!("CARGO_PKG_VERSION").to_string(),
            platform: ppdesk_core::platform_name().into(),
            env_server: None,
        },
        auto_accept: dev_flag("PPDESK_AUTO_ACCEPT"),
        e2e_dir: None,
        vault: ppdesk_core::vault::platform(),
    });
    log::info!(
        "[remote-host] 无界面被控端启动（pid {}，数据目录 {}）",
        std::process::id(),
        user_data.display()
    );
    core.start(Arc::new(HeadlessUi {
        manager: Arc::new(HostManager::privileged(headless_downloads(&user_data))),
    }));

    let stop_path = user_data.join(HOST_STOP_FILE);
    let me = std::process::id().to_string();
    let mut ticks = 0u32;
    let mut stolen = false;
    while !stop_path.exists() {
        std::thread::sleep(Duration::from_millis(200));
        ticks += 1;
        if ticks.is_multiple_of(5) {
            // PID 文件被主界面 / 新宿主接管后，本进程不再是被登记的宿主：自行退出，避免两个进程同时连信令
            let cur = std::fs::read_to_string(&pid_path).map(|s| s.trim().to_string()).unwrap_or_default();
            if cur != me {
                log::warn!("[remote-host] PID 文件已变更（{cur}），本宿主退出");
                stolen = true;
                break;
            }
        }
    }
    log::info!("[remote-host] 收到停止信号，结束会话并退出");
    crate::privacy_screen::shutdown();
    core.shutdown();
    if !stolen {
        let _ = std::fs::remove_file(&pid_path);
        let _ = std::fs::remove_file(&stop_path);
    }
    0
}
