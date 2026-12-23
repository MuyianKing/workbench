# 远程协助

## 约束

关键落点：`apps/desktop/src-tauri/src/remote.rs`（Tauri 外壳：Core 装配、Ui 副作用落地、`remote_*` 命令、viewer 窗口）、
`apps/desktop/src-tauri/src/native.rs`（原生控制端外壳：把 NativeOffer/NativeSignal/NativeStop 接到 ppdesk-viewer，`native_*` 命令、
D3D11 画面层挂到透明 WebView2 下面）、
`apps/desktop/src-tauri/crates/ppdesk-*`（从 PPDesk 移植的八个 crate：认证 / 信令 / 抓屏编码 / 键鼠注入 / webrtc-rs 被控会话 /
核心会话状态机 / 协议公共部分 / 原生控制端收流解码渲染）、`apps/desktop/src-tauri/vendor/`（webrtc-rs 0.21.2 的上游补丁）、
`apps/desktop/src/renderer/src/components/RemoteView.vue`（主界面「远程协助」页）、
`apps/desktop/src/renderer/src/remote-viewer/`（控制端窗口：上游 viewer.js / rtc-common.js / i18n.js + Workbench 桥 `main.ts` +
原生垫片 `native-shim.js`）、
`apps/desktop/src/renderer/src/workbench/remote.ts` 与 `types/api/remote.ts`（通道适配与契约）。
跨模块通用事实见 [features-and-architecture.md](../features-and-architecture.md)，红线见 [AGENTS.md](../../AGENTS.md)。

- **来源与许可**：本模块的 Rust 实现与控制端页面脚本移植自 PPDesk（PP远程）Rust 分支（<https://github.com/prompt2app/ppdesk>，
  AGPL-3.0-only，© 2026 prompt2app）；Workbench 整体随之改为 AGPL-3.0-only（见根 `LICENSE` / `NOTICE`）。改这些文件时沿用上游
  协议与安全规则，不另起一套。
- **协议与安全逻辑原样复用**：SPAKE2（服务器不知道验证码）、`fmac` 对 DTLS 指纹签名、收到 SDP 的严格检查与 DTLS 远端证书
  二次核对都在 `crates/ppdesk-auth` / `ppdesk-core/src/session.rs` / `ppdesk-host` 里；不要为省事跳过任何一层核对或改协议字段，
  否则无法与 PPDesk 客户端 / 官方信令服务器互通，也会破坏中间人防护。
- **会话与信令住 Rust**：`ppdesk_core::Core` 常驻（`remote::init` 在 `setup` 里创建并 manage，数据目录 `data/remote/`，
  日志 `data/remote/logs/ppdesk.log`），信令客户端连接 `wss://desk.prompt2app.dev`（`store.rs` 的 `DEFAULT_SERVER`，可在设置里改）。
  渲染层拿不到会话密钥 K；viewer 窗口只通过 `remote_viewer_*` / `remote_session_*` 命令与定向事件参与。
- **窗口与角色隔离**：本机页命令只接受 `main` 窗口；控制端命令只接受 `viewer-*` 窗口（`remote.rs` 的 `require_main` /
  `require_viewer`）。viewer 窗口有独立 capability `capabilities/remote-viewer.json`（只给 `core:default` 事件订阅），
  页面为 `remote-viewer.html`，只装适配层、不装主界面 store。
- **数据只在允许的位置**：配置与日志在 `data/remote/`（`config.json` 含设备 ID / 设备密钥 / 临时码 / 固定密码的 `plain:` 存储——
  上游默认、与 Electron 版降级格式一致；历史设备保存的固定密码用 Windows DPAPI 加密）。
