import type { ThemeName } from './theme'
import {
  applyCursorScale,
  CURSOR_SCALE_DEFAULT,
  CURSOR_SIZE_STORAGE_KEY,
  setCursorScale,
  storedCursorScale,
} from './cursor-size'
import { clearConnectionHistory, formatDeviceId, readConnectionHistory, removeConnection } from './history'
import { clearAllSavedPasswords, clearSavedPassword } from './passwords'
import {
  POINTER_SENSITIVITY_DEFAULT,
  POINTER_SENSITIVITY_STORAGE_KEY,
  setPointerSensitivity,
  storedPointerSensitivity,
} from './pointer-sensitivity'
import { DEFAULT_SERVER } from './session'
import { applyTheme, readTheme, setTheme } from './theme'
import './theme.css'
import './landing.css'

const STORE_SERVER = 'desk-web.server'
const STORE_HISTORY = 'desk-web.history'
const STORE_THEME = 'desk-web.theme'
const SERVER_PROBE_TIMEOUT_MS = 6000

const form = document.getElementById('connect-form') as HTMLFormElement
const peerInput = document.getElementById('peer-id') as HTMLInputElement
const errorEl = document.getElementById('error') as HTMLDivElement
const historySection = document.getElementById('history-section') as HTMLElement
const historyList = document.getElementById('history-list') as HTMLUListElement
const historyClear = document.getElementById('history-clear') as HTMLButtonElement

const serverStatus = document.getElementById('server-status') as HTMLButtonElement
const serverStatusLabel = document.getElementById('server-status-label') as HTMLSpanElement

const settingsSheet = document.getElementById('settings-sheet') as HTMLDivElement
const settingsScrim = document.getElementById('settings-scrim') as HTMLDivElement
const settingsClose = document.getElementById('settings-close') as HTMLButtonElement
const settingsCancel = document.getElementById('settings-cancel') as HTMLButtonElement
const settingsForm = document.getElementById('settings-form') as HTMLFormElement
const settingsError = document.getElementById('settings-error') as HTMLDivElement
const serverInput = document.getElementById('server') as HTMLInputElement
const serverReset = document.getElementById('server-reset') as HTMLButtonElement
const cursorRange = document.getElementById('cursor-size') as HTMLInputElement
const cursorValue = document.getElementById('cursor-size-value') as HTMLSpanElement
const cursorPreviewHint = document.getElementById('cursor-preview-hint') as HTMLSpanElement
const sensitivityRange = document.getElementById('pointer-sensitivity') as HTMLInputElement
const sensitivityValue = document.getElementById('pointer-sensitivity-value') as HTMLSpanElement

const themeButtons = Array.from(document.querySelectorAll<HTMLButtonElement>('[data-theme-choice]'))

function readStorage(key: string): string {
  try {
    return localStorage.getItem(key) || ''
  }
  catch {
    return ''
  }
}

function writeStorage(key: string, value: string): void {
  try {
    localStorage.setItem(key, value)
  }
  catch {
    // 隐私模式 / 禁用存储：本次页面内仍生效
  }
}

/* ================================================================ 主题 */

let currentTheme: ThemeName = readTheme(window.location.search)

function syncThemeControls(): void {
  for (const btn of themeButtons)
    btn.setAttribute('aria-pressed', String(btn.dataset.themeChoice === currentTheme))
}

function applyCurrentTheme(): void {
  applyTheme(currentTheme)
  syncThemeControls()
}

applyCurrentTheme()

for (const btn of themeButtons) {
  btn.addEventListener('click', () => {
    const next: ThemeName = btn.dataset.themeChoice === 'light'
      ? 'light'
      : 'dark'
    currentTheme = next
    setTheme(next)
    syncThemeControls()
  })
}

/* ================================================================ 信令服务器与状态 */

function validServer(value: string): boolean {
  return /^wss?:\/\//i.test(value)
}

function initialServer(): string {
  const saved = readStorage(STORE_SERVER).trim()
  return validServer(saved)
    ? saved
    : DEFAULT_SERVER
}

let serverValue = initialServer()

type ServerState = 'connecting' | 'online' | 'offline'
let probeSocket: WebSocket | null = null
let probeTimer: ReturnType<typeof setTimeout> | undefined
let probeToken = 0

function setServerState(state: ServerState): void {
  const label = state === 'online'
    ? '已连接服务器'
    : state === 'connecting'
      ? '连接服务器中…'
      : '服务器未连接'
  serverStatusLabel.textContent = label
  serverStatus.classList.toggle('is-connecting', state === 'connecting')
  serverStatus.classList.toggle('is-offline', state === 'offline')
  serverStatus.title = `服务器：${serverValue}`
  serverStatus.setAttribute('aria-label', `服务器设置，${label}`)
}

/** 关掉上一次探测（递增 token 让旧 socket 的回调作废） */
function stopServerProbe(): void {
  probeToken++
  if (probeTimer !== undefined) {
    clearTimeout(probeTimer)
    probeTimer = undefined
  }
  const socket = probeSocket
  probeSocket = null
  if (socket) {
    socket.onopen = null
    socket.onerror = null
    socket.onclose = null
    try {
      socket.close()
    }
    catch {
      // ignore
    }
  }
}

