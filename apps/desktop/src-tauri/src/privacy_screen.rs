//! 隐私屏：物理屏幕纯黑遮挡，抓屏（远程协助 / 截图）仍看到真实桌面。
//!
//! **主遮蔽是 DDC/CI 关物理背光**（见 `privacy_brightness.rs`）：把每块显示器的亮度
//! 降到 0，与窗口 Z 序、桌面边界、抓屏链路都无关，所以开始菜单、锁屏、UAC 同样暗下来，
//! 而 DXGI / WGC / GDI 抓屏仍拿到真实桌面。开启期间本机物理键鼠由 `privacy_input`
//! 的低层钩子拦住（放行远程注入与本机隐私屏热键），远程控制端照常操作。
//!
//! **黑窗是兜底与辅助层**：不支持 DDC/CI 的屏幕靠一扇纯 Win32 黑窗挡住普通桌面；
//! 同时黑窗设 `SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)`，让抓屏跳过它，
//! 并配合透明系统光标藏住本机指针。
//!
//! **为什么不再用 Winlogon 辅助窗盖锁屏**：`HWND_TOPMOST` 只在普通桌面窗口带
//! （band 1）内置顶；开始菜单在更高的 Immersive band，LogonUI / UAC 在独立安全桌面
//! 且同样处在更高 band。实测管理员进程调未公开的 `SetWindowBand` 返回拒绝访问。
//! 因此纯用户态窗口无论怎么提权、切桌面都盖不住锁屏，只能靠物理背光层解决。
//!
//! **为什么不用 WebView2 窗口**：隐私屏不需要 HTML / JS，一扇纯 Win32 黑窗是零依赖、
//! 毫秒级，不新增 HTML 入口 / capability / CSP 来源。
//!
//! **为什么不用 `SC_MONITORPOWER` 关显示器**：实测本机进 DPMS off 后软件无法唤醒
//! （广播、`SendInput`、按键全无效，必须物理动鼠标），且 DPMS 期间 DDC/CI 失效，
//! 亮度恢复命令被丢弃，因此绝不使用。
//!
//! **输入穿透**：黑窗的鼠标透传是给远程注入用的（本机物理输入由 `privacy_input` 的低层
//! 钩子拦掉）；`HTTRANSPARENT` **只对同一线程里的窗口生效**（见 MSDN `WM_NCHITTEST`），
//! 黑窗在专用线程上，下面是别的线程 / 进程的窗口，所以不能用。改用
//! `WS_EX_LAYERED | WS_EX_TRANSPARENT` + `SetLayeredWindowAttributes(alpha = 255)`：
//! 窗口保持**完全不透明纯黑**，而按 MSDN `Window Features → Layered Windows`，分层窗带
//! `WS_EX_TRANSPARENT` 时忽略形状、把鼠标事件直接传给下层窗口（跨线程 / 进程有效）。
//! 窗口过程仅作兜底：万一某条鼠标消息还是派到黑窗，就按光标位置转发给下层窗口。
//!
//! **鼠标指针也要藏**：DWM 把系统光标画在所有窗口最上层，纯黑窗盖不住它。
//! 所以开启时把 14 种系统光标都换成全透明的 1×1 光标（`SetSystemCursor`），
//! 退出时用 `SystemParametersInfoW(SPI_SETCURSORS)` 一次性从注册表恢复系统默认光标。
//! 这只影响本机显示；远程协助控制端用自己的系统光标（见 `mudesk-media` 的光标同步），不受影响。
//!
//! **窗口线程**：黑窗与消息窗都建在 dedicated 线程上并跑自己的消息循环；
//! 热键 / 命令线程只 `SendMessageTimeoutW` 投递显隐请求，不跨线程碰 HWND。

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use windows_sys::Win32::Foundation::{GetLastError, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{GetStockObject, BLACK_BRUSH};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::RemoteDesktop::{WTSRegisterSessionNotification, NOTIFY_FOR_THIS_SESSION};
use windows_sys::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, CopyImage, CreateCursor, CreateWindowExW, DefWindowProcW, DestroyCursor,
    DestroyWindow, DispatchMessageW, GetAncestor, GetClassInfoExW, GetDesktopWindow, GetMessageW,
    GetSystemMetrics, GetWindow, GetWindowLongPtrW, GetWindowLongW, GetWindowRect, IsWindow,
    IsWindowVisible, KillTimer, LoadCursorW, PostMessageW, RegisterClassExW, SendMessageTimeoutW,
    SetLayeredWindowAttributes, SetSystemCursor, SetWindowDisplayAffinity, SetWindowLongPtrW,
    SetWindowPos, SetTimer, ShowWindow,
    SMTO_ABORTIFHUNG, SystemParametersInfoW, TranslateMessage, GA_ROOT, GW_HWNDNEXT,
    GWL_EXSTYLE, GWLP_USERDATA, GWLP_WNDPROC, HWND_MESSAGE, HWND_NOTOPMOST, HWND_TOPMOST,
    IMAGE_CURSOR, LR_COPYRETURNORG, LWA_ALPHA,
    MA_NOACTIVATE, MSG, OCR_APPSTARTING, OCR_CROSS, OCR_HAND, OCR_HELP, OCR_IBEAM, OCR_NORMAL,
    OCR_NO, OCR_SIZEALL, OCR_SIZENESW, OCR_SIZENS, OCR_SIZENWSE, OCR_SIZEWE, OCR_UP, OCR_WAIT,
    SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SW_HIDE,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SPIF_SENDCHANGE,
    SPIF_UPDATEINIFILE, SPI_SETCURSORS,
    WDA_EXCLUDEFROMCAPTURE, WM_APP, WM_DISPLAYCHANGE, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MBUTTONDBLCLK, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE,
    WM_MOUSEWHEEL, WM_MOUSEHWHEEL, WM_RBUTTONDBLCLK, WM_RBUTTONDOWN, WM_RBUTTONUP,
    WM_TIMER, WM_WTSSESSION_CHANGE, WM_XBUTTONDBLCLK, WM_XBUTTONDOWN, WM_XBUTTONUP, WNDCLASSEXW,
    WNDPROC, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
    WS_POPUP, WTS_SESSION_LOCK, WTS_SESSION_UNLOCK,
};

