/**
 * 网页控制端入口（viewer.html）：复用桌面版 remote-viewer 的页面脚本（viewer.js / rtc-common.js / i18n.js），
 * 只在这里把 `window.ppdesk` 桥接到浏览器实现（WebSocket 信令 + WebCrypto SPAKE2 + 浏览器 RTCPeerConnection）。
 */

import { createBridge, notifyNetChanged } from './bridge'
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

async function main(): Promise<void> {
  applyTheme(readTheme(window.location.search))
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
    // 交给 viewer.js 按本机网络变化处理（断线重连提示 / 超时整条重连）
    onSignalLost: () => notifyNetChanged(isOnline()),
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

  ;(window as unknown as { ppdesk?: unknown }).ppdesk = createBridge(session, platform, appName)

  // 浏览器没有桌面版的原生「本机网络变化」通知：用 online / offline 与回到前台（锁屏解锁、切回应用）
  // 补上，喂给 viewer.js 的断线重连提示与自动重连
  window.addEventListener('online', () => notifyNetChanged(true))
  window.addEventListener('offline', () => notifyNetChanged(false))
  document.addEventListener('visibilitychange', () => {
    if (document.visibilityState === 'visible')
      notifyNetChanged(isOnline())
  })

  // @ts-expect-error 上游普通脚本
  await import('@viewer/viewer.js')

  installTouchInput()
  installVirtualKeyboard()
  session.start()
}

void main()