/** 用一次短连接探测信令服务器可达性：打开即收，不 register、不占设备 ID */
function probeServer(): void {
  stopServerProbe()
  const token = probeToken
  if (!validServer(serverValue) || navigator.onLine === false) {
    setServerState('offline')
    return
  }
  setServerState('connecting')
  let socket: WebSocket
  try {
    socket = new WebSocket(serverValue)
  }
  catch {
    setServerState('offline')
    return
  }
  probeSocket = socket
  let settled = false
  const finish = (state: ServerState): void => {
    if (settled || token !== probeToken)
      return
    settled = true
    if (probeTimer !== undefined) {
      clearTimeout(probeTimer)
      probeTimer = undefined
    }
    if (probeSocket === socket)
      probeSocket = null
    socket.onopen = null
    socket.onerror = null
    socket.onclose = null
    try {
      socket.close()
    }
    catch {
      // ignore
    }
    setServerState(state)
  }
  probeTimer = setTimeout(finish, SERVER_PROBE_TIMEOUT_MS, 'offline')
  socket.onopen = () => finish('online')
  socket.onerror = () => finish('offline')
  socket.onclose = () => finish('offline')
}

/* ================================================================ 鼠标大小 */

let cursorScale = storedCursorScale()
applyCursorScale(cursorScale)

function cursorLabel(scale: number): string {
  return scale === CURSOR_SCALE_DEFAULT
    ? '小'
    : `${scale.toFixed(1)}×`
}

function syncCursorControls(): void {
  cursorRange.value = String(cursorScale)
  cursorValue.textContent = cursorLabel(cursorScale)
  cursorPreviewHint.textContent = cursorScale === CURSOR_SCALE_DEFAULT
    ? '拖动下方滑块可预览实际大小'
    : `当前 ${cursorLabel(cursorScale)} · 远程指针与触控指针同步放大`
}

// 拖动即生效并保存，与会话页的指针共用 --cursor-scale
cursorRange.addEventListener('input', () => {
  cursorScale = setCursorScale(Number(cursorRange.value))
  syncCursorControls()
})

/* ================================================================ 鼠标灵敏度 */

let pointerSensitivity = storedPointerSensitivity()

function sensitivityLabel(scale: number): string {
  return scale === POINTER_SENSITIVITY_DEFAULT
    ? '快'
    : `${scale.toFixed(1)}×`
}

function syncSensitivityControls(): void {
  sensitivityRange.value = String(pointerSensitivity)
  sensitivityValue.textContent = sensitivityLabel(pointerSensitivity)
}

sensitivityRange.addEventListener('input', () => {
  pointerSensitivity = setPointerSensitivity(Number(sensitivityRange.value))
  syncSensitivityControls()
})

/* ================================================================ 设置面板 */

function syncSettingsControls(): void {
  serverInput.value = serverValue
  settingsError.textContent = ''
  syncThemeControls()
  syncCursorControls()
  syncSensitivityControls()
}

function openSettings(): void {
  syncSettingsControls()
  settingsSheet.hidden = false
}

function closeSettings(): void {
  settingsSheet.hidden = true
}

serverStatus.addEventListener('click', openSettings)
settingsClose.addEventListener('click', closeSettings)
settingsCancel.addEventListener('click', closeSettings)
settingsScrim.addEventListener('click', closeSettings)

document.addEventListener('keydown', (e) => {
  if (e.key === 'Escape' && !settingsSheet.hidden)
    closeSettings()
})

serverInput.addEventListener('input', () => {
  settingsError.textContent = ''
})

serverReset.addEventListener('click', () => {
  serverInput.value = DEFAULT_SERVER
  settingsError.textContent = ''
})

settingsForm.addEventListener('submit', (e) => {
  e.preventDefault()
  const value = serverInput.value.trim()
  if (!value) {
    settingsError.textContent = '请输入信令服务器地址'
    serverInput.focus()
    return
  }
  if (!validServer(value)) {
    settingsError.textContent = '地址需以 ws:// 或 wss:// 开头'
    serverInput.focus()
    return
  }
  serverValue = value
  writeStorage(STORE_SERVER, value)
  closeSettings()
  probeServer()
})

/* ================================================================ 连接与历史 */

function formatWhen(ms: number): string {
  const d = new Date(ms)
  const now = new Date()
  const pad = (v: number): string => String(v).padStart(2, '0')
  const hm = `${pad(d.getHours())}:${pad(d.getMinutes())}`
  if (d.toDateString() === now.toDateString())
    return `今天 ${hm}`
  const y = new Date(now)
  y.setDate(now.getDate() - 1)
  if (d.toDateString() === y.toDateString())
    return `昨天 ${hm}`
  const year = d.getFullYear() === now.getFullYear()
    ? ''
    : `${d.getFullYear()}年`
  return `${year}${d.getMonth() + 1}月${d.getDate()}日`
}

