//! 隐私屏期间拦截本机物理键鼠输入（`WH_KEYBOARD_LL` / `WH_MOUSE_LL`）。
//!
//! 只挡物理输入：远程协助（PC / 手机控制端）经 [`mudesk_input`] 的 `SendInput` 注入，
//! 事件的 `dwExtraInfo` 带 [`mudesk_input::REMOTE_INPUT_TAG`]，钩子原样放行；语音识别打字
//! （`asr_typing.rs`）同样带这个标记，避免被当成物理输入吞掉。
//!
//! 钩子装在本模块自己的消息线程上，不放隐私屏窗口线程：那边每秒的 DDC/CI 看门狗与
//! 关屏 / 恢复亮度可能阻塞数十毫秒，低层钩子回调有 1 秒超时、超时后会被系统静默摘掉。
//!
//! 本机隐私屏热键在键盘钩子里自己识别：物理修饰键全部吞掉时系统的 `RegisterHotKey`
//! 不会看到完整组合，所以在回调里按「当前物理修饰键 + 主键」匹配到隐私屏快捷键时
//! 直接向隐私屏窗口线程投递关闭消息（非阻塞）；物理按键仍被吞掉，不会触发系统热键、
//! 也不会漏给前台窗口。
//!
//! 边界：`Ctrl+Alt+Del`（SAS）和锁屏 / UAC 安全桌面上的物理输入不归这一层拦（那是
//! Winlogon 的独立桌面）；锁屏的远程输入走 `--mudesk-input-helper`，不受影响。

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc;
use std::sync::Mutex;
use std::thread::JoinHandle;

use tauri_plugin_global_shortcut::{Code, Modifiers, Shortcut};
use windows_sys::Win32::Foundation::{GetLastError, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    VK_0, VK_1, VK_2, VK_3, VK_4, VK_5, VK_6, VK_7, VK_8, VK_9, VK_A, VK_ADD, VK_B, VK_BACK, VK_C,
    VK_CAPITAL, VK_CONTROL, VK_D, VK_DECIMAL, VK_DELETE, VK_DIVIDE, VK_DOWN, VK_E, VK_END,
    VK_ESCAPE, VK_F, VK_F1, VK_F10, VK_F11, VK_F12, VK_F13, VK_F14, VK_F15, VK_F16, VK_F17, VK_F18,
    VK_F19, VK_F2, VK_F20, VK_F21, VK_F22, VK_F23, VK_F24, VK_F3, VK_F4, VK_F5, VK_F6, VK_F7,
    VK_F8, VK_F9, VK_G, VK_H, VK_HOME, VK_I, VK_INSERT, VK_J, VK_K, VK_L, VK_LCONTROL, VK_LEFT,
    VK_LMENU, VK_LSHIFT, VK_LWIN, VK_M, VK_MEDIA_NEXT_TRACK, VK_MEDIA_PLAY_PAUSE, VK_MEDIA_PREV_TRACK,
    VK_MEDIA_STOP, VK_MENU, VK_MULTIPLY, VK_N, VK_NEXT, VK_NUMLOCK, VK_NUMPAD0, VK_NUMPAD1,
    VK_NUMPAD2, VK_NUMPAD3, VK_NUMPAD4, VK_NUMPAD5, VK_NUMPAD6, VK_NUMPAD7, VK_NUMPAD8,
    VK_NUMPAD9, VK_O, VK_OEM_1, VK_OEM_2, VK_OEM_3, VK_OEM_4, VK_OEM_5, VK_OEM_6, VK_OEM_7,
    VK_OEM_COMMA, VK_OEM_MINUS, VK_OEM_PERIOD, VK_OEM_PLUS, VK_P, VK_PAUSE, VK_PLAY, VK_PRIOR,
    VK_Q, VK_R, VK_RCONTROL, VK_RETURN, VK_RIGHT, VK_RMENU, VK_RSHIFT, VK_RWIN, VK_S,
    VK_SNAPSHOT, VK_SPACE, VK_SUBTRACT, VK_T, VK_TAB, VK_U, VK_UP, VK_V, VK_VOLUME_DOWN,
    VK_VOLUME_MUTE, VK_VOLUME_UP, VK_W, VK_X, VK_Y, VK_Z, VK_SCROLL, VK_SHIFT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, KBDLLHOOKSTRUCT, MSG, MSLLHOOKSTRUCT,
    PM_NOREMOVE, PeekMessageW, PostThreadMessageW, SetWindowsHookExW, TranslateMessage,
    UnhookWindowsHookEx, HC_ACTION, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_APP, WM_KEYDOWN, WM_KEYUP,
    WM_SYSKEYDOWN, WM_SYSKEYUP,
};

