# 远程协助（remote-desk）

控制端（viewer）与被控端（host）之间的原生 WebRTC 会话：抓屏编码、键鼠注入、剪贴板 / 文件、光标同步与线路恢复。
实现分布在 `apps/desktop/src-tauri/src/remote*.rs`（Tauri 外壳：Core 装配、Ui 副作用、`remote_*` 命令、viewer 窗口）、
`remote_host.rs` / `remote_service.rs`（被控端宿主与 WorkbenchRemote 服务）、`native.rs`（原生控制端外壳）、
`crates/ppdesk-*` 与 `vendor/`（移植自 PPDesk 的八个 crate 与 webrtc-rs 补丁，许可与出处见根 `NOTICE`）、
`apps/desktop/src/renderer/src/components/RemoteView.vue`（主界面页）、
`apps/desktop/src/renderer/src/remote-viewer/`（控制端窗口：`main.ts` 桥 + 上游 `viewer.js` / `rtc-common.js` / `i18n.js` /
`viewer.css` + `native-shim.js`）、`workbench/remote.ts` 与 `types/api/remote.ts`。

## 约束

- **手机端快捷指令（一键黑屏 / 一键关机）**：走已通过 SPAKE2 认证的被控会话信令
  `{"type":"signal","connId":...,"data":{"kind":"host-action","action":"privacy"|"shutdown"}}`，
  在 `ppdesk-core` 的 `VIEWER_KINDS` 里登记 `host-action`，只接受 `HState::Active` 的被控会话与
  `privacy` / `shutdown` 两个动作，投 `Effect::HostAction` 由 `remote_action.rs` 执行；不依赖 WebRTC
  数据通道建立（所以进画面就能点）。`privacy` 调 `privacy_screen::enable()` / `disable()` 切换本机黑屏；
  `shutdown` 启用 `SeShutdownPrivilege` 后调 `InitiateSystemShutdownExW`（10 秒倒计时、强制关闭应用、不重启），
  关机前先收掉隐私屏。执行完经 `host_report_action_state` 回 `signal.data = {kind:"host-action-state", action:"privacy", active}`，
  手机端据此点亮黑屏图标（已黑屏时再点即恢复）；`privacy_screen::post` 用 `SendMessageTimeoutW` 等窗口线程处理完再回报，
  避免回的是切换前的旧状态。GUI 与 `--remote-host` 无界面宿主共用同一执行端与隐私屏窗口线程；指令失败只写日志，不静默吞掉。
  `remote_action.rs` 的 `Win32_System_Shutdown` 只给现有的 `windows-sys` 加 feature，不新增编译单元。
- **协议与安全逻辑原样复用**：SPAKE2、`fmac` 对 DTLS 指纹签名、SDP 严格检查与远端证书核对都在 `ppdesk-auth` /
  `ppdesk-core` / `ppdesk-host` 里；不要跳过核对或改协议字段，否则无法与 PPDesk 互通、也会破坏中间人防护。
- **会话与信令住 Rust**：`ppdesk_core::Core` 常驻（`remote::init` 创建），数据目录 `data/remote/`、日志
  `data/remote/logs/ppdesk.log`；渲染层拿不到会话密钥 K，viewer 经 `remote_viewer_*` / `remote_session_*` / `remote_clip_*` /
  `remote_log_page` 与 `native_*` 命令及事件参与。
- **默认信令服务器**是 `wss://www.muyian.top`（`ppdesk-core` 的 `DEFAULT_SERVER`，与 `desk-web` 一致）；
  `config.json` 里存着旧默认（`ws://127.0.0.1:7788` / `wss://desk.prompt2app.dev`）的读入时迁移到新默认，用户改过的地址保留。
- **连不上时提醒双方连同一个服务器**：viewer 失败页对 `offline` / `timeout` / `server-offline` 以橙色 warning 框显示「请确认双方连接同一个服务器」；
  主界面服务器地址悬停提示同样写明两台设备需连接同一个服务器，本机信令离线时 `connect` 报错提示检查网络或服务器地址。
- **最近连接的改名 / 删除**：`remote_set_device_remark` / `remote_remove_device` 只接受 main 窗口，委托
  `AppCore::set_device_remark` / `remove_device`（备注 trim 后截 64 字符、空串清空，显示回退 `device.name`）；
  界面悬停或键盘焦点落在行上时行尾出编辑 / 删除图标，改名走行内输入（回车 / 失焦保存、Esc 取消），删除先 `confirmAction` 确认；
  会话结束提示「已结束与…的远程控制」只显示设备名（优先备注、没有才用对方主机名，都没有显示「对方」），不带设备 ID；
  控制端窗口标题与工具栏设备名同样优先用备注（`RemoteViewerSession.peerRemark`，由 `viewer_get_session` 从设备存储读出），
  备注与主机名都没有时回落到格式化设备 ID（初始 Rust 建窗标题是 `远程控制 <ID>`）。
- **窗口与角色隔离**：本机页命令只接受 `main` 窗口，控制端命令只接受 `viewer-*` 窗口；viewer 窗口独立 capability
  `capabilities/remote-viewer.json`，只装适配层、不装 store、不 initState。
- **局域网直连**：常驻 UDP 43789 广播发现同网段设备；开启「允许他人远程协助」后被控端回报设备信息与随机本机 TCP 信令端口，
  `connect` / `signal` / `bye` 改走局域网 TCP，不下发 STUN/TURN，未发现或失败静默回退公网信令。
- **开机服务**：`WorkbenchRemote`（LocalSystem）开机即起，经 `--remote-service` 在交互会话拉起 `--remote-host` 无界面被控端，
  与主界面用 `host.pid` / `host.stop` 交接；托盘界面的登录任务仍只管 GUI 自启（见 [float-ball.md](float-ball.md)）。
