import { emitEvent, errorText, listenReady } from './bridge'
import { emit, onAnyEmit } from './events'

/**
 * 主窗口侧的「工作台 RPC 代理服务」（给独立的快捷面板窗口用）。
 *
 * 快捷面板是一扇独立 WebView 窗口，有自己的 JS 上下文，不能直接共享主窗口的 Pinia store / state.ts
 * （两个上下文各持一份数据会互相覆盖落盘）。所以面板窗口不自己写盘：它把 `window.workbench.*`
 * 的调用经 Tauri 事件发到这里，由主窗口用真正的适配层执行，再把结果回过去；
 * 主窗口本地广播的 `events.emit` 也镜像一份给面板（面板里的 store 就能跟着更新）。
 * 这样主窗口始终是唯一写者，两边也都能看到最新状态，数据文件不会被抢写。
 */

const RPC_REQUEST = 'quick-panel:rpc-request'
const RPC_RESPONSE = 'quick-panel:rpc-response'
const PANEL_EVENT = 'quick-panel:event'
const HELLO = 'quick-panel:hello'
const HOST_READY = 'quick-panel:host-ready'

interface RpcRequest {
  id: number
  method: string
  args?: unknown[]
}

let panelOpen = false

/** 面板开着时才镜像事件（关着时省掉高频日志 / 状态转发） */
export function setQuickPanelHostOpen(open: boolean): void {
  panelOpen = open
}

async function handleRequest(request: RpcRequest): Promise<void> {
  const { id, method, args = [] } = request
  try {
    const api = window.workbench as unknown as Record<string, unknown>
    const target = api[method]
    if (typeof target !== 'function')
      throw new TypeError(`工作台没有通道 ${method}`)
    const result = await (target as (...arg: unknown[]) => unknown).apply(window.workbench, args)

    // 适配层的 updateSettings 本身不广播事件（调用方各自读返回值）；面板改了设置（如拖宽落盘
    // quickPanelWidth）时补一条广播，主窗口与面板的 settings store 都能同步到。
    if (method === 'updateSettings' && result && typeof result === 'object' && (result as { ok?: boolean }).ok)
      emit('settingsChanged', (result as { data?: unknown }).data)
    // updateThemeConfig 的适配层只广播 settingsChanged；布局本体（themeConfig）补发一条给面板 / 主窗口
    if (method === 'updateThemeConfig' && result && typeof result === 'object' && (result as { ok?: boolean }).ok)
      emit('themeConfig', (result as { data?: unknown }).data)

    void emitEvent(RPC_RESPONSE, { id, ok: true, result })
  }
  catch (error) {
    void emitEvent(RPC_RESPONSE, {
      id,
      ok: false,
      error: errorText(error, '工作台调用失败'),
    })
  }
}

/**
 * 装好代理服务：监听请求、镜像本地事件、回应 hello 握手。
 * 返回卸载函数（主窗口进程不重装，留给测试 / 热重载用）。
 */
export function installQuickPanelHost(): () => void {
  let disposed = false
  const offs: Array<() => void> = []

  void (async () => {
    const offRequest = await listenReady<RpcRequest>(RPC_REQUEST, (request) => {
      void handleRequest(request)
    })
    if (disposed) {
      offRequest()
      return
    }
    offs.push(offRequest)

    const offHello = await listenReady<unknown>(HELLO, () => {
      void emitEvent(HOST_READY, {})
    })
    if (disposed) {
      offHello()
      return
    }
    offs.push(offHello)

    const offMirror = onAnyEmit((name, payload) => {
      if (!panelOpen)
        return
      void emitEvent(PANEL_EVENT, { name, payload })
    })
    offs.push(offMirror)

    // 给已经先加载好、正等握手的面板窗口
    void emitEvent(HOST_READY, {})
  })()

  return () => {
    disposed = true
    for (const off of offs.splice(0))
      off()
  }
}
