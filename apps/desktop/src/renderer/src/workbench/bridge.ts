import type { Result } from '@/types'
/**
 * 渲染层与 Tauri 后端之间的桥。
 *
 * 三条约定：
 *  1. 前端只认 `window.workbench` 这个契约，不认识 Tauri 命令名 —— 名字映射收敛在这里；
 *  2. 全部经 `__TAURI__` / `__TAURI_INTERNALS__`，不引 npm 依赖（tauri.conf.json 里开了 withGlobalTauri）；
 *  3. 可能失败的调用经 `guard` 收敛成 `Result`，形状与主进程版一致。
 *
 * 「通道有没有实现」不在这里兜底：缺通道是装配时的编译错误（见 index.ts 的 MissingChannels）。
 */
import { fail, ok } from '@workbench/core'
import { emit } from './events'

/** 同步失败时发一个信号（不传业务数据）：主窗口据此复查 OAuth 凭据是否失效 */
export function notifySyncFailure(): void {
  emit('syncFailed', null)
}

/** Tauri 注入到 window 上的全局对象（withGlobalTauri） */
interface TauriGlobalApi {
  core?: {
    invoke: (command: string, args?: Record<string, unknown>) => Promise<unknown>
    /** 磁盘路径 → webview 能直接加载的 asset URL（scheme 各平台不同，别自己拼） */
    convertFileSrc?: (path: string) => string
  }
  event?: {
    listen: <T>(event: string, handler: (event: { payload: T }) => void) => Promise<() => void>
    emit?: (event: string, payload?: unknown) => Promise<void>
  }
  webviewWindow?: {
    getCurrentWebviewWindow?: () => {
      label?: string
      listen: <T>(event: string, handler: (event: { payload: T }) => void) => Promise<() => void>
    }
  }
}

declare global {
  interface Window {
    __TAURI__?: TauriGlobalApi
    __TAURI_INTERNALS__?: {
      invoke: (command: string, args?: Record<string, unknown>) => Promise<unknown>
    }
    /** 主进程在页面加载前注入的首屏快照（见 src-tauri/src/main.rs 的 bootstrap_script） */
    __WB_BOOTSTRAP__?: unknown
  }
}

/** 当前是否跑在 Tauri 里。不是的话说明还在浏览器预览里，适配层不接管。 */
export function hasTauri(): boolean {
  return Boolean(window.__TAURI__?.core?.invoke ?? window.__TAURI_INTERNALS__?.invoke)
}

export function invoke<T>(command: string, args?: Record<string, unknown>): Promise<T> {
  // 必须带上 this 调用：Tauri 注入的 invoke 是挂在 core 上的方法，
  // 摘下来单独引用（const f = core.invoke; f(...)）会丢掉绑定 —— 表现出来就是
  // 「无参数的调用正常、带参数的调用到不了 Rust」这种很迷惑的形态。
  const core = window.__TAURI__?.core
  if (core)
    return core.invoke(command, args) as Promise<T>

  const internals = window.__TAURI_INTERNALS__
  if (internals)
    return internals.invoke(command, args) as Promise<T>

  return Promise.reject(new Error(`Tauri 运行时不可用，无法调用 ${command}`))
}

/**
 * 磁盘路径 → webview 能直接加载的 asset URL（工作区背景图走这条路，见适配层的 loadBackground）。
 *
 * 转换交给 Tauri 的 convertFileSrc：asset 协议的 scheme 与转义规则各平台不一样，自己拼迟早出错。
 * 同样要带上 this 调用（理由见上面 invoke 那条注释）。拿不到它就说明不在 Tauri 里，抛错交给调用方。
 *
 * 注意能力边界：asset 协议只认 Rust 侧显式授权过的文件（见 commands.rs 的 allow_background），
 * 这里能拼出 URL 不代表 webview 读得到。
 */
export function assetUrl(path: string): string {
  const core = window.__TAURI__?.core
  if (!core?.convertFileSrc)
    throw new Error('Tauri 运行时不可用，无法加载本地文件')

  return core.convertFileSrc(path)
}

/**
 * 订阅后端事件，返回取消订阅函数。
 * 与 preload 版的 subscribe 同形，调用方（组件）不需要知道底下是 ipcRenderer 还是 Tauri event。
 */
