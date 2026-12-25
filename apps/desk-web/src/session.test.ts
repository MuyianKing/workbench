import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { getSavedPassword, PASSWORDS_STORAGE_KEY, saveSavedPassword } from './passwords'
import { RemoteSession } from './session'

const vectors = JSON.parse(readFileSync(resolve(import.meta.dirname, '../../desktop/src-tauri/testdata/auth-vectors.json'), 'utf8')) as {
  vectors: Array<{ name: string, hostId: string, viewerId: string, nonce: string, challenge: { ys: Record<string, string> } }>
}

function memoryStorage() {
  const data = new Map<string, string>()
  return {
    getItem: (key: string) => data.get(key) ?? null,
    setItem: (key: string, value: string) => { data.set(key, value) },
    removeItem: (key: string) => { data.delete(key) },
  }
}

class FakeSocket {
  static OPEN = 1
  static instances: FakeSocket[] = []
  readonly sent: Array<Record<string, unknown>> = []
  readyState = 0
  onopen: (() => void) | null = null
  onmessage: ((ev: { data: string }) => void) | null = null
  onerror: (() => void) | null = null
  onclose: (() => void) | null = null

  constructor(_url: string) {
    FakeSocket.instances.push(this)
  }

  send(text: string): void {
    this.sent.push(JSON.parse(text) as Record<string, unknown>)
  }

  open(): void {
    this.readyState = 1
    this.onopen?.()
  }

  receive(msg: Record<string, unknown>): void {
    this.onmessage?.({
      data: JSON.stringify(msg),
    })
  }
}

async function waitFor(check: () => boolean, timeout = 3000): Promise<void> {
  const start = Date.now()
  while (!check()) {
    if (Date.now() - start > timeout)
      throw new Error('waitFor timeout')
    await new Promise(r => setTimeout(r, 5))
  }
}

describe('remoteSession 记住密码 / 自动认证', () => {
  let storage: ReturnType<typeof memoryStorage>

  beforeEach(() => {
    FakeSocket.instances = []
    storage = memoryStorage()
    ;(globalThis as { localStorage?: unknown }).localStorage = storage
    ;(globalThis as { WebSocket?: unknown }).WebSocket = FakeSocket
  })

  afterEach(() => {
    delete (globalThis as { localStorage?: unknown }).localStorage
    delete (globalThis as { WebSocket?: unknown }).WebSocket
  })

  it('有保存的固定密码时自动只回 fixed 份额；失败清掉密码且本会话不再重试', async () => {
    const vec = vectors.vectors.find(v => v.name === 'both-ok-via-fixed')
    expect(vec).toBeTruthy()
    if (!vec)
      return
    storage.setItem('desk-web.deviceId', vec.viewerId)
    saveSavedPassword(vec.hostId, 'MyPass!23', storage)

    const events: Array<Record<string, unknown>> = []
    const session = new RemoteSession({
      serverUrl: 'wss://test.invalid',
      peerId: vec.hostId,
      platform: 'android',
      deviceName: 'Workbench Web',
    })
    session.onSignal(data => events.push(data))
    session.start()
    const ws = FakeSocket.instances[0]
    ws.open()
    ws.receive({
      type: 'registered',
      deviceId: vec.viewerId,
      deviceKey: 'a'.repeat(16),
      iceServers: [],
    })
    await waitFor(() => ws.sent.some(m => m.type === 'connect'))
    const connId = String(ws.sent.find(m => m.type === 'connect')?.connId ?? '')

    const sendChallenge = (): void => {
      ws.receive({
        type: 'signal',
        connId,
        from: vec.hostId,
        data: { kind: 'challenge', nonce: vec.nonce, ys: vec.challenge.ys },
      })
    }
    sendChallenge()
    await waitFor(() => ws.sent.some((m) => {
      const data = m.data as Record<string, unknown> | undefined
      return m.type === 'signal' && data?.kind === 'auth'
    }))

    const challenge = events.find(e => e.kind === 'challenge')
    expect(challenge?.autoAuth).toBe(true)
    const auths = ws.sent.filter(m => (m.data as Record<string, unknown> | undefined)?.kind === 'auth')
    expect(auths).toHaveLength(1)
    expect(Object.keys((auths[0].data as { tags: Record<string, string> }).tags)).toEqual(['fixed'])
    expect(storage.getItem(PASSWORDS_STORAGE_KEY)).toContain('MyPass!23')

    ws.receive({
      type: 'signal',
      connId,
      from: vec.hostId,
      data: {
        kind: 'auth-result',
        ok: false,
        reason: 'bad-code',
        remaining: 2,
      },
    })
    await waitFor(() => events.some(e => e.kind === 'auth-result'))
    const result = events.find(e => e.kind === 'auth-result')
    expect(result?.savedInvalid).toBe(true)
    expect(getSavedPassword(vec.hostId, storage)).toBe('')

    sendChallenge()
    await waitFor(() => events.filter(e => e.kind === 'challenge').length === 2)
    expect(events.filter(e => e.kind === 'challenge')[1]?.autoAuth).toBe(false)
    await new Promise(r => setTimeout(r, 20))
    expect(ws.sent.filter(m => (m.data as Record<string, unknown> | undefined)?.kind === 'auth')).toHaveLength(1)
  })

  it('对方只开临时验证码时不自动提交保存的密码', async () => {
    const vec = vectors.vectors.find(v => v.name === 'temp-ok-normalized')
    expect(vec).toBeTruthy()
    if (!vec)
      return
    storage.setItem('desk-web.deviceId', vec.viewerId)
    saveSavedPassword(vec.hostId, 'OldFixed!1', storage)

    const events: Array<Record<string, unknown>> = []
    const session = new RemoteSession({
      serverUrl: 'wss://test.invalid',
      peerId: vec.hostId,
      platform: 'android',
      deviceName: 'Workbench Web',
    })
    session.onSignal(data => events.push(data))
    session.start()
    const ws = FakeSocket.instances[0]
    ws.open()
    ws.receive({
      type: 'registered',
      deviceId: vec.viewerId,
      deviceKey: 'a'.repeat(16),
      iceServers: [],
    })
    await waitFor(() => ws.sent.some(m => m.type === 'connect'))
    const connId = String(ws.sent.find(m => m.type === 'connect')?.connId ?? '')
    ws.receive({
      type: 'signal',
      connId,
      from: vec.hostId,
      data: { kind: 'challenge', nonce: vec.nonce, ys: vec.challenge.ys },
    })
    await waitFor(() => events.some(e => e.kind === 'challenge'))
    expect(events.find(e => e.kind === 'challenge')?.autoAuth).toBe(false)
    await new Promise(r => setTimeout(r, 20))
    expect(ws.sent.some(m => (m.data as Record<string, unknown> | undefined)?.kind === 'auth')).toBe(false)
    expect(getSavedPassword(vec.hostId, storage)).toBe('OldFixed!1')
  })
})
