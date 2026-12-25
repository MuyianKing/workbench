# 蓝牙设备电量（BLE 托盘）

托盘里第二枚图标（与主托盘分开）显示当前 BLE 设备的电量：数字画在图标上，悬停 tooltip 给出设备名与百分比。
目前只处理**实现了标准 BLE Battery Service 的设备**（`0x180F` 服务 / `0x2A19` 特征），2.4G 接收器的私有协议不在范围内。

## 约束

- **只用标准 BLE Battery Service**：`0x180F` / `0x2A19`，首字节即百分比。**只读不写**——不写特征、不改设备设置。
  私有协议外设（罗技 / 雷蛇 / HyperX 的 2.4G 接收器）读不到，这是刻意的边界，不为此引第三方驱动或 GPL 代码。
- **电量必须 `Uncached` 直读，不用 `ReadValueAsync()`**：后者读的是 Windows 维护的 GATT 值缓存（`ReadValueWithCacheModeAsync(Uncached)` 才是直读设备）。
  设备当前不在 BLE 连接上（例如走 2.4G 接收器的 WAVE 75，官方驱动经接收器私有协议读到 100%）时缓存会停在很旧的读数，
  实测缓存里是 `3`、而直读返回 `Unreachable`；把旧值当当前电量会画成红色低电警报。直读失败就当没读到、托盘隐藏图标，
  不谎报电量。真机实测 2026-12-15：WAVE 75 RGB-2 是本机唯一枚举到的 BLE 设备且 `ConnectionStatus=Disconnected`，
  `Win32_Battery` 为空（系统未通过标准电池 API 暴露此电量），没有别的本机兜底可读。
- **纯本机**：不落数据文件、不进同步仓库、不新增联网出口。WinRT GATT 只读本机蓝牙栈，一个包都不发。
- **不抢主托盘的交互**：独立 id `battery`，主托盘（`main`）的「左键唤窗口 / 右键退出」语义不变；电量托盘只显示状态，无菜单，
  **左键单击即立即重读一次**（与定时刷新走同一条线程，不并发碰蓝牙）。
- **不新增编译单元**：只给已在编译图的 `windows` 0.62 加 feature（`Devices_Bluetooth` /
  `Devices_Bluetooth_GenericAttributeProfile` / `Devices_Enumeration` / `Foundation_Collections`），
  WinRT 异步用 `windows-future` 的 `.join()`（同 [vault.rs](../../apps/desktop/src-tauri/src/vault.rs)）。
- **WinRT 调用在独立线程的 MTA 里跑**：每次轮询起一条线程 `RoInitialize(RO_INIT_MULTITHREADED)`，
  不占主线程、不依赖调用方套间。首屏刷一次、之后每 5 分钟一次。
- **失败不当错误报给用户**：机器没蓝牙 / 设备休眠 / 不支持标准服务都是正常情况，托盘图标隐藏（不显示问号占位），
  重新读到电量后再出现；只有 WinRT 调用本身报错才写 `error.log`。
- **图标墨色跟任务栏明暗走**：浅色任务栏用深字、深色任务栏用浅字（`SystemUsesLightTheme`，缺值退回
  `AppsUseLightTheme`，都读不到按深色），否则白字贴在浅灰任务栏上看不清。设备把 0x2A19 报成 255 时当
  「没读到」，不画成绿色满电。

## 实现

- `apps/desktop/src-tauri/src/ble_battery.rs` —— 全部逻辑：
  - `poll_batteries()`：`BluetoothLEDevice::GetDeviceSelector()` 只列 BLE 设备 → `DeviceInformation::FindAllAsyncAqsFilter` 枚举 →
    逐台 `BluetoothLEDevice::FromIdAsync` 连 GATT → 找 Battery Service → `ReadValueWithCacheModeAsync(BluetoothCacheMode::Uncached)`
    直读 Battery Level 首字节（不用会读 Windows 旧缓存的 `ReadValueAsync()`）。
    读不到的跳过（休眠 / 未连接 / 不支持标准服务都正常）。
  - `weakest()` / `tooltip_text()`：多设备取电量最低的那台显示（最该提醒充电）。
  - `taskbar_is_light()`：读 `HKCU\…\Themes\Personalize` 的 `SystemUsesLightTheme`（DWORD）判断任务栏明暗，
    缺这个值退回 `AppsUseLightTheme`，都读不到按深色处理。
  - `icon_rgba(percent, light_taskbar)`：32×32 RGBA，3×5 点阵按行存字模，字号按位数自适应
    （1 位一格 5px、2 位 4px；'1' 只占一列，所以 100% 也能用 3px 一格，都在画布内）；≤20% 红、满电绿、其余用墨色，
    三档都按任务栏明暗各配一份深浅色；无电量（或报 255）返回空白图。
  - `poll_command()`：Tauri 命令 `poll_command`，返回 `BatterySnapshot`（渲染层目前没有调用这条命令，托盘刷新由 Rust 线程自己跑）。
- `apps/desktop/src-tauri/src/main.rs` —— `create_battery_tray()` 建独立托盘图标并起刷新线程（首刷也在该线程）：
  每 5 分钟重读电量，中间每分钟只读一次任务栏明暗，主题切换时按上次快照换色、不额外碰蓝牙；左键单击经 channel 通知刷新线程立刻重读一次，
  读完后 5 分钟周期重新计时（刷新期间连点的合并、不连续打蓝牙）；setup 里调用；命令注册进 `generate_handler!`。
- `apps/desktop/src-tauri/Cargo.toml` —— `windows` crate 加四个 feature。

## 验证

读电量走真机：打开应用后首刷读到电量时托盘出现第二枚图标（没有读数前不显示图标），显示 `69` 这类两位数，
浅色任务栏是深字、深色任务栏是浅字；悬停显示「WAVE 75 RGB-2 69%」。本机实测能同时读到
`WAVE 75 RGB-2` 与 `Free3-P`，取电量较低的那台显示。
没有 BLE 设备时图标隐藏、不显示问号，不报错、不写 `error.log`。
启动后才连上设备时，不用等下一轮 5 分钟：左键单击电量图标会立刻重读并更新数字与 tooltip。
纯逻辑（`weakest` / `tooltip_text` / 点阵字形与明暗配色 / 1~3 位排版）由 rust 单测覆盖，不需要真机。
