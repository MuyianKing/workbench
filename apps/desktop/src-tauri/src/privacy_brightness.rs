//! 隐私屏的物理遮蔽层：通过 DDC/CI 把每块显示器亮度降到 0、对比度（VCP 0x12）压到 0。
//!
//! 为什么不用置顶黑窗盖住锁屏：`HWND_TOPMOST` / `WS_EX_TOPMOST` 只在普通桌面窗口带
//! （`ZBID_DESKTOP` = band 1）内置顶；开始菜单等 Immersive UI 在更高 band，
//! `WinSta0\Winlogon` 安全桌面的 LogonUI / UAC 又在独立桌面且同样处在更高的 band。
//! 实测管理员进程调未公开的 `SetWindowBand` 返回 `ERROR_ACCESS_DENIED`。因此纯用户态
//! 窗口无论怎么提权、怎么切桌面，都无法可靠盖住锁屏与开始菜单。
//!
//! DDC/CI 走物理显示链路（dxva2.dll），与窗口 Z 序、桌面边界、抓屏链路完全无关：
//! 亮度降到 0、对比度压到 0 后本机屏幕全黑（对比度 0 把像素增益拉到零，黑窗盖不到的
//! 锁屏 / UAC 也一样黑），DXGI / WGC / GDI 抓屏仍拿到真实桌面；本机物理键鼠由
//! `privacy_input` 拦截，远程控制端照常操作。
//!
//! **为什么绝不用 `SC_MONITORPOWER(2)` 关屏**：实测本机两块屏进 DPMS off 后，`SC_MONITORPOWER(-1)`
//! 广播、`SendInput` 鼠标相对/绝对移动、点击、键盘按键、`SetCursorPos` 均无法唤醒，
//! 必须物理动鼠标 / 按键；且 DPMS 期间 DDC/CI 完全失效，亮度恢复命令会被静默丢弃。
//! 所以恢复只需要 `SetMonitorBrightness(original)` / `SetVCPFeature(0x12, contrast)`，
//! 无阻塞、不会锁死屏幕。
//!
//! 不用 Gamma LUT 压黑：GDI `SetDeviceGammaRamp` 校验会拒绝压得过低的曲线
//! （实测全 0 / 4 次幂以上全失败，最多只能压到约 25% 亮度）；
//! DXGI `SetGammaControl` 窗口模式直接报 `DXGI_ERROR_INVALID_CALL`。
//! 对比度 VCP 0x12 没有这层限制，且是显示器硬件设置，锁屏切换不会被重置。
//!
//! 限制：不支持 DDC/CI 的屏记进 `Status.unsupported`，由黑窗兜底普通桌面；
//! 这类屏要连锁屏也全黑，只能上 IDD 虚拟显示驱动。
//!
//! 崩溃恢复：把进入前的每屏亮度与对比度记在 `data/privacy-brightness.json`，退出时删除；
//! 下次启动若发现残留文件，说明上次进程被强杀 / 崩溃，还原后再删文件，
//! 避免屏幕一直黑着。

use std::sync::Mutex;

use windows_sys::Win32::Devices::Display::{
    DestroyPhysicalMonitor, GetMonitorBrightness, GetNumberOfPhysicalMonitorsFromHMONITOR,
    GetPhysicalMonitorsFromHMONITOR, GetVCPFeatureAndVCPFeatureReply, SetVCPFeature,
    MC_VCP_CODE_TYPE, PHYSICAL_MONITOR,
};
use windows_sys::Win32::Foundation::{GetLastError, HANDLE, LPARAM, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HMONITOR, MONITORINFO, MONITORINFOEXW,
};

/// VCP 0x12 = 对比度。亮度和对比度都在显示器硬件层：亮度压到最低后背光仍有残余，
/// 锁屏 / UAC 的亮画面仍会透出来；对比度压到 0 把像素增益也拉到零，整屏输出纯黑，
/// 且不关断显示器、DDC/CI 始终可用（不像 DPMS 会锁死唤醒）。
const VCP_CONTRAST: u8 = 0x12;

// windows-sys 0.61 的 Win32_Devices_Display 里没有暴露 SetMonitorBrightness，
// 直接按 dxva2.dll 的 raw-dylib 声明（不新增任何 crate / 编译单元）。
#[link(name = "dxva2", kind = "raw-dylib")]
extern "system" {
    fn SetMonitorBrightness(hmonitor: HANDLE, dwnewbrightness: u32) -> i32;
}

