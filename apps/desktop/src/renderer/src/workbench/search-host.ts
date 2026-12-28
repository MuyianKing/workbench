import { emitEvent, errorText, listenReady } from './bridge'
import { emit, onAnyEmit } from './events'

/**
 * 主窗口侧的「工作台 RPC 代理服务」（给独立文件搜索窗用）。
 *
 * 与快捷面板同一条规矩：搜索窗有自己的 JS 上下文，不装 store、不 initState。
 * 它把 `window.workbench.*` 经 Tauri 事件发到这里，由主窗口用真正的适配层执行并回包；
 * 主窗口本地广播的 `events.emit` 也镜像一份给搜索窗，主窗口始终是唯一写者。
 */

const RPC_REQUEST = 'search:rpc-request'
const RPC_RESPONSE = 'search:rpc-response'
const SEARCH_EVENT = 'search:event'
const HELLO = 'search:hello'
const HOST_READY = 'search:host-ready'

interface RpcRequest {
  id: number
  method: string
  args?: unknown[]
}

let searchOpen = false

/** 搜索窗开着时才镜像事件（关着时省掉高频转发）；由 Rust 的 show/hide 时主窗口收到的通知切换 */
export function setSearchHostOpen(open: boolean): void {
  searchOpen = open
}

async function handleRequest(request: RpcRequest): Promise<void> {
  const { id, method, args = [] } = request
  try {
    const api = window.workbench as unknown as Record<string, unknown>
    const target = api[method]
    if (typeof target !== 'function')
      throw new TypeError(`工作台没有通道 ${method}`)
    const result = await (target as (...arg: unknown[]) => unknown).apply(window.workbench, args)
    if (method === 'updateSettings' && result && typeof result === 'object' && (result as { ok?: boolean }).ok)
      emit('settingsChanged', (result as { data?: unknown }).data)
    if (method === 'updateSettings' && result && typeof result === 'object' && (result as { ok?: boolean }).ok)
      emit('settingsChanged', (result as { data?: unknown }).data)
    void emitEvent(RPC_RESPONSE, { id, ok: true, result })
    if (method === 'searchWindowHide')
      setSearchHostOpen(false)
  }
  catch (error) {
    void emitEvent(RPC_RESPONSE, {
      id,
      ok: false,
      error: errorText(error, '工作台调用失败'),
    })
  }
}

/** 装好代理服务：监听请求、镜像本地事件、回应 hello 握手。 */
export function installSearchHost(): () => void {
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
      if (!searchOpen)
        return
      void emitEvent(SEARCH_EVENT, { name, payload })
    })
    offs.push(offMirror)

    // 热键呼出走 Rust 广播，先镜像给搜索窗再置开关（此时 searchOpen 还是 false）
    const offShow = await listenReady<unknown>('file-search:show', () => {
      void emitEvent(SEARCH_EVENT, { name: 'searchWindowShow', payload: null }).then(() => {
        setSearchHostOpen(true)
      })
    })
    if (disposed) {
      offShow()
      return
    }
    offs.push(offShow)

    void emitEvent(HOST_READY, {})
  })()

  return () => {
    disposed = true
    for (const off of offs.splice(0))
      off()
  }
}