const ICON_MONITOR = '<svg class="i" viewBox="0 0 24 24" aria-hidden="true"><rect x="3" y="4" width="18" height="12" rx="2"/><path d="M8 20h8M12 16v4"/></svg>'
const ICON_PHONE = '<svg class="i" viewBox="0 0 24 24" aria-hidden="true"><rect x="7" y="2.5" width="10" height="19" rx="2.5"/><path d="M11 18.5h2"/></svg>'
const ICON_REMOVE = '<svg class="i" viewBox="0 0 24 24" aria-hidden="true"><path d="M6 6l12 12M18 6 6 18"/></svg>'

function startConnect(peerId: string): void {
  writeStorage(STORE_SERVER, serverValue)
  window.location.href = `./viewer.html?peerId=${peerId}&server=${encodeURIComponent(serverValue)}`
}

let clearArmed = false
let clearTimer: ReturnType<typeof setTimeout> | undefined

function resetClear(): void {
  clearArmed = false
  historyClear.textContent = '清空'
  historyClear.classList.remove('armed')
  if (clearTimer !== undefined) {
    clearTimeout(clearTimer)
    clearTimer = undefined
  }
}

function renderHistory(): void {
  const entries = readConnectionHistory()
  historyList.replaceChildren()
  historySection.hidden = entries.length === 0
  if (entries.length === 0) {
    resetClear()
    return
  }
  for (const entry of entries) {
    const idText = formatDeviceId(entry.id)
    const title = entry.name && entry.name !== idText
      ? entry.name
      : idText
    const row = document.createElement('li')
    row.className = 'history-row'

    const hit = document.createElement('button')
    hit.type = 'button'
    hit.className = 'history-hit'

    const tile = document.createElement('span')
    tile.className = 'dev-tile'
    tile.setAttribute('aria-hidden', 'true')
    tile.innerHTML = entry.platform === 'android' || entry.platform === 'ios'
      ? ICON_PHONE
      : ICON_MONITOR

    const textWrap = document.createElement('span')
    textWrap.className = 'history-text'
    const nameEl = document.createElement('span')
    nameEl.className = 'history-name'
    nameEl.textContent = title
    const metaEl = document.createElement('span')
    metaEl.className = 'history-meta'
    metaEl.textContent = (title === idText
      ? ''
      : `${idText} · `) + formatWhen(entry.lastConnectedAt)
    textWrap.append(nameEl, metaEl)
    hit.append(tile, textWrap)

    hit.addEventListener('click', () => {
      peerInput.value = idText
      startConnect(entry.id)
    })

    const remove = document.createElement('button')
    remove.type = 'button'
    remove.className = 'history-remove'
    remove.title = '删除记录'
    remove.setAttribute('aria-label', `删除 ${title}`)
    remove.innerHTML = ICON_REMOVE
    remove.addEventListener('click', (e) => {
      e.stopPropagation()
      removeConnection(entry.id)
      clearSavedPassword(entry.id)
      renderHistory()
    })

    row.append(hit, remove)
    historyList.append(row)
  }
}

historyClear.addEventListener('click', () => {
  if (!clearArmed) {
    clearArmed = true
    historyClear.textContent = '确认清空？'
    historyClear.classList.add('armed')
    clearTimer = setTimeout(resetClear, 3000)
    return
  }
  resetClear()
  clearConnectionHistory()
  clearAllSavedPasswords()
  renderHistory()
})

peerInput.addEventListener('input', () => {
  const digits = peerInput.value.replace(/\D/g, '').slice(0, 9)
  peerInput.value = formatDeviceId(digits)
  errorEl.textContent = ''
})

form.addEventListener('submit', (e) => {
  e.preventDefault()
  const peerId = peerInput.value.replace(/\D/g, '')
  if (!/^\d{9}$/.test(peerId)) {
    errorEl.textContent = '请输入 9 位设备 ID'
    return
  }
  startConnect(peerId)
})

/* ================================================================ 启动与事件 */

for (const event of ['pageshow', 'storage']) {
  window.addEventListener(event, (e) => {
    if (event === 'storage') {
      const se = e as StorageEvent
      if (se.key === STORE_THEME) {
        currentTheme = readTheme(window.location.search)
        applyCurrentTheme()
      }
      if (se.key === CURSOR_SIZE_STORAGE_KEY) {
        cursorScale = storedCursorScale()
        applyCursorScale(cursorScale)
        syncCursorControls()
      }
      if (se.key === POINTER_SENSITIVITY_STORAGE_KEY) {
        pointerSensitivity = storedPointerSensitivity()
        syncSensitivityControls()
      }
      if (se.key !== STORE_HISTORY)
        return
    }
    renderHistory()
  })
}

window.addEventListener('online', () => probeServer())
window.addEventListener('offline', () => {
  stopServerProbe()
  setServerState('offline')
})
window.addEventListener('pageshow', (e) => {
  if (e.persisted)
    probeServer()
})
document.addEventListener('visibilitychange', () => {
  if (document.visibilityState === 'visible')
    probeServer()
})

const params = new URLSearchParams(window.location.search)
const queryPeer = (params.get('peerId') || '').replace(/\D/g, '')
if (queryPeer)
  peerInput.value = formatDeviceId(queryPeer)

renderHistory()
probeServer()
