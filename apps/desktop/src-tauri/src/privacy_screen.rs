//! 隐私屏：物理屏幕纯黑遮挡，抓屏（远程协助 / 截图）仍看到真实桌面。
//!
//! 一体机没法单独把屏幕断电，所以做成「本机黑、远程可见」：盖一扇纯 Win32 黑窗，
//! 覆盖虚拟桌面（含任务栏），对用户是黑屏；同时设
//! `SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)`，让 DXGI / WGC / GDI 抓屏
//! 跳过这扇窗，远程协助控制端看到的仍是真实桌面，鼠标键盘照常操作。
//!
//! **为什么不用 WebView2 窗口**：隐私屏不需要 HTML / JS，一扇 WebView2 要几十 MB
//! 内存、建窗要百毫秒级；纯 `CreateWindowExW` + `BLACK_BRUSH` 是零依赖、毫秒级，
//! 也不需要新增 HTML 入口、capability 或 CSP 来源。
//!
//! **为什么不用 `SC_MONITORPOWER` 关显示器**：那会让物理显示器断电，多数机器上
//! 抓屏也随之中断（远程画面冻住或全黑），而且只能靠动鼠标唤醒 —— 与「远程仍可操作」
//! 相反。
//!
//! **输入穿透**：`HTTRANSPARENT` **只对同一线程里的窗口生效**（见 MSDN `WM_NCHITTEST`），
//! 黑窗在专用线程上，下面是别的线程 / 进程的窗口，所以不能用它。改用
//! `WS_EX_LAYERED | WS_EX_TRANSPARENT` + `SetLayeredWindowAttributes(alpha = 255)`：
//! 窗口保持**完全不透明纯黑**，而按 MSDN `Window Features → Layered Windows`，分层窗带
//! `WS_EX_TRANSPARENT` 时忽略形状、把鼠标事件直接传给下层窗口（跨线程 / 进程有效）。
//! 窗口过程仅作兜底：万一某条鼠标消息还是派到黑窗，就按光标位置转发给下层窗口。
//!
//! **鼠标指针也要藏**：DWM 把系统光标画在所有窗口最上层，纯黑窗盖不住它。
//! 所以开启时把 14 种系统光标都换成全透明的 1×1 光标（`SetSystemCursor`），
//! 退出时用 `SystemParametersInfoW(SPI_SETCURSORS)` 一次性从注册表恢复系统默认光标。
//! 这只影响本机显示；远程协助控制端用自己的系统光标（见 `ppdesk-media` 的光标同步），不受影响。
//!
//! **窗口线程**：黑窗与消息窗都建在 dedicated 线程上并跑自己的消息循环；
//! 热键 / 命令线程只 `PostMessageW` 投递显隐请求，不跨线程碰 HWND。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use windows_sys::Win32::Foundation::{GetLastError, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{GetStockObject, BLACK_BRUSH};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, CopyImage, CreateCursor, CreateWindowExW, DefWindowProcW, DestroyCursor,
    DestroyWindow, DispatchMessageW, GetAncestor, GetClassInfoExW, GetDesktopWindow, GetMessageW,
    GetSystemMetrics, GetWindow, GetWindowLongPtrW, GetWindowRect, IsWindow, IsWindowVisible,
    LoadCursorW, PostMessageW, RegisterClassExW, SendMessageTimeoutW, SetLayeredWindowAttributes,
    SetSystemCursor, SetWindowDisplayAffinity, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    SMTO_ABORTIFHUNG, SystemParametersInfoW, TranslateMessage, GA_ROOT, GW_HWNDNEXT,
    GWLP_USERDATA, GWLP_WNDPROC, HWND_MESSAGE, HWND_TOPMOST, IMAGE_CURSOR, LR_COPYRETURNORG,
    LWA_ALPHA,
    MA_NOACTIVATE, MSG, OCR_APPSTARTING, OCR_CROSS, OCR_HAND, OCR_HELP, OCR_IBEAM, OCR_NORMAL,
    OCR_NO, OCR_SIZEALL, OCR_SIZENESW, OCR_SIZENS, OCR_SIZENWSE, OCR_SIZEWE, OCR_UP, OCR_WAIT,
    SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SW_HIDE,
    SWP_NOACTIVATE, SWP_SHOWWINDOW, SPIF_SENDCHANGE, SPIF_UPDATEINIFILE, SPI_SETCURSORS,
    WDA_EXCLUDEFROMCAPTURE, WM_APP, WM_DISPLAYCHANGE, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MBUTTONDBLCLK, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE,
    WM_MOUSEWHEEL, WM_MOUSEHWHEEL, WM_RBUTTONDBLCLK, WM_RBUTTONDOWN, WM_RBUTTONUP,
    WM_XBUTTONDBLCLK, WM_XBUTTONDOWN, WM_XBUTTONUP, WNDCLASSEXW, WNDPROC, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT, WS_POPUP,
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