/// 钩子线程退出信号（线程消息）
const WM_PRIVACY_INPUT_EXIT: u32 = WM_APP + 7;

const MOD_CTRL: u32 = 1;
const MOD_ALT: u32 = 2;
const MOD_SHIFT: u32 = 4;
const MOD_SUPER: u32 = 8;

const BIT_LCONTROL: u32 = 1 << 0;
const BIT_RCONTROL: u32 = 1 << 1;
const BIT_LSHIFT: u32 = 1 << 2;
const BIT_RSHIFT: u32 = 1 << 3;
const BIT_LMENU: u32 = 1 << 4;
const BIT_RMENU: u32 = 1 << 5;
const BIT_LWIN: u32 = 1 << 6;
const BIT_RWIN: u32 = 1 << 7;

/// 当前按住的物理修饰键（8 个左/右键位），只在钩子回调里读写
static HELD_MODIFIERS: AtomicU32 = AtomicU32::new(0);
/// 当前隐私屏快捷键主键的 VK（0 = 未配置）
static HOTKEY_VK: AtomicU32 = AtomicU32::new(0);
/// 当前隐私屏快捷键要求的修饰键掩码
static HOTKEY_MODS: AtomicU32 = AtomicU32::new(0);
/// 本次按下是否已触发过关闭，防长按连发重复投递
static HOTKEY_FIRED: AtomicBool = AtomicBool::new(false);

struct InstalledHooks {
    tid: u32,
    handle: JoinHandle<()>,
}

static HOOK_THREAD: Mutex<Option<InstalledHooks>> = Mutex::new(None);

/// 登记当前隐私屏快捷键（`register_hotkeys` 每次重装时调用）。`None` 表示没配快捷键。
pub fn set_privacy_hotkey(shortcut: Option<Shortcut>) {
    match shortcut.and_then(|s| shortcut_spec(s.mods, s.key)) {
        Some((vk, mods)) => {
            HOTKEY_MODS.store(mods, Ordering::SeqCst);
            HOTKEY_VK.store(vk, Ordering::SeqCst);
        }
        None => {
            HOTKEY_MODS.store(0, Ordering::SeqCst);
            HOTKEY_VK.store(0, Ordering::SeqCst);
        }
    }
}

/// 隐私屏开启时调用：在本模块专用线程上装键盘 / 鼠标低层钩子。
pub fn install() -> Result<(), String> {
    let mut slot = HOOK_THREAD.lock().expect("隐私屏输入锁中毒");
    if slot.is_some() {
        return Ok(());
    }
    HELD_MODIFIERS.store(0, Ordering::SeqCst);
    HOTKEY_FIRED.store(false, Ordering::SeqCst);
    let (tx, rx) = mpsc::channel::<Result<u32, String>>();
    let handle = std::thread::Builder::new()
        .name("privacy-input".into())
        .spawn(move || hook_thread(tx))
        .map_err(|err| format!("起隐私屏输入钩子线程失败：{err}"))?;
    match rx.recv() {
        Ok(Ok(tid)) => {
            *slot = Some(InstalledHooks { tid, handle });
            Ok(())
        }
        Ok(Err(err)) => {
            let _ = handle.join();
            Err(err)
        }
        Err(_) => {
            let _ = handle.join();
            Err("隐私屏输入钩子线程未回报安装结果".into())
        }
    }
}

/// 隐私屏关闭时调用：通知钩子线程退出并卸钩子。
pub fn uninstall() {
    let Some(installed) = HOOK_THREAD.lock().expect("隐私屏输入锁中毒").take() else {
        return;
    };
    unsafe {
        PostThreadMessageW(installed.tid, WM_PRIVACY_INPUT_EXIT, 0, 0);
    }
    let _ = installed.handle.join();
}