- **媒体管线不可妥协**：DXGI / WGC 抓屏 + GPU 转 NV12 + 硬件编码 MFT，H.265 优先、H.264 兜底；D3D11 纹理必须先
  `download` 回系统内存 NV12 再喂编码器（直喂会雪崩）；默认画质 `hd` + 原画 `clarity=orig`；不靠降分辨率 / 帧率 / 码率换流畅。
  控制端平台为 `android` / `ios`（手机 / 浏览器，见 [desk-web.md](desk-web.md)）或平台未知（空）时默认用 H.264
  兜底；控制端在认证（`auth`）消息里带 `h265: true`（WebRTC 能力列表里有 H.265 Main 8-bit，较新的 Android
  WebView / Chrome 已支持）且本机有硬件 HEVC 编码器时改用 H.265（`ppdesk-host` 的 `select_video_codec`）。
  桌面平台保持 H.265 优先；`h265` 是 `auth` 的可选布尔字段（旧控制端不带按 false、旧被控端忽略），不能挪到
  建连后的 `net-caps`——编码器与 offer 在认证通过时就要定；`valid_peer_platform` 与局域网解析同样接受这两个平台。
  H.265 的 fmtp 固定用 Chrome / WebView 应答的规范格式 `level-id=150;profile-id=1;tier-flag=0;tx-mode=SRST`：
  webrtc-rs 对非 H264 走 GenericFmtp 精确匹配，Chrome 会把 level-id 回写成 150；fmtp 不一致时 H.265 落进 partial 匹配，
  而同 offer 的 FlexFEC 是 exact 匹配，协商后的视频 codec 会被 FlexFEC 顶掉（视频 RTP 报
  `unsupported codec type by this transceiver`）。
- **H.264 兜底发 High 档**：offer 的 fmtp 固定 `profile-level-id=64001f`（`rtc_conn.rs` 的 `H264_FMTP`；High 有 CABAC 与
  8×8 变换，同码率比 Constrained Baseline 清晰），编码器按 High → Constrained Baseline → Baseline 依次试
  （`ppdesk-media` 的 `H264_PROFILES`，硬件 / 软件共用），High / Main 在开始流之前开 CABAC。只发这一个档位，控制端必须能收 High：
  原生控制端按 offer 原样注册；浏览器 / WebView（libwebrtc）接收列表里 High 只有约束位全 0 的 `64001f`，比对 profile_idc、
  约束字节与 packetization-mode（level 可不对称），发 Constrained High 的 `640c1f` / `640c34` 会被整段拒掉
  （answer `m=video 0`，实测 Edge 159），answer 不回 `64001f` 就协商不上、没有画面。
  编码器退回低档、或 SPS 自带约束位时流都是 High 的子集、控制端照样能解，反过来（声明 Baseline、发 High 流）才可能解不了，
  所以 offer 不跟着编码器实际档位改。mac 版 VideoToolbox 仍是 Constrained Baseline。
- **抓屏缩小走两趟双三次着色器**（`ppdesk-media` 的 `win/downscale.rs`）：非 1:1 的会话（手机上限、均衡 / 流畅档、
  720 / 1080 清晰度）先由着色器按缩小比放大核支撑，横向、纵向各一趟 Catmull-Rom 缩小（核与控制端呈现着色器同一个，
  负瓣自带轻锐化），再由 Video Processor 做 1:1 颜色转换；Video Processor 自带的缩小滤波由驱动决定（iGPU 上接近双线性），文字发虚。
  着色器编译或中间纹理建不起来时回退 Video Processor 直接缩放并开边缘增强（原行为）；桌面纹理不让直接建着色器资源视图时
  先整幅拷贝再缩，仍留在 GPU 上。着色器用 `D3DCompile` 编译一次、进程内缓存，`dxgi::start` 在后台预编译，不占抓屏线程。
  输出像素坐标取像素着色器 `SV_Position`（像素中心）的整数部分，不经插值 uv：不被滤波的那条轴上采样位置恰好是整数，
  按 uv 取 floor 会被浮点误差带偏一格（实测整幅横移 1 像素、画面下部逐行错位；WARP 上不复现，只有硬件驱动会）；
  `untouched_axis_is_copied_exactly` 守这一条，`impulse_stays_centered` 守被滤波轴的像素中心对齐。
- **手机控制端的上限按编码格式分两档**（`ppdesk-host` 的 `abr`）：常规 ≤1600 宽 / 3 Mbps / 30fps；会话走 H.265 且控制端报的
  视口横屏按 1:1 显示当前画面要的宽度超过 1600（1080p 级手机看 16:9 画面要 1920，固定 1600 会被浏览器放大 1.2 倍）时
  放宽到 ≤1920 宽 / 6 Mbps（`for_mobile_wide`）。视口由控制端在 ctrl `client` 消息里带可选字段 `vw` / `vh`（CSS 像素）与
  `dpr`，旧控制端不带就不放宽；H.264 兜底不放宽（同码率下清晰度不够）。帧率上限两档都是 30，不靠它换流畅。
