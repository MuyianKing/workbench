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
  + **编码格式 H.265 优先、H.264 兜底**：有硬件 HEVC 编码器（Media Foundation 硬件异步 MFT：NVENC / QSV / AMF）就发
  H.265（Main 8-bit）；没有硬件 HEVC 编码器才退回 H.264（硬件异步 MFT 优先，失败回退同步软件 MFT，Constrained Baseline；
  H.265 没有软件编码器）。offer 里只放被选中的那一种编码（PT 102：H.265 `video/H265` `profile-id=1;tier-flag=0;level-id=153`，
  H.264 `profile-level-id=42e01f`）+ webrtc-rs 发 offer + SendInput 注入，全部在各自 OS 线程 / tokio 任务里，
  不占 UI 主线程（见 `crates/ppdesk-host` 与上游 SPEC-RS）。
  **画质口径不变**：不降分辨率 / 帧率 / 码率 / 清晰度，也不做过载自动降分辨率；只换执行路径提速
  （DXGI / WGC 在 GPU 上转 NV12；硬件/软件编码器都设 `CODECAPI_AVEncCommonQualityVsSpeed=80` 偏画质；
  GPU 抓屏缩小（dst ≠ src）时对 Video Processor 开 `EDGE_ENHANCEMENT`（范围值取偏高端），1:1 / 原画不启用）。
  **默认档位高清（`defaultQuality=hd`，12Mbps/60fps/不限宽）+ 原画（`clarity=orig`，不缩小）**；老配置缺
  `defaultsVersion`（<2）且存着旧默认 `balanced` 的一次性迁移到 `hd`，有版本号后用户显式选 `balanced` 仍保留
  （`ppdesk-core/src/store.rs`），viewer 按设备记住的清晰度仍以 localStorage 为准。
  **抓屏转换结果留在 GPU 纹理池里跨线程传递，但编码前必须 `GpuFrame::download` 读回系统内存 NV12 再喂编码器**
  （`ppdesk-media/src/win/gpu.rs`：纹理按引用计数在抓屏与编码线程间轮转复用，编码线程复用 staging 纹理与缓冲读回）。
  不把 D3D11 纹理直接交给硬件编码 MFT：实测（2026-12-23，DXGI 抓屏与 MFT 共用设备时 D3D11 纹理输入）每帧编码从
  几毫秒涨到 30–120ms，真实会话里会雪崩到 ~1fps、发送延迟 ~1s，键盘输入回显变卡；回退下载到系统内存后恢复。
  GPU 转换不可用或出错时按帧回退 CPU 的 `downscale_bgra` + `bgra_to_nv12`；无硬件编码器时回退软件 MFT。
- **锁屏 / 安全桌面（Win+L、登录界面、UAC 确认框）**：安全桌面是 `WinSta0\Winlogon`（SYSTEM 完整性级别），
  应用进程即使以管理员运行也打不到（`SendInput` 返回拒绝访问、`OpenInputDesktop` 拿不到可用桌面）。做法：
  应用进程启用 `SeDebugPrivilege` 复制活动会话 `winlogon.exe` 的 SYSTEM 令牌，用 `CreateProcessAsUserW` 拉起
  同一可执行文件的 `--ppdesk-input-helper` 辅助进程（`main` 开头拦截，不进 Tauri）；辅助进程经 127.0.0.1 回环
  收输入事件，注入线程每次注入前 `OpenInputDesktop` + `SetThreadDesktop` 跟随输入桌面（Default ↔ Winlogon）。
  应用侧只在安全桌面激活时转发（普通桌面仍直接 `SendInput`），所以**发布版（requireAdministrator）才能锁屏操作**，
  非管理员（debug）拉不起辅助进程、只能回退本地注入并提示一次。`Ctrl+Alt+Del` 由辅助进程调 `SendSAS`
  （临时置 `SoftwareSASGeneration=1` 再恢复），不在 host 侧拒绝。采集侧：安全桌面上 DXGI / GDI 都拿不到画面，
  只有 WGC 可用（路径显示 `WGC(安全桌面)`）；光标轮询在安全桌面报 None，位置由会话按远程鼠标事件合成。
  安全桌面判断统一是「输入桌面不是 `Default`（或打不开输入桌面）」，`ppdesk-input` 与 `ppdesk-media` 各一份
  （两个 crate 互不依赖）。
