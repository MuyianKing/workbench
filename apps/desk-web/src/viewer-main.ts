/**
 * 网页控制端入口（viewer.html）：复用桌面版 remote-viewer 的页面脚本（viewer.js / rtc-common.js / i18n.js），
 * 只在这里把 `window.ppdesk` 桥接到浏览器实现（WebSocket 信令 + WebCrypto SPAKE2 + 浏览器 RTCPeerConnection）。
 */

import { createBridge } from './bridge'
import { DEFAULT_SERVER, RemoteSession } from './session'
import { installTouchInput } from './touch'
import '@viewer/viewer.css'
import './viewer-extra.css'

function detectViewerPlatform(): string {
  const ua = navigator.userAgent || ''
  if (/iPhone|iPad|iPod/i.test(ua))
    return 'ios'
  return 'android'
}

async function main(): Promise<void> {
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

  // @ts-expect-error 上游普通脚本
  await import('@viewer/viewer.js')

  installTouchInput()
  session.start()
}

void main()