- **锁屏输入**：安全桌面走 SYSTEM 辅助进程（`--ppdesk-input-helper`，`CreateProcessWithTokenW` 拉起，跟随输入桌面并注入；
  `Ctrl+Alt+Del` 经 `SendSAS`）；采集走 WGC（安全桌面）+ 会话合成光标。仅发布版（requireAdministrator）可用。
  **远程注入统一带 `dwExtraInfo` 标记**（`ppdesk-input::REMOTE_INPUT_TAG = 0x5742_5044`，键盘 / 鼠标 / Unicode 文本三条路径都写）：
  隐私屏期间的本机键鼠拦截钩子凭它放行远程控制端（PC / 手机）的输入（见 [privacy-screen.md](privacy-screen.md)）；
  桌面侧应用进程与 SYSTEM 辅助进程共用 `WinBackend`，两侧都带。值必须是 32 位 —— 鼠标低层钩子会把 `dwExtraInfo` 截成低 32 位。
  **安全桌面下新开会话也走 WGC 探测**：`dxgi::start` 启动前在安全桌面（登录界面 / 锁屏 / UAC）直接探 WGC，普通桌面按
  DXGI → GDI → WGC；不能只探 DXGI / GDI，否则开机未登录时手机来连会直接以 `capture-failed` 结束
  （控制端显示「对方电脑没有可显示的桌面」）。`Wgc::new` 不把 `GraphicsCaptureSession::IsSupported`
  当硬门禁（SYSTEM 无界面宿主 / 安全桌面下它可能返回 Err，实际 DWM 合成仍可用），以真正建会话的结果为准；
  探测最多重试 5 次（间隔 200ms），覆盖安全桌面刚建立时 DWM 未就绪。
  **SYSTEM 宿主 + 安全桌面的 GDI 兜底**：开机服务的 `--remote-host`（SYSTEM）里 WGC 的 `CreateForMonitor`
  会报 `0x80070424`（指定的服务未安装，CaptureService 在 SYSTEM 令牌下起不来），此时抓屏线程改用
  `InputDesktopFollower`（`OpenInputDesktop(GENERIC_ALL)` + `SetThreadDesktop`，与锁屏输入辅助进程同法）
  切到 `Winlogon` 输入桌面后用 GDI `BitBlt` 抓屏；探测阶段在独立线程上试，避免把 tokio worker 留在安全桌面。
  离开安全桌面时切回原桌面并恢复 DXGI。
  安全桌面的鼠标坐标由辅助进程按目标主显示器自身宽高归一化并去掉 `MOUSEEVENTF_VIRTUALDESK`（固定映射到主屏）：
  Winlogon 桌面的虚拟屏范围 / DPI 口径与 SendInput 绝对坐标映射可能对不上，多显示器上按 `SM_*VIRTUALSCREEN`
  归一化会让锁屏指针整体偏移；目标 `bounds` 原点不是 (0,0)（副屏）时才回退虚拟桌面路径。
- **整段文字输入（`type`）**：控制端输入面板「发送」走 ctrl `{t:'type', text}`（≤4096 字符），被控端 `InputEvent::Text`
  在 Windows 用 `SendInput` 的 `KEYEVENTF_UNICODE` 逐字注入（不依赖键盘布局 / 输入法，密码框与锁屏不能粘贴时可用；
  `\n` 按回车键注入），锁屏时随其他输入事件转发给 SYSTEM 辅助进程；被控端 ctrl 打开时报
  `{t:'input-caps', text:true}`（仅 Windows），控制端没收到或为 false 时回退剪贴板粘贴。旧版被控端忽略未知的 `type`。
- **ctrl 通道是有序可靠的 SCTP，只放低频、必须可靠的消息**（认证后的控制指令、ping/pong、键盘 / 点击、剪贴板控制等）。
  高频且丢了下一帧就会覆盖的光标更新不能走 ctrl：被控端单独建 `cursor` 通道（`ordered: false, max_retransmits: 0`），
  必须等控制端在 `net-caps` 里报 `cursorDc: true` 后才切过去；没报 / 通道未开 / 发送失败时回退 ctrl（兼容旧控制端）。
- 控制端鼠标移动：**不按着键和拖动过程都走 `input` 通道**（无序、不可靠）；只在停下 `MOVE_SETTLE_MS` 后、按下 / 抬起鼠标键前、
  滚轮前经 ctrl 可靠补发最终位置（`sendMove` / `settleMoveNow` / `flushMoveNow`）。退路仍是 ctrl（旧被控端没有 input 通道时）。
- 控制端键盘捕获（`viewer.js` 的 `keydown` / `keyup`）对焦点在 `input` / `textarea` / `contenteditable` 里的按键直接放行，
  右键菜单同样放行 `input` / `textarea`：网页版手机输入面板要用本机输入法编辑文字；合成到 `window` 上的键盘事件
  （手机面板的远端控制键 / Ctrl+V）目标不是输入框，照常转发；其它控制端行为不变。
- 延迟口径分三个数，不要混着看：
  - 工具栏「延迟」= 控制端页面 ctrl ping/pong 往返（最近 3 次中位数，含页面与 SCTP 重传）；
  - 「网络往返」= ICE 选中候选对的 RTT；
  - 「对方编码发送」= 被控端抓屏 → 最后一个 RTP 包写进轨道的延迟（不含网络）。
- 延迟悬停面板的「视频编码」显示当前流是 H.265 还是 H.264：原生控制端取 inbound-rtp 的 `ppdeskNative.codec`
  （`session.rs` 的 `merge_inbound` 按 `sh.codec` 写入），浏览器回退读 codec 统计的 mimeType；取不到就不显示这一行。
- 延迟悬停面板的「网络类型」显示 `局域网` / `互联网`（`rtc-common.js` 的 `netScope`）：走中转一律算互联网；
  直连时只有选中候选对两端都是 host 候选且地址都是本地可达类型（私网 IPv4 / 私网或链路本地 IPv6 / mDNS / 回环 /
  **共享同一 /64 前缀的公网单播 IPv6**，同 WiFi 下 SLAAC 地址两端共享 /64，WebRTC 常优先选它）才算局域网，
  公网 IPv4、不同前缀的公网 IPv6、CGNAT（100.64/10）、代理 TUN（198.18/15）或任一端是 srflx/prflx 都算互联网。
- 控制端 Rust 原生会话收到被控端的 ctrl `ping` **直接在 Rust 回 pong**，不转给页面（旧版浏览器的 JS 回 pong 路径保留兼容）；
  被控端据此观测自己的控制通道往返。