- **CSP**：`tauri.conf.json` 的 `media-src` 放行 `mediastream:`（viewer 的 `<video>.srcObject`）；其余沿用全局 CSP，
  不给 viewer 加额外脚本来源。
- **控制端发送文件不走 WebView2 文件框**：发布版整个应用以管理员运行（`app.manifest` 的 `requireAdministrator`），
  WebView2 在提权宿主里 `<input type=file>` 的系统选择框静默不弹（WebView2Feedback #802），所以控制端页面不放
  `<input type=file>`；「发送文件」由 Rust 命令 `remote_viewer_pick_files` 在应用进程里弹 `plugin:dialog` 选择框，
  选中的路径登记成不透明 id（`ViewerFiles` 按窗口 label 隔离，窗口销毁即清），页面按 id + 偏移经
  `remote_viewer_read_file`（二进制 IPC）取字节再走现有 `R.sendFile`。
- **控制端拖入文件的两条入口**：viewer 窗口建的时候调了 `disable_drag_drop_handler()`，wry 不再把
  WebView2 的外部拖放关掉、也不在提权进程里装自己的 OLE drop target（否则 UIPI 会拦掉普通权限资源管理器的
  拖入）。**客户区**的拖放因此由 WebView2 自己接（它的浏览器进程实测是中等完整性 S-1-16-8192）并派发 DOM
  `dragenter`/`dragover`/`drop`，页面走上游的 DOM 处理、用 `e.clientX/Y` 算落点，经 `remote_viewer_drop_files`
  登记路径。**标题栏等非客户区** WebView2 管不到，由 `viewer_drop.rs` 兜底：`ChangeWindowMessageFilterEx` 放行
  `WM_DROPFILES` / `WM_COPYGLOBALDATA` / `WM_COPYDATA`、`DragAcceptFiles` 让资源管理器回退到传统 `WM_DROPFILES`
  投递（对齐 notepad4 PR #1340 的做法），子类化窗口过程读路径与客户区落点后按 wry 事件同形发 `tauri://drag-drop`
  给页面（`main.ts` 的 `onDragDrop`），没有落点时存对方「下载」。
- **被控端文件保存目录与「打开所在目录」**：默认保存目录是用户系统的「下载」文件夹（`remote.rs` 的
  `HostEnv::download_dir` 用 `SHGetKnownFolderPath(FOLDERID_Downloads)`，支持目录被重定向 / 改位置；拿不到退回
  `%USERPROFILE%\Downloads`，最后才落到数据目录下的 `downloads`），**不是**应用数据目录下的 `downloads`；
  拖放落点文件夹优先，建不了文件才退回这个默认目录。控制端传输卡片 `done` 状态带一个文件夹图标，点击发 ctrl
  `{t:'reveal-file', path}`，被控端校验文件存在后经 `HostEnv::reveal_file` 调 `system::reveal`（资源管理器打开
  所在目录并选中该文件），文件不在了回 toast「文件已不存在或已被移动」。
