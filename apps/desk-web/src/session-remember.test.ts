import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

import { getSavedPassword, saveSavedPassword } from './passwords'
import { RemoteSession } from './session'

vi.mock('./spake2', () => ({
  fingerprintMac: vi.fn(async () => ''),
  verifyFingerprintMac: vi.fn(async () => true),
  viewerFinish: vi.fn(async () => new Uint8Array([1, 2, 3])),
  viewerRespond: vi.fn(async () => ({
    xs: {},
    tags: {},
    keys: {
      fixed: new Uint8Array([1]),
    },
  })),
}))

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

async function waitFor(check: () => boolean, timeout = 2000): Promise<void> {
  const start = Date.now()
  while (!check()) {
    if (Date.now() - start > timeout)
      throw new Error('waitFor timeout')
    await new Promise(r => setTimeout(r, 5))
  }
}

const NONCE = '00112233445566778899aabbccddeeff'

async function openSession(peerId: string, viewerId: string, storage: ReturnType<typeof memoryStorage>) {
  storage.setItem('desk-web.deviceId', viewerId)
  const events: Array<Record<string, unknown>> = []
  const session = new RemoteSession({
    serverUrl: 'wss://test.invalid',
    peerId,
    platform: 'android',
    deviceName: 'Workbench Web',
  })
  session.onSignal(data => events.push(data))
  session.start()
  const ws = FakeSocket.instances[0]
  ws.open()
  ws.receive({
    type: 'registered',
    deviceId: viewerId,
    deviceKey: 'a'.repeat(16),
    iceServers: [],
  })
  await waitFor(() => ws.sent.some(m => m.type === 'connect'))
  const connId = String(ws.sent.find(m => m.type === 'connect')?.connId ?? '')
  const challenge = async (ys: Record<string, string>): Promise<void> => {
    ws.receive({
      type: 'signal',
      connId,
      from: peerId,
      data: { kind: 'challenge', nonce: NONCE, ys },
    })
    const before = events.filter(e => e.kind === 'challenge').length
    await waitFor(() => events.filter(e => e.kind === 'challenge').length > before)
  }
  const authResult = async (data: Record<string, unknown>): Promise<void> => {
    ws.receive({
      type: 'signal',
      connId,
      from: peerId,
      data: { kind: 'auth-result', ...data },
    })
    const before = events.filter(e => e.kind === 'auth-result').length
    await waitFor(() => events.filter(e => e.kind === 'auth-result').length > before)
  }
  return {
    session,
    ws,
    events,
    challenge,
    authResult,
  }
}

describe('remoteSession 手动记住密码', () => {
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
    delete (globalThis as { RTCRtpReceiver?: unknown }).RTCRtpReceiver
  })

  it('勾选记住密码且固定密码认证成功时保存，返回 pwSaved', async () => {
    const { session, events, challenge, authResult } = await openSession('111111111', '222222222', storage)
    await challenge({
      fixed: 'f'.repeat(512),
    })
    expect(events.find(e => e.kind === 'challenge')?.autoAuth).toBe(false)
    await session.submitCode('MyPass!23', true)
    await authResult({
      ok: true,
      via: 'fixed',
      confirm: 'ab'.repeat(32),
      matched: 'fixed',
    })
    const result = events.find(e => e.kind === 'auth-result')
    expect(result?.ok).toBe(true)
    expect(result?.autoAuth).toBe(false)
    expect(result?.pwSaved).toBe(true)
    expect(getSavedPassword('111111111', storage)).toBe('MyPass!23')
  })

  it('没勾记住密码时认证成功会清掉之前保存的密码', async () => {
    saveSavedPassword('111111111', 'OldFixed!1', storage)
    const { session, challenge, authResult } = await openSession('111111111', '222222222', storage)
    // 只开临时验证码：不触发自动认证，走手动提交
    await challenge({
      temp: 'f'.repeat(512),
    })
    await session.submitCode('TEMPCODE', false)
    await authResult({
      ok: true,
      via: 'temp',
      confirm: 'ab'.repeat(32),
      matched: 'temp',
    })
    expect(getSavedPassword('111111111', storage)).toBe('')
  })

  it('webRTC 能力支持 H.265 时认证消息带 h265:true，不支持时不带', async () => {
    ;(globalThis as unknown as { RTCRtpReceiver?: unknown }).RTCRtpReceiver = {
      getCapabilities: () => ({
        codecs: [
          { mimeType: 'video/H265', sdpFmtpLine: 'profile-id=1;level-id=150' },
        ],
      }),
    }
    const withH265 = await openSession('111111111', '222222222', storage)
    await withH265.challenge({
      temp: 'f'.repeat(512),
    })
    await withH265.session.submitCode('TEMPCODE', false)
    await waitFor(() => withH265.ws.sent.some(m => (m.data as Record<string, unknown> | undefined)?.kind === 'auth'))
    const authWithH265 = withH265.ws.sent.find(m => (m.data as Record<string, unknown> | undefined)?.kind === 'auth')
    expect((authWithH265?.data as Record<string, unknown>).h265).toBe(true)

    delete (globalThis as { RTCRtpReceiver?: unknown }).RTCRtpReceiver
    FakeSocket.instances = []
    const withoutH265 = await openSession('111111111', '222222222', storage)
    await withoutH265.challenge({
      temp: 'f'.repeat(512),
    })
    await withoutH265.session.submitCode('TEMPCODE', false)
    await waitFor(() => withoutH265.ws.sent.some(m => (m.data as Record<string, unknown> | undefined)?.kind === 'auth'))
    const authWithoutH265 = withoutH265.ws.sent.find(m => (m.data as Record<string, unknown> | undefined)?.kind === 'auth')
    expect((authWithoutH265?.data as Record<string, unknown>).h265).toBeUndefined()
  })
})