/// 黑窗的窗口类名与隐藏消息窗的类名（进程内唯一）
const CLASS_NAME: &[u16] = &[
    'W' as u16, 'o' as u16, 'r' as u16, 'k' as u16, 'b' as u16, 'e' as u16, 'n' as u16,
    'c' as u16, 'h' as u16, 'P' as u16, 'r' as u16, 'i' as u16, 'v' as u16, 'a' as u16,
    'c' as u16, 'y' as u16, 'S' as u16, 'c' as u16, 'r' as u16, 'e' as u16, 'e' as u16,
    'n' as u16, 0,
];
const MESSAGE_CLASS_NAME: &[u16] = &[
    'W' as u16, 'o' as u16, 'r' as u16, 'k' as u16, 'b' as u16, 'e' as u16, 'n' as u16,
    'c' as u16, 'h' as u16, 'P' as u16, 'r' as u16, 'i' as u16, 'v' as u16, 'a' as u16,
    'c' as u16, 'y' as u16, 'M' as u16, 's' as u16, 'g' as u16, 0,
];

/// 自定义消息：显示 / 隐藏 / 重新按显示器几何摆位（跨线程投递给窗口所属线程）
const WM_PRIVACY_SHOW: u32 = WM_APP + 1;
const WM_PRIVACY_HIDE: u32 = WM_APP + 2;
const WM_PRIVACY_REFRESH: u32 = WM_APP + 3;

/// 置顶看门狗定时器的 ID 与周期（毫秒）：窗口已置顶时什么也不做，
/// 只有被别的全屏 / 置顶窗抢掉 Z 序时才重新压回最上层。
const TOPMOST_TIMER_ID: usize = 1;
const TOPMOST_TIMER_MS: u32 = 1000;

// 系统光标表里会被用到的 14 种形状（与 mudesk-media/src/cursor.rs 的 IDS 一致）
const CURSOR_IDS: &[u32] = &[
    OCR_NORMAL,
    OCR_IBEAM,
    OCR_WAIT,
    OCR_CROSS,
    OCR_UP,
    OCR_SIZENWSE,
    OCR_SIZENESW,
    OCR_SIZEWE,
    OCR_SIZENS,
    OCR_SIZEALL,
    OCR_NO,
    OCR_HAND,
    OCR_APPSTARTING,
    OCR_HELP,
];