- **控制端画面走原生解码渲染（不用 WebView2 软解，且没有 WebView 回退）**：
  offer 由 `ppdesk-core` 的 `NativeOffer/NativeSignal/NativeStop` 三个 effect 路由到 `native.rs` → `ppdesk-viewer`：
  webrtc-rs 作 answerer 收 RTP，自己组帧与 NACK/PLI，H.265 / H.264 走 Media Foundation 解码 MFT（有硬件开 DXVA、输出 D3D11 纹理；
  H.265 的解码 MFT 来自「HEVC 视频扩展」，干净系统可能没装，装在系统里 `MFTEnumEx` 才枚举得到），
  D3D11 + DirectComposition 画在**透明 WebView2 下面**，工具栏 / 菜单 / 键鼠事件仍由 viewer 页面处理。
  这是根治 WebView2 软解 1440p@46fps 只有 ~27fps（丢帧 / 卡顿 / 滚动模糊 / 鼠标不跟手）的做法；**不靠降帧率 / 分辨率妥协**。
  **缩放采样**：`win/render.rs` 着色器 1:1 用最近邻（point sampler）；放大对亮度做 Catmull-Rom 4×4 双三次（带负瓣＝轻锐化）、
  色度走双线性；缩小对亮度 4×4、色度 2×2 网格超采样抗锯齿（`texel`/`ratio` 由 CPU 填进常量缓冲）。
  **HEVC 解码器建之前要尺寸**：HEVC 扩展的解码 MFT 要求在输入媒体类型里写 `MF_MT_FRAME_SIZE`（不写则 `SetOutputType`
  报 `MF_E_ATTRIBUTENOTFOUND`），所以 Windows 上 H.265 的解码器是第一个关键帧到达后从 SPS 解析宽高再建
  （`depack::h265_sps_size`）；建立前的能力预检用占位尺寸建一个再立即释放。**没有 WebView 回退**：能力不足
  （无 D3D11 / 没有对应解码 MFT）、建立失败或运行中解码出错都直接结束本次连接（bye 原因「本机画面播放出错，请点击「重新连接」」），
  `ppdesk-core/tests/session.rs` 有对应用例。VP8 只连 Electron 版 PPDesk 才需要，默认关（`ppdesk-viewer` 的 `vp8` feature + libvpx）。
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
  `core.sm.native_result(ok)`（失败则结束本次连接）；`presenter_for` 在 viewer 窗口主线程把 D3D11 交换链经 DirectComposition
  挂到窗口上、并把 WebView2 背景设透明（画面在 WebView 下面）。`NativeManager` 按窗口 label 存会话与画面层，窗口销毁时清理。
  页面侧 `native-shim.js`（`createNativeShim`）收到 `{kind:'offer', native:true}` 把 `window.RTCPeerConnection` 换成 `NativePeer`：
  SDP / ICE 由 Rust 处理，ctrl / file / input 三个 DataChannel 经 `native_dc_*` 命令收发，`native:*` 事件驱动状态，
  `#video` 只作占位并按位置报 `native_layout`。`viewer.js` 不改，上游垫片原样复用。
- **原生管线**（`crates/ppdesk-viewer`）：`depack` 从 RTP 解 NAL（H.265 RFC 7798 / H.264 RFC 6184）→ `assembler` 组帧（乱序 / 丢包、NACK / PLI 由它决定）→
  `decode`（Windows `win/mf.rs` H.265 / H.264 解码 MFT：DXVA 硬件纹理或软件 NV12）→ `present`（`win/render.rs` D3D11 着色 YUV→RGB，
  交换链挂透明 WebView2；画面铺满可绘制区时跳过整屏 Clear，着色器输入绑定用固定数组不发每帧堆分配）。`pipeline.rs` 串起收流 / 解码 / 上屏线程并记录延迟。本 crate 只做 Windows，mac 源码不编译；
  `vp8` feature 默认关（连 Electron 版 PPDesk 才需要 libvpx，build.rs 找不到库只警告）。
