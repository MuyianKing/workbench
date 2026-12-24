/* eslint-disable no-console -- viewer 页面的 console 日志整体转发到本机 Rust 日志 */
/**
 * 控制端 viewer 窗口（remote-viewer.html）的入口：给上游 viewer.js / rtc-common.js 垫一层
 * `window.ppdesk` 桥（经 Tauri 的 `remote_*` 命令与当前窗口事件），业务代码原样复用。
 *
 * 这个窗口只装适配层，不装主界面那套 store（它是独立的 JS 上下文）。
 */
import type { RemoteClipPrepare, RemoteClipProbe, RemoteDropResult, RemotePickedFile, RemoteViewerSession } from '@/types'
/** 原生控制端垫片：收到 {kind:'offer', native:true} 时替换 window.RTCPeerConnection（上游脚本，eslint 排除） */
// @ts-expect-error 上游普通脚本，无类型声明
import { createNativeShim } from './native-shim.js'
import './viewer.css'

interface TauriGlobal {
  core?: {
    invoke: (
      command: string,
      args?: Record<string, unknown> | Uint8Array,
      options?: { headers?: Record<string, string> },
    ) => Promise<unknown>
  }
  event?: { listen: (event: string, handler: (event: { payload: unknown }) => void) => Promise<() => void> }
  webviewWindow?: {
    getCurrentWebviewWindow?: () => {
      listen: (event: string, handler: (event: { payload: unknown }) => void) => Promise<() => void>
    }
  }
}

/** 系统拖放事件（Tauri 窗口级，位置为物理像素） */
interface DragDropPayload {
  paths?: string[]
  position?: { x: number, y: number }
}

type ViewerDragDrop
  = | { kind: 'enter' | 'over', paths?: string[], position?: { x: number, y: number } }
    | { kind: 'drop', paths: string[], position?: { x: number, y: number } }
    | { kind: 'leave' }

const T = (window as unknown as { __TAURI__?: TauriGlobal }).__TAURI__

function call<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  if (!T?.core?.invoke)
    return Promise.reject(new Error('Tauri 运行时不可用'))
  return T.core.invoke(cmd, args ?? {}) as Promise<T>
}

/** 只发这一段字节：subarray 可能共享底层大缓冲，交给 Tauri 前先裁出来 */
function exactBytes(bytes: Uint8Array): Uint8Array {
  return bytes.byteOffset === 0 && bytes.byteLength === bytes.buffer.byteLength
    ? bytes
    : bytes.slice()
}

/** 原始字节请求体（Tauri 的二进制 IPC：第二个参数是 Uint8Array，附带 headers） */
function callRaw<T>(cmd: string, body: Uint8Array, headers: Record<string, string>): Promise<T> {
  if (!T?.core?.invoke)
    return Promise.reject(new Error('Tauri 运行时不可用'))
  return T.core.invoke(cmd, exactBytes(body), { headers }) as Promise<T>
}

function fire(cmd: string, args?: Record<string, unknown>): void {
  call(cmd, args).catch((e: unknown) => {
    console.warn(`[remote-viewer] ${cmd} 失败`, e)
  })
}

/** 原生控制端：answer / ice 由 Rust 直接发给对方，垫片产生的空 SDP 不转发 */
function isNativeSignal(data: unknown): boolean {
  if (!data || typeof data !== 'object')
    return false
  const kind = (data as { kind?: unknown }).kind
  return kind === 'answer' || kind === 'ice'
}

/** offer 只带 native=true（Rust 原生管线建好连接）；没有 WebView 回退，普通 SDP offer 不再出现 */
function isOfferSignal(data: unknown): boolean {
  return !!data && typeof data === 'object' && (data as { kind?: unknown }).kind === 'offer'
}

/** 只收发给本窗口的事件；返回同步取消函数（与上游 preload 同形） */
function subscribe(event: string, cb: (payload: unknown) => void, onReady?: () => void): () => void {
  if (typeof cb !== 'function')
    return () => {}
  let cancelled = false
  let unlisten: (() => void) | null = null
  const win = T?.webviewWindow?.getCurrentWebviewWindow?.()
  const registered = win?.listen
    ? win.listen(event, ({ payload }) => cb(payload))
    : T?.event?.listen(event, ({ payload }) => cb(payload))
  registered
    ?.then((u) => {
      if (cancelled) {
        u()
      }
      else {
        unlisten = u
        onReady?.()
      }
    })
    .catch((e: unknown) => {
      console.warn(`[remote-viewer] 订阅 ${event} 失败`, e)
    })
  return () => {
    cancelled = true
    unlisten?.()
    unlisten = null
  }
}