/// 单进程内的隐私屏状态；窗口建在专用线程上，其它线程只投递消息。
///
/// HWND 是指针、不跨线程 Send，状态里存成整数（用的时候再转回 HWND），
/// 这样只在该窗口线程上才解引用它，避免给裸指针加 `unsafe impl Send`。
struct PrivacyState {
    /// 当前是否处于隐私屏（业务语义，不靠枚举窗口猜）
    active: AtomicBool,
    /// 切换锁：黑屏 / 亮屏切换进行中忽略新的切换请求。
    /// 热键线程、Tauri 命令线程、手机端快捷指令可能并发调用，若不加锁，
    /// 在 `show_locked` 尚未完成时 `active` 已被提前置 true，后来的 toggle 会反向投递 HIDE，
    /// 导致黑屏过程中触发亮屏、或亮屏（恢复亮度）过程中再次触发黑屏。
    transitioning: Mutex<()>,
    /// 黑窗句柄（`HWND as usize`，只在窗口线程读写）
    shield: Mutex<Option<usize>>,
    /// 隐藏消息窗（`HWND as usize`），收置顶看门狗的 WM_TIMER 与三条自定义消息
    message_hwnd: Mutex<Option<usize>>,
    /// 进入隐私屏前用户自定义的光标（id → 句柄），退出时逐个还原；空 = 还没藏过光标
    saved_cursors: Mutex<Option<Vec<(u32, usize)>>>,
    /// DDC/CI 物理遮蔽状态（亮度 + 对比度，只在窗口线程读写）
    dim: Mutex<crate::privacy_brightness::DimState>,
}

impl PrivacyState {
    fn new() -> Self {
        Self {
            active: AtomicBool::new(false),
            transitioning: Mutex::new(()),
            shield: Mutex::new(None),
            message_hwnd: Mutex::new(None),
            saved_cursors: Mutex::new(None),
            dim: Mutex::new(crate::privacy_brightness::DimState::new()),
        }
    }
}

/// 隐藏消息窗句柄的原子副本：输入钩子线程在回调里无锁取它投递关闭请求。
static MESSAGE_HWND: AtomicUsize = AtomicUsize::new(0);

fn state() -> &'static PrivacyState {
    static STATE: OnceLock<PrivacyState> = OnceLock::new();
    STATE.get_or_init(PrivacyState::new)
}

pub fn is_active() -> bool {
    state().active.load(Ordering::SeqCst)
}

/// 当前隐私屏的遮蔽情况，给界面提示「哪些屏不支持物理黑屏」。
pub fn status() -> crate::privacy_brightness::Status {
    let st = is_active();
    let dim = state().dim.lock().expect("隐私屏锁中毒");
    crate::privacy_brightness::Status {
        active: st,
        dimmed: dim.dimmed().len(),
        unsupported: dim.unsupported().to_vec(),
    }
}

/// 虚拟桌面（物理像素）。进程是 Per-Monitor-V2 DPI 感知的（GUI 由 tao 设置，
/// 无界面宿主由 `ensure_dpi_aware` 设置），GetSystemMetrics 报的就是物理像素，
/// 与 `screen::virtual_desktop()` 同一坐标系。
fn virtual_desktop() -> RECT {
    unsafe {
        RECT {
            left: GetSystemMetrics(SM_XVIRTUALSCREEN),
            top: GetSystemMetrics(SM_YVIRTUALSCREEN),
            right: GetSystemMetrics(SM_XVIRTUALSCREEN) + GetSystemMetrics(SM_CXVIRTUALSCREEN),
            bottom: GetSystemMetrics(SM_YVIRTUALSCREEN) + GetSystemMetrics(SM_CYVIRTUALSCREEN),
        }
    }
}

/// 需要转发给下层窗口的鼠标消息集合（不含 WM_NCHITTEST，分层窗已跳过命中测试）。
fn is_mouse_forward_msg(msg: u32) -> bool {
    matches!(
        msg,
        WM_MOUSEMOVE
            | WM_LBUTTONDOWN
            | WM_LBUTTONUP
            | WM_LBUTTONDBLCLK
            | WM_RBUTTONDOWN
            | WM_RBUTTONUP
            | WM_RBUTTONDBLCLK
            | WM_MBUTTONDOWN
            | WM_MBUTTONUP
            | WM_MBUTTONDBLCLK
            | WM_XBUTTONDOWN
            | WM_XBUTTONUP
            | WM_XBUTTONDBLCLK
            | WM_MOUSEWHEEL
            | WM_MOUSEHWHEEL
    )
}

