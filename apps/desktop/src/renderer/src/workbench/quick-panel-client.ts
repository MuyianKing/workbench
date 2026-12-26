import type { WorkbenchApi } from '@/types'
import { emitEvent, listenReady } from './bridge'

/**
 * 快捷面板独立窗口侧的「工作台 RPC 代理客户端」。
 *
 * 面板窗口有自己的 JS 上下文，不能直接用主窗口的适配层 / state.ts（各写各的会互相覆盖落盘数据）。
 * 这里把 `window.workbench` 换成一个代理对象：
 * - 普通方法一律经 Tauri 事件发给主窗口的 `quick-panel-host`，由主窗口用真正的适配层执行并回包；
 * - `onXxx` 事件订阅在本地登记，主窗口每有一条本地广播（`events.emit`）都会镜像转发过来；
 * - 主窗口装好服务会发 `quick-panel:host-ready`；面板启动时定时发 `quick-panel:hello` 保证握手不丢。
 *
 * 这样面板只是「另一扇画卡片的窗」：读写都走主窗口那条唯一路径，主窗口本身完全不受影响。
 */

const RPC_REQUEST = 'quick-panel:rpc-request'
const RPC_RESPONSE = 'quick-panel:rpc-response'
const PANEL_EVENT = 'quick-panel:event'
const HELLO = 'quick-panel:hello'
const HOST_READY = 'quick-panel:host-ready'

/** `onXxx` 方法 → 主窗口 `events.emit` 里的事件名（与 api-events.ts 的订阅一一对应） */
const EVENT_METHODS: Record<string, string> = {
  onSettingsChanged: 'settingsChanged',
  onTheme: 'theme',
  onThemeConfig: 'themeConfig',
  onPmInstallLog: 'pmInstallLog',
  onLog: 'log',
  onStatus: 'status',
  onTerminalOpen: 'terminalOpen',
  onClear: 'clear',
  onProjectChanged: 'projectChanged',
  onQuickApps: 'quickApps',
  onActivityChanged: 'activityChanged',
  onTokenSynced: 'tokenSynced',
  onSyncFailed: 'syncFailed',
  onMailNotifyClick: 'mailNotifyClick',
  onMailUnread: 'mailUnread',
  onQuitConfirm: 'quitConfirm',
}

interface RpcResponse {
  id: number
  ok: boolean
  result?: unknown
  error?: string
}

type EventHandler = (payload: unknown) => void

/** 把 panel 的 `window.workbench` 装成 RPC 代理；挂载应用前调用一次 */
export async function installQuickPanelWorkbench(): Promise<void> {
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

  const offEvent = await listenReady<{ name: string, payload: unknown }>(PANEL_EVENT, (mirrored) => {
    const group = handlers.get(mirrored.name)
    if (!group)
      return
    for (const handler of [...group]) handler(mirrored.payload)
  })

  const offReady = await listenReady<unknown>(HOST_READY, () => markReady())

  // 页面卸载时兜底清理（正常不卸载）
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

  // 主窗口可能先于 / 晚于这扇窗装好代理服务：定时喊 hello，直到收到 host-ready
  const helloTimer = setInterval(() => {
    if (hostReady) {
      clearInterval(helloTimer)
      return
    }
    void emitEvent(HELLO, {})
  }, 100)
  void emitEvent(HELLO, {})
}
