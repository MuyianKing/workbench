//! Windows 键鼠注入：SendInput。
//!
//! - 鼠标移动用 ABSOLUTE | VIRTUALDESK，坐标按虚拟桌面（物理像素）归一化到 0..65535；
//!   本进程是 Per-Monitor DPI Aware（Tauri 默认清单），显示器 bounds 也是物理像素，不需要再换算。
//! - 键盘带扫描码和扩展键标志（部分游戏 / 远程软件只认扫描码）；按虚拟键码注入，输入法正常组字。
//! - UIPI：普通权限进程无法向管理员窗口和 UAC 安全桌面注入（系统静默丢弃）。锁屏 / 安全桌面的输入由
//!   SYSTEM 辅助进程（[`crate::win_helper`]）注入，那里注入线程每次注入前跟随当前输入桌面
//!   （`OpenInputDesktop` + `SetThreadDesktop`）。

use crate::keymap::Key;
use crate::win_helper::DesktopFollower;
use crate::{Backend, Bounds};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    MapVirtualKeyW, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_EXTENDEDKEY,
    KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, MAPVK_VK_TO_VSC, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN,
    MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP,
    MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEINPUT, MOUSE_EVENT_FLAGS, VIRTUAL_KEY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

pub struct WinBackend {
    failed: bool,
    /// 锁屏辅助进程（SYSTEM）：跟随当前输入桌面（Default ↔ Winlogon）；应用进程的普通注入不需要
    follow: Option<DesktopFollower>,
    /// 安全桌面（锁屏）只显示在主显示器上：鼠标按目标显示器自身宽高归一化并固定映射到主屏
    primary_only: bool,
    primary_logged: bool,
}

/// 远程注入事件的 `dwExtraInfo` 标记：隐私屏本机输入拦截钩子据此放行远程控制端
/// （PC / 手机）的 `SendInput`，只挡物理键鼠。取 32 位固定魔数（"WBPD"）：64 位值在
/// 低层鼠标钩子里会被截成低 32 位（实测 `MSLLHOOKSTRUCT.dwExtraInfo` 只剩 `0x534B494E`），
/// 32 位常量键盘与鼠标两侧都能原样比较。
pub const REMOTE_INPUT_TAG: usize = 0x5742_5044;

impl WinBackend {
    pub fn new(follow_desktop: bool) -> Result<WinBackend, String> {
        Ok(WinBackend {
            failed: false,
            follow: follow_desktop.then(DesktopFollower::new),
            primary_only: follow_desktop,
            primary_logged: false,
        })
    }

    fn send(&mut self, inputs: &[INPUT]) {
        // 注入前确认线程在当前的输入桌面上（安全桌面切换后 SendInput 才会落到锁屏界面）
        if let Some(f) = self.follow.as_mut() {
            f.ensure();
        }
        // SAFETY: inputs 是有效的 INPUT 数组
        let n = unsafe { SendInput(inputs, std::mem::size_of::<INPUT>() as i32) };
        if (n as usize) < inputs.len() && !self.failed {
            self.failed = true;
            log::warn!("[input] SendInput 被拒绝（前台可能是管理员程序或 UAC 安全桌面）：{}", std::io::Error::last_os_error());
        } else if n as usize == inputs.len() {
            self.failed = false;
        }
    }

    fn mouse(&mut self, dx: i32, dy: i32, data: i32, flags: MOUSE_EVENT_FLAGS) {
        let i = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 { mi: MOUSEINPUT { dx, dy, mouseData: data as u32, dwFlags: flags, time: 0, dwExtraInfo: REMOTE_INPUT_TAG } },
        };
        self.send(&[i]);
    }
}

/// 虚拟桌面像素坐标 → SendInput 绝对坐标（0..65535）
pub fn normalize(v: f64, origin: i32, size: i32) -> i32 {
    if size <= 1 {
        return 0;
    }
    (((v - origin as f64) * 65535.0) / (size - 1) as f64).round().clamp(0.0, 65535.0) as i32
}

impl Backend for WinBackend {
    fn move_to(&mut self, x: f64, y: f64, bounds: &Bounds) {
        // 安全桌面（锁屏）：Winlogon 桌面的虚拟屏范围 / DPI 口径与 SendInput 的绝对坐标映射可能对不上
        // （多显示器上按 SM_*VIRTUALSCREEN 归一化会整体偏移）。锁屏只出现在主显示器（原点 0,0），
        // 直接按目标显示器自身宽高归一化、不带 VIRTUALDESK，固定映射到主显示器。
        if self.primary_only {
            if let Some((nx, ny)) = primary_absolute(x, y, bounds) {
                if !self.primary_logged {
                    self.primary_logged = true;
                    log::info!(
                        "[input-helper] 安全桌面鼠标按主显示器绝对映射 {}x{}",
                        bounds.width.round(),
                        bounds.height.round()
                    );
                }
                self.mouse(nx, ny, 0, MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE);
                return;
            }
        }
        // SAFETY: 读系统指标
        let (vx, vy, vw, vh) = unsafe {
            (
                GetSystemMetrics(SM_XVIRTUALSCREEN),
                GetSystemMetrics(SM_YVIRTUALSCREEN),
                GetSystemMetrics(SM_CXVIRTUALSCREEN),
                GetSystemMetrics(SM_CYVIRTUALSCREEN),
            )
        };
        let nx = normalize(x, vx, vw);
        let ny = normalize(y, vy, vh);
        self.mouse(nx, ny, 0, MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK);
    }

