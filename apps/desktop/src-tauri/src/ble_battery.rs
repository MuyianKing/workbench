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
use windows::Devices::Bluetooth::BluetoothLEDevice;
use windows::Devices::Enumeration::DeviceInformation;
use windows::Storage::Streams::DataReader;
use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};
use windows::core::HSTRING;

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

    let result = characteristic
        .ReadValueAsync()
        .ok()
        .and_then(|op| op.join().ok())?;
    if result.Status().ok()? != GattCommunicationStatus::Success {
        return None;
    }
    let buffer = result.Value().ok()?;
    let reader = DataReader::FromBuffer(&buffer).ok()?;
    reader.ReadByte().ok()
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

/// 托盘图标：32×32 RGBA，画电量数字（≤20% 红、否则浅灰，深浅主题都能看清）。
/// 没有电量时画一枚灰色问号。返回 (RGBA 字节, 宽, 高) 交给 tauri::image::Image::new_owned。
pub fn icon_rgba(percent: Option<u8>) -> (Vec<u8>, u32, u32) {
    use image::{Rgba, RgbaImage};

    const SIZE: u32 = 32;
    let mut img = RgbaImage::new(SIZE, SIZE);
    // 简易 3×5 点阵字库：数字 0-9 与 '?'，每列 3 位。
    let glyphs: [[u8; 3]; 11] = [
        [0b111, 0b101, 0b111], // 0
        [0b010, 0b110, 0b010], // 1（简化）
        [0b111, 0b011, 0b111], // 2
        [0b111, 0b011, 0b111], // 3
        [0b101, 0b111, 0b001], // 4
        [0b111, 0b110, 0b111], // 5
        [0b111, 0b110, 0b101], // 6
        [0b111, 0b001, 0b001], // 7
        [0b111, 0b111, 0b111], // 8
        [0b111, 0b011, 0b111], // 9
        [0b111, 0b010, 0b010], // ?
    ];
    let digits: Vec<usize> = match percent {
        Some(p) if p <= 100 => p.to_string().bytes().map(|b| (b - b'0') as usize).collect(),
        _ => vec![10], // ?
    };
    let color: Rgba<u8> = match percent {
        Some(p) if p <= 20 => Rgba([235, 64, 52, 255]), // 低电红
        Some(p) if p >= 100 => Rgba([64, 170, 90, 255]), // 满电绿
        Some(_) => Rgba([240, 240, 240, 255]), // 浅灰，深浅主题都能看清
        None => Rgba([150, 150, 150, 255]),
    };
    // 排版：一位数居中，两位数各 3 列 + 1 列间隔，整体按 4px 像素放大居中。
    let unit = 4u32;
    let cols = digits.len() * 3 + (digits.len().saturating_sub(1));
    let total_w = cols as u32 * unit;
    let x0 = (SIZE - total_w) / 2;
    let y0 = (SIZE - 5 * unit) / 2;
    let mut col = 0u32;
    for (di, &d) in digits.iter().enumerate() {
        if di > 0 {
            col += 1;
        }
        for (cx, &bits) in glyphs[d].iter().enumerate() {
            for cy in 0..5 {
                if (bits >> (4 - cy)) & 1 == 1 {
                    for px in 0..unit {
                        for py in 0..unit {
                            let x = x0 + (col + cx as u32) * unit + px;
                            let y = y0 + cy as u32 * unit + py;
                            if x < SIZE && y < SIZE {
                                img.put_pixel(x, y, color);
                            }
                        }
                    }
                }
            }
        }
        col += 3;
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
}