export function listen<T>(event: string, handler: (payload: T) => void): () => void {
  let dispose: (() => void) | null = null
  let cancelled = false

  void window.__TAURI__?.event
    ?.listen<T>(event, ({ payload }) => handler(payload))
    .then((unlisten) => {
      if (cancelled)
        unlisten()
      else dispose = unlisten
    })

  return () => {
    cancelled = true
    dispose?.()
  }
}

/** 广播一条 Tauri 事件（快捷面板与主窗口的 RPC / 事件镜像用）；没有运行时是空操作 */
export function emitEvent(event: string, payload?: unknown): Promise<void> {
  const api = window.__TAURI__?.event
  if (!api?.emit)
    return Promise.resolve()
  return api.emit(event, payload).catch((error) => {
    console.warn(`[workbench] emit ${event} 失败`, error)
  })
}

/**
 * 与 `listen` 同一件事，但**等它真的挂上**再给出取消函数。
 *
 * `listen` 是同步返回、异步挂上的：需要「先订阅、再补问一次当前状态」这种顺序时，
 * 用它就不成立了 —— 那一次补问可能落在订阅生效之前，而中间漏掉的事件再也回不来
 * （截图遮罩的开场就是这样，见 capture.html 的 CaptureApp）。
 */
export function listenReady<T>(event: string, handler: (payload: T) => void): Promise<() => void> {
  const registered = window.__TAURI__?.event?.listen<T>(event, ({ payload }) => handler(payload))
  return registered ?? Promise.resolve(() => {})
}

/**
 * 只订阅**推给当前这一扇窗**的事件，等订阅真的挂上再返回取消函数。
 *
 * 与 `listenReady` 的区别在 Tauri 的事件目标：`event.listen` 默认挂在 `Any` 上，
 * 谁广播的都收（全应用都算）；要只收发给自己的那条（多扇钉图窗各用各的），
 * 得用当前 `WebviewWindow` 的 `listen`（目标就是这扇窗的标签），
 * Rust 侧相应走 `emit_to(EventTarget::webview_window(label))`。
 */
export function listenCurrent<T>(event: string, handler: (payload: T) => void): Promise<() => void> {
  const current = window.__TAURI__?.webviewWindow?.getCurrentWebviewWindow?.()
  if (current?.listen) {
    return current
      .listen<T>(event, ({ payload }) => handler(payload))
      .catch(() => () => {})
  }
  // 浏览器预览 / 非 Tauri 环境：没有事件可收
  return Promise.resolve(() => {})
}

/**
 * 把可能失败的异步动作收敛成 `Result` —— 与主进程版一样的返回形状，渲染层判断逻辑不变。
 *
 * 不复用 packages/core/src/result.ts 的 `toResult` 是因为这一层的失败值来自 Rust：
 * 命令返回 `Err(String)` 时 Tauri 直接用那个字符串 reject，所以 `error` 往往不是 Error 实例，
 * 取 `.message` 会得到 undefined；这里必须同时兼容字符串与 Error。
 */
export async function guard<T>(task: Promise<T>, fallback: string): Promise<Result<T>> {
  try {
    return ok(await task)
  }
  catch (error) {
    let message = fallback
    if (error instanceof Error)
      message = error.message
    else if (typeof error === 'string' && error.trim())
      message = error

    // 同步类命令失败时发一个信号（不传业务数据）：主窗口据此复查 OAuth 凭据是否失效。
    // 只认 git 失败文案，避免任何无关 IPC 报错都去查一次凭据。
    if (message.includes('git ') || message.includes('同步'))
      notifySyncFailure()
    return fail(message)
  }
}

/**
 * 把捕获到的失败值变成给人看的一句话 —— `guard` 的伴生函数,给不走 `guard` 的
 * try/catch 调用点用。语义与它一致:命令返回 `Err(String)` 时 Tauri 直接拿那个字符串
 * reject,所以字符串先取;渲染层自己抛的 Error 取 message;两者都拿不到就落
 * 调用方给的兜底文案。以前这段判断在各个适配模块里各写一份(还有两种顺序,
 * 「Error 优先」的那几份会把 Rust 的原文吞成泛化文案),现在收敛在这里。
 */
export function errorText(error: unknown, fallback: string): string {
  if (typeof error === 'string' && error.trim())
    return error
  if (error instanceof Error && error.message)
    return error.message
  return fallback
}