/// 钩子专用线程：装两条低层钩子并泵消息；退出消息到达后卸钩子。
fn hook_thread(tx: mpsc::Sender<Result<u32, String>>) {
    unsafe {
        // 先建消息队列：PostThreadMessageW 需要队列已存在才能投递
        let mut msg = MSG::default();
        let _ = PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_NOREMOVE);
        let keyboard = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), std::ptr::null_mut(), 0);
        if keyboard.is_null() {
            let _ = tx.send(Err(format!("装键盘低层钩子失败：{}", GetLastError())));
            return;
        }
        let mouse = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), std::ptr::null_mut(), 0);
        if mouse.is_null() {
            let err = GetLastError();
            let _ = UnhookWindowsHookEx(keyboard);
            let _ = tx.send(Err(format!("装鼠标低层钩子失败：{err}")));
            return;
        }
        let tid = GetCurrentThreadId();
        let _ = tx.send(Ok(tid));
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            if msg.message == WM_PRIVACY_INPUT_EXIT {
                break;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = UnhookWindowsHookEx(keyboard);
        let _ = UnhookWindowsHookEx(mouse);
    }
}

unsafe extern "system" fn keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> isize {
    if code == HC_ACTION as i32 {
        let info = unsafe { &*(lparam as *const KBDLLHOOKSTRUCT) };
        if info.dwExtraInfo == mudesk_input::REMOTE_INPUT_TAG {
            return unsafe { CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam) };
        }
        let msg = wparam as u32;
        let is_down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
        let is_up = msg == WM_KEYUP || msg == WM_SYSKEYUP;
        if let Some(bit) = modifier_bit(info.vkCode) {
            if is_down {
                HELD_MODIFIERS.fetch_or(bit, Ordering::SeqCst);
            }
            else if is_up {
                HELD_MODIFIERS.fetch_and(!bit, Ordering::SeqCst);
            }
        }
        else if is_down {
            if is_privacy_hotkey(info.vkCode) && !HOTKEY_FIRED.swap(true, Ordering::SeqCst) {
                // 系统看不到被吞掉的修饰键，RegisterHotKey 不会触发；自己投递关闭请求
                crate::privacy_screen::request_hide_from_hook();
            }
        }
        else if is_up && info.vkCode == HOTKEY_VK.load(Ordering::SeqCst) {
            HOTKEY_FIRED.store(false, Ordering::SeqCst);
        }
        return 1;
    }
    unsafe { CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam) }
}

unsafe extern "system" fn mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let info = unsafe { &*(lparam as *const MSLLHOOKSTRUCT) };
        if info.dwExtraInfo == mudesk_input::REMOTE_INPUT_TAG {
            return unsafe { CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam) };
        }
        return 1;
    }
    unsafe { CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam) }
}

/// 物理修饰键 vkCode → 独立位（左/右分开计数，松一边不会把另一边清掉）
fn modifier_bit(vk: u32) -> Option<u32> {
    match vk {
        v if v == VK_LCONTROL as u32 || v == VK_CONTROL as u32 => Some(BIT_LCONTROL),
        v if v == VK_RCONTROL as u32 => Some(BIT_RCONTROL),
        v if v == VK_LSHIFT as u32 || v == VK_SHIFT as u32 => Some(BIT_LSHIFT),
        v if v == VK_RSHIFT as u32 => Some(BIT_RSHIFT),
        v if v == VK_LMENU as u32 || v == VK_MENU as u32 => Some(BIT_LMENU),
        v if v == VK_RMENU as u32 => Some(BIT_RMENU),
        v if v == VK_LWIN as u32 => Some(BIT_LWIN),
        v if v == VK_RWIN as u32 => Some(BIT_RWIN),
        _ => None,
    }
}

fn modifier_mask_from_held() -> u32 {
    let held = HELD_MODIFIERS.load(Ordering::SeqCst);
    let mut mask = 0;
    if held & (BIT_LCONTROL | BIT_RCONTROL) != 0 {
        mask |= MOD_CTRL;
    }
    if held & (BIT_LMENU | BIT_RMENU) != 0 {
        mask |= MOD_ALT;
    }
    if held & (BIT_LSHIFT | BIT_RSHIFT) != 0 {
        mask |= MOD_SHIFT;
    }
    if held & (BIT_LWIN | BIT_RWIN) != 0 {
        mask |= MOD_SUPER;
    }
    mask
}