function setupBridge(): void {
  // 原生控制端垫片：画面由 Rust 硬解 + D3D11 画在透明 WebView2 下面，viewer.js 不用改。
  const nativeShim = createNativeShim({
    call,
    fire,
    subscribe,
    error: (msg: string, e?: unknown) => console.warn(msg, e),
    platform: 'win',
  })
  const api = {
    platform: 'win',
    appName: 'Workbench',
    getSession: () => call<RemoteViewerSession>('remote_viewer_get_session'),
    submitCode: (code: string, remember: boolean) => {
      fire('remote_viewer_submit_code', { code, remember: remember === true })
    },
    sendSignal: (data: unknown) => {
      // 原生控制端：answer / ice 由 Rust 直接发，垫片产生的空 SDP 不发给对方
      if (nativeShim.active() && isNativeSignal(data))
        return
      fire('remote_session_send_signal', { v: data })
    },
    // 先注册监听再通知 Rust 开始投递（订阅前收到的 challenge 等会排队补发）
    onSignal: (cb: (data: unknown) => void) => subscribe('remote:signal', (payload) => {
      // offer 带 native=true 时切到原生垫片（没有 WebView 回退，普通 offer 不再出现）
      if (isOfferSignal(payload))
        nativeShim.select((payload as { native?: boolean }).native === true)
      cb(payload)
    }, () => {
      fire('remote_session_subscribe')
    }),
    close: (reason?: string) => {
      fire('remote_viewer_close', {
        reason: typeof reason === 'string'
          ? reason
          : 'closed',
      })
    },
    // 对方正常结束（对方断开）时也关窗回到主界面并提示（与自己点「断开」一致）
    backToMainOnEnd: true,
    ended: (reason?: string) => {
      fire('remote_viewer_ended', {
        reason: typeof reason === 'string'
          ? reason
          : 'closed',
      })
    },
    setCaptureKeys: (v: boolean) => {
      fire('remote_viewer_set_capture_keys', { v: !!v })
    },
    setTitle: (title: string) => {
      fire('remote_viewer_set_title', {
        title: String(title),
      })
    },
    readClipboard: () => call<string>('remote_clip_read'),
    writeClipboard: (text: string) => call<void>('remote_clip_write', {
      text: String(text),
    }),
    // 剪贴板图片 / 文件同步：探测当前剪贴板、按 bid 拍一批、按范围读字节（发方向）；
    // 收方向把收到的分片写进暂存（二进制请求体 + headers），整批齐了再放进系统剪贴板
    clipProbe: () => call<RemoteClipProbe>('remote_clip_probe'),
    clipPrepare: () => call<RemoteClipPrepare>('remote_clip_prepare'),
    clipReadRange: (bid: string, index: number, offset: number, len: number) => call<ArrayBuffer>('remote_clip_read_range', {
      bid: String(bid),
      index: Math.max(0, Math.floor(Number(index) || 0)),
      offset: Math.max(0, Math.floor(Number(offset) || 0)),
      len: Math.max(0, Math.floor(Number(len) || 0)),
    }),
    clipPut: (bid: string, index: number, offset: number, bytes: Uint8Array) => callRaw<void>('remote_clip_put', bytes, {
      'ppdesk-bid': String(bid),
      'ppdesk-index': String(Math.max(0, Math.floor(Number(index) || 0))),
      'ppdesk-offset': String(Math.max(0, Math.floor(Number(offset) || 0))),
    }),
    // 被控端发来的普通文件（hfile-*）：流式落盘到本机下载目录，按文件 id 维护句柄
    fileRecvStart: (id: string, name: string, size: number) => call<void>('remote_viewer_recv_start', {
      id: String(id),
      name: String(name),
      size: Math.max(0, Math.floor(Number(size) || 0)),
    }),
    fileRecvWrite: (id: string, bytes: Uint8Array) => callRaw<number>('remote_viewer_recv_write', bytes, {
      'ppdesk-id': String(id),
    }),
    fileRecvFinish: (id: string) => call<string>('remote_viewer_recv_finish', {
      id: String(id),
    }),
    fileRecvCancel: (id: string) => call<void>('remote_viewer_recv_cancel', {
      id: String(id),
    }),
    revealReceived: (id: string) => call<void>('remote_viewer_recv_reveal', {
      id: String(id),
    }),
    clipApply: (bid: string, kind: string, names: string[]) => call<number>('remote_clip_apply', {
      bid: String(bid),
      kind: String(kind),
      names: (names || []).map(String),
    }),
    setFullScreen: (v: boolean) => {
      fire('remote_viewer_set_full_screen', { v: !!v })
    },
    isFullScreen: () => call<boolean>('remote_viewer_is_full_screen'),
    onWindowFocus: (cb: (focused: boolean) => void) => subscribe('remote:focus', cb as (payload: unknown) => void),
    rememberDevice: (dev: unknown) => {
      if (dev && typeof dev === 'object')
        fire('remote_viewer_remember', { device: dev })
    },
    // 发送文件：选择框与按范围读字节都由 Rust 做（提权运行下 WebView2 自己的 <input type=file> 不弹框）
    pickFiles: () => call<RemotePickedFile[]>('remote_viewer_pick_files'),
    dropFiles: (paths: string[]) => call<RemoteDropResult>('remote_viewer_drop_files', {
      paths: (paths || []).map(String),
    }),
    readPickedFile: (id: string, offset: number, len: number) => call<ArrayBuffer>('remote_viewer_read_file', {
      id: String(id),
      offset: Math.max(0, Math.floor(Number(offset) || 0)),
      len: Math.max(0, Math.floor(Number(len) || 0)),
    }),
    // Tauri 默认接管了窗口拖放（WebView2 外部拖放被关掉），文件拖进来走这里而不是 DOM drop
    onDragDrop: (cb: (ev: ViewerDragDrop) => void) => {
      if (typeof cb !== 'function')
        return () => {}
      const payloadOf = (p: unknown): DragDropPayload =>
        p && typeof p === 'object'
          ? (p as DragDropPayload)
          : {}
      const unsubs = [
        subscribe('tauri://drag-enter', p => cb({
          kind: 'enter',
          ...payloadOf(p),
        })),
        subscribe('tauri://drag-over', p => cb({
          kind: 'over',
          ...payloadOf(p),
        })),
        subscribe('tauri://drag-drop', p => cb({
          kind: 'drop',
          ...payloadOf(p),
          paths: payloadOf(p).paths ?? [],
        })),
        subscribe('tauri://drag-leave', () => cb({ kind: 'leave' })),
      ]
      return () => unsubs.forEach(u => u())
    },
    // WebView 里拿不到本地路径；rtc-common.js 用 File.slice().arrayBuffer() 读文件，不需要路径
    getPathForFile: () => '',
  }
  Object.freeze(api)
  ;(window as unknown as { ppdesk?: unknown }).ppdesk = api
}

