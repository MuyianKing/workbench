//! 语音识别开始前的焦点判定 + Enter 结束信号。
//!
//! 焦点判断走 UI Automation（GetFocusedElement + CurrentControlType == Edit），
//! 能覆盖 Win32 编辑框、Chromium / WebView2 / 微信这类自绘输入框；UIA 失败或
//! 只拿到顶层 Window/Pane 时回退到类名白名单（Edit / RichEdit / Chrome_RenderWidgetHostHWND 等），
//! 并对不暴露 UIA 页面树的 Chromium 顶层外壳窗（如 360 极速浏览器，键盘焦点只到
//! 顶层 Chrome_WidgetWin_1）按输入框处理。UIA 明确给出非编辑框（如页面文档 / 按钮）时
//! 不再走类名兜底。这是尽力而为的启发式，文档已写明局限。
//! 判定只在按下热键那一刻做一次，录音中途切焦点不换模式。
//!
//! Enter 结束走 WH_KEYBOARD_LL 低级键盘钩子：回调**只置一个全局 AtomicBool**
//! （不做线程消息转发、不调 toggle、不碰状态机），run_session 的循环读这个标志。
//! 这样回调极轻、不会漏按键（轮询 GetAsyncKeyState 会因 100ms 采样漏掉短按），
//! 也不会再出现「吞了 Enter 却没停」「状态卡死」——那两个坑来自回调里做重活 /
//! 收尾不推进 phase，现在都挪到会话线程里做。

use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, UIA_EditControlTypeId, UIA_PaneControlTypeId,
    UIA_WindowControlTypeId,
};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_RETURN;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetAncestor, GetForegroundWindow, GetGUIThreadInfo, GetMessageW,
    GetWindowThreadProcessId, GA_ROOT, GUITHREADINFO, HC_ACTION, HHOOK, KBDLLHOOKSTRUCT, MSG,
    PostThreadMessageW, SetWindowsHookExW, UnhookWindowsHookEx, WH_KEYBOARD_LL, WM_KEYDOWN,
    WM_SYSKEYDOWN,
};

/// 判断当前键盘焦点是否在输入框里。UIA 优先；UIA 不可用 / 只到窗口外壳时回退到类名。
pub fn focus_is_text_input() -> bool {
    match uia_focus_kind() {
        UiaFocus::Edit => true,
        // UIA 可用且明确焦点不在输入框（按钮 / 页面文档等）：不拿类名兜底。
        UiaFocus::NotEdit => false,
        UiaFocus::Unknown => class_focus_is_edit(),
    }
}

/// UIA 对当前焦点元素的判定。`Unknown` 表示 UIA 拿不到能判断的焦点元素
/// （失败，或只拿到顶层 Window / Pane 外壳），这时交给类名回退。
#[derive(PartialEq, Eq, Debug)]
enum UiaFocus {
    Edit,
    NotEdit,
    Unknown,
}

/// UI Automation：焦点元素的 ControlType 是不是 Edit。
fn uia_focus_kind() -> UiaFocus {
    // COM 公寓按线程初始化（同 notify.rs 的口径），失败（RPC_E_CHANGED_MODE）不当错。
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let uia: IUIAutomation = match unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) } {
        Ok(v) => v,
        Err(_) => return UiaFocus::Unknown,
    };
    let focused = match unsafe { uia.GetFocusedElement() } {
        Ok(v) => v,
        Err(_) => return UiaFocus::Unknown,
    };
    match unsafe { focused.CurrentControlType() } {
        Ok(kind) if kind == UIA_EditControlTypeId => UiaFocus::Edit,
        // 360 极速浏览器等 Chromium 分支不向 UIA 暴露页面内容：焦点元素只到顶层
        // Window / Pane 外壳，判不出页面里实际聚焦的控件，交给类名回退。
        Ok(kind) if kind == UIA_WindowControlTypeId || kind == UIA_PaneControlTypeId => {
            UiaFocus::Unknown
        }
        Ok(_) => UiaFocus::NotEdit,
        Err(_) => UiaFocus::Unknown,
    }
}

/// UIA 失败时的回退：查前台窗口的焦点子窗口类名。
fn class_focus_is_edit() -> bool {
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.is_null() {
        return false;
    }
    let thread = unsafe { GetWindowThreadProcessId(hwnd, std::ptr::null_mut()) };
    if thread == 0 {
        return false;
    }
    let mut info = GUITHREADINFO {
        cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    if unsafe { GetGUIThreadInfo(thread, &mut info) } == 0 || info.hwndFocus.is_null() {
        return false;
    }
    let Some(class) = class_name_of(info.hwndFocus) else {
        return false;
    };
    if class_is_edit(&class) {
        return true;
    }
    // Chromium / Electron 顶层外壳窗（Chrome_WidgetWin_1）：360 极速浏览器等分支不暴露
    // UIA 页面树，键盘焦点 HWND 就是顶层窗口本身，无法从窗口层面区分输入框与页面空白，
    // 按输入框处理（按键由浏览器路由到当前聚焦的控件）。
    // 只认顶层窗：WebView2 的 Chrome_WidgetWin_1 是子窗口，仍由 UIA 判定。
    class_is_chromium_shell(&class)
        && unsafe { GetAncestor(info.hwndFocus, GA_ROOT) } == info.hwndFocus
}

/// Chromium / Electron 的顶层外壳窗口类（页面不暴露 UIA 时键盘焦点只到这一层）。
fn class_is_chromium_shell(class: &str) -> bool {
    class.eq_ignore_ascii_case("Chrome_WidgetWin_1")
}

/// 取窗口类名（固定缓冲 256，够覆盖系统 / Chromium 的类名）。
fn class_name_of(hwnd: HWND) -> Option<String> {
    let mut buf = [0u16; 256];
    let n = unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::GetClassNameW(
            hwnd,
            buf.as_mut_ptr(),
            buf.len() as i32,
        )
    };
    if n <= 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&buf[..n as usize]))
}

