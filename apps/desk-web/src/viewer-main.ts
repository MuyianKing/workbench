/**
 * 网页控制端入口（viewer.html）：复用桌面版 remote-viewer 的页面脚本（viewer.js / rtc-common.js / i18n.js），
 * 只在这里把 `window.ppdesk` 桥接到浏览器实现（WebSocket 信令 + WebCrypto SPAKE2 + 浏览器 RTCPeerConnection）。
 */

import { createBridge, notifyNetChanged } from './bridge'
import { applyCursorScale, storedCursorScale } from './cursor-size'
import { installFillScreen } from './fill-screen'
import { installVirtualKeyboard } from './keyboard'
import { DEFAULT_SERVER, RemoteSession } from './session'
import { applyTheme, readTheme } from './theme'
import { installTouchInput } from './touch'
import '@viewer/viewer.css'
import './theme.css'
import './viewer-extra.css'

const isOnline = (): boolean => navigator.onLine !== false

function detectViewerPlatform(): string {
  const ua = navigator.userAgent || ''
  if (/iPhone|iPad|iPod/i.test(ua))
    return 'ios'
  return 'android'
}

interface RtcFitApi {
  mapToVideo?: (clientX: number, clientY: number, rect: DOMRectReadOnly, vw: number, vh: number) => { x: number, y: number, inside: boolean } | null
  videoToElement?: (x: number, y: number, rect: DOMRectReadOnly, vw: number, vh: number) => { left: number, top: number } | null
  [key: string]: unknown
}

/**
 * 铺满模式（body.fill-screen）下 `#video` 改用 `object-fit: cover`，上游的 contain 坐标换算会错位；
 * 这里在 viewer.js 加载前用带覆盖逻辑的新对象替换 `window.EDRtc`（上游对象被 Object.freeze，不能直接改属性），
 * 按当前模式选 min（contain）或 max（cover）缩放。
 */
function installFillMapping(): void {
  const holder = window as unknown as { EDRtc?: RtcFitApi }
  const api = holder.EDRtc
  const originalMap = api?.mapToVideo
  const originalVideoToElement = api?.videoToElement
  if (!api || !originalMap || !originalVideoToElement)
    return
  const isFill = (): boolean => document.body.classList.contains('fill-screen')
  holder.EDRtc = {
    ...api,
    mapToVideo: (clientX, clientY, rect, vw, vh) => {
      if (!isFill())
        return originalMap(clientX, clientY, rect, vw, vh)
      if (!vw || !vh || !rect || !rect.width || !rect.height)
        return null
      const scale = Math.max(rect.width / vw, rect.height / vh)
      const cw = vw * scale
      const ch = vh * scale
      const left = rect.left + (rect.width - cw) / 2
      const top = rect.top + (rect.height - ch) / 2
      const x = (clientX - left) / cw
      const y = (clientY - top) / ch
      return { x, y, inside: x >= 0 && x <= 1 && y >= 0 && y <= 1 }
    },
    videoToElement: (x, y, rect, vw, vh) => {
      if (!isFill())
        return originalVideoToElement(x, y, rect, vw, vh)
      if (!vw || !vh || !rect || !rect.width || !rect.height || !Number.isFinite(x) || !Number.isFinite(y))
        return null
      const scale = Math.max(rect.width / vw, rect.height / vh)
      const cw = vw * scale
      const ch = vh * scale
      return {
        left: (rect.width - cw) / 2 + x * cw,
        top: (rect.height - ch) / 2 + y * ch,
      }
    },
  }
}

/** 顶栏线路胶囊不显示 IPv4 / IPv6（只保留中转 / ⚠；协议族仍在悬停详情 #net-pop 里） */
function installToolbarPathCleanup(): void {
  const el = document.getElementById('st-path')
  if (!el)
    return
  const clean = (): void => {
    const text = el.textContent || ''
    const next = text
      .replace(/\bIPv[46]\b/g, '')
      .replace(/\s{2,}/g, ' ')
      .replace(/\s*·\s*·\s*/g, ' · ')
      .replace(/^[\s·]+|[\s·]+$/g, '')
      .trim()
    if (next !== text)
      el.textContent = next
  }
  new MutationObserver(clean).observe(el, { childList: true, characterData: true, subtree: true })
  clean()
}

async function main(): Promise<void> {
  applyTheme(readTheme(window.location.search))
  applyCursorScale(storedCursorScale())
  installFillScreen()
  const params = new URLSearchParams(window.location.search)
  const peerId = (params.get('peerId') || '').replace(/\D/g, '')
  if (!/^\d{9}$/.test(peerId)) {
    window.location.replace('./')
    return
  }
  let savedServer = ''
  try {
    savedServer = localStorage.getItem('desk-web.server') || ''
  }
  catch {
    // ignore
  }
  const serverUrl = params.get('server') || savedServer || DEFAULT_SERVER
  const paramPlatform = params.get('platform') || ''
  const platform = [
    'android',
    'ios',
    'win',
    'mac',
    'linux',
  ].includes(paramPlatform)
    ? paramPlatform
    : detectViewerPlatform()
  const appName = 'Workbench Web'

  const session = new RemoteSession({
    serverUrl,
    peerId,
    platform,
    deviceName: appName,
    // 信令 WebSocket 在通话中断开：桌面版由原生信令客户端自己重连；网页版没有原生信令客户端，
    // 交给 viewer.js 按本机网络变化处理（断线重连提示 / 请被控端重启 ICE / 超时整条重连）
    onSignalLost: () => notifyNetChanged(isOnline(), false),
    // 信令重新注册上：只有这之后 renegotiate 才发得出去，viewer.js 据此立刻请被控端重启 ICE
    onSignalingBack: () => notifyNetChanged(true, true),
  })

  ;(window as unknown as { __PPDESK_BOOT__?: unknown }).__PPDESK_BOOT__ = Object.freeze({
    kind: 'viewer',
    platform,
    appName,
    lang: 'zh-CN',
  })

  // 上游是普通脚本，没有类型声明；这三份原样复用，由 Vite 从桌面渲染层目录直接打包
  // @ts-expect-error 上游普通脚本
  await import('@viewer/i18n.js')
  // @ts-expect-error 上游普通脚本
  await import('@viewer/rtc-common.js')
  installFillMapping()

  ;(window as unknown as { ppdesk?: unknown }).ppdesk = createBridge(session, platform, appName)

  // 浏览器没有桌面版的原生「本机网络变化」通知：用 online / offline 与回到前台（锁屏解锁、切回应用）
  // 补上，喂给 viewer.js 的断线重连提示与自动重连
  window.addEventListener('online', () => {
    // 有网了就别再等信令的退避定时器：被控端的重启 offer 只能经信令送到本机
    session.notifyOnline()
    notifyNetChanged(true, session.signalingOpen)
  })
  window.addEventListener('offline', () => notifyNetChanged(false, false))
  document.addEventListener('visibilitychange', () => {
    if (document.visibilityState === 'visible')
      notifyNetChanged(isOnline(), session.signalingOpen)
  })

  // @ts-expect-error 上游普通脚本
  await import('@viewer/viewer.js')

  installToolbarPathCleanup()
  installTouchInput()
  installVirtualKeyboard()
  session.start()
}

void main()