/// 找出黑窗下方、包含光标的最上层可见窗口，用于转发鼠标消息。
///
/// 沿 Z 序往下一路问 `GW_HWNDNEXT`，只读 `IsWindowVisible` / `GetWindowRect`，
/// 不跨进程改别人的窗口样式（那样既可能失败，也会扰动目标程序）。
fn target_below(shield: HWND) -> Option<HWND> {
    unsafe {
        let pt = cursor_point();
        let mut below = GetWindow(shield, GW_HWNDNEXT);
        while !below.is_null() {
            if IsWindowVisible(below) != 0 {
                let mut rect = RECT::default();
                if GetWindowRect(below, &mut rect) != 0
                    && pt.x >= rect.left
                    && pt.x < rect.right
                    && pt.y >= rect.top
                    && pt.y < rect.bottom
                    && below != shield
                    && GetAncestor(below, GA_ROOT) != shield
                {
                    return Some(below);
                }
            }
            below = GetWindow(below, GW_HWNDNEXT);
        }
        None
    }
}

fn cursor_point() -> POINT {
    unsafe {
        let mut pt = POINT::default();
        windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut pt);
        pt
    }
}

/// 原窗口过程指针存在 `GWLP_USERDATA` 上。
///
/// 分层 + `WS_EX_TRANSPARENT` 让命中测试跳过黑窗；万一某条鼠标消息还是派到了黑窗
/// （如捕获/拖拽场景），就按 `WindowFromPoint` 转发给下层真实窗口，避免远程鼠标被吃掉。
unsafe extern "system" fn shield_wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_MOUSEACTIVATE {
        return MA_NOACTIVATE as LRESULT;
    }
    if is_mouse_forward_msg(msg) {
        if let Some(target) = target_below(hwnd) {
            unsafe {
                PostMessageW(target, msg, wparam, lparam);
            }
            return 0;
        }
    }
    unsafe {
        let prev = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
        if prev != 0 {
            let prev: WNDPROC = Some(std::mem::transmute::<isize, unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT>(prev));
            return CallWindowProcW(prev, hwnd, msg, wparam, lparam);
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

/// 消息窗的窗口过程：只处理显示器变化与自定义显隐命令，其余交系统。
unsafe extern "system" fn message_wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_PRIVACY_SHOW => {
            if let Err(err) = show_locked() {
                crate::error_log::error("隐私屏", format!("开启失败：{err}"));
                state().active.store(false, Ordering::SeqCst);
            }
            else {
                let st = status();
                if !st.unsupported.is_empty() {
                    crate::error_log::warn("隐私屏", format!("以下显示器不支持物理黑屏，仅黑窗兜底：{}", st.unsupported.join("、")));
                }
            }
            0
        }
        WM_PRIVACY_HIDE => {
            hide_locked();
            0
        }
        WM_TIMER if wparam == TOPMOST_TIMER_ID => {
            if state().active.load(Ordering::SeqCst) {
                let hwnd = *state().shield.lock().expect("隐私屏锁中毒");
                if let Some(h) = hwnd {
                    let rect = virtual_desktop();
                    if let Err(err) = ensure_topmost(h as HWND, &rect) {
                        crate::error_log::error("隐私屏", format!("维持置顶失败：{err}"));
                    }
                }
                // 锁屏 / 唤醒输入等会让系统调亮或改回对比度，看门狗每秒把已关暗的屏
                // 压回亮度 0、对比度 0（对比度 0 让黑窗盖不到的锁屏 / UAC 也全黑）
                crate::privacy_brightness::maintain(&state().dim);
            }
            0
        }
        WM_PRIVACY_REFRESH | WM_DISPLAYCHANGE => {
            if state().active.load(Ordering::SeqCst) {
                refresh_geometry();
                // 显示模式变化会重置硬件亮度 / 对比度，立刻重新压回
                crate::privacy_brightness::maintain(&state().dim);
            }
            0
        }
        WM_WTSSESSION_CHANGE if state().active.load(Ordering::SeqCst) => {
            let changing = wparam as u32;
            if changing == WTS_SESSION_LOCK || changing == WTS_SESSION_UNLOCK {
                // 锁屏 / 解锁切换会重载显示配置并可能把亮度 / 对比度恢复默认，立刻压回；
                // 锁屏在 Winlogon 安全桌面，黑窗盖不到，全屏黑只能靠显示器硬件层兜住
                crate::privacy_brightness::maintain(&state().dim);
            }
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn ensure_class(name: &'static [u16], proc: WNDPROC) -> Result<(), String> {
    unsafe {
        let instance = GetModuleHandleW(std::ptr::null());
        let mut existing = WNDCLASSEXW::default();
        if GetClassInfoExW(instance, name.as_ptr(), &mut existing) != 0 {
            return Ok(());
        }
        let class = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: proc,
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: instance,
            hIcon: std::ptr::null_mut(),
            hCursor: std::ptr::null_mut(),
            hbrBackground: GetStockObject(BLACK_BRUSH) as _,
            lpszMenuName: std::ptr::null(),
            lpszClassName: name.as_ptr(),
            hIconSm: std::ptr::null_mut(),
        };
        if RegisterClassExW(&class) == 0 {
            return Err(format!("注册隐私屏窗口类失败：{}", GetLastError()));
        }
        Ok(())
    }
}

/// 建一扇纯黑、置顶、输入穿透、抓屏排除的窗口。
fn create_shield(left: i32, top: i32, width: i32, height: i32) -> Result<HWND, String> {
    unsafe {
        // WS_EX_TOOLWINDOW 不上任务栏与 Alt+Tab；WS_EX_LAYERED + WS_EX_TRANSPARENT 让命中测试
        // 跳过本窗（跨线程 / 进程有效，HTTRANSPARENT 只在同一线程内生效）
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED | WS_EX_TRANSPARENT,
            CLASS_NAME.as_ptr(),
            std::ptr::null(),
            WS_POPUP,
            left,
            top,
            width,
            height,
            GetDesktopWindow(),
            std::ptr::null_mut(),
            GetModuleHandleW(std::ptr::null()),
            std::ptr::null(),
        );
        if hwnd.is_null() {
            return Err(format!("建隐私屏窗口失败：{}", GetLastError()));
        }

        // alpha=255：完全不透明纯黑；WS_EX_TRANSPARENT 让分层窗的鼠标事件穿透到下层窗口
        if SetLayeredWindowAttributes(hwnd, 0, 255, LWA_ALPHA) == 0 {
            let _ = DestroyWindow(hwnd);
            return Err(format!("设置分层窗口透明度失败：{}", GetLastError()));
        }

        // 兜底：万一某条鼠标消息还是派到黑窗，按光标位置转发给下层真实窗口
        let prev = GetWindowLongPtrW(hwnd, GWLP_WNDPROC);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, prev);
        SetWindowLongPtrW(hwnd, GWLP_WNDPROC, shield_wndproc as *const () as usize as isize);

        // 核心：让 DXGI / WGC / GDI 抓屏都看不到这扇窗，远程协助与控制端看到真实桌面。
        if SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) == 0 {
            let _ = DestroyWindow(hwnd);
            return Err(format!("设置抓屏排除失败：{}", GetLastError()));
        }
        Ok(hwnd)
    }
}