- **锁屏输入辅助进程**（`crates/ppdesk-input/src/win_helper.rs`）：应用侧 `HelperClient` 首次需要时拉起辅助进程
  （回环监听 + 128 位令牌校验；写入失败下次重拉，失败后 2 秒退避，进程退出随连接关闭而退出）。拉起走
  `CreateProcessWithTokenW`（经 seclogon 服务，只要管理员都有的 `SeImpersonatePrivilege`；提权管理员令牌默认没有
  `SeAssignPrimaryTokenPrivilege`，`CreateProcessAsUserW` 会报 `0x80070522`），失败再回退 `CreateProcessAsUserW`。
  辅助进程 `run_cli` 收 `<端口> <令牌> [日志]`，复用 `InputSession`（`privileged: true` 直接注入，不再转发），
  `DesktopFollower` 在注入线程里跟随输入桌面，日志写回 `data/remote/logs/ppdesk.log`（`[input-helper]` 行，启动时记一行
  pid / session / 桌面诊断）；`send_sas` 临时改 `SoftwareSASGeneration` 后调 `SendSAS` 再恢复。应用侧 `InputSession`
  在安全桌面把整条 `InputEvent` 转给辅助进程，切换时各自发 `release-all` 抬起另一侧按住的键。
- **锁屏抓屏与光标**（`ppdesk-media` + `ppdesk-host`）：`dxgi.rs` 的抓屏循环每 200ms 查一次输入桌面，安全桌面
  时只走 WGC（`WGC(安全桌面)`，离开后 `dxgi_lost()` 立刻重建 DXGI）；`cursor.rs` 的 Windows 采样在安全桌面返回
  `pos/shape = None`（每 15 次采样查一次状态）；`ppdesk-host/src/session.rs` 的 `on_input` 在安全桌面用远程
  鼠标事件的相对坐标合成 `cur`（形状 `arrow`），控制端光标才会跟着远程移动走。
- **主界面页**（`RemoteView.vue`，导航 id `remote`，挂在 `packages/appearance` 的 `VIEW_IDS` 末尾）：显示本机 ID（3-3-3）、
  在线状态、允许他人远程协助开关、验证方式（仅临时 / 仅固定 / 两者）、临时验证码（显示 / 隐藏 / 刷新 / 复制并分享）、固定密码
  保存与清除、活动会话提示、输入 9 位 ID 连接、最近设备卡片（点一下直接连）。状态经 `remote_get_state` 首次拉取，之后由
  `remote:state` 推送刷新；`remote:toast` 用于 viewer 结束后的提示。
- **控制端 viewer 窗口**：`remote-viewer.html` 底部只加载 `src/remote-viewer/main.ts`；`main.ts` 依次注入
  `window.__PPDESK_BOOT__`、动态导入上游 `i18n.js` / `rtc-common.js`、安装 `window.ppdesk` 桥（`remote_viewer_get_session` /
  `remote_session_subscribe` / `remote_session_send_signal` / `remote_viewer_submit_code` / `remote_viewer_close` /
  `remote_viewer_ended` / `remote_viewer_set_title` / `remote_viewer_set_full_screen` / `remote_viewer_is_full_screen` /
  `remote_viewer_remember` / `remote_viewer_pick_files` / `remote_viewer_drop_files` / `remote_viewer_read_file` /
  `remote_clip_read` / `remote_clip_write`，事件 `remote:signal` / `remote:focus` / `tauri://drag-*`）、再导入
  `viewer.js`。上游脚本没有类型声明与 Workbench 风格，已在 `eslint.config.mjs` 排除 lint；不要手改这三份脚本，改上游行为时
  按需同步（控制端发送文件改接 Rust 侧选择框与窗口拖放事件是 Workbench 的适配改动，见「约束」）。
