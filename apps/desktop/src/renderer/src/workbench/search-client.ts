import type { WorkbenchApi } from '@/types'
import { emitEvent, listenReady } from './bridge'

/**
 * 文件搜索独立窗口侧的「工作台 RPC 代理客户端」。
 *
 * 与 `quick-panel-client.ts` 同一套模式：搜索窗有自己的 JS 上下文，不装 store / 不 initState，
 * 所有 `window.workbench` 调用经 Tauri 事件转给主窗口真实适配层执行；`onXxx` 订阅在本地
 * 登记，主窗口本地广播镜像过来。主窗口是唯一写者。
 */

const RPC_REQUEST = 'search:rpc-request'
const RPC_RESPONSE = 'search:rpc-response'
const SEARCH_EVENT = 'search:event'
const HELLO = 'search:hello'
const HOST_READY = 'search:host-ready'

const EVENT_METHODS: Record<string, string> = {
  onSettingsChanged: 'settingsChanged',
  onSearchStatus: 'searchStatus',
  onSearchWindowShow: 'searchWindowShow',
}

interface RpcResponse {
  id: number
  ok: boolean
  result?: unknown
  error?: string
}

type EventHandler = (payload: unknown) => void

export async function installSearchWorkbench(): Promise<void> {
  const pending = new Map<number, (value: unknown) => void>()
  const handlers = new Map<string, Set<EventHandler>>()
  let hostReady = false
  let markReady: () => void = () => {}
  const ready = new Promise<void>((resolve) => {
    markReady = () => {
      if (hostReady)
        return
      hostReady = true
      resolve()
    }
  })

  const offResponse = await listenReady<RpcResponse>(RPC_RESPONSE, (response) => {
    const resolve = pending.get(response.id)
    if (!resolve)
      return
    pending.delete(response.id)
    resolve(response.ok
      ? response.result
      : { ok: false, error: response.error ?? '工作台调用失败' })
  })

  const offEvent = await listenReady<{ name: string, payload: unknown }>(SEARCH_EVENT, (mirrored) => {
    const group = handlers.get(mirrored.name)
    if (!group)
      return
    for (const handler of [...group]) handler(mirrored.payload)
  })

  const offReady = await listenReady<unknown>(HOST_READY, () => markReady())

  window.addEventListener('beforeunload', () => {
    offResponse()
    offEvent()
    offReady()
  }, { once: true })

  let seq = 0
  function rpc(method: string, args: unknown[]): Promise<unknown> {
    return new Promise((resolve) => {
      const id = ++seq
      pending.set(id, resolve)
      void ready.then(() => emitEvent(RPC_REQUEST, { id, method, args }))
    })
  }

  const proxy = new Proxy({}, {
    get(_target, property) {
      if (typeof property !== 'string')
        return undefined
      if (EVENT_METHODS[property] || property.startsWith('on')) {
        const eventName = EVENT_METHODS[property] ?? property
        return (handler: EventHandler) => {
          let group = handlers.get(eventName)
          if (!group) {
            group = new Set()
            handlers.set(eventName, group)
          }
          group.add(handler)
          return () => {
            group?.delete(handler)
          }
        }
      }
      return (...args: unknown[]) => rpc(property, args)
    },
  })
  window.workbench = proxy as unknown as WorkbenchApi

  const helloTimer = setInterval(() => {
    if (hostReady) {
      clearInterval(helloTimer)
      return
    }
    void emitEvent(HELLO, {})
  }, 100)
  void emitEvent(HELLO, {})
}