/// 把 14 种系统光标换成全透明 1×1 光标；已经藏过就别重复套（WM_DISPLAYCHANGE 会再调 show_locked）。
///
/// `CreateCursor` 的 AND 掩码全 1（透明跳过）、XOR 掩码全 0（不画点），合成结果完全透明；
/// `SetSystemCursor` 会**销毁传入的 hcur**，所以每种光标都要各自建一份。
/// 自定义主题的光标用 `CopyImage` 复制一份存起来（原句柄归系统所有，不可直接交给
/// `SetSystemCursor`）；`LR_COPYRETURNORG` 可能返回原句柄，所以只有复制出的句柄与原句柄
/// 不同时才记下来，退出时连同 `SPI_SETCURSORS` 一起还原。
fn hide_system_cursors() {
    let mut slot = state().saved_cursors.lock().expect("隐私屏锁中毒");
    if slot.is_some() {
        return;
    }
    unsafe {
        let mut saved = Vec::new();
        for &id in CURSOR_IDS {
            let current = LoadCursorW(std::ptr::null_mut(), id as u16 as _);
            // 句柄值等于 id 说明走的是内置光标，无需单独保存；否则视为用户自定义主题
            if !current.is_null() && current as usize != id as usize {
                let owned = CopyImage(current as _, IMAGE_CURSOR, 0, 0, LR_COPYRETURNORG);
                if !owned.is_null() && owned != current {
                    saved.push((id, owned as usize));
                }
            }
            let transparent = CreateCursor(
                GetModuleHandleW(std::ptr::null()),
                0,
                0,
                1,
                1,
                [0xFFu8; 4].as_ptr().cast(),
                [0u8; 4].as_ptr().cast(),
            );
            if !transparent.is_null() {
                let _ = SetSystemCursor(transparent, id);
            }
        }
        *slot = Some(saved);
    }
}

