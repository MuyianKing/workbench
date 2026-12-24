//! 蓝牙设备电量（只读）：标准 BLE Battery Service 0x180F / Battery Level 0x2A19。
//!
//! 只用 Windows 原生 WinRT：枚举已配对 BLE 设备 → 连 GATT → 读电量特征值。
//! 只读不写、不联网、不落盘、不进同步仓库（见 docs/modules/ble-battery.md）。
//! WinRT 异步统一用 windows-future 的 `.join()`（同 vault.rs），在独立线程 + MTA 里跑。
use std::fmt;

use serde::Serialize;
use windows::Devices::Bluetooth::GenericAttributeProfile::{
    GattCharacteristicUuids, GattCommunicationStatus, GattServiceUuids,
};
use windows::Devices::Bluetooth::{BluetoothCacheMode, BluetoothLEDevice};
use windows::Devices::Enumeration::DeviceInformation;
use windows::Storage::Streams::DataReader;
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};
use windows::core::{w, HSTRING, PCWSTR};

/// 一台能读到电量的 BLE 设备。name 是 Windows 认出的名字，percent 是 0..=100。
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BatteryDevice {
    pub name: String,
    pub percent: u8,
}

/// 渲染层可直接调用的 Tauri 命令。
#[tauri::command]
pub fn poll_command() -> Result<BatterySnapshot, String> {
    poll_batteries()
}

/// 给渲染层看的运行状态：区分「没设备 / 读不到 / 读到了」。
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BatterySnapshot {
    pub state: BatteryState,
    pub devices: Vec<BatteryDevice>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum BatteryState {
    /// 读到了至少一台设备。
    Ok,
    /// 机器没有蓝牙 / 枚举失败。
    Unavailable,
    /// 枚举到设备但都读不到电量（休眠、未连接、不支持标准服务）。
    NoBattery,
}

/// 起一个 MTA 线程跑 WinRT 调用，返回函数结果。
///
/// WinRT 的 BLE watcher / GATT 都要求调用线程进 MTA；这里每次轮询起一条线程、
/// 进来 RoInitialize、出去自动 RoUninitialize（RAII），不依赖调用方所在的套间。
fn in_mta<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    let handle = std::thread::Builder::new()
        .name("ble-battery".into())
        .spawn(f)
        .map_err(|err| format!("起 BLE 线程失败：{err}"))?;
    handle.join().map_err(|_| "BLE 线程异常退出".to_string())
}

/// 读一台设备的电量：连上 → 找 Battery Service → 读 Battery Level 的第一个字节。
fn read_one(device_id: &HSTRING) -> Option<u8> {
    let device = BluetoothLEDevice::FromIdAsync(device_id)
        .ok()
        .and_then(|op| op.join().ok())?;

    let svc_uuid = GattServiceUuids::Battery().ok()?;
    let services = device
        .GetGattServicesForUuidAsync(svc_uuid)
        .ok()
        .and_then(|op| op.join().ok())?;
    if services.Status().ok()? != GattCommunicationStatus::Success {
        return None;
    }
    let service = services.Services().ok()?.GetAt(0).ok()?;

    let char_uuid = GattCharacteristicUuids::BatteryLevel().ok()?;
    let chars = service
        .GetCharacteristicsForUuidAsync(char_uuid)
        .ok()
        .and_then(|op| op.join().ok())?;
    if chars.Status().ok()? != GattCommunicationStatus::Success {
        return None;
    }
    let characteristic = chars.Characteristics().ok()?.GetAt(0).ok()?;

    // 必须 Uncached 直读设备：ReadValueAsync() 读的是 Windows 维护的 GATT 值缓存，
    // 设备当前不在 BLE 连接上（比如走 2.4G 接收器的游戏耳麦）时缓存会停在很旧的读数，
    // 被当成当前电量画成红色低电警报。直读失败（休眠 / 未连接 / 不支持标准服务）就当没读到。
    let result = characteristic
        .ReadValueWithCacheModeAsync(BluetoothCacheMode::Uncached)
        .ok()
        .and_then(|op| op.join().ok())?;
    if result.Status().ok()? != GattCommunicationStatus::Success {
        return None;
    }
    let buffer = result.Value().ok()?;
    let reader = DataReader::FromBuffer(&buffer).ok()?;
    let percent = reader.ReadByte().ok()?;
    // 0x2A19 的规范范围是 0..=100；有些设备用 255 表示「不提供读数」，当没读到。
    (percent <= 100).then_some(percent)
}

