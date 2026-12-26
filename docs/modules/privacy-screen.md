# 隐私屏（privacy-screen）

一体机没法单独把物理屏幕断电，所以在应用里做「模拟黑屏」：**本机黑、远程可见** —— 用一扇纯黑置顶窗盖住整个虚拟桌面（含任务栏），旁人看不到屏幕内容；同时让抓屏跳过这扇窗，远程协助控制端看到的仍是真实桌面，鼠标键盘照常操作。与向日葵隐私屏同一语义。

## 约束

关键落点：`apps/desktop/src-tauri/src/privacy_screen.rs`、`main.rs`（快捷键与专用窗口线程）、`commands.rs`（`privacy_screen_toggle` / `privacy_screen_active`）、
`apps/desktop/src/renderer/src/components/settings/PrivacyPane.vue`、`AppHeader.vue`、`types/settings.ts`、`types/api/system.ts`、`workbench/api-system.ts`。
跨模块通用事实见 [features-and-architecture.md](../features-and-architecture.md)，红线见 [AGENTS.md](../../AGENTS.md)。

- **抓屏排除是核心**：黑窗必须设 `SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)`，否则 DXGI / WGC / GDI 抓屏连同黑窗一起抓走，远程协助控制端也会黑屏。
- **不用 `SC_MONITORPOWER` 关显示器**：那会让物理显示器断电，多数机器上抓屏也随之中断（远程画面冻住或全黑），且只能靠动鼠标唤醒，与「远程仍可操作」相反。
- **不用 WebView2 窗口**：隐私屏不需要 HTML / JS，纯 `CreateWindowExW` + `BLACK_BRUSH` 是零依赖、毫秒级，不新增 HTML 入口 / capability / CSP 来源。
- **输入穿透**：`HTTRANSPARENT` **只对同一线程内的窗口生效**（MSDN `WM_NCHITTEST`），黑窗在专用线程、下面是别的线程/进程的窗口，用它会把远程鼠标全吃掉。正确做法是 `WS_EX_LAYERED | WS_EX_TRANSPARENT` + `SetLayeredWindowAttributes(alpha = 255)`：窗口保持完全不透明纯黑，同时按 MSDN `Window Features → Layered Windows`，分层窗带 `WS_EX_TRANSPARENT` 时忽略形状、鼠标事件直接传给下层窗口（跨线程/进程有效）。窗口过程只兜底转发万一落到黑窗的鼠标消息（按 Z 序找下层可见窗口，只读目标窗口几何，不改外部窗口样式）。**注意 alpha 不能设成 1/255**——那是几乎全透明，黑屏直接失效。
- **鼠标指针也要藏**：DWM 把系统光标画在所有窗口最上层，纯黑窗盖不住它。开启时把 14 种系统光标（与 `ppdesk-media/src/cursor.rs` 的 IDS 一致）换成全透明 1×1 光标（`CreateCursor` + `SetSystemCursor`），退出时用 `SystemParametersInfoW(SPI_SETCURSORS)` 从用户配置重载，再补回进入前存下的自定义主题光标。只影响本机显示：远程协助的鼠标输入走 `SendInput` 与光标图标无关，控制端用自己系统的光标显示（`cursor.rs` 只同步位置与形状名），不受本处影响。
- **窗口只在专用线程创建与操作**：`privacy-screen` 线程跑自己的消息循环，热键 / 命令线程只 `PostMessageW` 投递显隐请求，不跨线程碰 HWND。
- **覆盖整块虚拟桌面含任务栏**：几何取 `GetSystemMetrics(SM_X/Y/CX/CYVIRTUALSCREEN)`（物理像素，与 `screen::virtual_desktop()` 同坐标系），`HWND_TOPMOST` + `SWP_NOACTIVATE`；`WS_EX_TOOLWINDOW` 不上任务栏与 Alt+Tab。
- **默认关**：设置 → 隐私屏里打开总开关后才注册热键（默认 `Ctrl+Alt+B`），不会自己把屏幕黑掉；关闭总开关时自动退出当前黑屏。顶栏按钮只在启用后出现。
- 五条全局快捷键（唤起窗口 / 截图 / 语音识别 / 隐私屏 / 快捷面板）**必须一次装齐**（`register_hotkeys` 先全清再逐条注册），值由渲染层 `hotkeyArgs` 推、Rust 不读设置。
- **手机端一键黑屏**：通过已认证的远程协助会话下发 `host-action: privacy`，由 `remote_action.rs` 调
  `privacy_screen::enable()` / `disable()` 切换（见 [remote-desk.md](remote-desk.md) 与 [desk-web.md](desk-web.md)）；
  不依赖本机是否启用了隐私屏总开关 / 全局热键。关机前 `remote_action::shutdown()` 会先收掉黑窗。
- 本功能无联网出口、不落盘；隐私屏状态只在 Rust 内存，退出进程时收掉黑窗。

### 为什么选择这个实现

- `WDA_EXCLUDEFROMCAPTURE` 在现有 `windows-sys ^0.61` 里已有（`Win32_UI_WindowsAndMessaging`），**不新增编译单元**，符合依赖口径。
- 覆盖虚拟桌面一整扇窗而不是每显示器一扇：黑窗本身不需要 DPI 感知，也不承载选区，单窗在 `WM_DISPLAYCHANGE` 时重新摆位即可覆盖插拔显示器后的新几何。
- 黑屏状态下主窗口收在托盘或被别的程序压住时，热键仍由 `tauri-plugin-global-shortcut` 在系统层接收，所以一定能恢复。

## 涉及文件

- `apps/desktop/src-tauri/src/privacy_screen.rs`、`remote_action.rs`
- `apps/desktop/src-tauri/src/main.rs`
- `apps/desktop/src-tauri/src/commands.rs`
- `apps/desktop/src/renderer/src/types/settings.ts`
- `apps/desktop/src/renderer/src/types/api/system.ts`
- `apps/desktop/src/renderer/src/persisted-data.ts`
- `apps/desktop/src/renderer/src/workbench/api-system.ts`
- `apps/desktop/src/renderer/src/components/settings/PrivacyPane.vue`
- `apps/desktop/src/renderer/src/components/SettingsDialog.vue`
- `apps/desktop/src/renderer/src/components/AppHeader.vue`
