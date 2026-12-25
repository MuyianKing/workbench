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
    CloseDesktop, GetUserObjectInformationW, OpenInputDesktop, DESKTOP_CONTROL_FLAGS, DESKTOP_READOBJECTS, UOI_NAME,
};

/// 当前输入桌面名（`OpenInputDesktop` + `GetUserObjectInformationW(UOI_NAME)`）；打不开返回 None
fn input_desktop_name() -> Option<String> {
    // SAFETY: OpenInputDesktop 返回的句柄用完关闭
    let h = unsafe { OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_READOBJECTS) }.ok()?;
    let mut needed = 0u32;
    // SAFETY: 先查名字长度；h 有效
    let _ = unsafe { GetUserObjectInformationW(HANDLE(h.0), UOI_NAME, None, 0, Some(&mut needed)) };
    let name = if needed > 0 {
        let mut buf = vec![0u16; (needed as usize).div_ceil(2)];
        // SAFETY: buf 足够装下 needed 字节
        let ok = unsafe { GetUserObjectInformationW(HANDLE(h.0), UOI_NAME, Some(buf.as_mut_ptr().cast()), needed, None) }.is_ok();
        if ok {
            let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
            Some(String::from_utf16_lossy(&buf[..end]))
        } else {
            None
        }
    } else {
        None
    };
    // SAFETY: 只关闭上面打开的句柄
    unsafe {
        let _ = CloseDesktop(h);
    }
    name
}

/// 安全桌面（锁屏 / 登录界面 / UAC 确认框）是否正显示：输入桌面不是 `Default`，或进程打不开输入桌面
/// （非管理员进程在安全桌面激活时 `OpenInputDesktop` 会被拒绝）。安全桌面上 DXGI / GDI 抓不到画面，
/// 只有 WGC（DWM 合成）拿得到，见 [`dxgi::start`] 的抓屏循环。
pub fn secure_desktop_active() -> bool {
    match input_desktop_name() {
        Some(n) => !n.eq_ignore_ascii_case("Default"),
        None => true,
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
