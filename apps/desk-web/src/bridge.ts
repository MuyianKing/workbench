/**
 * 给上游 `viewer.js` 垫的 `window.ppdesk`（ED）桥：浏览器版的宿主能力。
 *
 * 只实现 viewer.js / rtc-common.js 实际会调用的方法；图片 / 文件剪贴板（clipProbe 等）和拖拽不提供，
 * viewer.js 对这些能力做了 typeof 判断，会自动降级。
 */

import type { RemoteSession, ViewerSessionInfo } from './session'

interface PendingFile {
  name: string
  size: number
  chunks: ArrayBuffer[]
}

export interface DeskBridge {
  platform: string
  appName: string
  backToMainOnEnd: boolean
  getSession: () => Promise<ViewerSessionInfo>
  submitCode: (code: string, remember: boolean) => void
  sendSignal: (data: unknown) => void
  onSignal: (cb: (data: Record<string, unknown>) => void) => void
  close: (reason?: string) => void
  ended: (reason?: string) => void
  setTitle: (title: string) => void
  rememberDevice: (dev: unknown) => void
  setCaptureKeys: (v: boolean) => void
  setFullScreen: (v: boolean) => void
  isFullScreen: () => Promise<boolean>
  onWindowFocus: (cb: (focused: boolean) => void) => void
  readClipboard: () => Promise<string>
  writeClipboard: (text: string) => Promise<void>
  fileRecvStart: (id: string, name: string, size: number) => Promise<void>
  fileRecvWrite: (id: string, bytes: Uint8Array) => Promise<void>
  fileRecvFinish: (id: string) => Promise<string>
  fileRecvCancel: (id: string) => Promise<void>
}

const RECENT_DEVICE_KEY = 'desk-web.recentDevice'

/**
 * 通知上游 `viewer.js` 本机网络变化（与桌面原生版 `native:net-changed` 推出的事件同形）：
 * 它据此显示「本机网络已切换 / 无可用网络」并触发断线自动重连。
 */
export function notifyNetChanged(online: boolean): void {
  try {
    window.dispatchEvent(new CustomEvent('ppdesk-net-changed', {
      detail: { online },
    }))
  }
  catch {
    // ignore
  }
}

export function createBridge(session: RemoteSession, platform: string, appName = 'Workbench Web'): DeskBridge {
  const files = new Map<string, PendingFile>()

  return {
    platform,
    appName,
    // 没有 desktop 主界面；对端结束时留在「已结束」卡片上，点「重新连接」重载本页
    backToMainOnEnd: false,
    getSession: () => session.getSession(),
    submitCode: (code: string, _remember: boolean) => {
      void session.submitCode(code)
    },
    sendSignal: (data: unknown) => {
      session.sendSignal(data)
    },
    onSignal: (cb: (data: Record<string, unknown>) => void) => {
      session.onSignal(cb)
    },
    close: (reason?: string) => {
      session.close(typeof reason === 'string'
        ? reason
        : 'closed')
    },
    ended: (reason?: string) => {
      session.ended(typeof reason === 'string'
        ? reason
        : 'closed')
    },
    setTitle: (title: string) => {
      try {
        document.title = String(title)
      }
      catch {
        // ignore
      }
    },
    rememberDevice: (dev: unknown) => {
      try {
        if (dev && typeof dev === 'object')
          localStorage.setItem(RECENT_DEVICE_KEY, JSON.stringify(dev))
      }
      catch {
        // ignore
      }
    },
    setCaptureKeys: (_v: boolean) => {},
    setFullScreen: (v: boolean) => {
      try {
        if (v) {
          if (!document.fullscreenElement)
            void document.documentElement.requestFullscreen?.()
        }
        else if (document.fullscreenElement) {
          void document.exitFullscreen?.()
        }
      }
      catch {
        // ignore
      }
    },
    isFullScreen: () => Promise.resolve(!!document.fullscreenElement),
    onWindowFocus: (cb: (focused: boolean) => void) => {
      window.addEventListener('focus', () => cb(true))
      window.addEventListener('blur', () => cb(false))
    },
    readClipboard: () => {
      try {
        if (navigator.clipboard && typeof navigator.clipboard.readText === 'function') {
          return navigator.clipboard.readText().catch(() => '')
        }
      }
      catch {
        // ignore
      }
      return Promise.resolve('')
    },
    writeClipboard: (text: string) => {
      try {
        if (navigator.clipboard && typeof navigator.clipboard.writeText === 'function') {
          return navigator.clipboard.writeText(String(text)).catch(() => {})
        }
      }
      catch {
        // ignore
      }
      return Promise.resolve()
    },
    fileRecvStart: (id: string, name: string, size: number) => {
      files.set(String(id), {
        name: String(name),
        size: Math.max(0, Math.floor(Number(size) || 0)),
        chunks: [],
      })
      return Promise.resolve()
    },
    fileRecvWrite: (id: string, bytes: Uint8Array) => {
      const rec = files.get(String(id))
      if (!rec)
        return Promise.reject(new Error('文件传输已失效'))
      const copy = new Uint8Array(bytes.byteLength)
      copy.set(bytes)
      rec.chunks.push(copy.buffer)
      return Promise.resolve()
    },
    fileRecvFinish: (id: string) => {
      const rec = files.get(String(id))
      if (!rec)
        return Promise.reject(new Error('文件传输已失效'))
      files.delete(String(id))
      const blob = new Blob(rec.chunks, { type: 'application/octet-stream' })
      const url = URL.createObjectURL(blob)
      const a = document.createElement('a')
      a.href = url
      a.download = rec.name || 'file'
      a.style.display = 'none'
      document.body.appendChild(a)
      a.click()
      a.remove()
      setTimeout(() => URL.revokeObjectURL(url), 10_000)
      return Promise.resolve(rec.name)
    },
    fileRecvCancel: (id: string) => {
      files.delete(String(id))
      return Promise.resolve()
    },
  }
}
