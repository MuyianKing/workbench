import { clearConnectionHistory, formatDeviceId, readConnectionHistory, removeConnection } from './history'
import { clearAllSavedPasswords, clearSavedPassword } from './passwords'
import { DEFAULT_SERVER } from './session'
import './landing.css'

const form = document.getElementById('connect-form') as HTMLFormElement
const peerInput = document.getElementById('peer-id') as HTMLInputElement
const serverInput = document.getElementById('server') as HTMLInputElement
const errorEl = document.getElementById('error') as HTMLDivElement
const historySection = document.getElementById('history-section') as HTMLElement
const historyList = document.getElementById('history-list') as HTMLUListElement
const historyClear = document.getElementById('history-clear') as HTMLButtonElement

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
    // ignore
  }
}

function formatWhen(ms: number): string {
  const date = new Date(ms)
  const pad = (v: number): string => String(v).padStart(2, '0')
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())} ${pad(date.getHours())}:${pad(date.getMinutes())}`
}

function startConnect(peerId: string): void {
  const server = serverInput.value.trim() || DEFAULT_SERVER
  if (!/^wss?:\/\//i.test(server)) {
    errorEl.textContent = '服务器地址需以 ws:// 或 wss:// 开头'
    return
  }
  errorEl.textContent = ''
  writeStorage('desk-web.server', server)
  window.location.href = `./viewer.html?peerId=${peerId}&server=${encodeURIComponent(server)}`
}

function renderHistory(): void {
  const entries = readConnectionHistory()
  historyList.replaceChildren()
  historySection.hidden = entries.length === 0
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
    hit.addEventListener('click', () => {
      peerInput.value = idText
      startConnect(entry.id)
    })
    const nameEl = document.createElement('span')
    nameEl.className = 'history-name'
    nameEl.textContent = title
    const metaEl = document.createElement('span')
    metaEl.className = 'history-meta'
    metaEl.textContent = [
      title === idText
        ? ''
        : idText,
      formatWhen(entry.lastConnectedAt),
    ].filter(Boolean).join(' · ')
    hit.append(nameEl, metaEl)

    const remove = document.createElement('button')
    remove.type = 'button'
    remove.className = 'history-remove'
    remove.title = '删除记录'
    remove.setAttribute('aria-label', `删除 ${title}`)
    remove.textContent = '×'
    remove.addEventListener('click', () => {
      removeConnection(entry.id)
      clearSavedPassword(entry.id)
      renderHistory()
    })

    row.append(hit, remove)
    historyList.append(row)
  }
}

serverInput.value = readStorage('desk-web.server') || DEFAULT_SERVER

const params = new URLSearchParams(window.location.search)
const queryPeer = (params.get('peerId') || '').replace(/\D/g, '')
if (queryPeer)
  peerInput.value = formatDeviceId(queryPeer)

peerInput.addEventListener('input', () => {
  const digits = peerInput.value.replace(/\D/g, '').slice(0, 9)
  peerInput.value = digits.replace(/(\d{3})(?=\d)/g, '$1 ')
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

let clearArmed = false
let clearTimer: ReturnType<typeof setTimeout> | undefined

function resetClear(): void {
  clearArmed = false
  historyClear.textContent = '清空'
  if (clearTimer) {
    clearTimeout(clearTimer)
    clearTimer = undefined
  }
}

historyClear.addEventListener('click', () => {
  if (!clearArmed) {
    clearArmed = true
    historyClear.textContent = '确认清空？'
    clearTimer = setTimeout(resetClear, 3000)
    return
  }
  resetClear()
  clearConnectionHistory()
  clearAllSavedPasswords()
  renderHistory()
})

for (const event of ['pageshow', 'storage']) {
  window.addEventListener(event, (e) => {
    if (event === 'storage' && e instanceof StorageEvent && e.key !== 'desk-web.history')
      return
    renderHistory()
  })
}

renderHistory()