/// 扫描所有已配对 BLE 设备，挑出能读到标准电量的。
///
/// 枚举用 `BluetoothLEDevice.GetDeviceSelector()`（只列 BLE 设备，不碰经典蓝牙），
/// 逐台尝试；读不到就跳过——休眠 / 未连接 / 不支持标准服务都是正常情况，不算错误。
pub fn poll_batteries() -> Result<BatterySnapshot, String> {
    in_mta(|| {
        let _apartment = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
        let selector = BluetoothLEDevice::GetDeviceSelector()
            .map_err(|err| format!("拿 BLE 设备选择器失败：{err}"))?;
        let collection = DeviceInformation::FindAllAsyncAqsFilter(&selector)
            .map_err(|err| format!("枚举 BLE 设备失败：{err}"))
            .and_then(|op| op.join().map_err(|e| format!("枚举 BLE 设备失败：{e}")))?;

        let count = collection.Size().unwrap_or(0);
        let mut devices = Vec::new();
        for i in 0..count {
            let Ok(info) = collection.GetAt(i) else { continue };
            let Ok(id) = info.Id() else { continue };
            let Ok(name) = info.Name() else { continue };
            if let Some(percent) = read_one(&id) {
                devices.push(BatteryDevice {
                    name: name.to_string_lossy(),
                    percent,
                });
            }
        }

        let state = if !devices.is_empty() {
            BatteryState::Ok
        } else if count == 0 {
            BatteryState::Unavailable
        } else {
            BatteryState::NoBattery
        };
        Ok(BatterySnapshot { state, devices })
    })?
}

/// 显示用：取电量最低的那台（最需要提醒用户充电）。
pub fn weakest(snapshot: &BatterySnapshot) -> Option<&BatteryDevice> {
    snapshot.devices.iter().min_by_key(|d| d.percent)
}

/// 任务栏当前是不是浅色。
///
/// 图标画在任务栏上，墨色只能跟着任务栏的明暗走：Win10/11 读 `SystemUsesLightTheme`，
/// 老系统缺这个值就退回 `AppsUseLightTheme`；都读不到按深色任务栏处理（托盘默认深底）。
pub fn taskbar_is_light() -> bool {
    fn personalize_dword(name: PCWSTR) -> Option<u32> {
        let mut value = 0u32;
        let mut size = std::mem::size_of::<u32>() as u32;
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
                name,
                RRF_RT_REG_DWORD,
                None,
                Some((&mut value as *mut u32).cast()),
                Some(&mut size),
            )
        };
        status.is_ok().then_some(value)
    }

    personalize_dword(w!("SystemUsesLightTheme"))
        .or_else(|| personalize_dword(w!("AppsUseLightTheme")))
        .map(|value| value == 1)
        .unwrap_or(false)
}

/// 托盘图标：32×32 RGBA，3×5 点阵画电量数字。
///
/// 字号按位数自适应：1 位一格 5px、2 位 4px（28×20）；100% 因为 '1' 只占一列，
/// 三位也能用 3px 一格（27×15），都在画布内。
/// `light_taskbar` 决定墨色：浅色任务栏用深字、深色任务栏用浅字，否则白字贴在浅灰任务栏上看不见。
/// 低电（≤20%）红、满电绿，两档也各按明暗配一份；读不到电量时画空白图（不画问号，
/// 托盘侧直接隐藏图标，见 main.rs 的 create_battery_tray）。
/// 返回 (RGBA 字节, 宽, 高) 交给 tauri::image::Image::new_owned。
pub fn icon_rgba(percent: Option<u8>, light_taskbar: bool) -> (Vec<u8>, u32, u32) {
    use image::{Rgba, RgbaImage};

    const SIZE: u32 = 32;
    const PAD: u32 = 2;
    /// 3×5 点阵：每行 3 位，bit2 是最左一列。
    const GLYPHS: [[u8; 5]; 10] = [
        [0b111, 0b101, 0b101, 0b101, 0b111], // 0
        [0b010, 0b010, 0b010, 0b010, 0b010], // 1（只占中间一列，见 WIDTHS）
        [0b111, 0b001, 0b111, 0b100, 0b111], // 2
        [0b111, 0b001, 0b111, 0b001, 0b111], // 3
        [0b101, 0b101, 0b111, 0b001, 0b001], // 4
        [0b111, 0b100, 0b111, 0b001, 0b111], // 5
        [0b111, 0b100, 0b111, 0b101, 0b111], // 6
        [0b111, 0b001, 0b001, 0b001, 0b001], // 7
        [0b111, 0b101, 0b111, 0b101, 0b111], // 8
        [0b111, 0b101, 0b111, 0b001, 0b111], // 9
    ];
    /// 每个字形的列宽：'1' 收成一列，含 1 的数字（尤其 100）才能把字放大。
    const WIDTHS: [u32; 10] = [3, 1, 3, 3, 3, 3, 3, 3, 3, 3];

    let mut img = RgbaImage::new(SIZE, SIZE);

    // 没有读数（或设备把 0x2A19 报成 255）时不画任何像素。
    let Some(percent) = percent.filter(|p| *p <= 100) else {
        return (img.into_raw(), SIZE, SIZE);
    };
    let digits: Vec<usize> = percent.to_string().bytes().map(|b| (b - b'0') as usize).collect();
    let rgba = |on_light: [u8; 4], on_dark: [u8; 4]| Rgba(if light_taskbar { on_light } else { on_dark });
    let color = match percent {
        p if p <= 20 => rgba([199, 43, 35, 255], [255, 96, 88, 255]), // 低电红
        p if p >= 100 => rgba([24, 110, 54, 255], [92, 208, 124, 255]), // 满电绿
        _ => rgba([32, 32, 32, 255], [238, 238, 238, 255]),           // 普通墨色
    };

    let cols = digits.iter().map(|&d| WIDTHS[d]).sum::<u32>() + digits.len() as u32 - 1;
    // 字号同时受宽高限制，位数再多也不会溢出画布。
    let unit = ((SIZE - PAD * 2) / cols).clamp(1, (SIZE - PAD * 2) / 5);
    let x0 = (SIZE - cols * unit) / 2;
    let y0 = (SIZE - 5 * unit) / 2;
    let mut col = 0u32;
    for (di, &d) in digits.iter().enumerate() {
        if di > 0 {
            col += 1;
        }
        // 窄字形（'1' 只有一列）取点阵中间那一列。
        let offset = (3 - WIDTHS[d]) / 2;
        for (row, &bits) in GLYPHS[d].iter().enumerate() {
            for cx in 0..WIDTHS[d] {
                if bits & (0b100 >> (cx + offset)) == 0 {
                    continue;
                }
                for px in 0..unit {
                    for py in 0..unit {
                        let x = x0 + (col + cx) * unit + px;
                        let y = y0 + row as u32 * unit + py;
                        if x < SIZE && y < SIZE {
                            img.put_pixel(x, y, color);
                        }
                    }
                }
            }
        }
        col += WIDTHS[d];
    }

    (img.into_raw(), SIZE, SIZE)
}