- **被控端媒体管线**：抓屏（Windows DXGI，失败退 GDI / WGC）+ GPU 抓屏转换（D3D11 Video Processor，BGRA→NV12）
  + **Media Foundation 硬件异步 H.264 MFT**（NVENC / QSV / AMF，失败回退同步软件 MFT）+ webrtc-rs 发 offer + SendInput
  注入，全部在各自 OS 线程 / tokio 任务里，不占 UI 主线程（见 `crates/ppdesk-host` 与上游 SPEC-RS）。
  **画质口径不变**：不降分辨率 / 帧率 / 码率 / 清晰度，也不做过载自动降分辨率；只换执行路径提速
  （DXGI / WGC 在 GPU 上转 NV12 后直接喂硬件编码 MFT；硬件编码器 `CODECAPI_AVEncCommonQualityVsSpeed=80` 偏画质）。
  **抓屏转换结果留在 GPU 纹理里直接喂硬件编码 MFT**（`ppdesk-media/src/win/gpu.rs`：D3D11 设备管理器 + `IMFDXGIBuffer`，
  全程零 CPU 回读；纹理按引用计数在抓屏与编码线程间轮转复用）；只有硬件 MFT 不支持 D3D11 输入、回退同步软件编码
  或抓屏退回 GDI / 测试画面时才走系统内存 NV12（`GpuFrame::download` 只在此时发生）。
  GPU 转换不可用或出错时按帧回退 CPU 的 `downscale_bgra` + `bgra_to_nv12`；无硬件编码器时回退软件 MFT。
- **CSP**：`tauri.conf.json` 的 `media-src` 放行 `mediastream:`（viewer 的 `<video>.srcObject`）；其余沿用全局 CSP，
  不给 viewer 加额外脚本来源。
- **控制端画面走原生解码渲染（不用 WebView2 软解）**：`native_viewer` 默认开（`remote::init` 调 `native::enabled()`）；
  offer 由 `ppdesk-core` 的 `NativeOffer/NativeSignal/NativeStop` 三个 effect 路由到 `native.rs` → `ppdesk-viewer`：
  webrtc-rs 作 answerer 收 RTP，自己组帧与 NACK/PLI，H.264 走 Media Foundation 解码 MFT（有硬件开 DXVA、输出 D3D11 纹理），
  D3D11 + DirectComposition 画在**透明 WebView2 下面**，工具栏 / 菜单 / 键鼠事件仍由 viewer 页面处理。
  这是根治 WebView2 软解 1440p@46fps 只有 ~27fps（丢帧 / 卡顿 / 滚动模糊 / 鼠标不跟手）的做法；**不靠降帧率 / 分辨率妥协**。
  能力不足（无 D3D11 / 无 H.264 MFT）或 `PPDESK_VIEWER=webview` 时，建立前就报失败让 offer 回退 WebView 播放，用户无感
  （`ppdesk-core/tests/session.rs` 有回退用例）。VP8 只连 Electron 版 PPDesk 才需要，默认关（`ppdesk-viewer` 的 `vp8` feature + libvpx）。
- **本期不做**（MVP 边界）：被控端顶部悬浮条（`Effect::Overlay` 忽略）、被控端→控制端的剪贴板文本同步（`HostEnv::read_clipboard`
  返回空串；控制端→被控端文本写入可用）、剪贴板图片 / 文件同步（`HostEnv::clip_probe` 保持默认不支持）、系统托盘「远控中」角标与通知。
  补这些时先补文档与本节的删除。

## 实现

- **装配**：`main.rs` 在 `setup` 里 `create_main_window` / `create_tray` 之后调 `remote::init(&handle)`；退出
  `RunEvent::ExitRequested` 调 `remote::shutdown(app)`（结束全部会话并停信令）。`Core::new` 在
  `tauri::async_runtime::block_on` 里创建（信令与计时器任务 spawn 到 Tauri 的 tokio 运行时）。
- **副作用落地**（`impl Ui for WorkbenchUi`）：`ViewerSignal` → `emit_to(viewer-*, "remote:signal")`；`OpenViewer` → 建
  `remote-viewer.html` 窗口（label `viewer-<connId>`，`on_page_load` 通知 `viewer_page_load_started/loaded`，
  `CloseRequested` 走 `viewer_close_requested`，`Destroyed` 走 `viewer_window_closed` 并让 `NativeManager::window_closed`
  停原生会话 / 丢画面层，`Focused` 推 `remote:focus`）；
  `HostStart/HostSignal/HostStop` → `HostManager`（起 / 喂 / 停 `ppdesk_host::HostSession`）；`AskConfirm` / `AskViewerClose` →
  `tauri-plugin-dialog`；`NativeOffer/NativeSignal/NativeStop` → `NativeManager`（见下）；`Schedule/Changed/Devices` 由上游 `effect_loop` 处理。
