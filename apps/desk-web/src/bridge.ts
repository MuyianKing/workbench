/**
 * 给上游 `viewer.js` 垫的 `window.ppdesk`（ED）桥：浏览器版的宿主能力。
 *
 * 只实现 viewer.js / rtc-common.js 实际会调用的方法；图片 / 文件剪贴板（clipProbe 等）不提供，
 * viewer.js 对这些能力做了 typeof 判断，会自动降级。
 */

import type { RemoteSession, ViewerSessionInfo } from './session'
import { recordConnection } from './history'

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
  /** 被控端能力（viewer.js 收到 ctrl 的 input-caps 后更新） */
  hostCaps: { text: boolean }
  /** 弹出本机文件选择框（浏览器 input + Android 壳 onShowFileChooser），返回登记后的不透明 id */
  pickFiles: () => Promise<Array<{ id: string, name: string, size: number }>>
  readPickedFile: (id: string, offset: number, len: number) => Promise<ArrayBuffer>
  fileRecvStart: (id: string, name: string, size: number) => Promise<void>
  fileRecvWrite: (id: string, bytes: Uint8Array) => Promise<void>
  fileRecvFinish: (id: string) => Promise<string>
  fileRecvCancel: (id: string) => Promise<void>
}

/**
 * 通知上游 `viewer.js` 本机网络变化（与桌面原生版 `native:net-changed` 推出的事件同形）：
 * 它据此显示「本机网络已切换 / 无可用网络」、请被控端重启 ICE，并触发断线自动重连。
 * `signaling`：信令 WebSocket 当前是否连着（桌面原生事件不带这个字段）；断着时 viewer.js 不缩短整条重连的等待
 */
export function notifyNetChanged(online: boolean, signaling = true): void {
  try {
    window.dispatchEvent(new CustomEvent('ppdesk-net-changed', {
      detail: { online, signaling },
    }))
  }
  catch {
    // ignore
  }
}

interface DeskNative {
  getClipboardText?: () => string
  setClipboardText?: (text: string) => void
  isOrientationLocked?: () => boolean
  setOrientationLock?: (locked: boolean) => boolean
  setGestureExclusionRect?: (left: number, top: number, right: number, bottom: number) => void
}

function deskNative(): DeskNative | null {
  const w = window as unknown as { DeskNative?: DeskNative }
  return w.DeskNative ?? null
}

/** Android 壳是否提供屏幕方向锁定（网页环境没有，锁定按钮不显示） */
export function canLockOrientation(): boolean {
  const native = deskNative()
  return !!native && typeof native.setOrientationLock === 'function'
}

export function isOrientationLocked(): boolean {
  const native = deskNative()
  if (!native || typeof native.isOrientationLocked !== 'function')
    return false
  try {
    return native.isOrientationLocked() === true
  }
  catch {
    return false
  }
}

/** 锁定当前横竖屏 / 解锁恢复自动旋转；返回壳层实际状态（进入会话页默认已锁定横屏） */
export function setOrientationLock(locked: boolean): boolean {
  const native = deskNative()
  if (!native || typeof native.setOrientationLock !== 'function')
    return false
  try {
    return native.setOrientationLock(locked) === true
  }
  catch {
    return false
  }
}

/**
 * 把右侧工具栏把手的区域（CSS px）报给 Android 壳，排除在系统边缘手势 / 侧边栏之外；
 * 传 null 清除。网页环境没有该能力时忽略。
 */
export function setGestureExclusionRect(rect: { left: number, top: number, right: number, bottom: number } | null): void {
  const native = deskNative()
  if (!native || typeof native.setGestureExclusionRect !== 'function')
    return
  try {
    if (rect)
      native.setGestureExclusionRect(rect.left, rect.top, rect.right, rect.bottom)
    else
      native.setGestureExclusionRect(0, 0, 0, 0)
  }
  catch {
    // ignore
  }
}

/** 通知虚拟键盘面板：viewer.js 刚读过本机剪贴板（准备同步给被控端），可以安排粘贴了 */
function notifyClipboardRead(ok: boolean, text = ''): void {
  try {
    window.dispatchEvent(new CustomEvent('desk-web:clipboard-read', {
      detail: { ok, text },
    }))
  }
  catch {
    // ignore
  }
}