- **日志要能回传到控制端本机**：被控端新日志经既有 `host-log` 同步写进控制端 `ppdesk.log`；
  控制端每 10s 写 `[控制]` 行（延迟 / 网络往返 / ping-pong / 光标通道 / 控制缓冲）与 `[viewer] 通道诊断` 行；
  ctrl 往返 ≥300ms 时节流 5s 记一行告警（页面侧和服务端两侧都记）。
- 协议字段保持向后兼容：新增能力走 `net-caps` 里的可选布尔字段，旧对端不认识时按缺失处理，自动回退旧路径。
- **同一控制端重新连接时结束它名下的旧活动会话**：`SessionManager::on_incoming` 把同 `peer_id` 的 `HState::Active` 会话以 `replaced` 结束并通知旧控制端；
  避免旧会话连同新会话一起抓屏、编码、上传（实测两条 1280×800 / 30fps 流会把弱网直连打崩）。
- **被控端网络中断时视频发送停止**：`on_net_lost` 把 `SendState.connected` 置 false，`send_loop` 丢帧不再打包；恢复时置 true 并请求 IDR。
- **所有 DataChannel 共用同一条 SCTP association**：把光标 / 移动换到 `cursor` / `input` 通道只能避免有序流队头阻塞，避不开
  association 级拥塞窗口和 T3 重传定时器。任何 SCTP 包（包括无序不可靠的光标 / 移动）丢失都会让 T3 至少等一个 RTO 才放弃；
  `vendor/rtc-sctp` 的 DATA RTO 下限已降到 250ms（`RTO_MIN`）、延迟 SACK 降到 40ms（`ACK_INTERVAL`），首次握手 RTO 仍 1000ms，
  T3 上限仍 3000ms；T3 超时用 `[sctp] T3 重传超时 …` 的 WARN 日志直接记录，会话结束的 `[sctp] close stats …` 记 nT3Timeouts / nFastRetrans。
  SACK 缺口里的无序不可靠包（`Rexmit { max_retransmits: 0 }`）不等 T3：收到报缺口的 SACK 就当场 abandon 并发 FORWARD-TSN
  （`abandon_sacked_missing_unreliable`），避免一次角色/鼠标包丢包把 cwnd 压到 1 MTU 拖慢后续控制消息。
  T3 醒来时若放弃不可靠包后**没有可靠 / 可重传数据剩下**（`T3 无可靠重传` debug 行），不翻倍 RTO、不把 cwnd 压回 1 MTU；
  有可靠数据要重传时仍按 RFC 4960 退避 + cwnd 归 1 MTU。
- **弱网码率回升要重新等待稳定期**：`AbrState::recover` 每次 `Up` 后重置 `good_since`，下一次回升还要再隔 `RECOVER_AFTER_MS`（10s），
  避免一次 16% 丢包降档后几秒内又冲回 12 Mbps。
- 控制端连续移动鼠标时 input 通道按 `MOVE_SEND_MIN_MS = 30ms` 节流（约 33 条/秒），减少 SCTP 小包数量。
- **控制端改分辨率**（`viewer.js` 的「分辨率」菜单）：改的是对方系统分辨率（`res-set` / `res-reset`，断开后自动恢复原值）。
  「匹配本地窗口」是**可勾选的自动模式**：勾选后窗口 resize（防抖 `RES_AUTO_DEBOUNCE_MS = 350ms`）按当前窗口尺寸重选对方支持的
  最接近一档（`rtc-common.js` 的 `pickMatch`：不超过窗口、宽高比最接近，放不下退本地屏幕尺寸，再退最小档）；
  选了具体分辨率、「恢复原分辨率」或切换显示器即取消勾选、保持固定，之后窗口 resize 不再改对方分辨率；修改失败时自动取消勾选。
  修改成功与修改中都不弹提示（菜单内已有当前档位与「断开连接后自动恢复」说明），只有失败才弹。
- **控制端发送文件不走 WebView2 文件框**（提权宿主里系统选择框静默不弹）：由 Rust `remote_viewer_pick_files` 弹框 +
  不透明 id 登记路径；窗口非客户区拖入走 `viewer_drop.rs` 的 `WM_DROPFILES` 兜底。
- **剪贴板同步只同步文本和图片**：沿用 PPDesk 协议走 ctrl 的 `clip` / `clip-caps` / `clip-sync` 与 file 通道带
  `clip:{bid,kind,index,count}` 的 `file-start`；图片 ≤ 10MB（暂存目录只留最新一批，粘贴前不删）。系统剪贴板读写统一走
  `clipboard.rs`（文本 `CF_UNICODETEXT`、图片优先注册格式 `PNG` 再退 `CF_DIBV5` / `CF_DIB`；`CF_HDROP` 读写保留用于兼容
  PPDesk 客户端发来的剪贴板文件）。**剪贴板文件（`CF_HDROP`）不再自动同步**：文件可能很大，改走显式文件传输（见下）。
  被控端 `HostEnv` 与控制端 `remote_clip_probe/prepare/read_range/put/apply` + `main.ts` 桥必须保持这组协议一致，
  `clipPut` 走原始二进制请求体（headers 带 bid/index/offset，单次 ≤ 4MB），整批收齐后 `clipApply` 改名并写进系统剪贴板。
  自动发送剪贴板图片 / 文件是全静默的（不发「正在发送」提示，失败才提示）。
