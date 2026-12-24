import { DEFAULT_SERVER } from './session'
import './landing.css'

const form = document.getElementById('connect-form') as HTMLFormElement
const peerInput = document.getElementById('peer-id') as HTMLInputElement
const serverInput = document.getElementById('server') as HTMLInputElement
const errorEl = document.getElementById('error') as HTMLDivElement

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

serverInput.value = readStorage('desk-web.server') || DEFAULT_SERVER

const params = new URLSearchParams(window.location.search)
const queryPeer = (params.get('peerId') || '').replace(/\D/g, '')
if (queryPeer)
  peerInput.value = queryPeer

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
  const server = serverInput.value.trim() || DEFAULT_SERVER
  if (!/^wss?:\/\//i.test(server)) {
    errorEl.textContent = '服务器地址需以 ws:// 或 wss:// 开头'
    return
  }
  writeStorage('desk-web.server', server)
  window.location.href = `./viewer.html?peerId=${peerId}&server=${encodeURIComponent(server)}`
})