- **原生控制端接线**（`native.rs`）：`NativeManager::start` 在 tokio 后台建 `ppdesk_viewer::ViewerSession`，成功后
  `core.sm.native_result(ok)`（失败则回退 WebView）；`presenter_for` 在 viewer 窗口主线程把 D3D11 交换链经 DirectComposition
  挂到窗口上、并把 WebView2 背景设透明（画面在 WebView 下面）。`NativeManager` 按窗口 label 存会话与画面层，窗口销毁时清理。
  页面侧 `native-shim.js`（`createNativeShim`）收到 `{kind:'offer', native:true}` 把 `window.RTCPeerConnection` 换成 `NativePeer`：
  SDP / ICE 由 Rust 处理，ctrl / file / input 三个 DataChannel 经 `native_dc_*` 命令收发，`native:*` 事件驱动状态，
  `#video` 只作占位并按位置报 `native_layout`。`viewer.js` 不改，上游垫片原样复用。
- **原生管线**（`crates/ppdesk-viewer`）：`depack` 从 RTP 解 NAL → `assembler` 组帧（乱序 / 丢包、NACK / PLI 由它决定）→
  `decode`（Windows `win/mf.rs` H.264 解码 MFT：DXVA 硬件纹理或软件 NV12）→ `present`（`win/render.rs` D3D11 着色 YUV→RGB，
  交换链挂透明 WebView2；画面铺满可绘制区时跳过整屏 Clear，着色器输入绑定用固定数组不发每帧堆分配）。`pipeline.rs` 串起收流 / 解码 / 上屏线程并记录延迟。本 crate 只做 Windows，mac 源码不编译；
  `vp8` feature 默认关（连 Electron 版 PPDesk 才需要 libvpx，build.rs 找不到库只警告）。
- **主界面页**（`RemoteView.vue`，导航 id `remote`，挂在 `packages/appearance` 的 `VIEW_IDS` 末尾）：显示本机 ID（3-3-3）、
  在线状态、允许他人远程协助开关、验证方式（仅临时 / 仅固定 / 两者）、临时验证码（显示 / 隐藏 / 刷新 / 复制并分享）、固定密码
  保存与清除、活动会话提示、输入 9 位 ID 连接、最近设备卡片（点一下直接连）。状态经 `remote_get_state` 首次拉取，之后由
  `remote:state` 推送刷新；`remote:toast` 用于 viewer 结束后的提示。
- **控制端 viewer 窗口**：`remote-viewer.html` 底部只加载 `src/remote-viewer/main.ts`；`main.ts` 依次注入
  `window.__PPDESK_BOOT__`、动态导入上游 `i18n.js` / `rtc-common.js`、安装 `window.ppdesk` 桥（`remote_viewer_get_session` /
  `remote_session_subscribe` / `remote_session_send_signal` / `remote_viewer_submit_code` / `remote_viewer_close` /
  `remote_viewer_ended` / `remote_viewer_set_title` / `remote_viewer_set_full_screen` / `remote_viewer_is_full_screen` /
  `remote_viewer_remember` / `remote_clip_read` / `remote_clip_write`，事件 `remote:signal` / `remote:focus`）、再导入
  `viewer.js`。上游脚本没有类型声明与 Workbench 风格，已在 `eslint.config.mjs` 排除 lint；不要手改这三份脚本，改上游行为时
  按需同步。
- **控制端日志落本机**：`remote-viewer/main.ts` 的 `installLogForward` 把 viewer 页面的 console 输出（含每 10 秒一行的
  `[viewer] [视频]`：控制端解码 fps/丢帧/码率/丢包/RTT + 被控端 `host-stats` 回报的抓屏 fps/编码 fps/编码器/发送延迟，
  以及 ICE / 画质切换 / 错误事件）经 `remote_log_page` 写进本机 `data/remote/logs/ppdesk.log`（`PAGE [level]` 行），
  排查高清卡顿不必再去被控端取日志。被控端自己的 `[host]` / `[encoder]` 日志仍在它本机同一文件里。
  `[encoder] Media Foundation（硬件，D3D11 纹理输入）` 这行说明被控端走的是 GPU 常驻零回读路径；没有该标注时
  看同行的告警确定是 MFT 不支持还是抓屏走了 GDI / 软件编码。
- **通道**：`types/api/remote.ts` 的 `RemoteChannel` 并入 `WorkbenchApi`；载荷 `RemoteState` / `RemoteDevice` /
  `RemoteSessionInfo` / `RemoteViewerSession` 由 `// @contract` 生成到 `types/contract.generated.ts`。适配层
  `workbench/remote.ts` 只做 `invoke` + `guard` 与事件订阅。
