# 隐私屏（privacy-screen）

一体机没法单独把物理屏幕断电，所以做成「本机黑、远程可见」：**主遮蔽是 DDC/CI 把物理背光亮度降到 0** —— 开始菜单、锁屏、UAC 一并暗下来；抓屏链路完全不变，远程协助控制端仍看到真实桌面，鼠标键盘照常操作。不支持 DDC/CI 的屏幕由一扇 `WDA_EXCLUDEFROMCAPTURE` 纯黑窗兜底。

## 约束

关键落点：`apps/desktop/src-tauri/src/privacy_brightness.rs`、`privacy_screen.rs`、`main.rs`（启动恢复与专用窗口线程）、`commands.rs`（`privacy_screen_toggle` / `privacy_screen_active` / `privacy_screen_status`）、
`apps/desktop/src/renderer/src/components/settings/PrivacyPane.vue`、`AppHeader.vue`、`types/settings.ts`、`types/api/system.ts`、`workbench/api-system.ts`。
跨模块通用事实见 [features-and-architecture.md](../features-and-architecture.md)，红线见 [AGENTS.md](../../AGENTS.md)。

- **物理背光是唯一能盖住锁屏的用户态方案**：Windows 窗口 Z 序分 band，`HWND_TOPMOST` / `WS_EX_TOPMOST` 只在普通桌面窗口带（`ZBID_DESKTOP` = band 1）内置顶；开始菜单等 Immersive UI 在更高 band，`WinSta0\Winlogon` 安全桌面的 LogonUI / UAC 在独立桌面且同样处于更高 band。实测本机 `GetWindowBand`：自建 topmost 窗与 `Shell_TrayWnd` 都是 band 1，`Windows.UI.Core.CoreWindow` / `ApplicationFrameWindow` 是 band 3；管理员进程调未公开的 `SetWindowBand` 返回 `ERROR_ACCESS_DENIED(5)` / `ERROR_INVALID_WINDOW_HANDLE(1400)`。因此**不要再走置顶窗 / Winlogon 辅助窗盖锁屏这条路**；锁屏时远端抓屏走 SYSTEM 宿主切到 Winlogon 桌面用 GDI 抓整屏（见 [remote-desk.md](remote-desk.md)），物理背光关暗不影响这条链路。
- **DDC/CI 实现**：`EnumDisplayMonitors` + `GetPhysicalMonitorsFromHMONITOR` 拿物理显示器句柄，`GetMonitorBrightness` 读当前亮度，`SetMonitorBrightness(minimum)` 降到 0，退出时 `SetMonitorBrightness(original)` 还原并 `DestroyPhysicalMonitor`。只给已有 `windows-sys ^0.61` 加 `Win32_Devices_Display` feature（`dxva2.dll`）；`SetMonitorBrightness` 在 0.61.2 未暴露，按 `dxva2.dll` raw-dylib 直接声明，不新增编译单元。本机实测两块屏均支持（亮度 55 / 85，范围 0–100）。
- **崩溃恢复**：进入前把每屏原亮度记在 `data/privacy-brightness.json`，正常退出时删除；GUI 与 `--remote-host` 启动时都先调 `recover_on_startup()`，发现残留记录就还原亮度再删文件，避免进程被强杀后屏幕一直黑着。
- **逐屏兜底与提示**：不支持 DDC/CI 或设亮度失败的屏记进 `DimState.unsupported`，由黑窗兜底；`privacy_screen_status` 把 `unsupported` 回报给界面，开启时顶栏按钮弹 `notifyWarning` 列出屏幕名，不假装物理黑屏成功。
- **主遮蔽是 DDC/CI 亮度 0**：`SetMonitorBrightness(minimum)` 走物理显示链路，与窗口 Z-band、桌面隔离、抓屏 API 全都无关；本机两块屏支持（亮度 55 / 85，范围 0–100），DPMS 关屏期间 GDI `BitBlt` 抓屏像素不变（`[238,236,236]`）。**锁屏 / 系统调亮时** 1s 看门狗每秒调 `privacy_brightness::maintain` 把已关暗屏压回亮度 0；`WM_DISPLAYCHANGE` 只重摆黑窗几何，不再重复 `dim_all` 写恢复记录。
- **显窗与降背光的顺序**：`show_locked` 先用 `SetWindowPos(SWP_SHOWWINDOW)` 瞬间盖住普通桌面，再调 `dim_all()` 降物理背光覆盖锁屏 / 开始菜单。显示器固件对亮度变化有几百毫秒渐变，若反过来先降亮度再显窗，这段渐变会暴露成「半透明黑幕」；`SetLayeredWindowAttributes(alpha=255)` 固定不透明，黑窗本身无淡入淡出。
- **绝不用 `SC_MONITORPOWER` 关屏**：实测本机两块屏进 DPMS off 后，`SC_MONITORPOWER(-1)` 广播、`PostMessageW`、`SendInput` 鼠标相对/绝对移动、点击、键盘按键、`SetCursorPos` 全部唤不醒，只能物理动鼠标/按键；且 DPMS 期间 DDC/CI 完全失效（`GetMonitorCapabilities` 返回 0、`SetMonitorBrightness` 静默失效），亮度恢复命令被吞。因此关屏只用亮度 0，恢复只需 `SetMonitorBrightness(original)`，无阻塞、不会锁死屏幕。
- **黑窗兜底与抓屏排除**：黑窗必须设 `SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)`，否则 DXGI / WGC / GDI 抓屏连同黑窗一起抓走。实测 GDI 抓屏在 WDA 生效时跳过黑窗、拿到真实桌面像素。
- **不用 WebView2 窗口**：纯 `CreateWindowExW` + `BLACK_BRUSH` 是零依赖、毫秒级，不新增 HTML 入口 / capability / CSP 来源。
- **输入穿透**：`HTTRANSPARENT` **只对同一线程内的窗口生效**（MSDN `WM_NCHITTEST`），黑窗在专用线程、下面是别的线程/进程的窗口，用它会把远程鼠标全吃掉。正确做法是 `WS_EX_LAYERED | WS_EX_TRANSPARENT` + `SetLayeredWindowAttributes(alpha = 255)`：窗口保持完全不透明纯黑，同时按 MSDN `Window Features → Layered Windows`，分层窗带 `WS_EX_TRANSPARENT` 时忽略形状、鼠标事件直接传给下层窗口（跨线程/进程有效）。窗口过程只兜底转发万一落到黑窗的鼠标消息（按 Z 序找下层可见窗口，只读目标窗口几何，不改外部窗口样式）。**注意 alpha 不能设成 1/255**——那是几乎全透明，黑屏直接失效。
- **鼠标指针也要藏**：DWM 把系统光标画在所有窗口最上层，纯黑窗盖不住它。开启时把 14 种系统光标（与 `ppdesk-media/src/cursor.rs` 的 IDS 一致）换成全透明 1×1 光标（`CreateCursor` + `SetSystemCursor`），退出时用 `SystemParametersInfoW(SPI_SETCURSORS)` 从用户配置重载，再补回进入前存下的自定义主题光标。只影响本机显示：远程协助的鼠标输入走 `SendInput` 与光标图标无关，控制端用自己系统的光标显示（`cursor.rs` 只同步位置与形状名），不受本处影响。
- **窗口只在专用线程创建与操作**：`privacy-screen` 线程跑自己的消息循环，热键 / 命令线程只 `SendMessageTimeoutW` 投递显隐请求，不跨线程碰 HWND。
- **覆盖整块虚拟桌面含任务栏**：几何取 `GetSystemMetrics(SM_X/Y/CX/CYVIRTUALSCREEN)`（物理像素，与 `screen::virtual_desktop()` 同坐标系），`HWND_TOPMOST` + `SWP_NOACTIVATE`；`WS_EX_TOOLWINDOW` 不上任务栏与 Alt+Tab。GUI 入口由 tao 设 Per-Monitor-V2 DPI 感知；`--remote-host` 无界面宿主不进 Tauri，`run_message_loop` 里必须自己调 `SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)`，否则 SYSTEM 进程默认 DPI 不感知，`GetSystemMetrics` 返回缩放后的逻辑尺寸，黑窗盖不全。
- **置顶与几何看门狗**：消息窗是 `HWND_MESSAGE`，收不到广播的 `WM_DISPLAYCHANGE`；且单靠 `SetWindowPos(HWND_TOPMOST)` 在窗口刚建好或前台程序激活时可能不真正挂上 `WS_EX_TOPMOST`，导致黑窗落到 ZCode 之类前台窗下面、出现「部分软件还亮着」。`ensure_topmost(hwnd, rect)` 在 `show_locked` 显示前（此时 `state().shield` 还没写入，必须直接传 HWND）和 1s 看门狗定时器里都跑：按 `virtual_desktop()` 核对几何，未挂 `WS_EX_TOPMOST` 时做 `HWND_NOTOPMOST → HWND_TOPMOST` 并回读确认（**不能带 `SWP_NOZORDER`**，否则 `hWndInsertAfter` 被忽略、切换变空操作），已挂则每秒抬到置顶带最上层；`hide_locked` 时 `KillTimer`。这层只服务于普通桌面兜底，不负责锁屏。
- **切换锁**：`PrivacyState.transitioning` 是一把 `Mutex<()>`，`enable` / `disable` / `toggle` / `shutdown` 都先 `try_lock`，持锁期间覆盖 `post` 的 `SendMessageTimeoutW` 同步等待窗口线程处理完显隐；并发切换请求直接返回当前真实状态，不排队、不反向触发。热键、Tauri 命令、手机端快捷指令三个入口都走这把锁，避免黑屏过程中触发亮屏、或亮屏（恢复亮度）过程中又触发黑屏（否则会把亮度 0 当成原亮度保存）。
- **默认关**：设置 → 隐私屏里打开总开关后才注册热键（默认 `Ctrl+Alt+B`），不会自己把屏幕黑掉；关闭总开关时自动退出当前黑屏。顶栏按钮只在启用后出现。
- 五条全局快捷键（唤起窗口 / 截图 / 语音识别 / 隐私屏 / 快捷面板）**必须一次装齐**（`register_hotkeys` 先全清再逐条注册），值由渲染层 `hotkeyArgs` 推、Rust 不读设置。
- **手机端一键黑屏**：通过已认证的远程协助会话下发 `host-action: privacy`，由 `remote_action.rs` 调
  `privacy_screen::enable()` / `disable()` 切换（见 [remote-desk.md](remote-desk.md) 与 [desk-web.md](desk-web.md)）；
  不依赖本机是否启用了隐私屏总开关 / 全局热键。关机前 `remote_action::shutdown()` 会先收掉黑窗。
