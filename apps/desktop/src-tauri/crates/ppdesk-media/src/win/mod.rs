//! Windows：显示器枚举、DXGI Desktop Duplication 抓屏（失败回退 GDI）、Media Foundation H.264 编码。
//!
//! 抓屏转换（Video Processor）直接输出 GPU 常驻 NV12 纹理（[`gpu`]），硬件编码 MFT 直接吃纹理、零回读；
//! 软件编码或不支持 D3D11 输入的编码器回退下载到系统内存。GDI / 测试画面本来就是系统内存 NV12。

pub mod convert;
pub mod display;
pub mod dxgi;
pub mod gpu;
pub mod mf;
pub mod mf_hw;
pub mod wgc;

use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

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