    fn button(&mut self, b: u8, down: bool, _clicks: u8) {
        // 双击由系统按两次点击的间隔和位置识别
        let f = match (b, down) {
            (0, true) => MOUSEEVENTF_LEFTDOWN,
            (0, false) => MOUSEEVENTF_LEFTUP,
            (2, true) => MOUSEEVENTF_RIGHTDOWN,
            (2, false) => MOUSEEVENTF_RIGHTUP,
            (_, true) => MOUSEEVENTF_MIDDLEDOWN,
            (_, false) => MOUSEEVENTF_MIDDLEUP,
        };
        self.mouse(0, 0, 0, f);
    }

    fn wheel(&mut self, dx: i32, dy: i32) {
        // WHEEL：正数 = 向上（远离用户），与浏览器 deltaY 相反；HWHEEL：正数 = 向右，与 deltaX 相同
        if dy != 0 {
            self.mouse(0, 0, dy.saturating_neg(), MOUSEEVENTF_WHEEL);
        }
        if dx != 0 {
            self.mouse(0, 0, dx, MOUSEEVENTF_HWHEEL);
        }
    }

    fn key(&mut self, key: &Key, down: bool) {
        let Some(vk) = key.win else { return };
        // SAFETY: 纯查询
        let scan = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) } as u16;
        let mut flags = KEYBD_EVENT_FLAGS(0);
        if key.win_ext {
            flags |= KEYEVENTF_EXTENDEDKEY;
        }
        if !down {
            flags |= KEYEVENTF_KEYUP;
        }
        let i = INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(vk), wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: REMOTE_INPUT_TAG } },
        };
        self.send(&[i]);
    }

    fn text(&mut self, text: &str) {
        let mut inputs: Vec<INPUT> = Vec::new();
        for ch in text.chars() {
            if ch == '\0' || ch == '\r' {
                continue;
            }
            if ch == '\n' {
                // 换行按回车键注入（密码框不会出现换行；多行输入框就是回车）
                inputs.push(key_input(0x0D, 0x1C, KEYBD_EVENT_FLAGS(0)));
                inputs.push(key_input(0x0D, 0x1C, KEYEVENTF_KEYUP));
                continue;
            }
            let mut buf = [0u16; 2];
            for unit in ch.encode_utf16(&mut buf) {
                let unit = *unit;
                inputs.push(unicode_input(unit, KEYEVENTF_UNICODE));
                inputs.push(unicode_input(unit, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP));
            }
        }
        // 一次 SendInput 别塞太多事件（长文本分批发）
        for chunk in inputs.chunks(256) {
            self.send(chunk);
        }
    }
}

/// 目标显示器在主显示器位置（原点 0,0）时，按它自身宽高换算成不带 VIRTUALDESK 的绝对坐标（0..65535）
pub(crate) fn primary_absolute(x: f64, y: f64, bounds: &Bounds) -> Option<(i32, i32)> {
    if bounds.x != 0.0 || bounds.y != 0.0 || bounds.width <= 1.0 || bounds.height <= 1.0 {
        return None;
    }
    Some((
        normalize(x, 0, bounds.width.round() as i32),
        normalize(y, 0, bounds.height.round() as i32),
    ))
}

fn key_input(vk: u16, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(vk), wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: REMOTE_INPUT_TAG } },
    }
}

fn unicode_input(unit: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    key_input(0, unit, flags)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_virtual_desktop() {
        assert_eq!(normalize(0.0, 0, 1920), 0);
        assert_eq!(normalize(1919.0, 0, 1920), 65535);
        assert_eq!(normalize(-1920.0, -1920, 3840), 0);
        assert_eq!(normalize(0.0, -1920, 3840), 32776);
    }

    #[test]
    fn primary_absolute_maps_only_primary_origin() {
        let b = Bounds { x: 0.0, y: 0.0, width: 2560.0, height: 1440.0 };
        assert_eq!(primary_absolute(0.0, 0.0, &b), Some((0, 0)));
        assert_eq!(primary_absolute(2559.0, 1439.0, &b), Some((65535, 65535)));
        let (mx, my) = primary_absolute(1280.0, 720.0, &b).unwrap();
        assert!((32700..32850).contains(&mx) && (32700..32880).contains(&my));
        let off = Bounds { x: -1920.0, y: 0.0, width: 1920.0, height: 1080.0 };
        assert_eq!(primary_absolute(100.0, 100.0, &off), None);
    }
}