fn is_privacy_hotkey(vk: u32) -> bool {
    let target_vk = HOTKEY_VK.load(Ordering::SeqCst);
    if target_vk == 0 {
        return false;
    }
    hotkey_matches(target_vk, HOTKEY_MODS.load(Ordering::SeqCst), vk, modifier_mask_from_held())
}

fn hotkey_matches(target_vk: u32, target_mods: u32, vk: u32, held_mods: u32) -> bool {
    target_vk != 0 && vk == target_vk && held_mods == target_mods
}

/// `Shortcut` → `(VK, 修饰键掩码)`；认不出的键返回 None（该快捷键不会在钩子里生效）。
fn shortcut_spec(mods: Modifiers, key: Code) -> Option<(u32, u32)> {
    let vk = code_to_vk(key).map(|vk| vk as u32)?;
    let mut mask = 0;
    if mods.contains(Modifiers::CONTROL) {
        mask |= MOD_CTRL;
    }
    if mods.contains(Modifiers::ALT) {
        mask |= MOD_ALT;
    }
    if mods.contains(Modifiers::SHIFT) {
        mask |= MOD_SHIFT;
    }
    if mods.contains(Modifiers::SUPER) || mods.contains(Modifiers::META) {
        mask |= MOD_SUPER;
    }
    Some((vk, mask))
}