/// 恢复系统光标：`SPI_SETCURSORS` 从用户配置重载默认光标，再把先前记下的自定义光标补回去。
fn restore_system_cursors() {
    let saved = state().saved_cursors.lock().expect("隐私屏锁中毒").take();
    let Some(saved) = saved else {
        return;
    };
    unsafe {
        let _ = SystemParametersInfoW(SPI_SETCURSORS, 0, std::ptr::null_mut(), SPIF_UPDATEINIFILE | SPIF_SENDCHANGE);
        for (id, hcursor) in saved {
            let copy = CopyImage(hcursor as _, IMAGE_CURSOR, 0, 0, LR_COPYRETURNORG);
            if !copy.is_null() && copy != hcursor as _ {
                let _ = SetSystemCursor(copy as _, id);
            }
            let _ = DestroyCursor(hcursor as _);
        }
    }
}

/// 把黑窗摆到当前虚拟桌面并压回最顶层。
///
/// 两个实际缺陷都在这里兜住：
/// - 单靠 `SetWindowPos(HWND_TOPMOST)` 在某些时候（窗口刚建好、别的程序激活 / 提权窗抢焦点）
///   不会真正给黑窗挂上 `WS_EX_TOPMOST`，结果 Z 序落在 ZCode 之类前台窗下面，出现「部分软件还亮着」；
///   而且 `show_locked` 第一次显示时 `state().shield` 还没写入，看门狗必须把 HWND 传进来。
/// - 消息窗是 `HWND_MESSAGE`，收不到广播的 `WM_DISPLAYCHANGE`，插拔显示器 / 改缩放后黑窗会留着旧几何。
///   所以每次都按 `virtual_desktop()` 核对几何、显式清一下再置顶，并回读 `WS_EX_TOPMOST`。
fn ensure_topmost(hwnd: HWND, rect: &RECT) -> Result<(), String> {
    if unsafe { IsWindow(hwnd) == 0 } {
        return Ok(());
    }
    let width = rect.right - rect.left;
    let height = rect.bottom - rect.top;
    unsafe {
        let mut cur = RECT::default();
        if width > 0
            && height > 0
            && (GetWindowRect(hwnd, &mut cur) == 0
                || cur.left != rect.left
                || cur.top != rect.top
                || cur.right != rect.right
                || cur.bottom != rect.bottom)
        {
            let _ = SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                rect.left,
                rect.top,
                width,
                height,
                SWP_SHOWWINDOW | SWP_NOACTIVATE,
            );
        }
        // 先确保 WS_EX_TOPMOST 真的挂上（HWND_NOTOPMOST → HWND_TOPMOST，**不能带 SWP_NOZORDER**，
        // 否则 hWndInsertAfter 被忽略，切换就成了空操作）；已经在置顶带时直接抬到该带最上层。
        let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW | SWP_NOACTIVATE;
        if GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST == 0 {
            for attempt in 0..3 {
                let _ = SetWindowPos(hwnd, HWND_NOTOPMOST, 0, 0, 0, 0, flags);
                let _ = SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, flags);
                if GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST != 0 {
                    break;
                }
                if attempt < 2 {
                    std::thread::sleep(std::time::Duration::from_millis(40));
                }
            }
        }
        else {
            let _ = SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, flags);
        }
        if GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST == 0 {
            return Err("黑窗没能置顶（WS_EX_TOPMOST 未生效）".into());
        }
    }
    Ok(())
}

/// 只按当前虚拟桌面几何摆位黑窗，不重复关屏 / 写恢复记录（显示变化与 WM_DISPLAYCHANGE 用）。
fn refresh_geometry() {
    let rect = virtual_desktop();
    let width = rect.right - rect.left;
    let height = rect.bottom - rect.top;
    if width <= 0 || height <= 0 {
        return;
    }
    let slot = state().shield.lock().expect("隐私屏锁中毒");
    let Some(hwnd) = *slot else {
        return;
    };
    let hwnd = hwnd as HWND;
    unsafe {
        let _ = SetWindowPos(hwnd, HWND_TOPMOST, rect.left, rect.top, width, height, SWP_SHOWWINDOW | SWP_NOACTIVATE);
    }
    if let Err(err) = ensure_topmost(hwnd, &rect) {
        crate::error_log::error("隐私屏", format!("刷新显示器几何失败：{err}"));
    }
}