export function createBridge(session: RemoteSession, platform: string, appName = 'Workbench Web'): DeskBridge {
  const files = new Map<string, PendingFile>()
  const pickedFiles = new Map<string, File>()
  let pickSeq = 0

  /** 浏览器用隐藏的 <input type=file> 选文件；Android 壳由 WebChromeClient.onShowFileChooser 接住这个点击 */
  function pickLocalFiles(): Promise<Array<{ id: string, name: string, size: number }>> {
    return new Promise((resolve, reject) => {
      if (typeof document === 'undefined')
        return reject(new Error('当前环境不支持选择文件'))
      const input = document.createElement('input')
      input.type = 'file'
      input.multiple = true
      input.style.position = 'fixed'
      input.style.left = '-9999px'
      input.style.top = '-9999px'
      input.style.opacity = '0'
      let finished = false
      let focusTimer: number | undefined
      function onFocus(): void {
        window.removeEventListener('focus', onFocus)
        focusTimer = window.setTimeout(finish, 1200, input.files)
      }
      function finish(list: FileList | null): void {
        if (finished)
          return
        finished = true
        window.removeEventListener('focus', onFocus)
        if (focusTimer !== undefined)
          clearTimeout(focusTimer)
        input.remove()
        const picked: File[] = []
        if (list) {
          for (let i = 0; i < list.length; i++)
            picked.push(list[i])
        }
        pickedFiles.clear()
        resolve(picked.map((file) => {
          const id = `pick-${Date.now()}-${++pickSeq}`
          pickedFiles.set(id, file)
          return { id, name: file.name, size: file.size }
        }))
      }
      input.addEventListener('change', () => finish(input.files))
      // 旧版 WebView 取消选择时可能不派 change / cancel，回到页面后用 focus 兜底收口
      input.addEventListener('cancel', () => finish(null))
      if (!('oncancel' in input))
        window.addEventListener('focus', onFocus)
      document.body.appendChild(input)
      try {
        input.click()
      }
      catch (e) {
        if (focusTimer !== undefined)
          clearTimeout(focusTimer)
        window.removeEventListener('focus', onFocus)
        input.remove()
        reject(e instanceof Error
          ? e
          : new Error(String(e)))
      }
    })
  }

  function readBlob(blob: Blob): Promise<ArrayBuffer> {
    if (typeof blob.arrayBuffer === 'function')
      return blob.arrayBuffer()
    return new Promise((resolve, reject) => {
      const reader = new FileReader()
      reader.onload = () => resolve(reader.result as ArrayBuffer)
      reader.onerror = () => reject(reader.error ?? new Error('读取文件失败'))
      reader.readAsArrayBuffer(blob)
    })
  }

  return {
    platform,
    appName,
    // 没有 desktop 主界面；对端结束时留在「已结束」卡片上，点「重新连接」重载本页
    backToMainOnEnd: false,
    hostCaps: { text: false },
    getSession: () => session.getSession(),
    submitCode: (code: string, remember: boolean) => {
      void session.submitCode(code, remember)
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
      if (!dev || typeof dev !== 'object' || Array.isArray(dev))
        return
      const d = dev as Record<string, unknown>
      recordConnection({ id: d.id, name: d.name, platform: d.platform })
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
      const native = deskNative()
      if (native && typeof native.getClipboardText === 'function') {
        let text = ''
        let ok = true
        try {
          text = String(native.getClipboardText() ?? '')
        }
        catch {
          ok = false
        }
        notifyClipboardRead(ok, text)
        return Promise.resolve(text)
      }
      try {
        if (navigator.clipboard && typeof navigator.clipboard.readText === 'function') {
          return navigator.clipboard.readText().then((text) => {
            notifyClipboardRead(true, String(text ?? ''))
            return String(text ?? '')
          }, () => {
            notifyClipboardRead(false)
            return ''
          })
        }
      }
      catch {
        // ignore
      }
      notifyClipboardRead(false)
      return Promise.resolve('')
    },
    writeClipboard: (text: string) => {
      const native = deskNative()
      if (native && typeof native.setClipboardText === 'function') {
        try {
          native.setClipboardText(String(text))
          return Promise.resolve()
        }
        catch {
          // ignore
        }
      }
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
    pickFiles: () => pickLocalFiles(),
    readPickedFile: (id: string, offset: number, len: number) => {
      const file = pickedFiles.get(String(id))
      if (!file)
        return Promise.reject(new Error('选中的文件已失效'))
      const start = Math.max(0, Math.floor(Number(offset) || 0))
      const length = Math.max(0, Math.floor(Number(len) || 0))
      return readBlob(file.slice(start, start + length))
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