/**
 * 把 viewer 页面的 console 日志（含每 10 秒一行的 [视频] 统计、ICE 排障事件、错误）转发到
 * 本机 Rust 日志 `data/remote/logs/ppdesk.log`，排查卡顿/断线时直接看本机文件，不用去被控端拿日志。
 * `[视频]` 行同时带被控端回报的抓屏 fps / 编码 fps / 编码器 / 发送延迟（host-stats）。
 */
function installLogForward(): void {
  const native = {
    log: console.log.bind(console),
    info: console.info.bind(console),
    warn: console.warn.bind(console),
    error: console.error.bind(console),
  }
  const serialize = (arg: unknown): string => {
    if (typeof arg === 'string')
      return arg
    if (arg instanceof Error)
      return arg.stack ?? arg.message
    if (typeof arg === 'object' && arg !== null) {
      try {
        return JSON.stringify(arg)
      }
      catch {
        return String(arg)
      }
    }
    return String(arg)
  }
  const forward = (level: string, args: unknown[]): void => {
    try {
      const msg = args.map(serialize).join(' ')
      call('remote_log_page', { level, msg }).catch(() => {})
    }
    catch {
      // 日志转发失败不能影响页面
    }
  }
  for (const level of ['log', 'info', 'warn', 'error'] as const) {
    console[level] = (...args: unknown[]): void => {
      native[level](...args)
      forward(level, args)
    }
  }
  window.addEventListener('error', (event) => {
    forward('error', ['pageerror', event.message, `${event.filename}:${event.lineno}`])
  })
  window.addEventListener('unhandledrejection', (event) => {
    const reason = event.reason
    forward('error', [
      'unhandledrejection',
      reason instanceof Error
        ? reason.message
        : String(reason),
    ])
  })
}

async function start(): Promise<void> {
  installLogForward()
  // 上游 i18n.js 读这个对象决定界面文字（只带中文，英文词典没带）
  ;(window as unknown as { __PPDESK_BOOT__?: unknown }).__PPDESK_BOOT__ = Object.freeze({
    kind: 'viewer',
    platform: 'win',
    appName: 'Workbench',
    lang: 'zh-CN',
  })
  // 上游是普通脚本，没有类型声明；这三份原样复用，不在 TS 里重复声明
  // @ts-expect-error 上游普通脚本
  await import('./i18n.js')
  // @ts-expect-error 上游普通脚本
  await import('./rtc-common.js')
  setupBridge()
  // @ts-expect-error 上游普通脚本
  await import('./viewer.js')
}

void start()
