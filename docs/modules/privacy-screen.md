# 隐私屏（privacy-screen）

一体机没法单独把物理屏幕断电，所以做成「本机黑、远程可见」：**主遮蔽是 DDC/CI 把物理背光亮度降到 0 + 显示器对比度（VCP 0x12）压到 0** —— 开始菜单、锁屏、UAC 一并黑下来（亮度最低只是背光最暗、仍会透出锁屏亮画面，对比度 0 把像素增益拉到零，整屏输出纯黑）；抓屏链路完全不变，远程协助控制端仍看到真实桌面。开启期间本机物理键鼠被低层钩子拦住（放行远程注入与本机隐私屏热键），远程操作照常。支持 DDC/CI 的屏由这两层遮蔽，不支持 DDC/CI 的屏由一扇 `WDA_EXCLUDEFROMCAPTURE` 纯黑窗兜底普通桌面。

## 约束

关键落点：`apps/desktop/src-tauri/src/privacy_brightness.rs`、`privacy_screen.rs`、`privacy_input.rs`、`main.rs`（启动恢复与专用窗口线程）、`commands.rs`（`privacy_screen_toggle` / `privacy_screen_active` / `privacy_screen_status`）、
`apps/desktop/src/renderer/src/components/settings/PrivacyPane.vue`、`AppHeader.vue`、`types/settings.ts`、`types/api/system.ts`、`workbench/api-system.ts`。
跨模块通用事实见 [features-and-architecture.md](../features-and-architecture.md)，红线见 [AGENTS.md](../../AGENTS.md)。

- **普通窗口盖不住锁屏，锁屏靠物理层（亮度 + 对比度）**：Windows 窗口 Z 序分 band，`HWND_TOPMOST` / `WS_EX_TOPMOST` 只在普通桌面窗口带（`ZBID_DESKTOP` = band 1）内置顶；开始菜单等 Immersive UI 在更高 band，`WinSta0\Winlogon` 安全桌面的 LogonUI / UAC 在独立桌面且同样处于更高 band。实测本机 `GetWindowBand`：自建 topmost 窗与 `Shell_TrayWnd` 都是 band 1，`Windows.UI.Core.CoreWindow` / `ApplicationFrameWindow` 是 band 3；管理员进程调未公开的 `SetWindowBand` 返回 `ERROR_ACCESS_DENIED(5)` / `ERROR_INVALID_WINDOW_HANDLE(1400)`。因此**不要再走置顶窗 / Winlogon 辅助窗盖锁屏这条路**；锁屏时远端抓屏走 SYSTEM 宿主切到 Winlogon 桌面用 GDI 抓整屏（见 [remote-desk.md](remote-desk.md)），物理遮蔽不影响这条链路。
  **光靠 DDC/CI 亮度 0 不够**：亮度最低只是背光最暗，不是断电，锁屏（Winlogon 安全桌面，黑窗不在那，也盖不住）的亮画面在最低背光下会透出来像半透明；所以 `privacy_brightness.rs` 同时把每块显示器的对比度（VCP 0x12）压到 0（`SetVCPFeature`，`dxva2.dll`）：对比度 0 把像素增益拉到零，普通桌面 / 开始菜单 / 锁屏 / UAC 一视同仁，整屏输出纯黑；不关断显示器、DDC 始终可用，锁屏切桌面也不会被重置，退出用原值恢复。**不要再回到 Gamma LUT 压黑**：实测 GDI `SetDeviceGammaRamp` 的校验会拒绝压得过低的曲线（全 0、4 次幂以上全失败，最多压到约 25% 亮度），DXGI `SetGammaControl` 窗口模式报 `DXGI_ERROR_INVALID_CALL`。