/// 给界面回报的遮蔽状态。
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub struct Status {
    pub active: bool,
    /// 已通过 DDC/CI 关暗的物理屏数量
    pub dimmed: usize,
    /// DDC/CI 不可用、只能靠黑窗兜底的屏幕描述
    pub unsupported: Vec<String>,
}

/// 落盘格式：每块物理显示器进入隐私屏前的亮度值。
#[derive(serde::Serialize, serde::Deserialize)]
struct SavedBrightness {
    items: Vec<SavedMonitor>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct SavedMonitor {
    device: String,
    brightness: u32,
    /// 进入前的对比度（VCP 0x12）；旧版本恢复文件没有这一项
    #[serde(default)]
    contrast: Option<u32>,
}

struct PhysicalMonitor {
    /// 句柄存成整数（同 privacy_screen.rs 的 HWND 口径），避免裸指针跨线程 Send 检查
    handle: usize,
    device: String,
    description: String,
    current: u32,
    minimum: u32,
    maximum: u32,
    supported: bool,
}

impl PhysicalMonitor {
    fn unavailable(device: String) -> Self {
        Self {
            handle: 0,
            device,
            description: String::new(),
            current: 0,
            minimum: 0,
            maximum: 0,
            supported: false,
        }
    }

    fn handle(&self) -> HANDLE {
        self.handle as HANDLE
    }
}

/// 已经关暗的屏：退出时按记录的原亮度恢复（句柄在关暗期间保持有效）。
#[derive(Clone)]
pub struct DimmedMonitor {
    handle: usize,
    device: String,
    original: u32,
    /// 进入前的对比度；None = 这台屏没读到或没设成功
    original_contrast: Option<u32>,
}

impl DimmedMonitor {
    pub fn handle(&self) -> usize {
        self.handle
    }

    /// 退出 / 崩溃恢复时把对比度与亮度还回去并释放句柄。
    pub fn restore(&self) {
        let handle = self.handle as HANDLE;
        if let Some(contrast) = self.original_contrast {
            if !set_contrast(handle, contrast) {
                crate::error_log::error("隐私屏", format!("恢复显示器 {} 对比度失败", self.device));
            }
        }
        if unsafe { SetMonitorBrightness(handle, self.original) } == 0 {
            let err = unsafe { GetLastError() };
            crate::error_log::error("隐私屏", format!("恢复显示器 {} 亮度失败：{err}", self.device));
        }
        let _ = unsafe { DestroyPhysicalMonitor(handle) };
    }
}

/// 当前被关暗的显示器（只在隐私屏窗口线程读写）
pub struct DimState {
    dimmed: Vec<DimmedMonitor>,
    /// DDC/CI 不可用的屏幕描述，用于在主界面提示用户
    unsupported: Vec<String>,
}

impl DimState {
    pub fn new() -> Self {
        Self { dimmed: Vec::new(), unsupported: Vec::new() }
    }

    pub fn dimmed(&self) -> &[DimmedMonitor] {
        &self.dimmed
    }

    pub fn unsupported(&self) -> &[String] {
        &self.unsupported
    }