- **上游 crate 的本地适配**：八个 crate 的 `Cargo.toml` 已把原 workspace 继承改成显式版本（`version = "0.2.14"`、
  `license = "AGPL-3.0-only"`），路径互相引用；新增的 `ppdesk-viewer` 同样显式化并只留 Windows 依赖（mac 依赖去掉）。
  `Cargo.toml` 顶层加了 `[patch.crates-io]`（`vendor/rtc` / `vendor/rtc-sctp` / `vendor/webrtc`）。
  `crates/ppdesk-media` 与 `crates/ppdesk-viewer` 的 mac 依赖被移除（本项目只做 Windows），mac 源码文件保留但不会编译。
  `testdata/auth-vectors.json` 给 `ppdesk-auth` 的向量测试用。
- **控制端开关（正式包也认）**：`PPDESK_VIEWER=webview` 强制控制端走 WebView 播放（排查原生管线问题时用）；
  `PPDESK_RELAY_ONLY=1` 只连 TURN 中转候选。两者由 `native.rs` 直接读环境变量。
- **本地测试开关（仅 debug 构建，正式包不生效）**：`PPDESK_FAKE_SCREEN=1|2`（假画面 / 双假显示器）、`PPDESK_FAKE_INPUT=1`（不注入，写 `data/remote/input-log.jsonl`）、`PPDESK_FAKE_SCREEN_MODE=probe|cursor`、`PPDESK_FAKE_LOSS` / `PPDESK_FAKE_NET_LOSS`（0~0.5）、`PPDESK_FAKE_PANIC`、`PPDESK_AUTO_ACCEPT=1`（`requireConfirm` 自动同意）；由 `remote.rs` 的 `dev_flag` / `dev_parse` 读。真实测试不设这些变量就是真抓屏 + `SendInput`。本机双开用不同 `APPDATA`（数据目录隔离，避免共用同一个设备 ID 被互相踢下线）与不同 `WEBVIEW2_USER_DATA_FOLDER`，配合一份 `pnpm run dev:renderer` 起着的 Vite 服务直接运行 `target/debug/workbench.exe` 两次。
- **测试**：上游 crate 自带 152 条 `#[cfg(test)]` 用例（认证、会话状态机、键鼠码表、ABR、文件名清理等），可用
  `cargo test --manifest-path apps/desktop/src-tauri/crates/<crate>/Cargo.toml` 单独跑；主工程 `pnpm run verify:rust`
  会编译它们但不执行依赖 crate 内的测试。

## 涉及文件

```
  apps/desktop/src-tauri/src/remote.rs           外壳：初始化 / Ui 副作用 / remote_* 命令 / viewer 窗口 / 退出清理
  apps/desktop/src-tauri/src/native.rs           原生控制端外壳：NativeOffer/Signal/Stop 接线、presenter_for、native_* 命令
  apps/desktop/src-tauri/src/main.rs             remote / native 模块登记、命令注册、setup 初始化、退出 shutdown
  apps/desktop/src-tauri/crates/ppdesk-*         八个上游 crate（认证 / 信令 / 媒体 / 输入 / RTC / 被控会话 / 核心 / 原生控制端）
  apps/desktop/src-tauri/vendor/                 webrtc-rs 0.21.2 上游补丁 crate
  apps/desktop/src-tauri/capabilities/remote-viewer.json  viewer-* 窗口的 capability
  apps/desktop/src-tauri/tauri.conf.json         CSP media-src 放行 mediastream:
  apps/desktop/src-tauri/testdata/auth-vectors.json     SPAKE2 向量测试数据
  apps/desktop/src/renderer/remote-viewer.html   控制端窗口 HTML 入口
  apps/desktop/src/renderer/src/remote-viewer/   main.ts（桥）与上游 viewer.js / rtc-common.js / i18n.js / viewer.css + native-shim.js（原生垫片）
  apps/desktop/src/renderer/src/components/RemoteView.vue  主界面「远程协助」页
  apps/desktop/src/renderer/src/workbench/remote.ts         通道适配
  apps/desktop/src/renderer/src/types/api/remote.ts         RemoteChannel 契约
```