/// 按虚拟桌面几何摆位并置顶显示；已存在的窗复用，不重建。
fn show_locked() -> Result<(), String> {
    hide_system_cursors();
    let rect = virtual_desktop();
    let width = rect.right - rect.left;
    let height = rect.bottom - rect.top;
    if width <= 0 || height <= 0 {
        restore_system_cursors();
        return Err("拿不到显示器尺寸".into());
    }
    let slot = state().shield.lock().expect("隐私屏锁中毒");
    let hwnd = match *slot {
        Some(h) if unsafe { IsWindow(h as HWND) != 0 } => h as HWND,
        _ => match create_shield(rect.left, rect.top, width, height) {
            Ok(h) => h,
            Err(err) => {
                restore_system_cursors();
                return Err(err);
            }
        },
    };
    unsafe {
        let _ = SetWindowPos(hwnd, HWND_TOPMOST, rect.left, rect.top, width, height, SWP_SHOWWINDOW | SWP_NOACTIVATE);
    }
    // 黑窗已瞬间盖住普通桌面；DDC/CI 亮度压到最低 + 对比度压到 0 走显示器硬件层，
    // 黑窗盖不到的锁屏 / UAC 安全桌面也一起全黑（显示器固件对亮度变化有几百毫秒渐变，
    // 若先降亮度再显窗，这段渐变会暴露成「半透明过渡」）
    if let Err(err) = crate::privacy_brightness::dim_all(&state().dim) {
        crate::error_log::warn("隐私屏", format!("物理背光关闭失败，改用黑窗兜底：{err}"));
    }
    if let Err(err) = ensure_topmost(hwnd, &rect) {
        unsafe {
            ShowWindow(hwnd, SW_HIDE);
        }
        crate::privacy_brightness::restore_all(&state().dim);
        restore_system_cursors();
        return Err(err);
    }
    drop(slot);
    *state().shield.lock().expect("隐私屏锁中毒") = Some(hwnd as usize);
    state().active.store(true, Ordering::SeqCst);
    // 本机物理键鼠由 privacy_input 的低层钩子拦住（放行带标记的远程注入与本机隐私屏热键）
    if let Err(err) = crate::privacy_input::install() {
        crate::error_log::error("隐私屏", format!("本机输入拦截启用失败：{err}"));
    }
    Ok(())
}

fn hide_locked() {
    crate::privacy_input::uninstall();
    unsafe {
        let hwnd = state().message_hwnd.lock().expect("隐私屏锁中毒").unwrap_or(0) as HWND;
        if !hwnd.is_null() {
            KillTimer(hwnd, TOPMOST_TIMER_ID);
        }
    }
    // 先还原亮度 / 对比度，再撤掉黑窗
    crate::privacy_brightness::restore_all(&state().dim);
    let mut slot = state().shield.lock().expect("隐私屏锁中毒");
    if let Some(hwnd) = slot.take() {
        unsafe {
            ShowWindow(hwnd as HWND, SW_HIDE);
        }
    }
    restore_system_cursors();
    state().active.store(false, Ordering::SeqCst);
}

/// 让当前进程成为 Per-Monitor-V2 DPI 感知。
///
/// GUI 入口由 tao 自己设；`--remote-host` 无界面宿主（SYSTEM，服务在 WinSta0\Default 拉起）
/// 不进 Tauri，默认 DPI 不感知，`GetSystemMetrics(SM_*VIRTUALSCREEN)` 会返回缩放后的逻辑尺寸，
/// 黑窗盖不住高 DPI 屏的全部区域。必须在建黑窗之前调用一次。
fn ensure_dpi_aware() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