- **文件传输双向都走 `file` 通道、共用传输面板并标明方向**：
  - 控制端 → 被控端（控制端视角「传出」，被控端视角「传入」）：沿用 `file-start`（可带 `drop`）→ 16KB 分片 → `file-end`，
    被控端 `FileRx` 落盘后回 `file-done`；
  - 被控端 → 控制端（被控端视角「传出」，控制端视角「传入」）：只由资源管理器右键「发送到远程」发起（见下一条），
    经 `outgoing.rs` 发 `hfile-start {id,name,size}` → 16KB 分片 →
    `hfile-end`；控制端 `viewer.js` 按 `hfile-*` 收，经 `remote_viewer_recv_start/write/finish/cancel` 流式落盘到本机「下载」目录
    （单次 IPC ≤ 4MB，攒约 1MB 一批），收齐后回 `file-done {id, path}` 或失败带 `error`；取消走 `file-cancel {id}`；
    背压沿用 `file-pause` / `file-resume`（接收端未写盘超过 8MB 暂停、降到 2MB 恢复）；
  - 传输记录只在控制端 viewer 的「文件传输」面板显示（「传入 / 传出」标签、进度条、取消 / 移除与打开所在目录），
    被控端不另建传输窗；被控端发完等控制端 `file-done` 确认（超时 `HOST_ACK_TIMEOUT = 30s` 失败）。
- **资源管理器右键「发送到远程」**（仅安装版，NSIS 安装器写到 `HKLM\Software\Classes\*\shell\WorkbenchSendRemote`、卸载删）：
  静态 verb 默认文案「发送到远程」，`MultiSelectModel=Player`（多选一次把全部选中文件交给命令），命令
  `workbench.exe --send-remote "%1"`。主界面实例已在跑时：单实例回调先于 Markdown 打开方式识别 `--send-remote`，
  直接把选中文件交给当前活动被控会话（`queue_context_send` → `HostManager::send_files`），不唤起主界面、不另弹传输窗，
  进度在控制端的「文件传输」面板里看；没有活动被控会话弹原生提示。没有主界面实例的新进程只提示后退出
  （不建窗口、不 `remote::init`，避免顶掉后台服务拉起的无界面被控宿主）。Windows 11 这类静态 verb 在「显示更多选项」里；
  开发版不注册。

## 实现

### 断线兜底与超时

- **连上后的断线恢复**（`ppdesk-host` 的 `session.rs`）：`disconnected` / `failed` 后 3s（`RESTART_AFTER_DISCONNECT`，短暂抖动
  ICE 自己会恢复）发第一次 ICE 重启，没等到 answer 每 15s（`ANSWER_WAIT`）重发，超过 `RECONNECT_WINDOW`（180s）才结束会话；
  控制端本机网络变化时经信令发 `renegotiate`（`reason: local-network-changed`），被控端立刻重启（两次至少隔
  `RENEGOTIATE_GAP` 1s）——桌面版由 Rust 在本机地址变化时发；网页控制端已改为断线即关闭重连，不再走这条（见 [desk-web.md](desk-web.md)）。
  信令断开约 30s 后服务器判对端离线，被控端以 `peer-offline` 结束会话，之后 ICE 重启不可能成功、只能整条重连。
- **文件传输背压**：被控端 `outgoing.rs` / `clip.rs` 的 `wait_ready` 最长等 60s；控制端 `hostRecv` 失败、取消、
  被新传输打断或断线收尾时（`viewer.js` 的 `hostRecvResume`）必须补发 `file-resume`，被控端 `on_net_lost`、`file`
  通道 `OnClose`、`cleanup` 也会清 `clip.paused` / `clip.out_busy` / `host_out_active` 并置取消标记；断网期间排队
  文件保留，`Connected` 恢复后再 `pump_file_out`。控制端 `waitBufferedLow` / `waitResumed` 最长等 60s 并每 100ms
  检查 `readyState`；原生垫片 `native_dc_buffered` 连续失败 5 次按通道关闭处理；`ViewerSession::send_text/send_binary`
  15s 超时，`on_restart_offer` / `add_ice_candidate` / `write_rtcp` / `get_stats` / `selected_pair_id` 在 actor 内联
  等待均加 10s 超时，避免单次底层阻塞把整条事件循环拖住。
- **被控端超时与收尾**：`FileRx` 单个文件 90s 无新数据判超时（清半截文件并回 `file-done` 失败）；`ctrl` 在握手阶段
  关闭也直接结束会话；控制通道连续 90s 无 pong 判链路已断（`last_pong` 在收到 pong 与每次进入 `Connected` 时重置）；
  分辨率 / 剪贴板后台 `spawn_blocking` 任务用 `catch_unwind` 兜底，保证 `DcEvent` 一定回报（`busy` 不会永久卡住）；
  `decode_png` 限制解压缓冲上限（64MB）。控制端认证阶段有 `AUTH_TIMEOUT_MS` 超时（`Timer::ControllerAuth`），原生
  控制端建立有 `CONNECT_TIMEOUT_MS` 超时（`Timer::NativePending`）；信令离线暂存的 bye 与 signal 同为 20s TTL /
  上限 200；`on_signaling_online` 对控制端与被控端活动会话都重发 `session-active`。
- **局域网信令心跳**：局域网 TCP 链路上双方每 10s 发 `ping` 帧，30s 内没收到任何帧按空闲超时断开（`parse_link_frame`
  接受 `ping`）；心跳与 `ping` 帧要求控制端和被控端同时更新（旧版 `parse_link_frame` 只认 `signal` / `bye`，收到
  `ping` 会直接断链）；`probe_loop` 收包偶发错误不再永久退出；控制端在 `CState::Auth` 阶段收到 LAN 建连失败直接结束并提示。
- **信令 / 日志**：`ppdesk-signal` 单条 WebSocket 消息发送 10s 超时（超时按断线重连），关闭连接 2s 超时；
  `FileLogger` 轮转 `rename` 失败（旧日志被占用）时继续写当前文件，体积再涨 5MB 才重试，避免每行日志重开重命名。
