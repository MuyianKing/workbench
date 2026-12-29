//! Windows：显示器枚举、DXGI Desktop Duplication 抓屏（失败回退 GDI）、Media Foundation H.264 / H.265 编码。
//!
//! 抓屏转换（[`convert`]：Video Processor 转颜色，缩小走 [`downscale`] 的着色器）输出 GPU 常驻 NV12 纹理（[`gpu`]），
//! 编码线程再经 `GpuFrame::download` 读回系统内存 NV12 交给编码器（纹理不直接喂硬件编码 MFT，见 [`mf_hw`]）。
//! GDI / 测试画面本来就是系统内存 NV12。

pub mod convert;
pub mod display;
pub mod downscale;
pub mod dxgi;
pub mod gpu;
pub mod mf;
pub mod mf_hw;
pub mod wgc;

use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, GetThreadDesktop, GetUserObjectInformationW, HDESK, OpenInputDesktop, SetThreadDesktop,
    DESKTOP_ACCESS_FLAGS, DESKTOP_CONTROL_FLAGS, DESKTOP_READOBJECTS, UOI_NAME,
};
use windows::Win32::System::Threading::GetCurrentThreadId;

fn desktop_name(h: HDESK) -> Option<String> {
    let mut needed = 0u32;
    // SAFETY: 先查名字长度；h 有效
    let _ = unsafe { GetUserObjectInformationW(HANDLE(h.0), UOI_NAME, None, 0, Some(&mut needed)) };
    if needed == 0 {
        return None;
    }
    let mut buf = vec![0u16; (needed as usize).div_ceil(2)];
    // SAFETY: buf 足够装下 needed 字节
    if unsafe { GetUserObjectInformationW(HANDLE(h.0), UOI_NAME, Some(buf.as_mut_ptr().cast()), needed, None) }.is_err() {
        return None;
    }
    let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..end]))
}

/// 当前输入桌面名（`OpenInputDesktop` + `GetUserObjectInformationW(UOI_NAME)`）；打不开返回 None
fn input_desktop_name() -> Option<String> {
    // SAFETY: OpenInputDesktop 返回的句柄用完关闭
    let h = unsafe { OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_READOBJECTS) }.ok()?;
    let name = desktop_name(h);
    // SAFETY: 只关闭上面打开的句柄
    unsafe {
        let _ = CloseDesktop(h);
    }
    name
}

/// 安全桌面（锁屏 / 登录界面 / UAC 确认框）是否正显示：输入桌面不是 `Default`，或进程打不开输入桌面
/// （非管理员进程在安全桌面激活时 `OpenInputDesktop` 会被拒绝，只有 WGC 拿得到画面）。
pub fn secure_desktop_active() -> bool {
    match input_desktop_name() {
        Some(n) => !n.eq_ignore_ascii_case("Default"),
        None => true,
    }
}

/// 抓屏线程跟随输入桌面：SYSTEM 无界面宿主在登录界面 / 锁屏时 WGC 的 CaptureService 起不来
/// （`CreateForMonitor` 报 0x80070424），但 SYSTEM 能 `OpenInputDesktop(GENERIC_ALL)` 打开
/// `WinSta0\Winlogon` 并 `SetThreadDesktop` 切过去，随后 `GetDC(NULL)` + `BitBlt` 直接抓该桌面。
/// 只能在自己建、不装钩子的线程上用（[`SetThreadDesktop`] 对已有窗口的线程会失败）。
pub(crate) struct InputDesktopFollower {
    orig: Option<HDESK>,
    orig_name: Option<String>,
    cur: Option<HDESK>,
    cur_name: Option<String>,
}

impl InputDesktopFollower {
    pub fn new() -> Self {
        // SAFETY: GetThreadDesktop 返回的句柄属于线程，不关闭
        let orig = unsafe { GetThreadDesktop(GetCurrentThreadId()) }.ok();
        let orig_name = orig.and_then(desktop_name);
        InputDesktopFollower { orig, cur_name: orig_name.clone(), orig_name, cur: None }
    }

    /// 跟随当前输入桌面；成功返回 true。过渡态（输入桌面切换瞬间）保持当前桌面。
    pub fn ensure(&mut self) -> bool {
        const GENERIC_ALL: u32 = 0x1000_0000;
        // SAFETY: OpenInputDesktop 返回的句柄要么交给 SetThreadDesktop，要么立即关闭
        let Ok(h) = (unsafe { OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_ACCESS_FLAGS(GENERIC_ALL)) }) else {
            return false;
        };
        let name = desktop_name(h);
        if name == self.cur_name && self.cur.is_some() {
            unsafe {
                let _ = CloseDesktop(h);
            }
            return true;
        }
        if name == self.orig_name {
            if let Some(orig) = self.orig {
                // SAFETY: orig 是本线程原始桌面句柄，切回去后关闭之前打开的 cur
                unsafe {
                    let ok = SetThreadDesktop(orig).is_ok();
                    if ok {
                        if let Some(old) = self.cur.take() {
                            let _ = CloseDesktop(old);
                        }
                        self.cur_name = self.orig_name.clone();
                    }
                    let _ = CloseDesktop(h);
                    return ok;
                }
            }
        }
        // SAFETY: 本线程没有窗口 / 钩子，可以切换桌面
        match unsafe { SetThreadDesktop(h) } {
            Ok(()) => {
                if let Some(old) = self.cur.take() {
                    // SAFETY: old 是我们之前打开的句柄
                    unsafe {
                        let _ = CloseDesktop(old);
                    }
                }
                log::info!("[capture] 抓屏线程切换输入桌面：{:?} → {name:?}", self.cur_name);
                self.cur = Some(h);
                self.cur_name = name;
                true
            }
            Err(e) => {
                // SAFETY: 切换失败，句柄没被线程使用
                unsafe {
                    let _ = CloseDesktop(h);
                }
                log::warn!("[capture] 抓屏线程切换输入桌面失败：{e}");
                false
            }
        }
    }
}

impl Drop for InputDesktopFollower {
    fn drop(&mut self) {
        // SAFETY: 先切回线程原始桌面，再关掉自己打开的句柄；orig 不归我们关闭
        unsafe {
            if let Some(orig) = self.orig {
                let _ = SetThreadDesktop(orig);
            }
            if let Some(cur) = self.cur.take() {
                let _ = CloseDesktop(cur);
            }
        }
    }
}

/// 当前线程进入 COM 多线程套间（重复调用无害）
pub(crate) fn ensure_com() {
    // SAFETY: 只初始化 COM；已初始化时返回 S_FALSE / RPC_E_CHANGED_MODE，忽略
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
}

/// 显示器 id（\\.\DISPLAY1）→ 设备名的 UTF-16（DXGI_OUTPUT_DESC.DeviceName 比较用）
pub(crate) fn wide_eq(a: &[u16], b: &str) -> bool {
    let end = a.iter().position(|c| *c == 0).unwrap_or(a.len());
    String::from_utf16_lossy(&a[..end]) == b
}