- **DDC/CI 实现**：`EnumDisplayMonitors` + `GetPhysicalMonitorsFromHMONITOR` 拿物理显示器句柄，`GetMonitorBrightness` 读当前亮度，`SetMonitorBrightness(minimum)` 降到 0；`GetVCPFeatureAndVCPFeatureReply` 读对比度原值、`SetVCPFeature(0x12, 0)` 压到 0；退出时按原值还原亮度与对比度并 `DestroyPhysicalMonitor`。只给已有 `windows-sys ^0.61` 加 `Win32_Devices_Display` feature（`dxva2.dll`）；`SetMonitorBrightness` 在 0.61.2 未暴露，按 `dxva2.dll` raw-dylib 直接声明，不新增编译单元。本机实测两块屏均支持（亮度 55 / 85、对比度 75 / 50，范围 0–100；VCP 0x12 读当前值并写入成功）。
- **崩溃恢复**：进入前把每屏原亮度与对比度记在 `data/privacy-brightness.json`（旧文件缺 `contrast` 也能读，当 None），正常退出时删除；GUI 与 `--remote-host` 启动时都先调 `recover_on_startup()`，发现残留记录就还原亮度与对比度再删文件，避免进程被强杀后屏幕一直黑着。
- **逐屏兜底与提示**：不支持 DDC/CI 或设亮度失败的屏记进 `DimState.unsupported`，由黑窗兜底；`privacy_screen_status` 把 `unsupported` 回报给界面，开启时顶栏按钮弹 `notifyWarning` 列出屏幕名，不假装物理黑屏成功。
- **主遮蔽是 DDC/CI 亮度 0 + 对比度 0**：`SetMonitorBrightness(minimum)` 走物理显示链路、`SetVCPFeature(0x12, 0)` 走显示器对比度，两者都与窗口 Z-band、桌面隔离、抓屏 API 无关；本机两块屏支持（亮度 55 / 85、对比度 75 / 50，范围 0–100），DPMS 关屏期间 GDI `BitBlt` 抓屏像素不变（`[238,236,236]`）。**锁屏 / 系统调亮 / 切换显示模式时**：1s 看门狗每秒调 `privacy_brightness::maintain` 把已关暗屏压回亮度 0、对比度 0；消息窗同时注册 `WTSRegisterSessionNotification`，收到 `WM_WTSSESSION_CHANGE` 的 `WTS_SESSION_LOCK` / `WTS_SESSION_UNLOCK` 时立即再压一次，锁屏切桌面重载显示配置后不等看门狗；`WM_DISPLAYCHANGE` 重摆黑窗几何并重新压回亮度 / 对比度。
- **显窗 → 降亮度 / 压对比度的顺序**：`show_locked` 先用 `SetWindowPos(SWP_SHOWWINDOW)` 瞬间盖住普通桌面，再调 `dim_all()` 降物理背光、压对比度 0（显示器固件对亮度变化有几百毫秒渐变，若先降亮度再显窗，这段渐变会暴露成「半透明过渡」）；`SetLayeredWindowAttributes(alpha=255)` 固定不透明，黑窗本身无淡入淡出。退出反过来：先还原亮度与对比度（此时黑窗还盖着），再隐藏黑窗。
- **绝不用 `SC_MONITORPOWER` 关屏**：实测本机两块屏进 DPMS off 后，`SC_MONITORPOWER(-1)` 广播、`PostMessageW`、`SendInput` 鼠标相对/绝对移动、点击、键盘按键、`SetCursorPos` 全部唤不醒，只能物理动鼠标/按键；且 DPMS 期间 DDC/CI 完全失效（`GetMonitorCapabilities` 返回 0、`SetMonitorBrightness` 静默失效），亮度恢复命令被吞。因此关屏只用亮度 0，恢复只需 `SetMonitorBrightness(original)`，无阻塞、不会锁死屏幕。
- **黑窗兜底与抓屏排除**：黑窗必须设 `SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)`，否则 DXGI / WGC / GDI 抓屏连同黑窗一起抓走。实测 GDI 抓屏在 WDA 生效时跳过黑窗、拿到真实桌面像素。
- **不用 WebView2 窗口**：纯 `CreateWindowExW` + `BLACK_BRUSH` 是零依赖、毫秒级，不新增 HTML 入口 / capability / CSP 来源。
- **输入穿透**：`HTTRANSPARENT` **只对同一线程内的窗口生效**（MSDN `WM_NCHITTEST`），黑窗在专用线程、下面是别的线程/进程的窗口，用它会把远程鼠标全吃掉。正确做法是 `WS_EX_LAYERED | WS_EX_TRANSPARENT` + `SetLayeredWindowAttributes(alpha = 255)`：窗口保持完全不透明纯黑，同时按 MSDN `Window Features → Layered Windows`，分层窗带 `WS_EX_TRANSPARENT` 时忽略形状、鼠标事件直接传给下层窗口（跨线程/进程有效）。窗口过程只兜底转发万一落到黑窗的鼠标消息（按 Z 序找下层可见窗口，只读目标窗口几何，不改外部窗口样式）。**注意 alpha 不能设成 1/255**——那是几乎全透明，黑屏直接失效。
- **鼠标指针也要藏**：DWM 把系统光标画在所有窗口最上层，纯黑窗盖不住它。开启时把 14 种系统光标（与 `mudesk-media/src/cursor.rs` 的 IDS 一致）换成全透明 1×1 光标（`CreateCursor` + `SetSystemCursor`），退出时用 `SystemParametersInfoW(SPI_SETCURSORS)` 从用户配置重载，再补回进入前存下的自定义主题光标。只影响本机显示：远程协助的鼠标输入走 `SendInput` 与光标图标无关，控制端用自己系统的光标显示（`cursor.rs` 只同步位置与形状名），不受本处影响。
- **窗口只在专用线程创建与操作**：`privacy-screen` 线程跑自己的消息循环，热键 / 命令线程只 `SendMessageTimeoutW` 投递显隐请求，不跨线程碰 HWND。
- **覆盖整块虚拟桌面含任务栏**：几何取 `GetSystemMetrics(SM_X/Y/CX/CYVIRTUALSCREEN)`（物理像素，与 `screen::virtual_desktop()` 同坐标系），`HWND_TOPMOST` + `SWP_NOACTIVATE`；`WS_EX_TOOLWINDOW` 不上任务栏与 Alt+Tab。GUI 入口由 tao 设 Per-Monitor-V2 DPI 感知；`--remote-host` 无界面宿主不进 Tauri，`run_message_loop` 里必须自己调 `SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)`，否则 SYSTEM 进程默认 DPI 不感知，`GetSystemMetrics` 返回缩放后的逻辑尺寸，黑窗盖不全。
- **置顶与几何看门狗**：消息窗是 `HWND_MESSAGE`，收不到广播的 `WM_DISPLAYCHANGE`；且单靠 `SetWindowPos(HWND_TOPMOST)` 在窗口刚建好或前台程序激活时可能不真正挂上 `WS_EX_TOPMOST`，导致黑窗落到 ZCode 之类前台窗下面、出现「部分软件还亮着」。`ensure_topmost(hwnd, rect)` 在 `show_locked` 显示前（此时 `state().shield` 还没写入，必须直接传 HWND）和 1s 看门狗定时器里都跑：按 `virtual_desktop()` 核对几何，未挂 `WS_EX_TOPMOST` 时做 `HWND_NOTOPMOST → HWND_TOPMOST` 并回读确认（**不能带 `SWP_NOZORDER`**，否则 `hWndInsertAfter` 被忽略、切换变空操作），已挂则每秒抬到置顶带最上层；`hide_locked` 时 `KillTimer`。这层只服务于普通桌面兜底，不负责锁屏。
- **切换锁**：`PrivacyState.transitioning` 是一把 `Mutex<()>`，`enable` / `disable` / `toggle` / `shutdown` 都先 `try_lock`，持锁期间覆盖 `post` 的 `SendMessageTimeoutW` 同步等待窗口线程处理完显隐；并发切换请求直接返回当前真实状态，不排队、不反向触发。热键、Tauri 命令、手机端快捷指令三个入口都走这把锁，避免黑屏过程中触发亮屏、或亮屏（恢复亮度）过程中又触发黑屏（否则会把亮度 0 当成原亮度保存）。
- **本机输入拦截**（`privacy_input.rs`）：开启隐私屏时在专用 `privacy-input` 线程装 `WH_KEYBOARD_LL` + `WH_MOUSE_LL`，回调里除白名单外一律返回 1 吞掉（物理键鼠、触摸板、其他软件注入都拦）。白名单只认 `KBDLLHOOKSTRUCT` / `MSLLHOOKSTRUCT` 的 `dwExtraInfo == mudesk_input::REMOTE_INPUT_TAG`（`0x5742_5044`，32 位常量）：PC / 手机远程控制的输入都经 `mudesk-input` 的 `WinBackend::send`（普通桌面在应用线程、锁屏由 SYSTEM 辅助进程，同一套代码）注入并带这个标记；`asr_typing.rs` 也带，避免语音打字被当成本机输入吞掉。**标记必须是 32 位**：实测低层鼠标钩子会把 `MSLLHOOKSTRUCT.dwExtraInfo` 截成低 32 位（`0x50504445534B494E` 只剩 `0x534B494E`），写成 64 位魔术值鼠标侧会认不出、远程鼠标全被拦。钩子装在独立线程而不是隐私屏窗口线程：那边每秒 DDC/CI 看门狗与关屏 / 恢复亮度可能阻塞，低层钩子回调超过 `LowLevelHooksTimeout`（最长 1s）会被系统静默摘掉。关闭隐私屏时 `uninstall()` 投线程退出消息并 join，进程异常退出时钩子随线程销毁自动失效。
- **本机隐私屏热键在钩子里自己识别**：物理修饰键全被吞掉后系统 `RegisterHotKey` 看不到完整组合（实测吞掉后 `WM_HOTKEY` 不来）。键盘钩子自己用 8 位左 / 右修饰键位（`HELD_MODIFIERS`）跟踪物理 Ctrl / Alt / Shift / Win，主键 keydown 时与当前隐私屏快捷键（`register_hotkeys` 每次重装时经 `set_privacy_hotkey` 同步的 `Shortcut`，`Code` → VK 映射在 `privacy_input.rs` 的 `code_to_vk`）精确比对，匹配就 `PostMessageW(WM_PRIVACY_HIDE)` 投递给隐私屏窗口线程（不等待，钩子回调要快），`HOTKEY_FIRED` 防长按连发；物理键仍被吞掉。远程注入的同一组合键带标记放行，照常走系统全局热键（`main.rs` 的 `privacy` 分支）。隐私屏没启用 / 没配快捷键时这类钩子不存在，热键正常走全局注册。
- **钩子拦不到的边界**：`Ctrl+Alt+Del`（SAS）由 Winlogon 直接处理，`WH_KEYBOARD_LL` 拦不了；锁屏 / UAC 是 Winlogon 的独立桌面，装在默认桌面上的钩子也看不见那里的物理输入（真锁屏本身另有密码保护）。锁屏的远程输入走 `--mudesk-input-helper`（SYSTEM、跟随输入桌面注入），不受钩子影响。
- **默认关**：设置 → 隐私屏里打开总开关后才注册热键（默认 `Ctrl+Alt+B`），不会自己把屏幕黑掉；关闭总开关时自动退出当前黑屏。顶栏按钮只在启用后出现。
- 六条全局快捷键（唤起窗口 / 截图 / 语音识别 / 隐私屏 / 快捷面板 / 文件搜索）**必须一次装齐**（`register_hotkeys` 先全清再逐条注册），值由渲染层 `hotkeyArgs` 推、Rust 不读设置。
- **手机端一键黑屏**：通过已认证的远程协助会话下发 `host-action: privacy`，由 `remote_action.rs` 调
  `privacy_screen::enable()` / `disable()` 切换（见 [remote-desk.md](remote-desk.md) 与 [desk-web.md](desk-web.md)）；
  不依赖本机是否启用了隐私屏总开关 / 全局热键。关机前 `remote_action::shutdown()` 会先收掉黑窗。
