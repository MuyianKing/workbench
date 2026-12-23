# 远程协助（remote-desk）

控制端（viewer）与被控端（host）之间的原生 WebRTC 会话：抓屏编码、键鼠注入、剪贴板 / 文件、光标同步与线路恢复。
实现分布在 `src/remote*.rs`（Tauri 外壳）与 `crates/ppdesk-*`（会话 / 媒体 / RTC / 输入 / 信令）。

## 约束

- **ctrl 通道是有序可靠的 SCTP，只放低频、必须可靠的消息**（认证后的控制指令、ping/pong、键盘 / 点击、剪贴板控制等）。
  高频且丢了下一帧就会覆盖的光标更新不能走 ctrl：被控端单独建 `cursor` 通道（`ordered: false, max_retransmits: 0`），
  必须等控制端在 `net-caps` 里报 `cursorDc: true` 后才切过去；没报 / 通道未开 / 发送失败时回退 ctrl（兼容旧控制端）。
- 控制端鼠标移动：**不按着键和拖动过程都走 `input` 通道**（无序、不可靠）；只在停下 `MOVE_SETTLE_MS` 后、按下 / 抬起鼠标键前、
  滚轮前经 ctrl 可靠补发最终位置（`sendMove` / `settleMoveNow` / `flushMoveNow`）。退路仍是 ctrl（旧被控端没有 input 通道时）。
- 延迟口径分三个数，不要混着看：
  - 工具栏「延迟」= 控制端页面 ctrl ping/pong 往返（最近 3 次中位数，含页面与 SCTP 重传）；
  - 「网络往返」= ICE 选中候选对的 RTT；
  - 「对方编码发送」= 被控端抓屏 → 最后一个 RTP 包写进轨道的延迟（不含网络）。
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

## 实现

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
- SCTP 层（`vendor/rtc-sctp`）：T3 重传超时记 WARN `[sctp] T3 重传超时 side=… n_rtos=… srtt=… rto=… inflight=… cwnd=…`；
  会话关闭记 INFO `[sctp] close stats side=… nDATAs=… nSACKs=… nT3Timeouts=… nAckTimeouts=… nFastRetrans=…`。
- `ppdesk-core` 的 `FileLogger` 每次写入前核对日志路径：文件在运行中被删除或截断就丢掉旧句柄并重新创建
  （Windows 上旧句柄仍可写但写到不可见文件，之前会导致 `ppdesk.log` 整个消失、看起来像日志没回传）。

### 屏幕分辨率（修改对方系统 / 匹配本地窗口）

- 控制端分辨率菜单经 ctrl 发 `res-get` / `res-set` / `res-reset`；被控端由 `ppdesk-host/src/resolution.rs` 改系统分辨率，
  返回 `res-list`（支持的档位、当前 / 原分辨率）与 `res-result`，会话结束自动恢复原分辨率（记录落在
  `<userData>/resolution-restore.json`，连接中断后下次启动兜底恢复）。
- 「匹配本地窗口」：`rtc-common.js` 的 `pickMatch` 从对方支持的档位里选不超过本地窗口宽高、宽高比最接近的一档
  （本地窗口放不下时退回本地屏幕尺寸，再不行取最小档）；菜单项是手动立即匹配一次的动作。
- 控制端窗口 `resize` 时等同自动点一次「匹配本地窗口」：防抖 200ms（等最后一次大小变化）后按新窗口尺寸发 `res-set`，
  只在画面已出（`streaming`）、分辨率列表已读成功、不在修改中且目标与当前分辨率不同时发送。
  窗口变化时先记 `pendingMatch`：忙 / 还没出画面 / 列表未就绪时保留标记，等出画面、`res-list` 或修改结果返回后再检查。
- 手动点具体分辨率、点「恢复原分辨率」或「匹配本地窗口」会取消尚未执行的 `pendingMatch`，避免定时器回来再覆盖手动选择。
- 控制端工具栏打开分辨率菜单时重新计算一次匹配目标，保证显示的是当前窗口尺寸下的档位。

### 文件发送（控制端 → 被控端，`file` 通道）

- 控制端页面的 `R.sendFile` 每次从磁盘读 1MB，经 `remote_viewer_read_file`（二进制 IPC，不透明 id 只由 Rust 持有路径）
  按偏移取字节，再按 16KB 分片 `dc.send`；每发完一块回报一次进度（`rtc-common.js` 的 100ms 节流会让同步发完整块时只报过第一片）。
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
  收起与拖动位置只在当前窗口内保留。
- 传输卡片上排队中 / 发送中的文件带「取消」图标：取消后记录直接从列表移除；发送中的置 `tf.cancelled`
  并解除 `file-pause`，`sendFile` 在分片循环、读写等待与发 `file-end` 前检查取消，退出时经 `file` 通道发
  `{t:'file-cancel', id}`（旧版被控端会忽略，半截文件由下一次 `file-start` / 通道关闭时清理），新版被控端收到后
  与 `abort()` 一样删掉没写完的文件且不回 `file-done`；控制端忽略已取消文件的 `file-done`。
- 已完成 / 失败的传输记录鼠标悬停时才显示删除图标，可单条移除；「清除已完成」批量清理已完成、失败记录。
  列表清空后传输面板自动隐藏。

### 涉及文件

- `apps/desktop/src-tauri/crates/ppdesk-host/src/session.rs`
- `apps/desktop/src-tauri/crates/ppdesk-host/src/lib.rs`
- `apps/desktop/src-tauri/crates/ppdesk-viewer/src/session.rs`
- `apps/desktop/src-tauri/src/remote.rs`（`ViewerFiles` / `remote_viewer_read_file`）
- `apps/desktop/src/renderer/src/remote-viewer/viewer.js`
- `apps/desktop/src/renderer/src/remote-viewer/native-shim.js`
- `apps/desktop/src/renderer/src/remote-viewer/rtc-common.js`