- 本功能无联网出口；隐私屏状态只在 Rust 内存，退出进程时收掉黑窗并恢复亮度，唯一落盘是崩溃恢复用的 `privacy-brightness.json`。

### 为什么选择这个实现

- DDC/CI 走物理显示链路，与窗口 Z-band、桌面隔离、抓屏 API 全都无关，是纯用户态下唯一能可靠覆盖开始菜单与锁屏的方案；微软的 `SetWindowDisplayAffinity` 文档也明确它只是内容保护机制、不是安全特性。
- 限制：亮度 0 是「背光最暗」而非物理断电，锁屏可能残留极暗轮廓；笔记本内置屏、部分 USB-C / DP 转接显示器不支持 DDC/CI，这部分屏只能靠黑窗兜底普通桌面。要在这类机器上连锁屏也绝对不泄露，只能上 IDD 虚拟显示驱动（RustDesk Mode 2 路线）或独立虚拟会话，不在这套纯用户态架构里硬凑。
- 黑窗保留的价值：抓屏排除 + 藏光标 + 不支持 DDC/CI 的屏幕兜底；`WDA_EXCLUDEFROMCAPTURE` 在现有 `windows-sys ^0.61` 里已有，不新增编译单元。
- 覆盖虚拟桌面一整扇窗而不是每显示器一扇：黑窗本身不需要 DPI 感知，也不承载选区，单窗在 `WM_DISPLAYCHANGE` 时重新摆位即可覆盖插拔显示器后的新几何。
- 黑屏状态下主窗口收在托盘或被别的程序压住时，热键仍由 `tauri-plugin-global-shortcut` 在系统层接收，所以一定能恢复。

## 涉及文件

- `apps/desktop/src-tauri/src/privacy_brightness.rs`、`privacy_screen.rs`、`remote_action.rs`
- `apps/desktop/src-tauri/src/main.rs`
- `apps/desktop/src-tauri/src/commands.rs`
- `apps/desktop/src/renderer/src/types/settings.ts`
- `apps/desktop/src/renderer/src/types/api/system.ts`
- `apps/desktop/src/renderer/src/persisted-data.ts`
- `apps/desktop/src/renderer/src/workbench/api-system.ts`
- `apps/desktop/src/renderer/src/components/settings/PrivacyPane.vue`
- `apps/desktop/src/renderer/src/components/SettingsDialog.vue`
- `apps/desktop/src/renderer/src/components/AppHeader.vue`
