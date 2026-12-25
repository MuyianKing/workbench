import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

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

  /** 网络 / 对端把连接掐了 */
  drop(): void {
    this.readyState = 3
    this.onclose?.()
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

const HOST_ID = '111111111'
const VIEWER_ID = '222222222'
const DEVICE_KEY = 'a'.repeat(16)
const NONCE = '00112233445566778899aabbccddeeff'

interface Harness {
  session: RemoteSession
  /** 第一条信令连接 */
  ws: FakeSocket
  events: Array<Record<string, unknown>>
  counts: { lost: number, back: number }
}

/** 注册并发起连接；`active` 时再走完认证（进入通话） */
async function openSession(storage: ReturnType<typeof memoryStorage>, active = true): Promise<Harness> {
  storage.setItem('desk-web.deviceId', VIEWER_ID)
  const counts = { lost: 0, back: 0 }
  const events: Array<Record<string, unknown>> = []
  const session = new RemoteSession({
    serverUrl: 'wss://test.invalid',
    peerId: HOST_ID,
    platform: 'android',
    deviceName: 'Workbench Web',
    onSignalLost: () => {
      counts.lost++
    },
    onSignalingBack: () => {
      counts.back++
    },
  })
  session.onSignal(data => events.push(data))
  session.start()
  const ws = FakeSocket.instances[0]
  ws.open()
  ws.receive({
    type: 'registered',
    deviceId: VIEWER_ID,
    deviceKey: DEVICE_KEY,
    iceServers: [],
  })
  await waitFor(() => ws.sent.some(m => m.type === 'connect'))
  const connId = String(ws.sent.find(m => m.type === 'connect')?.connId ?? '')

  if (active) {
    ws.receive({
      type: 'signal',
      connId,
      from: HOST_ID,
      data: {
        kind: 'challenge',
        nonce: NONCE,
        ys: {
          temp: 'f'.repeat(512),
        },
      },
    })
    await waitFor(() => events.some(e => e.kind === 'challenge'))
    await session.submitCode('TEMPCODE', false)
    ws.receive({
      type: 'signal',
      connId,
      from: HOST_ID,
      data: {
        kind: 'auth-result',
        ok: true,
        via: 'temp',
        confirm: 'ab'.repeat(32),
        matched: 'temp',
      },
    })
    await waitFor(() => ws.sent.some(m => m.type === 'session-active'))
  }

  return { session, ws, events, counts }
}

describe('remoteSession 信令断线重连', () => {
  let storage: ReturnType<typeof memoryStorage>
  const sessions: RemoteSession[] = []

  beforeEach(() => {
    FakeSocket.instances = []
    storage = memoryStorage()
    ;(globalThis as { localStorage?: unknown }).localStorage = storage
    ;(globalThis as { WebSocket?: unknown }).WebSocket = FakeSocket
    vi.spyOn(console, 'warn').mockImplementation(() => {})
  })

  afterEach(async () => {
    for (const s of sessions)
      s.ended('test')
    sessions.length = 0
    // ended 的 bye 经发送链异步发出，等它跑完再撤掉全局 WebSocket
    await new Promise(r => setTimeout(r, 0))
    vi.restoreAllMocks()
    delete (globalThis as { localStorage?: unknown }).localStorage
    delete (globalThis as { WebSocket?: unknown }).WebSocket
  })

  async function open(active = true): Promise<Harness> {
    const h = await openSession(storage, active)
    sessions.push(h.session)
    return h
  }

  it('通话中信令掉线：通知 onSignalLost，退避后带原设备身份重新注册、发 session-active 并回调 onSignalingBack', async () => {
    const { ws, counts } = await open()
    expect(counts).toEqual({ lost: 0, back: 0 })

    ws.drop()
    expect(counts.lost).toBe(1)
    // 不立刻重连：先等 1s 退避
    expect(FakeSocket.instances).toHaveLength(1)

    await waitFor(() => FakeSocket.instances.length === 2, 3000)
    const ws2 = FakeSocket.instances[1]
    ws2.open()
    expect(ws2.sent[0]).toMatchObject({ type: 'register', deviceId: VIEWER_ID, deviceKey: DEVICE_KEY })
    expect(counts.back).toBe(0)

    ws2.receive({
      type: 'registered',
      deviceId: VIEWER_ID,
      deviceKey: DEVICE_KEY,
      iceServers: [],
    })
    await waitFor(() => counts.back === 1)
    expect(ws2.sent.some(m => m.type === 'session-active')).toBe(true)
    expect(counts.lost).toBe(1)
  })

  it('浏览器报有网（notifyOnline）：不等退避立刻重连信令；信令没断时不动作', async () => {
    const { session, ws, counts } = await open()
    expect(session.signalingOpen).toBe(true)

    // 信令正常连着：没有待重连的定时器，不该再开一条
    session.notifyOnline()
    expect(FakeSocket.instances).toHaveLength(1)

    ws.drop()
    expect(counts.lost).toBe(1)
    expect(session.signalingOpen).toBe(false)

    session.notifyOnline()
    expect(FakeSocket.instances).toHaveLength(2)
    // 还在连接中，不算连上
    expect(session.signalingOpen).toBe(false)

    // 已经在连了：不重复开
    session.notifyOnline()
    expect(FakeSocket.instances).toHaveLength(2)
  })

  it('还没进通话就掉线：照旧按 server-offline 结束，notifyOnline 不再重连', async () => {
    const { session, ws, events, counts } = await open(false)

    ws.drop()
    session.notifyOnline()
    await waitFor(() => events.some(e => e.kind === 'connect-error'))
    expect(events.find(e => e.kind === 'connect-error')?.reason).toBe('server-offline')
    expect(FakeSocket.instances).toHaveLength(1)
    expect(counts).toEqual({ lost: 0, back: 0 })
  })
})