- 本功能无联网出口；隐私屏状态只在 Rust 内存，退出进程时收掉黑窗并恢复亮度与对比度，落盘的只有崩溃恢复用的 `privacy-brightness.json`。

### 为什么选择这个实现

- DDC/CI 亮度 + 对比度都走物理显示链路，与窗口 Z-band、桌面隔离、抓屏 API 无关，是纯用户态下覆盖开始菜单与锁屏的组合；微软的 `SetWindowDisplayAffinity` 文档也明确它只是内容保护机制、不是安全特性。
- 为什么用对比度 0 而不是 Gamma LUT：显示器硬件对比度 VCP 0x12 直接改像素增益、没有 Windows 的曲线校验，且不会被锁屏切换重置；GDI `SetDeviceGammaRamp` 实测只接受接近全范围的曲线（4 次幂以上全被拒），压不到黑，DXGI `SetGammaControl` 窗口模式不可用。限制：极少数显示器不接受 VCP 0x12=0（`dim_all` 记警告跳过对比度），这时只剩亮度 0 + 黑窗，锁屏可能仍有极暗轮廓；笔记本内置屏、部分 USB-C / DP 转接显示器不支持 DDC/CI，只能靠黑窗兜底普通桌面，这类屏要连锁屏也绝对全黑只能上 IDD 虚拟显示驱动或独立虚拟会话。
- 黑窗保留的价值：抓屏排除 + 藏光标 + 不支持 DDC/CI 的屏幕兜底；`WDA_EXCLUDEFROMCAPTURE` 在现有 `windows-sys ^0.61` 里已有，不新增编译单元。
- 覆盖虚拟桌面一整扇窗而不是每显示器一扇：黑窗本身不需要 DPI 感知，也不承载选区，单窗在 `WM_DISPLAYCHANGE` 时重新摆位即可覆盖插拔显示器后的新几何。
- 黑屏状态下主窗口收在托盘或被别的程序压住时，热键仍由 `tauri-plugin-global-shortcut` 在系统层接收，所以一定能恢复。

## 涉及文件

- `apps/desktop/src-tauri/src/privacy_brightness.rs`、`privacy_screen.rs`、`privacy_input.rs`、`remote_action.rs`
- `apps/desktop/src-tauri/src/asr_typing.rs`（`SendInput` 带 `REMOTE_INPUT_TAG`）
- `apps/desktop/src-tauri/crates/mudesk-input/src/win.rs`（`REMOTE_INPUT_TAG` 与三条 `SendInput` 路径）
- `apps/desktop/src-tauri/src/main.rs`
- `apps/desktop/src-tauri/src/commands.rs`
- `apps/desktop/src/renderer/src/types/settings.ts`
- `apps/desktop/src/renderer/src/types/api/system.ts`
- `apps/desktop/src/renderer/src/persisted-data.ts`
- `apps/desktop/src/renderer/src/workbench/api-system.ts`
- `apps/desktop/src/renderer/src/components/settings/PrivacyPane.vue`
- `apps/desktop/src/renderer/src/components/SettingsDialog.vue`
- `apps/desktop/src/renderer/src/components/AppHeader.vue`