- **控制端本地状态**：剪贴板接收暂存按窗口隔离（`clip-staging/<label>`，`recv_bid` 按窗口记录），`remote_clip_apply`
  只接受本窗口当前接收批次；`ViewerRecv` 的 `write` / `finish` / `clear_label` 把阻塞写盘与删文件移到锁外；
  会话结束（`remote_viewer_close` / `remote_viewer_ended`）与窗口销毁都清掉该窗口选文件登记与未完成接收文件；
  `remote_viewer_pick_files` 5 分钟超时；`--send-remote` 在 `remote::init` 完成前先排队、初始化后补发。
- **原生控制端收尾**：`Actor::shutdown` 主动发 `native:state: closed`，页面 `onConnectionState` 处理 `closed` 进入
  结束并清理定时器；`bindCtrl.onclose` 的 `ctrlClosed` 定时器校验通道仍是当前 ctrl（`onopen` 清该定时器）；
  `on_track` 支持替换 ICE 重启后出现的新轨道，轮询任务退出时通知 actor（`Ev::TrackEnded`）；`teardown` 解除
  `file-pause`；`sendClipBatch` 支持取消；`onSignal` 整体 try/catch。
- **无界面宿主交接**：`wait_for_headless_host` 超时后按 PID 强制结束旧宿主并清 PID 文件；服务 `stop_host` 只删除
  自己写入内容的 `host.stop`（不删主界面写的 `gui-handoff`）；`--remote-host` 停止循环每 1s 核对 PID 文件是否
  仍属于自己，被接管就自行退出。

### 装配与副作用

- `main.rs` 在 `setup` 里 `remote::init`，退出时 `remote::shutdown`；`ViewerSignal` 经 `remote:signal`
  推给 `viewer-*` 窗口，`OpenViewer` 建 `remote-viewer.html` 窗口，`NativeOffer/NativeSignal/NativeStop` 路由到
  `NativeManager`（`ppdesk-viewer` 收流硬解 + D3D11 交换链挂透明 WebView2 下面，画面位置由 `native_layout` 上报）。
- **原生控制端着色器缓存**：D3D11 呈现的三个入口（`vs` / `ps_nv12` / `ps_i420`）用 `D3DCompile`（优化级别 3）
  编译一次约 1.6s；`win::render` 用 `OnceLock` 缓存编译后的字节码，`D3dPresenter::new` 每次会话复用，
  `remote::init` 启动时后台预编译（失败只记日志，建呈现器时再报错）。

### 数据通道

| 通道 | 方向 | 配置 | 用途 |
| --- | --- | --- | --- |
| `ctrl` | 双向 | 有序可靠 | 控制指令、ping/pong、键鼠点击 / 键盘、剪贴板 / 分辨率 / 状态同步 |
| `file` | 双向 | 有序可靠 | 文件与剪贴板图片分片 |
| `input` | 双向 | 无序不可靠 | 控制端鼠标移动（`mm`） |
| `cursor` | 被控端 → 控制端 | 无序不可靠 | 被控端光标位置 / 形状（`cur`） |

- 被控端在 `Session::start` 按 `ctrl`、`file`、`input`、`cursor` 顺序创建通道；`cursor` 的 `OnOpen` / `OnClose` 由
  `DcEvent::CursorChan` 维护 `cursor_dc_open`，只有 `cursor_dc_ok && cursor_dc_open` 时才发送，发送失败会回退 ctrl 并清掉 open 状态。
- 控制端页面在 ctrl `onopen` 的 `net-caps` 里报 `cursorDc: true`；`pc.ondatachannel` 按 label 绑定 `bindCursor`，
  收到的 `cur` 消息与 ctrl 上的 `cur` 走同一个 `onRemoteCursor`，分别计数 `curDcCount` / `curCtrlCount`。
- `ppdesk-viewer` 原生会话收到 ctrl 字符串消息时：`ping` → 直接 `self.send_ctrl({"t":"pong","ts":ts})` 后不转发页面；
  `pong` → 交给 `RttTrack::on_ctrl_text` 更新组帧器 RTT，并记最近一次控制往返。
- 控制端页面的 ping 仍由 `viewer.js` 每 2s 经 ctrl 发出（用于工具栏显示与组帧器 RTT），其往返经 Tauri IPC 在页面计算；
  被控端自身每 2s 的 ping 由控制端 Rust 回 pong，被控端在 `pong` 分支记 `peer_rtt_ms`。

### 诊断日志（本地 `ppdesk.log`）

- 控制端页面（`viewer.js`，`console.log` 转发到本机日志）：
  - 每 10s `[控制] 延迟 …ms rtt历史 … 网络往返 …ms ping/pong … 光标通道 cursor|ctrl 光标消息 dc/ctrl`
    `被控端控制往返 …ms 被控端光标通道 … ctrl缓冲 …`；
  - ctrl 往返 ≥300ms 时节流 5s 记 `[控制] ctrl 往返突增 …ms …`，带上同一时刻的网络往返与光标通道状态；
  - 既有 `[视频]` 行保留（接收 / 解码 / 丢包 / NACK / 卡顿 / 光标速率 / 被控端编码发送延迟）。
- 控制端 Rust（`ppdesk-viewer/src/session.rs`）：每 10s 记 `[viewer] 通道诊断 ICE 往返 … 控制往返 最近 … 最小 … 光标通道 …`；
  ctrl 往返 ≥300ms 时节流 5s 记 `[viewer] ctrl 通道往返 …ms`。
- 被控端 Rust（`ppdesk-host/src/session.rs`）：
  - `cursor` 通道开关、控制端是否支持 `cursorDc`、cursor 发送失败回退 ctrl 都记 `[host]` 日志；
  - 每次收到控制端 `pong` 更新 `peer_rtt_ms`，≥300ms 时节流 5s 记 `[host] 控制通道往返 …ms`；
  - 每 10s（`vstat_tick`）的 `[host] 视频 …` 行追加 `控制往返 … 光标通道 cursor|ctrl`；
  - `host-stats` 增加 `ctrlRtt`、`cursorDc` 字段供控制端诊断行对照。