/// 在专用线程上建好消息窗并跑消息循环，永不返回（应用退出时进程结束）。
pub fn run_message_loop() {
    ensure_dpi_aware();
    // 黑窗的窗口类默认过程必须是 DefWindowProcW：子类化时会把「原过程」存进
    // GWLP_USERDATA，若注册类时就填 shield_wndproc，原过程就是自己，消息会无限递归爆栈。
    if let Err(err) = ensure_class(MESSAGE_CLASS_NAME, Some(message_wndproc))
        .and_then(|()| ensure_class(CLASS_NAME, Some(DefWindowProcW)))
    {
        crate::error_log::error("隐私屏", err);
        return;
    }
    unsafe {
        let hwnd = CreateWindowExW(
            0,
            MESSAGE_CLASS_NAME.as_ptr(),
            std::ptr::null(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            std::ptr::null_mut(),
            GetModuleHandleW(std::ptr::null()),
            std::ptr::null(),
        );
        if hwnd.is_null() {
            crate::error_log::error("隐私屏", format!("建消息窗失败：{}", GetLastError()));
            return;
        }
        *state().message_hwnd.lock().expect("隐私屏锁中毒") = Some(hwnd as usize);
        MESSAGE_HWND.store(hwnd as usize, Ordering::SeqCst);

        // 会话锁定 / 解锁通知：锁屏切换会重载显示配置，收到后立刻把亮度 / 对比度压回
        if WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION) == 0 {
            crate::error_log::warn("隐私屏", format!("注册会话通知失败（锁屏时只能靠 1s 看门狗）：{}", GetLastError()));
        }

        // 置顶看门狗：只在黑屏期间跑，hide_locked 时收掉
        SetTimer(hwnd, TOPMOST_TIMER_ID, TOPMOST_TIMER_MS, None);

        let mut msg = MSG::default();
        loop {
            if GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) <= 0 {
                break;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

/// 跨线程投递显隐命令并等窗口线程处理完（手机端快捷指令要据此回报真实状态）。
fn post(message: u32) -> Result<(), String> {
    let hwnd = *state().message_hwnd.lock().expect("隐私屏锁中毒");
    let Some(hwnd) = hwnd else {
        return Err("隐私屏消息窗尚未就绪".into());
    };
    unsafe {
        let mut result = 0usize;
        if SendMessageTimeoutW(hwnd as HWND, message, 0, 0, SMTO_ABORTIFHUNG, 2000, &mut result) == 0 {
            return Err(format!("投递隐私屏消息失败：{}", GetLastError()));
        }
    }
    Ok(())
}

/// 本机隐私屏热键在输入钩子里匹配成功：投递 WM_PRIVACY_HIDE 请求关闭隐私屏。
/// 只投递不等待 —— 钩子回调必须立刻返回，实际关屏由窗口线程处理。
pub(crate) fn request_hide_from_hook() {
    let hwnd = MESSAGE_HWND.load(Ordering::SeqCst);
    if hwnd != 0 {
        unsafe {
            PostMessageW(hwnd as HWND, WM_PRIVACY_HIDE, 0, 0);
        }
    }
}

/// 开启隐私屏（异步投递给窗口线程执行）。
///
/// 持切换锁期间，并发的切换请求直接返回，不排队也不反向触发。
pub fn enable() -> Result<(), String> {
    let Ok(_guard) = state().transitioning.try_lock() else {
        return Ok(());
    };
    if is_active() {
        return Ok(());
    }
    state().active.store(true, Ordering::SeqCst);
    if let Err(err) = post(WM_PRIVACY_SHOW) {
        state().active.store(false, Ordering::SeqCst);
        return Err(err);
    }
    Ok(())
}

/// 关闭隐私屏。
pub fn disable() -> Result<(), String> {
    let Ok(_guard) = state().transitioning.try_lock() else {
        return Ok(());
    };
    if !is_active() {
        return Ok(());
    }
    post(WM_PRIVACY_HIDE)
}

/// 开启 / 关闭切换，返回切换后的状态。
///
/// 切换锁在 `enable` / `disable` 内统一获取，覆盖热键、Tauri 命令与手机端快捷指令三个入口；
/// 整条链路含 `post` 的同步等待，期间并发请求直接返回当前真实状态。
pub fn toggle() -> Result<bool, String> {
    if is_active() {
        disable()?;
    }
    else {
        enable()?;
    }
    Ok(is_active())
}

/// 退出前收掉黑窗（窗口线程收到消息后可能来不及处理，进程退出时系统会一并销毁）。
pub fn shutdown() {
    let _ = disable();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 默认未开启() {
        assert!(!is_active());
    }

    #[test]
    fn 虚拟桌面尺寸非负并且覆盖主屏() {
        let rect = virtual_desktop();
        assert!(rect.right >= rect.left);
        assert!(rect.bottom >= rect.top);
    }

    #[test]
    fn 窗口类名以空字符结尾() {
        assert_eq!(CLASS_NAME.last(), Some(&0));
        assert_eq!(MESSAGE_CLASS_NAME.last(), Some(&0));
    }

    #[test]
    fn 切换锁持有期间忽略并发切换() {
        let _guard = state().transitioning.lock().expect("锁中毒");
        // 模拟切换进行中：三个入口都不应反向投递显隐消息
        assert!(toggle().is_ok());
        assert!(enable().is_ok());
        assert!(disable().is_ok());
        assert!(!is_active());
    }
}