    pub fn clear(&mut self) {
        self.dimmed.clear();
        self.unsupported.clear();
    }
}

impl Default for DimState {
    fn default() -> Self {
        Self::new()
    }
}

/// 枚举当前所有物理显示器；`handle != 0` 时由调用方负责在不用时 `DestroyPhysicalMonitor`。
fn physical_monitors() -> Vec<PhysicalMonitor> {
    unsafe extern "system" fn enum_cb(
        hmonitor: HMONITOR,
        _hdc: windows_sys::Win32::Graphics::Gdi::HDC,
        _clip: *mut RECT,
        lparam: LPARAM,
    ) -> i32 {
        let out = unsafe { &mut *(lparam as *mut Vec<PhysicalMonitor>) };
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if unsafe { GetMonitorInfoW(hmonitor, (&mut info.monitorInfo as *mut MONITORINFO).cast()) } == 0 {
            return 1;
        }
        let device_end = info.szDevice.iter().position(|c| *c == 0).unwrap_or(info.szDevice.len());
        let device = String::from_utf16_lossy(&info.szDevice[..device_end]);

        let mut count = 0u32;
        if unsafe { GetNumberOfPhysicalMonitorsFromHMONITOR(hmonitor, &mut count) } == 0 || count == 0 {
            out.push(PhysicalMonitor::unavailable(device));
            return 1;
        }
        let mut arr = vec![PHYSICAL_MONITOR::default(); count as usize];
        if unsafe { GetPhysicalMonitorsFromHMONITOR(hmonitor, count, arr.as_mut_ptr()) } == 0 {
            out.push(PhysicalMonitor::unavailable(device));
            return 1;
        }
        for pm in arr {
            // PHYSICAL_MONITOR 是 packed(1)，描述字段不能直接借引用，先按值拷贝
            let desc = pm.szPhysicalMonitorDescription;
            let desc_end = desc.iter().position(|c| *c == 0).unwrap_or(desc.len());
            let mut min = 0u32;
            let mut cur = 0u32;
            let mut max = 0u32;
            let ok = unsafe { GetMonitorBrightness(pm.hPhysicalMonitor, &mut min, &mut cur, &mut max) } != 0;
            out.push(PhysicalMonitor {
                handle: pm.hPhysicalMonitor as usize,
                device: device.clone(),
                description: String::from_utf16_lossy(&desc[..desc_end]),
                current: cur,
                minimum: min,
                maximum: max,
                supported: ok,
            });
        }
        1
    }

    let mut monitors = Vec::new();
    unsafe {
        EnumDisplayMonitors(
            std::ptr::null_mut(),
            std::ptr::null(),
            Some(enum_cb),
            &mut monitors as *mut Vec<PhysicalMonitor> as LPARAM,
        );
    }
    monitors
}

fn label(pm: &PhysicalMonitor) -> String {
    if pm.description.trim().is_empty() {
        pm.device.clone()
    }
    else {
        pm.description.clone()
    }
}

/// 读显示器当前对比度（VCP 0x12）
fn read_contrast(handle: HANDLE) -> Option<u32> {
    let mut vct: MC_VCP_CODE_TYPE = 0;
    let mut current = 0u32;
    let mut maximum = 0u32;
    unsafe { GetVCPFeatureAndVCPFeatureReply(handle, VCP_CONTRAST, &mut vct, &mut current, &mut maximum) != 0 }
        .then_some(current)
}

/// 设显示器对比度（VCP 0x12）
fn set_contrast(handle: HANDLE, value: u32) -> bool {
    unsafe { SetVCPFeature(handle, VCP_CONTRAST, value) != 0 }
}

/// 开启物理黑屏：逐屏记录原亮度 / 对比度，亮度压到最低、对比度压到 0；不支持的屏记进 `unsupported`。
pub fn dim_all(state: &Mutex<DimState>) -> Result<(), String> {
    let mut slot = state.lock().expect("隐私屏锁中毒");
    slot.clear();
    let mut saved = Vec::new();
    for pm in physical_monitors() {
        if !pm.supported || pm.maximum <= pm.minimum {
            crate::error_log::warn("隐私屏", format!("显示器 {} 不支持 DDC/CI 亮度控制", pm.device));
            slot.unsupported.push(label(&pm));
            if pm.handle != 0 {
                let _ = unsafe { DestroyPhysicalMonitor(pm.handle()) };
            }
            continue;
        }
        if unsafe { SetMonitorBrightness(pm.handle(), pm.minimum) } == 0 {
            let err = unsafe { GetLastError() };
            crate::error_log::warn("隐私屏", format!("显示器 {} 设亮度失败：{err}", pm.device));
            let _ = unsafe { DestroyPhysicalMonitor(pm.handle()) };
            slot.unsupported.push(label(&pm));
            continue;
        }
        // 对比度压 0：亮度最低仍透出锁屏亮画面，对比度 0 把像素增益压到零，锁屏 / UAC 也全黑
        let original_contrast = match read_contrast(pm.handle()) {
            Some(orig) if set_contrast(pm.handle(), 0) => Some(orig),
            Some(_) => {
                crate::error_log::warn("隐私屏", format!("显示器 {} 设对比度 0 失败", pm.device));
                None
            }
            None => None,
        };
        saved.push(SavedMonitor { device: pm.device.clone(), brightness: pm.current, contrast: original_contrast });
        slot.dimmed.push(DimmedMonitor {
            handle: pm.handle,
            device: pm.device,
            original: pm.current,
            original_contrast,
        });
    }
    if slot.dimmed.is_empty() {
        return Err("所有显示器都不支持 DDC/CI 亮度控制，只能用黑窗兜底".into());
    }
    write_recovery(&SavedBrightness { items: saved });
    Ok(())
}

/// 看门狗每秒调用：把已关暗的屏持续压在亮度 0（应对系统自动调亮）。
pub fn maintain(state: &Mutex<DimState>) {
    let slot = state.lock().expect("隐私屏锁中毒");
    for m in slot.dimmed() {
        let handle = m.handle() as HANDLE;
        unsafe {
            let _ = SetMonitorBrightness(handle, 0);
        }
        // 对比度也每秒压回 0：显示器 OSD / 驱动可能把对比度恢复默认
        if m.original_contrast.is_some() {
            let _ = set_contrast(handle, 0);
        }
    }
}

/// 恢复所有已关暗的显示器亮度并清理恢复记录。
pub fn restore_all(state: &Mutex<DimState>) {
    let mut slot = state.lock().expect("隐私屏锁中毒");
    for m in slot.dimmed.drain(..) {
        m.restore();
    }
    slot.unsupported.clear();
    clear_recovery();
}

fn recovery_file() -> std::path::PathBuf {
    crate::paths::data_dir().join("privacy-brightness.json")
}

fn write_recovery(saved: &SavedBrightness) {
    let path = recovery_file();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(json) = serde_json::to_string(saved) {
        if let Err(err) = std::fs::write(&path, json) {
            crate::error_log::error("隐私屏", format!("写亮度恢复记录失败：{err}"));
        }
    }
}

fn clear_recovery() {
    let _ = std::fs::remove_file(recovery_file());
}

/// 启动时调用：若上次进程被强杀留下恢复记录，把亮度还原再删记录。
pub fn recover_on_startup() {
    let path = recovery_file();
    let Ok(text) = std::fs::read_to_string(&path) else {
        return;
    };
    let Ok(saved) = serde_json::from_str::<SavedBrightness>(&text) else {
        clear_recovery();
        return;
    };
    let by_device: std::collections::HashMap<&str, (u32, Option<u32>)> =
        saved.items.iter().map(|i| (i.device.as_str(), (i.brightness, i.contrast))).collect();
    for pm in physical_monitors() {
        if pm.handle != 0 {
            if let Some(&(brightness, contrast)) = by_device.get(pm.device.as_str()) {
                if unsafe { SetMonitorBrightness(pm.handle(), brightness) } == 0 {
                    crate::error_log::error("隐私屏", format!("启动恢复显示器 {} 亮度失败：{}", pm.device, unsafe { GetLastError() }));
                }
                if let Some(contrast) = contrast {
                    if !set_contrast(pm.handle(), contrast) {
                        crate::error_log::error("隐私屏", format!("启动恢复显示器 {} 对比度失败", pm.device));
                    }
                }
            }
            let _ = unsafe { DestroyPhysicalMonitor(pm.handle()) };
        }
    }
    clear_recovery();
    crate::error_log::warn("隐私屏", "检测到上次异常退出留下的亮度记录，已恢复显示器亮度");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 恢复记录可序列化() {
        let saved = SavedBrightness {
            items: vec![SavedMonitor {
                device: r"\\.\DISPLAY1".into(),
                brightness: 55,
                contrast: Some(50),
            }],
        };
        let json = serde_json::to_string(&saved).unwrap();
        let back: SavedBrightness = serde_json::from_str(&json).unwrap();
        assert_eq!(back.items.len(), 1);
        assert_eq!(back.items[0].brightness, 55);
        assert_eq!(back.items[0].contrast, Some(50));
    }

    #[test]
    fn 旧恢复文件缺对比度也能读() {
        let json = serde_json::json!({
            "items": [{ "device": r"\\.\DISPLAY1", "brightness": 55 }]
        })
        .to_string();
        let back: SavedBrightness = serde_json::from_str(&json).unwrap();
        assert_eq!(back.items[0].brightness, 55);
        assert_eq!(back.items[0].contrast, None);
    }

    #[test]
    fn 空状态无关暗与不支持屏() {
        let state = Mutex::new(DimState::new());
        let slot = state.lock().unwrap();
        assert!(slot.dimmed().is_empty() && slot.unsupported().is_empty());
    }
}