/// 类名白名单。抽出来单测，避免真机才能验。
fn class_is_edit(class: &str) -> bool {
    let lower = class.to_ascii_lowercase();
    lower == "edit"
        || lower.starts_with("richedit")
        || lower == "chrome_renderwidgethosthwnd"
        || lower == "windows.ui.core.corewindow"
}

/// Enter 钩子：全局原子标志，回调只 store(true)，会话线程读后 clear。
static ENTER_PRESSED: AtomicBool = AtomicBool::new(false);
/// 钩子安装线程的 ID，用来 PostThreadMessage 唤醒它退出。
static HOOK_TID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
const WM_EXIT_HOOK: u32 = 0x8000 + 2;

unsafe extern "system" fn keyboard_proc(code: i32, wparam: usize, lparam: isize) -> isize {
    if code == HC_ACTION as i32
        && (wparam == WM_KEYDOWN as usize || wparam == WM_SYSKEYDOWN as usize)
    {
        let key = &*(lparam as *const KBDLLHOOKSTRUCT);
        // 排除抬键（KF_UP）：只认按下。
        if key.vkCode == VK_RETURN as u32 && key.flags & 0x8000 == 0 {
            ENTER_PRESSED.store(true, Ordering::SeqCst);
        }
    }
    unsafe { CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam) }
}

/// 会话期间是否检测到 Enter（读并清）。run_session 的循环每轮调一次。
pub fn take_enter_pressed() -> bool {
    ENTER_PRESSED.swap(false, Ordering::SeqCst)
}

/// 装 Enter 钩子。返回的 guard 在会话收尾时 drop 即卸载（PostThreadMessage 唤醒安装线程）。
pub struct EnterHookGuard {
    tid: u32,
}

impl EnterHookGuard {
    /// 起一条带消息队列的线程装 WH_KEYBOARD_LL。失败返回 None（钩子不是必需，只是便利）。
    pub fn install() -> Option<Self> {
        ENTER_PRESSED.store(false, Ordering::SeqCst);
        std::thread::spawn(|| {
            // GetMessage 会为当前线程建消息队列，钩子回调才能被系统投递。
            let mut msg = MSG::default();
            let tid = unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() };
            HOOK_TID.store(tid, Ordering::SeqCst);
            let hook: HHOOK = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), std::ptr::null_mut(), 0) };
            if hook.is_null() {
                HOOK_TID.store(0, Ordering::SeqCst);
                return;
            }
            // 阻塞取消息，直到收到退出信号。钩子回调由系统在 Installing 线程上调用，
            // 这里必须持续泵消息，否则钩子不工作。
            while unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) } > 0 {
                if msg.message == WM_EXIT_HOOK {
                    break;
                }
                unsafe {
                    windows_sys::Win32::UI::WindowsAndMessaging::TranslateMessage(&msg);
                    windows_sys::Win32::UI::WindowsAndMessaging::DispatchMessageW(&msg);
                }
            }
            unsafe { UnhookWindowsHookEx(hook) };
            HOOK_TID.store(0, Ordering::SeqCst);
        });
        // 等安装线程把 tid 写好（最多等几毫秒）。
        for _ in 0..100 {
            if HOOK_TID.load(Ordering::SeqCst) != 0 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let tid = HOOK_TID.load(Ordering::SeqCst);
        if tid == 0 { None } else { Some(Self { tid }) }
    }
}

impl Drop for EnterHookGuard {
    fn drop(&mut self) {
        if self.tid != 0 {
            unsafe { PostThreadMessageW(self.tid, WM_EXIT_HOOK, 0, 0) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn class_whitelist_covers_common_inputs() {
        assert!(class_is_edit("Edit"));
        assert!(class_is_edit("EDIT"));
        assert!(class_is_edit("RichEdit20W"));
        assert!(class_is_edit("Chrome_RenderWidgetHostHWND"));
        assert!(class_is_edit("Windows.UI.Core.CoreWindow"));
        assert!(!class_is_edit("Chrome_WidgetWin_1"));
        assert!(!class_is_edit("Notepad"));
        assert!(!class_is_edit(""));
    }

    #[test]
    fn chromium_shell_class_matches_top_level_browser_shell() {
        assert!(class_is_chromium_shell("Chrome_WidgetWin_1"));
        assert!(class_is_chromium_shell("chrome_widgetwin_1"));
        assert!(!class_is_chromium_shell("Chrome_WidgetWin_0"));
        assert!(!class_is_chromium_shell("Chrome_RenderWidgetHostHWND"));
        assert!(!class_is_chromium_shell(""));
    }
}