- 被控端日志经 `log_tail` 的 `host-log` 每 0.5s 同步到控制端本机日志（控制端在 `net-caps` 报 `hostLog: true`）。
  单轮最多 80 行（`MAX_LINES`，截短的行也占一行），超出的完整行下一轮接着发，不等日志再增长。
- SCTP 层（`vendor/rtc-sctp`）：T3 重传超时记 WARN `[sctp] T3 重传超时 side=… n_rtos=… srtt=… rto=… inflight=… cwnd=…`；
  会话关闭记 INFO `[sctp] close stats side=… nDATAs=… nSACKs=… nT3Timeouts=… nAckTimeouts=… nFastRetrans=…`。
- `ppdesk-core` 的 `FileLogger` 每次写入前核对日志路径：文件在运行中被删除或截断就丢掉旧句柄并重新创建
  （Windows 上旧句柄仍可写但写到不可见文件，之前会导致 `ppdesk.log` 整个消失、看起来像日志没回传）。

### 屏幕分辨率（修改对方系统 / 匹配本地窗口）

- 控制端分辨率菜单经 ctrl 发 `res-get` / `res-set` / `res-reset`；被控端由 `ppdesk-host/src/resolution.rs` 改系统分辨率，
  返回 `res-list`（支持的档位、当前 / 原分辨率）与 `res-result`，会话结束自动恢复原分辨率（记录落在
  `<userData>/resolution-restore.json`，连接中断后下次启动兜底恢复）。
- 状态在 `viewer.js` 的 `st.res`（`status` / `data` / `busy` / `match` / `matchAgain`）；`applyResMatch()` 在已勾选且当前模式与
  目标不同时发 `res-set`，请求中再 resize 记 `matchAgain`，等 `res-list` 回来按最新窗口补一次；`clearResMatch()` 清勾选与待办定时器；
  `window resize` 调 `scheduleResMatch()`（350ms 防抖）。
- 「匹配本地窗口」：`rtc-common.js` 的 `pickMatch` 从对方支持的档位里选不超过本地窗口宽高、宽高比最接近的一档
  （本地窗口放不下时退回本地屏幕尺寸，再不行取最小档）。菜单项是可勾选的自动模式：勾选后立即匹配一次，窗口 resize 时自动重选；
  再点一次、选择具体分辨率、「恢复原分辨率」或切换显示器即取消勾选并保持固定；修改失败时自动取消勾选。
- 控制端工具栏打开分辨率菜单时重新计算一次匹配目标，保证显示的是当前窗口尺寸下的档位。
- 控制端本机画面始终铺满窗口（`object-fit: contain`）：原「更多 → 画面大小 / 原始大小」已删除（与本菜单的「匹配本地窗口」语义重合），
  `#stage` 不再有 original 滚动模式，也不再做边缘平移滚屏。

### 文件传输（双向，`file` 通道）

- 控制端页面的 `R.sendFile` 每次从磁盘读 1MB，经 `remote_viewer_read_file`（二进制 IPC，不透明 id 只由 Rust 持有路径）
  按偏移取字节，再按 16KB 分片 `dc.send`；每发完一块回报一次进度（`rtc-common.js` 的 100ms 节流会让同步发完整块时只报过第一片）。
- 被控端 → 控制端（`hfile-*`）：`ppdesk-host/src/outgoing.rs` 读 `HostSendFile` 分 1MB 块、切 16KB 发；`session.rs` 的
  `host_out_queue` / `host_out_active` 与剪贴板图片发送共用 `clip.out_busy` 串行占用 `file` 通道（显式文件优先），
  发完 `hfile-end` 后等控制端 `file-done` 确认（超时 30s 失败）；控制端 `ViewerRecv` 按 (窗口 label, 文件 id) 维护打开的
  文件句柄，`remote_viewer_recv_start` 在系统「下载」目录用 `create_unique` 建文件（名称去非法字符、重名加序号），
  `recv_write` 校验不超过声明大小，`recv_finish` 校验收齐 + `sync_all`；窗口销毁只清没完成的半截文件、保留已完成的；
  `recv_cancel` / 失败均删半截文件。控制端的 `hostRecv` 把 16KB 分片攒成约 1MB 再交 Rust，未写盘超过 8MB 发 `file-pause`。
- 资源管理器右键「发送到远程」：`nsis-hooks.nsh` 的 POSTINSTALL / PREUNINSTALL 在 64 位视图（`SetRegView 64`）下写 / 删
  `HKLM\Software\Classes\*\shell\WorkbenchSendRemote`（32 位 NSIS 默认会写到 WOW6432Node）；`main.rs` 的单实例回调与
  `setup` 用 `remote::parse_send_remote_args` 识别 `--send-remote` 并优先于 `.md` 打开方式处理；`queue_context_send` 校验活动
  被控会话、过滤文件夹、生成 id 后直接调 `HostManager::send_files` 交给当前会话，不唤起主界面、不另弹窗，进度只在控制端
  viewer 的「文件传输」面板显示。没有活动会话或全是文件夹时 `message_box` 弹原生提示；没有主界面实例的新进程
  `context_send_unavailable` 提示后退出。
- `remote_viewer_read_file` 标了 `#[tauri::command(async)]`（跑在线程池，不占主线程）；文件在传输途中被截断 / 改写时
  `ViewerFiles::read` 直接报错（读到不足请求字节），前端 `sendFile` 对空块也会抛错——两者都会让传输以「失败」结束，
  不能在 `while (sent < size)` 里原地空转（那样进度会永远停在 0%）。
