/**
 * 网页控制端入口（viewer.html）：复用桌面版 remote-viewer 的页面脚本（viewer.js / rtc-common.js / i18n.js），
 * 只在这里把 `window.ppdesk` 桥接到浏览器实现（WebSocket 信令 + WebCrypto SPAKE2 + 浏览器 RTCPeerConnection）。
 */

import { createBridge, notifyNetChanged } from './bridge'
import { applyCursorScale, storedCursorScale } from './cursor-size'
import { installVirtualKeyboard } from './keyboard'
import { installQuickActions } from './quick-actions'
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
    // 被控端回报快捷指令后的状态（ privacy 黑屏图标点亮用）
    onHostActionState: (action, active) => {
      if (action === 'privacy') {
        window.dispatchEvent(new CustomEvent('quick-actions:privacy-state', {
          detail: { active },
        }))
      }
    },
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
  installQuickActions(session)
  session.start()
}

void main()