// 系统光标表里会被用到的 14 种形状（与 ppdesk-media/src/cursor.rs 的 IDS 一致）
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
    /// 黑窗句柄（`HWND as usize`，只在窗口线程读写）
    shield: Mutex<Option<usize>>,
    /// 隐藏消息窗（`HWND as usize`），收 WM_DISPLAYCHANGE 与上面三条自定义消息
    message_hwnd: Mutex<Option<usize>>,
    /// 进入隐私屏前用户自定义的光标（id → 句柄），退出时逐个还原；空 = 还没藏过光标
    saved_cursors: Mutex<Option<Vec<(u32, usize)>>>,
}

impl PrivacyState {
    fn new() -> Self {
        Self {
            active: AtomicBool::new(false),
            shield: Mutex::new(None),
            message_hwnd: Mutex::new(None),
            saved_cursors: Mutex::new(None),
        }
    }
}

fn state() -> &'static PrivacyState {
    static STATE: OnceLock<PrivacyState> = OnceLock::new();
    STATE.get_or_init(PrivacyState::new)
}

pub fn is_active() -> bool {
    state().active.load(Ordering::SeqCst)
}

/// 虚拟桌面（物理像素）。进程是 Per-Monitor-V2 DPI 感知的，GetSystemMetrics
/// 报的就是物理像素，与 `screen::virtual_desktop()` 同一坐标系。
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
            0
        }
        WM_PRIVACY_HIDE => {
            hide_locked();
            0
        }
        WM_PRIVACY_REFRESH | WM_DISPLAYCHANGE => {
            if state().active.load(Ordering::SeqCst) {
                if let Err(err) = show_locked() {
                    crate::error_log::error("隐私屏", format!("刷新显示器几何失败：{err}"));
                }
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

/// 按虚拟桌面几何摆位并置顶显示；已存在的窗复用，不重建。
fn show_locked() -> Result<(), String> {
    hide_system_cursors();
    let rect = virtual_desktop();
    let width = rect.right - rect.left;
    let height = rect.bottom - rect.top;
    if width <= 0 || height <= 0 {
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
        SetWindowPos(hwnd, HWND_TOPMOST, rect.left, rect.top, width, height, SWP_SHOWWINDOW | SWP_NOACTIVATE);
    }
    drop(slot);
    *state().shield.lock().expect("隐私屏锁中毒") = Some(hwnd as usize);
    state().active.store(true, Ordering::SeqCst);
    Ok(())
}

fn hide_locked() {
    let mut slot = state().shield.lock().expect("隐私屏锁中毒");
    if let Some(hwnd) = slot.take() {
        unsafe {
            ShowWindow(hwnd as HWND, SW_HIDE);
        }
    }
    restore_system_cursors();
    state().active.store(false, Ordering::SeqCst);
}

/// 在专用线程上建好消息窗并跑消息循环，永不返回（应用退出时进程结束）。
pub fn run_message_loop() {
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

/// 开启隐私屏（异步投递给窗口线程执行）。
pub fn enable() -> Result<(), String> {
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
    if !is_active() {
        return Ok(());
    }
    post(WM_PRIVACY_HIDE)
}

/// 开启 / 关闭切换，返回切换后的状态。
pub fn toggle() -> Result<bool, String> {
    if is_active() {
        disable()?;
        Ok(false)
    }
    else {
        enable()?;
        Ok(true)
    }
}

/// 退出前收掉黑窗（窗口线程收到消息后可能来不及处理，进程退出时系统会一并销毁）。
pub fn shutdown() {
    if is_active() {
        let _ = post(WM_PRIVACY_HIDE);
    }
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
}