- 原生控制端垫片（`native-shim.js`）的 `bufferedAmount = 未返回 IPC 字节 + Rust 未确认字节 + 待合并字节`：
  超过阈值就记高水位并启动 30ms 的 `native_dc_buffered` 轮询，`_queue` 成功与失败回调都要走 `_checkLow()`，
  保证 `waitBufferedLow` 必能收到一次 `bufferedamountlow`；缺任一条会在 1MB 以上传输时卡死在「发送中 0%」。
- 发送卡住时的诊断行（本机 `ppdesk.log`）：`file-enqueue` / `file-send` / `file-sent` / `file-done`，以及每 5 秒一行
  `file-progress <已发>/<总大小> buffered=<缓冲> state=<通道状态> paused=<是否被 file-pause 暂停>`；
  被控端发来 `file-pause` / `file-resume` 也各记一行（带当时的缓冲字节数）。
- 传输面板默认停在右下角 `right: 16px; bottom: 64px`（避开底部任务栏）；标题栏可按住拖动到视口任意位置（拖动后按视口边界限制），
  右上角按钮把面板往右收起到窗口右边缘，只在右边缘露出一条「文件传输」标签，点标签展开；
  收起与拖动位置只在当前窗口内保留。每条记录带「传入 / 传出」标签（相对控制端本机），进度按方向显示接收 / 发送文案，
  传入完成显示「已保存到本机」，「打开所在文件夹」按谁是接收方决定打开哪一侧：传入调 `remote_viewer_recv_reveal`
  在控制端本机资源管理器选中接收保存的文件；传出经 ctrl `reveal-file {path}` 让被控端资源管理器选中接收保存的文件。
- 传输卡片上排队中 / 发送中（含传入接收中）的文件带「取消」图标：取消后记录直接从列表移除；发送中的置 `tf.cancelled`
  并解除 `file-pause`，`sendFile` 在分片循环、读写等待与发 `file-end` 前检查取消，退出时经 `file` 通道发
  `{t:'file-cancel', id}`（旧版被控端会忽略，半截文件由下一次 `file-start` / 通道关闭时清理），新版被控端收到后
  与 `abort()` 一样删掉没写完的文件且不回 `file-done`；传入取消发 `file-cancel` 并删本机半截文件，被控端据此停发。
- 已完成 / 失败的传输记录鼠标悬停时才显示删除图标，可单条移除；「清除已完成」批量清理已完成、失败记录。
  列表清空后传输面板自动隐藏。

### 剪贴板同步实现

- 被控端 `remote_host.rs` 的 `Env` 实现 `clip_probe`（`GetClipboardSequenceNumber` + 格式探测：`CF_DIB` / `CF_DIBV5` / `PNG` →
  图片；`CF_HDROP` 不参与同步）/ `read_clip_media` / `write_clip_media` / `read_clipboard`，`ppdesk-host` 会话每秒轮询
  （文本优先，内容指纹去重）；控制端 `ViewerClip` 暂存 `clipPrepare` 拍下的 `OutBatch`（按 viewer 窗口 label 隔离）与
  `clipPut` 写入的 `.part` 分片（`begin_recv` 换 bid 时清理旧批），`clipApply` 写图片剪贴板（`CF_DIB` / `CF_DIBV5` 解回来验过往返）。

### 测试

- 各 crate 自带 `#[cfg(test)]` 用例（认证、会话状态机、ABR、H.265 解包 / SPS 等），`pnpm run verify:rust` 会编译但不执行
  依赖 crate 内测试；单独跑用 `cargo test --manifest-path apps/desktop/src-tauri/crates/<crate>/Cargo.toml`。

### 涉及文件

- `apps/desktop/src-tauri/src/clipboard.rs`
- `apps/desktop/src-tauri/src/remote.rs`（`ViewerFiles` / `ViewerClip` / `ViewerRecv` / `remote_viewer_*` / `remote_clip_*` / `remote_log_*`）
- `apps/desktop/src-tauri/nsis-hooks.nsh`（资源管理器右键「发送到远程」注册与卸载清理）
- `apps/desktop/src-tauri/src/main.rs`（单实例 `--send-remote` 回调与无主界面实例时的提示退出）
- `apps/desktop/src-tauri/src/remote_host.rs`、`remote_service.rs`
- `apps/desktop/src-tauri/crates/ppdesk-host/src/session.rs`
- `apps/desktop/src-tauri/crates/ppdesk-host/src/outgoing.rs`（被控端 → 控制端文件发送）
- `apps/desktop/src-tauri/crates/ppdesk-host/src/lib.rs`
- `apps/desktop/src-tauri/crates/ppdesk-host/src/rtc_conn.rs`（offer 的编码注册与 fmtp、NACK / FlexFEC / 关键帧请求拦截器）
- `apps/desktop/src-tauri/crates/ppdesk-host/src/abr.rs`（画质档位、手机上限、自适应码率）
- `apps/desktop/src-tauri/crates/ppdesk-media/src/win/downscale.rs`（抓屏缩小的着色器）
- `apps/desktop/src-tauri/crates/ppdesk-media/src/win/convert.rs`（BGRA → NV12 的 GPU 转换：缩小走着色器，颜色转换走 Video Processor）
- `apps/desktop/src-tauri/crates/ppdesk-media/src/win/mf_hw.rs`、`mf.rs`（硬件 / 软件编码 MFT，H.264 档位顺序与 CABAC）
- `apps/desktop/src-tauri/crates/ppdesk-viewer/src/session.rs`
- `apps/desktop/src/renderer/src/components/RemoteView.vue`（主界面页，不放传输入口）
- `apps/desktop/src/renderer/src/remote-viewer/viewer.js`
- `apps/desktop/src/renderer/src/remote-viewer/main.ts`
- `apps/desktop/src/renderer/src/remote-viewer/native-shim.js`
- `apps/desktop/src/renderer/src/remote-viewer/rtc-common.js`