- **控制端日志落本机 + 被控端日志实时同步**：`remote-viewer/main.ts` 的 `installLogForward` 把 viewer 页面的
  console 输出（含每 10 秒一行的 `[viewer] [视频]`：控制端解码 fps/丢帧/码率/丢包/RTT + 被控端 `host-stats` 回报的
  抓屏 fps/编码 fps/编码器/发送延迟，以及 ICE / 画质切换 / 错误事件）经 `remote_log_page` 写进本机
  `data/remote/logs/ppdesk.log`（`PAGE [level]` 行）。被控端在 ctrl 通道开时回 `net-caps.hostLog` 后，
  `ppdesk-host` 的 `LogTail`（`log_tail.rs`）每 0.5s 把本次会话新追加的日志行（从会话开始时的文件末尾起，含
  `[capture]` / `[input]` / `[input-helper]` / `[encoder]` / `[host]`）经 `{t:'host-log', lines}` 发过来，viewer 用
  `console.log('[host] ' + line)` 转成 `PAGE [log] [host] ...` 写进控制端本机日志 —— 排查（含锁屏辅助进程）只看
  控制端本机文件即可，不必再去被控端拷贝；被控端自己的日志仍在它本机同一文件里。
- **通道**：`types/api/remote.ts` 的 `RemoteChannel` 并入 `WorkbenchApi`；载荷 `RemoteState` / `RemoteDevice` /
  `RemoteSessionInfo` / `RemoteViewerSession` 由 `// @contract` 生成到 `types/contract.generated.ts`。适配层
  `workbench/remote.ts` 只做 `invoke` + `guard` 与事件订阅。
- **上游 crate 的本地适配**：八个 crate 的 `Cargo.toml` 已把原 workspace 继承改成显式版本（`version = "0.2.14"`、
  `license = "AGPL-3.0-only"`），路径互相引用；新增的 `ppdesk-viewer` 同样显式化并只留 Windows 依赖（mac 依赖去掉）。
  `Cargo.toml` 顶层加了 `[patch.crates-io]`（`vendor/rtc` / `vendor/rtc-sctp` / `vendor/webrtc`）。
  `crates/ppdesk-media` 与 `crates/ppdesk-viewer` 的 mac 依赖被移除（本项目只做 Windows），mac 源码文件保留但不会编译。
  `testdata/auth-vectors.json` 给 `ppdesk-auth` 的向量测试用。
- **控制端开关（正式包也认）**：`PPDESK_RELAY_ONLY=1` 只连 TURN 中转候选。由 `native.rs` 直接读环境变量。
  （已删 WebView 回退与 `PPDESK_VIEWER=webview` 开关：控制端一律走原生管线，起不来就结束会话并提示重新连接。）
- **本地测试开关（仅 debug 构建，正式包不生效）**：`PPDESK_FAKE_SCREEN=1|2`（假画面 / 双假显示器）、`PPDESK_FAKE_INPUT=1`（不注入，写 `data/remote/input-log.jsonl`）、`PPDESK_FAKE_SCREEN_MODE=probe|cursor`、`PPDESK_FAKE_LOSS` / `PPDESK_FAKE_NET_LOSS`（0~0.5）、`PPDESK_FAKE_PANIC`、`PPDESK_AUTO_ACCEPT=1`（`requireConfirm` 自动同意）；由 `remote.rs` 的 `dev_flag` / `dev_parse` 读。真实测试不设这些变量就是真抓屏 + `SendInput`。本机双开用不同 `APPDATA`（数据目录隔离，避免共用同一个设备 ID 被互相踢下线）与不同 `WEBVIEW2_USER_DATA_FOLDER`，配合一份 `pnpm run dev:renderer` 起着的 Vite 服务直接运行 `target/debug/workbench.exe` 两次。
- **测试**：各 crate 自带 200 余条 `#[cfg(test)]` 用例（认证、会话状态机、键鼠码表、ABR、文件名清理、H.265 解包 / SPS 尺寸等），可用
  `cargo test --manifest-path apps/desktop/src-tauri/crates/<crate>/Cargo.toml` 单独跑；主工程 `pnpm run verify:rust`
  会编译它们但不执行依赖 crate 内的测试。

## 涉及文件

```
  apps/desktop/src-tauri/src/remote.rs           外壳：初始化 / Ui 副作用 / remote_* 命令 / viewer 窗口 / 退出清理
  apps/desktop/src-tauri/src/viewer_drop.rs      控制端窗口非客户区拖入文件的 WM_DROPFILES 兜底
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