/// 托盘 tooltip 文案。
pub fn tooltip_text(snapshot: &BatterySnapshot) -> String {
    match weakest(snapshot) {
        Some(d) => format!("{} {}%", d.name, d.percent),
        None => match snapshot.state {
            BatteryState::Unavailable => "未检测到蓝牙设备".into(),
            BatteryState::NoBattery => "设备未连接或不支持电量读取".into(),
            BatteryState::Ok => "无设备".into(),
        },
    }
}

impl fmt::Display for BatteryDevice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}%", self.name, self.percent)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(state: BatteryState, devices: Vec<(&str, u8)>) -> BatterySnapshot {
        BatterySnapshot {
            state,
            devices: devices
                .into_iter()
                .map(|(name, percent)| BatteryDevice { name: name.into(), percent })
                .collect(),
        }
    }

    #[test]
    fn weakest_is_the_lowest_percent() {
        let s = snapshot(BatteryState::Ok, vec![("鼠标", 93), ("键盘", 78)]);
        assert_eq!(weakest(&s).map(|d| d.name.as_str()), Some("键盘"));
    }

    #[test]
    fn tooltip_covers_each_state() {
        let ok = snapshot(BatteryState::Ok, vec![("键盘", 78)]);
        assert_eq!(tooltip_text(&ok), "键盘 78%");
        assert_eq!(tooltip_text(&snapshot(BatteryState::Unavailable, vec![])), "未检测到蓝牙设备");
        assert_eq!(
            tooltip_text(&snapshot(BatteryState::NoBattery, vec![])),
            "设备未连接或不支持电量读取"
        );
    }

    fn first_ink(rgba: &[u8]) -> [u8; 3] {
        let px = rgba.as_chunks::<4>().0.iter().find(|p| p[3] == 255).expect("图标上有字");
        [px[0], px[1], px[2]]
    }

    #[test]
    fn icon_draws_one_two_and_three_digits_without_overflow() {
        for p in [Some(7), Some(55), Some(100)] {
            let (rgba, w, h) = icon_rgba(p, false);
            assert_eq!(rgba.len(), (w * h * 4) as usize);
            assert!(rgba.as_chunks::<4>().0.iter().any(|px| px[3] == 255), "{p:?} 没画出像素");
        }
    }

    #[test]
    fn ink_follows_taskbar_theme() {
        let on_dark = first_ink(&icon_rgba(Some(55), false).0);
        let on_light = first_ink(&icon_rgba(Some(55), true).0);
        assert!(on_dark[0] > 200, "深色任务栏该用浅字");
        assert!(on_light[0] < 80, "浅色任务栏该用深字");
    }

    #[test]
    fn unknown_reading_is_blank() {
        for p in [None, Some(255)] {
            let (rgba, w, h) = icon_rgba(p, false);
            assert_eq!(rgba.len(), (w * h * 4) as usize);
            assert!(rgba.as_chunks::<4>().0.iter().all(|px| px[3] == 0), "{p:?} 不该画出像素");
        }
    }
}
