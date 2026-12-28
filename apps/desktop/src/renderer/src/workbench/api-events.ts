import type { AsrConfigState, AsrIndicatorSnapshot, BallContext, BallPresent, CaptureContext, NetCounters, OcrLine, PinGeometry, PinPatch, PinRecord, ProcessUsage, WindowState, WorkbenchApi } from '@/types'
import { ok } from '@workbench/core'
import { hotkeyArgs } from './api-system'
import { guard, invoke, listen, listenCurrent, listenReady } from './bridge'
import * as events from './events'
import * as state from './state'

/**
 * 事件订阅与「跨窗口共用」的那两组通道：截图 / 钉图、网速球。
 *
 * 这两组通道三个窗口共用：主窗口（托盘提示、设置里的快捷键）、遮罩窗口（capture.html）、
 * 钉图窗口（pin.html）。后两个入口只装这一层适配层，**不装 store、不 initState** ——
 * 装了就会与主窗口抢着写同一批 JSON。
 */

function noop(): void {}

export const eventsApi = {
  // ---------- 诊断 ----------
  // 渲染层未捕获异常转进 Rust 的 error.log：渲染层没有 stderr，正式版控制台之外一片空白。
  // guard 收敛成 Result、永不 reject —— 报异常的通道自己出异常就是死循环，调用方 void 掉即可。
  logError: (message: string, stack?: string) =>
    guard(invoke<null>('frontend_error', { message, stack }), '记渲染层异常失败'),

  // ---------- 事件订阅 ----------
  // 窗口状态来自 Tauri 事件；其余来自适配层内部的广播（见 events.ts），
  // 契约与 preload 版完全一致，组件不需要知道底下换了实现。
  onWindowState: (handler: (value: WindowState) => void) =>
    listen<WindowState>('window:state-changed', handler),
  onLog: (handler: Parameters<WorkbenchApi['onLog']>[0]) => events.subscribe('log', handler),
  onStatus: (handler: Parameters<WorkbenchApi['onStatus']>[0]) =>
    events.subscribe('status', handler),
  onTerminalOpen: (handler: Parameters<WorkbenchApi['onTerminalOpen']>[0]) =>
    events.subscribe('terminalOpen', handler),
  onClear: (handler: (event: { terminal: string }) => void) =>
    events.subscribe('clear', handler),
  onPmInstallLog: (handler: Parameters<WorkbenchApi['onPmInstallLog']>[0]) =>
    events.subscribe('pmInstallLog', handler),
  onProjectChanged: (handler: Parameters<WorkbenchApi['onProjectChanged']>[0]) =>
    events.subscribe('projectChanged', handler),
  /** 活跃度记了一笔（任何一种来源，见 workbench/activity.ts）：首页那张图据此重拉 */
  onActivityChanged: (handler: () => void) => events.subscribe('activityChanged', handler),
  onSettingsChanged: (handler: Parameters<WorkbenchApi['onSettingsChanged']>[0]) =>
    events.subscribe('settingsChanged', handler),
  /** 文件搜索后端的索引状态与呼出通知由适配层转成主窗口本地事件，再镜像给搜索窗 */
  onSearchStatus: (handler: Parameters<WorkbenchApi['onSearchStatus']>[0]) =>
    events.subscribe('searchStatus', handler),
  onSearchWindowShow: (handler: Parameters<WorkbenchApi['onSearchWindowShow']>[0]) =>
    events.subscribe('searchWindowShow', handler),
  onTheme: (handler: Parameters<WorkbenchApi['onTheme']>[0]) =>
    events.subscribe('theme', handler),

  onQuickApps: (handler: Parameters<WorkbenchApi['onQuickApps']>[0]) =>
    events.subscribe('quickApps', handler),

  /** 后台自动同步跑完一轮（见 token.ts 的 getTokenUsage）：Token 面板据此立刻重取 */
  onTokenSynced: (handler: () => void) => events.subscribe('tokenSynced', handler),

  /** 任意同步失败的信号（不传数据）：主窗口据此复查 OAuth 凭据是否失效 */
  onSyncFailed: (handler: () => void) => events.subscribe('syncFailed', handler),

  onQuitConfirm: (handler: Parameters<WorkbenchApi['onQuitConfirm']>[0]) =>
    events.subscribe('quitConfirm', handler),

  /** 邮件系统通知被点了（Rust 已唤出主窗口）：换页并打开那封信由 store 接手 */
  onMailNotifyClick: (handler: Parameters<WorkbenchApi['onMailNotifyClick']>[0]) =>
    events.subscribe('mailNotifyClick', handler),

  /** 后台监视每轮的收件箱未读摘要：导航栏邮箱角标据此计数（过滤在 store 里做） */
  onMailUnread: (handler: Parameters<WorkbenchApi['onMailUnread']>[0]) =>
    events.subscribe('mailUnread', handler),

  /** 把用户的选择回传后端：后端在另一个线程里等着它决定「停进程还是留着」 */
  respondQuitConfirm: (choice: Parameters<WorkbenchApi['respondQuitConfirm']>[0]) => {
    void invoke('resolve_quit_choice', { choice })
  },

  // ---------- 截图与钉图（见 docs/modules/screenshot.md） ----------
  //
  // 只给验证配方用（界面上没有入口，见 docs/modules/screenshot.md 的「验证」一节）
  beginCapture: () => guard(invoke<number>('capture_begin'), '开始截图失败'),
  // 把「按下热键到看见遮罩」压到两百毫秒级的就这一条：Rust 据此把遮罩窗口先建好，
  // 之后每场截图只是「塞帧 → 摆位置 → 显示」（见 docs/modules/screenshot.md）
  capturePrewarm: (enabled: boolean) =>
    guard(invoke<null>('capture_prewarm', { enabled }), '预建截图遮罩失败'),
  abortCapture: () => {
    void invoke('capture_abort')
    return Promise.resolve()
  },
  captureContext: () => guard(invoke<CaptureContext>('capture_context'), '取截图上下文失败'),
  // 原始 PNG 字节：命令返回 `ipc::Response`，Tauri 的二进制回包在 JS 这边是 ArrayBuffer
  captureFrame: () => guard(invoke<ArrayBuffer>('capture_frame'), '取不到这一帧截图'),
  // 遮罩里的 JS 报「这一场的帧已经画到画布上了」：Rust 等到每一块屏都报齐才显示遮罩 ——
  // 抢在帧前面显示就是先闪一块黑（见 docs/modules/screenshot.md 与 capture.rs 的 capture_show）
  showCapture: (id: number) => guard(invoke<null>('capture_show', { id }), '显示截图遮罩失败'),
  copyImage: (png: string) => guard(invoke<null>('capture_copy', { png }), '复制到剪贴板失败'),
  // 取色 / 取字的文本：走 Win32 的 CF_UNICODETEXT，不经 WebView 的异步剪贴板
  copyText: (text: string) => guard(invoke<null>('capture_copy_text', { text }), '复制到剪贴板失败'),
  // 没画标注时走这条：只给选区，由 Rust 从这一场缓存的原始帧里裁（省掉整圈 base64 往返）
  copyFrame: (rect: { x: number, y: number, width: number, height: number }) =>
    guard(invoke<null>('capture_copy_frame', rect), '复制到剪贴板失败'),
  // 取字：Windows 自带的 OCR，Rust 从缓帧里裁选区识别，遮罩不收（还要回去拖选）
  ocrRegion: (rect: { x: number, y: number, width: number, height: number }) =>
    guard(invoke<OcrLine[]>('capture_ocr', rect), '取字失败'),
  saveImage: (png: string, dir: string, name: string, unique: boolean) =>
    guard(invoke<string>('capture_save', { png, dir, name, unique }), '保存截图失败'),
  pinImage: (png: string, x: number, y: number, width: number, height: number, opacity: number) =>
    guard(invoke<PinRecord>('pin_create', { png, x, y, width, height, opacity }), '钉图失败'),
  // 没画标注时的快路径：只给选区与窗口几何，由 Rust 从这一场缓存的原始帧里裁（省掉整圈 base64）
  pinFrame: (
    rect: { x: number, y: number, width: number, height: number },
    x: number,
    y: number,
    width: number,
    height: number,
    opacity: number,
  ) => guard(invoke<PinRecord>('pin_create_frame', {
    rect,
    placement: {
      x,
      y,
      width,
      height,
      opacity,
    },
  }), '钉图失败'),
  // 池子里空闲的钉图窗拿到 null（等 pin:sync 叫醒）；有记住的图才回记录
  pinContext: () => guard(invoke<PinRecord | null>('pin_context'), '取钉图信息失败'),
  // 钉图窗口报「新图已经画好了」（`<img>` load / error 都报，Rust 等到它再显示窗口）
  // 返回真正的 invoke promise：IPC 失败要让调用方看见，不能 void 掉再回一个已兑现的 Promise
  // （Rust 那边等不到 ready 会白等 1 秒超时才显示窗口）
  pinReady: (id: string) => invoke('pin_ready', { id }),
  pinState: (patch: PinPatch) => guard(invoke<PinRecord>('pin_update', { patch }), '改钉图状态失败'),
  pinClose: () => {
    void invoke('pin_close')
    return Promise.resolve()
  },
  pinCloseAll: () => {
    void invoke('pin_close_all')
    return Promise.resolve()
  },
  pinCopy: () => guard(invoke<null>('pin_copy'), '复制到剪贴板失败'),
  pinSave: (dir: string, name: string, unique: boolean) =>
    guard(invoke<string>('pin_save', { dir, name, unique }), '保存钉图失败'),
  // 钉图窗口是池子复用的：Rust 分到这张图时定向推 pin:sync（null = 收工清空），
  // 系统拖动 / 缩放改了窗口几何后定向推 pin:geometry（只推给这一扇窗，多张钉图不串台）。
  // 订阅用 listenCurrent：只收发给本窗口的那条（默认 listen 是 Any 目标，会收全应用的）。
  onPinSync: (fn: (record: PinRecord | null) => void) =>
    listenCurrent<PinRecord | null>('pin:sync', fn),
  onPinGeometry: (fn: (geometry: PinGeometry) => void) =>
    listenCurrent<PinGeometry>('pin:geometry', fn),

  // ---------- 网速球（见 docs/modules/float-ball.md） ----------
  //
  // 角色与 capturePrewarm 一样：**值由渲染层推**，Rust 不去数据文件里读设置
  // （盘上那份在「刚加的字段还没写回盘」那一段是空的）。球窗口与主窗口共用这一层，
  // 它自己只装适配层、不装 store。
  ballApply: (visible: boolean) =>
    guard(invoke<null>('ball_apply', { visible }), '开悬浮球失败'),
  ballContext: () => guard(invoke<BallContext>('ball_context'), '取悬浮球状态失败'),
  ballPresent: (present: BallPresent) =>
    guard(invoke<BallContext>('ball_present', { present }), '切换悬浮球形态失败'),
  ballDrag: () => guard(invoke<BallContext>('ball_drag'), '拖动悬浮球失败'),
  ballOpenMain: () => {
    void invoke('ball_open_main')
    return Promise.resolve(ok(null))
  },
  netCounters: () => guard(invoke<NetCounters>('net_counters'), '取网速失败'),
  netProcessUsage: () =>
    guard(invoke<ProcessUsage>('net_process_usage'), '取程序流量排行失败'),

  applyHotkeys: () => guard(invoke<null>('apply_hotkeys', hotkeyArgs(state.settings())), '注册全局快捷键失败'),
  // 快捷面板（docs/modules/quick-panel.md）：热键 / 外部收起都经 Tauri 事件通知主窗口
  onQuickPanelToggle: (handler: () => void) => listen<unknown>('quick-panel:toggle', () => handler()),
  onQuickPanelClosed: (handler: () => void) => listen<unknown>('quick-panel:closed', () => handler()),
  asrConfigState: () => guard(invoke<AsrConfigState>('asr_config_state'), '读取语音识别配置失败'),
  asrToggle: () => guard(invoke<null>('asr_toggle'), '触发语音识别失败'),
  // 指示窗轮询用：invoke 请求-响应必达，不走事件 / eval（真机上两者都不可靠，踩过）
  asrLevel: () => invoke<number>('asr_level').catch(() => 0),
  asrIndicatorState: () => invoke<AsrIndicatorSnapshot>('asr_indicator_state').catch(() => ({
    level: 0,
    text: '',
    mode: 0,
    copied: false,
  })),
  onAsrText: (fn: (payload: { voiceId: string, text: string }) => void) => listen<{ voiceId: string, text: string }>('asr:text', fn),
  onAsrState: (fn: (payload: { recording: boolean }) => void) => listen<{ recording: boolean }>('asr:state', fn),
  onAsrDone: (fn: (payload: { text: string }) => void) => listen<{ text: string }>('asr:done', fn),
  onAsrError: (fn: (payload: { message: string }) => void) => listen<{ message: string }>('asr:error', fn),
  // 截图是在工作线程里抓的，失败没法就地报给谁：Rust 推一条事件过来，
  // 主窗口弹提示（那时界面多半藏在托盘里 / 根本没显示）
  onCaptureFailed: (fn: (message: string) => void) => listen<string>('capture:failed', fn),
  // 跟当前这场会话对一次：开场与收工各推一条（开场带这一场的编号，收工带 null）。
  // 遮罩窗口是**跨场复用**的（预建、藏起来），显示 / 隐藏它不会让里面的 JS 重新开场，
  // 两边都靠这一条（见 docs/modules/screenshot.md）。用 listenReady：遮罩要先挂上订阅、
  // 再补问一次当前有没有会话，顺序反了会漏掉中间那一条
  onCaptureSync: (fn: (id: number | null) => void) => listenReady<number | null>('capture:sync', fn),

  // 尚未有人推的一个：首页布局（本地改动的推送方还没补）
  onThemeConfig: () => noop,
} as Partial<WorkbenchApi>