/// `Code`（物理键位）→ Windows 虚拟键码；覆盖 recorder 可录出的全部键与常用媒体键。
fn code_to_vk(key: Code) -> Option<u16> {
    Some(match key {
        Code::KeyA => VK_A,
        Code::KeyB => VK_B,
        Code::KeyC => VK_C,
        Code::KeyD => VK_D,
        Code::KeyE => VK_E,
        Code::KeyF => VK_F,
        Code::KeyG => VK_G,
        Code::KeyH => VK_H,
        Code::KeyI => VK_I,
        Code::KeyJ => VK_J,
        Code::KeyK => VK_K,
        Code::KeyL => VK_L,
        Code::KeyM => VK_M,
        Code::KeyN => VK_N,
        Code::KeyO => VK_O,
        Code::KeyP => VK_P,
        Code::KeyQ => VK_Q,
        Code::KeyR => VK_R,
        Code::KeyS => VK_S,
        Code::KeyT => VK_T,
        Code::KeyU => VK_U,
        Code::KeyV => VK_V,
        Code::KeyW => VK_W,
        Code::KeyX => VK_X,
        Code::KeyY => VK_Y,
        Code::KeyZ => VK_Z,
        Code::Digit0 => VK_0,
        Code::Digit1 => VK_1,
        Code::Digit2 => VK_2,
        Code::Digit3 => VK_3,
        Code::Digit4 => VK_4,
        Code::Digit5 => VK_5,
        Code::Digit6 => VK_6,
        Code::Digit7 => VK_7,
        Code::Digit8 => VK_8,
        Code::Digit9 => VK_9,
        Code::Equal => VK_OEM_PLUS,
        Code::Comma => VK_OEM_COMMA,
        Code::Minus => VK_OEM_MINUS,
        Code::Period => VK_OEM_PERIOD,
        Code::Semicolon => VK_OEM_1,
        Code::Slash => VK_OEM_2,
        Code::Backquote => VK_OEM_3,
        Code::BracketLeft => VK_OEM_4,
        Code::Backslash => VK_OEM_5,
        Code::BracketRight => VK_OEM_6,
        Code::Quote => VK_OEM_7,
        Code::Backspace => VK_BACK,
        Code::Tab => VK_TAB,
        Code::Space => VK_SPACE,
        Code::Enter | Code::NumpadEnter => VK_RETURN,
        Code::CapsLock => VK_CAPITAL,
        Code::Escape => VK_ESCAPE,
        Code::PageUp => VK_PRIOR,
        Code::PageDown => VK_NEXT,
        Code::End => VK_END,
        Code::Home => VK_HOME,
        Code::ArrowLeft => VK_LEFT,
        Code::ArrowUp => VK_UP,
        Code::ArrowRight => VK_RIGHT,
        Code::ArrowDown => VK_DOWN,
        Code::PrintScreen => VK_SNAPSHOT,
        Code::Insert => VK_INSERT,
        Code::Delete => VK_DELETE,
        Code::F1 => VK_F1,
        Code::F2 => VK_F2,
        Code::F3 => VK_F3,
        Code::F4 => VK_F4,
        Code::F5 => VK_F5,
        Code::F6 => VK_F6,
        Code::F7 => VK_F7,
        Code::F8 => VK_F8,
        Code::F9 => VK_F9,
        Code::F10 => VK_F10,
        Code::F11 => VK_F11,
        Code::F12 => VK_F12,
        Code::F13 => VK_F13,
        Code::F14 => VK_F14,
        Code::F15 => VK_F15,
        Code::F16 => VK_F16,
        Code::F17 => VK_F17,
        Code::F18 => VK_F18,
        Code::F19 => VK_F19,
        Code::F20 => VK_F20,
        Code::F21 => VK_F21,
        Code::F22 => VK_F22,
        Code::F23 => VK_F23,
        Code::F24 => VK_F24,
        Code::NumLock => VK_NUMLOCK,
        Code::Numpad0 => VK_NUMPAD0,
        Code::Numpad1 => VK_NUMPAD1,
        Code::Numpad2 => VK_NUMPAD2,
        Code::Numpad3 => VK_NUMPAD3,
        Code::Numpad4 => VK_NUMPAD4,
        Code::Numpad5 => VK_NUMPAD5,
        Code::Numpad6 => VK_NUMPAD6,
        Code::Numpad7 => VK_NUMPAD7,
        Code::Numpad8 => VK_NUMPAD8,
        Code::Numpad9 => VK_NUMPAD9,
        Code::NumpadAdd => VK_ADD,
        Code::NumpadDecimal => VK_DECIMAL,
        Code::NumpadDivide => VK_DIVIDE,
        Code::NumpadMultiply => VK_MULTIPLY,
        Code::NumpadSubtract => VK_SUBTRACT,
        Code::ScrollLock => VK_SCROLL,
        Code::AudioVolumeDown => VK_VOLUME_DOWN,
        Code::AudioVolumeUp => VK_VOLUME_UP,
        Code::AudioVolumeMute => VK_VOLUME_MUTE,
        Code::MediaPlay => VK_PLAY,
        Code::MediaPlayPause => VK_MEDIA_PLAY_PAUSE,
        Code::MediaStop => VK_MEDIA_STOP,
        Code::MediaTrackNext => VK_MEDIA_NEXT_TRACK,
        Code::MediaTrackPrevious => VK_MEDIA_PREV_TRACK,
        Code::Pause => VK_PAUSE,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_privacy_hotkey_maps_to_control_alt_b() {
        let shortcut: Shortcut = "Control+Alt+B".parse().expect("默认隐私屏快捷键可解析");
        let (vk, mods) = shortcut_spec(shortcut.mods, shortcut.key).expect("B 键可映射");
        assert_eq!(vk, VK_B as u32);
        assert_eq!(mods, MOD_CTRL | MOD_ALT);
    }

    #[test]
    fn hotkey_match_requires_exact_modifiers_and_vk() {
        assert!(hotkey_matches(VK_B as u32, MOD_CTRL | MOD_ALT, VK_B as u32, MOD_CTRL | MOD_ALT));
        assert!(!hotkey_matches(VK_B as u32, MOD_CTRL | MOD_ALT, VK_B as u32, MOD_CTRL));
        assert!(!hotkey_matches(VK_B as u32, MOD_CTRL | MOD_ALT, VK_C as u32, MOD_CTRL | MOD_ALT));
        assert!(!hotkey_matches(0, 0, VK_B as u32, 0));
    }

    #[test]
    fn left_and_right_modifiers_merge_into_one_mask() {
        HELD_MODIFIERS.store(BIT_LCONTROL | BIT_RMENU, Ordering::SeqCst);
        assert_eq!(modifier_mask_from_held(), MOD_CTRL | MOD_ALT);
        HELD_MODIFIERS.store(BIT_LWIN | BIT_RSHIFT | BIT_RCONTROL, Ordering::SeqCst);
        assert_eq!(modifier_mask_from_held(), MOD_SUPER | MOD_SHIFT | MOD_CTRL);
        HELD_MODIFIERS.store(0, Ordering::SeqCst);
        assert_eq!(modifier_mask_from_held(), 0);
    }
}
