/**
 * 网页控制端的信令与会话状态机（控制端一侧的最小实现）。
 *
 * 对照 `apps/desktop/src-tauri/crates/ppdesk-core/src/session.rs` 的 Controller 流程：
 * 1. WebSocket 连信令服务器，register 拿 9 位 deviceId / deviceKey + iceServers；
 * 2. 发 connect {targetId, connId}；
 * 3. 收 challenge → SPAKE2 回 auth → 校验 auth-result 的 confirm 得到会话密钥 K；
 * 4. 校验 offer 的 fmac，把 offer 交给 viewer.js；viewer.js 的 answer 由这里补 fmac 后发出；
 * 5. 透传 ice / toast / bye，并把 server 的 connect-error / relay-full / kicked 转成 viewer.js 认识的 kind。
 *
 * 只做公网信令（浏览器拿不到 UDP 局域网发现）；会话与信令都在浏览器内存里，离开页面即结束。
 */

import type { Ctx, ViewerResponse } from './spake2'
import { detectH265Support } from './h265'
import { clearSavedPassword, getSavedPassword, rememberDecision, saveSavedPassword } from './passwords'
import { fingerprintMac, verifyFingerprintMac, viewerFinish, viewerRespond } from './spake2'

const DEFAULT_SERVER = 'wss://www.muyian.top'
const STORE_DEVICE_ID = 'desk-web.deviceId'
const STORE_DEVICE_KEY = 'desk-web.deviceKey'
const PING_INTERVAL_MS = 10_000
const RECONNECT_MIN_MS = 1_000
const RECONNECT_MAX_MS = 10_000
const MAX_SIGNAL_QUEUE = 100
const MAX_ICE_SERVERS = 16
const VERSION = '0.6.6'

export interface RemoteSessionOptions {
  serverUrl: string
  peerId: string
  platform: string
  deviceName: string
  /** 通话中信令 WebSocket 断了（不是自己主动结束时）：网页版靠它显示断线提示、开始计自动重连 */
  onSignalLost?: () => void
  /** 信令断过又重新注册上（通话中）：这之后才发得出消息，网页版靠它请被控端立刻重启 ICE */
  onSignalingBack?: () => void
  /** 被控端回报快捷指令后的最新状态（隐私屏图标点亮用） */
  onHostActionState?: (action: string, active: boolean) => void
}

export interface ViewerSessionInfo {
  connId: string
  peerId: string
  peerName: string
  peerRemark: string
  peerPlatform: string
  iceServers: unknown[]
  relayFull: boolean
  defaultQuality: string
}

type SignalHandler = (data: Record<string, unknown>) => void

function asRecord(v: unknown): Record<string, unknown> | null {
  return v && typeof v === 'object' && !Array.isArray(v)
    ? v as Record<string, unknown>
    : null
}

function str(v: unknown, max = 128): string {
  return typeof v === 'string'
    ? v.slice(0, max)
    : ''
}

function isDeviceId(v: string): boolean {
  return /^\d{9}$/.test(v)
}

function newUuid(): string {
  const c = globalThis.crypto
  if (c && typeof c.randomUUID === 'function')
    return c.randomUUID()
  const b = new Uint8Array(16)
  c.getRandomValues(b)
  b[6] = (b[6] & 0x0F) | 0x40
  b[8] = (b[8] & 0x3F) | 0x80
  const h = Array.from(b, x => x.toString(16).padStart(2, '0')).join('')
  return `${h.slice(0, 8)}-${h.slice(8, 12)}-${h.slice(12, 16)}-${h.slice(16, 20)}-${h.slice(20)}`
}

function sdpText(v: unknown): string {
  if (typeof v === 'string')
    return v
  const o = asRecord(v)
  return o
    ? str(o.sdp)
    : ''
}

function validPlatform(v: unknown): string {
  const p = typeof v === 'string'
    ? v
    : ''
  return p === 'mac' || p === 'win' || p === 'linux' || p === 'android' || p === 'ios'
    ? p
    : ''
}

function load(key: string): string {
  try {
    return globalThis.localStorage?.getItem(key) ?? ''
  }
  catch {
    return ''
  }
}

function save(key: string, value: string): void {
  try {
    globalThis.localStorage?.setItem(key, value)
  }
  catch {
    // 隐私模式或禁用 localStorage：本次会话内存里仍有
  }
}

export class RemoteSession {
  private readonly opts: RemoteSessionOptions
  private readonly connId = newUuid()
  private readonly session: ViewerSessionInfo
  private ws: WebSocket | null = null
  private state: 'idle' | 'connecting' | 'auth' | 'active' | 'ended' = 'idle'
  private finished = false
  private closed = false
  private connectSent = false
  private deviceId = ''
  private nonce: string | null = null
  private ys: Record<string, unknown> | null = null
  private pakeKeys: Record<string, Uint8Array> | null = null
  private key: Uint8Array | null = null
  private subscriber: SignalHandler | null = null
  private queue: Record<string, unknown>[] = []
  private sendChain: Promise<void> = Promise.resolve()
  private recvChain: Promise<void> = Promise.resolve()
  private pingTimer: ReturnType<typeof setInterval> | undefined
  private iceTimer: ReturnType<typeof setTimeout> | undefined
  private reconnectTimer: ReturnType<typeof setTimeout> | undefined
  private reconnectDelay = RECONNECT_MIN_MS
  private signalLost = false
  /** 本会话是否已经用保存的固定密码自动试过一次（每个挑战只试一次，失败后不再自动重试） */
  private autoTried = false
  private autoAuth = false
  private rememberPw = false
  private pendingPassword: string | null = null
  /** 当前 WebRTC 能收 H.265：认证消息里上报 h265:true，被控端据此选编码（旧内核保持 H.264） */
  private readonly h265 = detectH265Support()

  constructor(opts: RemoteSessionOptions) {
    this.opts = opts
    this.session = {
      connId: this.connId,
      peerId: opts.peerId,
      peerName: '',
      peerRemark: '',
      peerPlatform: '',
      iceServers: [],
      relayFull: false,
      defaultQuality: 'hd',
    }
    const id = load(STORE_DEVICE_ID)
    if (isDeviceId(id))
      this.deviceId = id
  }

  start(): void {
    if (this.ws)
      return
    this.state = 'connecting'
    this.openSocket()
  }

  /** 信令 WebSocket 当前连着（发得出消息） */
  get signalingOpen(): boolean {
    return !!this.ws && this.ws.readyState === WebSocket.OPEN
  }

  /**
   * 浏览器报告有网了（`online`）：通话中信令正在退避等待重连的，不等退避、立刻重连。
   * 退避最长 10s，而被控端的重启 offer 只能经信令送到本机，信令晚回来一秒就可能多丢一个 offer
   */
  notifyOnline(): void {
    if (!this.reconnectTimer || this.finished || this.closed || this.ws)
      return
    clearTimeout(this.reconnectTimer)
    this.reconnectTimer = undefined
    this.openSocket()
  }

  /** 打开（或重开）信令 WebSocket：通话中掉线会退避重连，带着同一份 deviceId / deviceKey 重新注册 */
  private openSocket(): void {
    let ws: WebSocket
    try {
      ws = new WebSocket(this.opts.serverUrl || DEFAULT_SERVER)
    }
    catch (err) {
      console.warn('[desk-web] 无法创建 WebSocket', err)
      if (this.state === 'active')
        this.scheduleReconnect()
      else
        this.endFromPeer('connect-error', 'server-offline')
      return
    }
    this.ws = ws
    ws.onopen = () => {
      if (this.ws !== ws)
        return
      this.reconnectDelay = RECONNECT_MIN_MS
      this.sendRaw(this.registerMessage())
      if (this.pingTimer)
        clearInterval(this.pingTimer)
      this.pingTimer = setInterval(() => {
        if (this.ws === ws && ws.readyState === WebSocket.OPEN)
          this.sendRaw({ type: 'ping' })
      }, PING_INTERVAL_MS)
    }
    ws.onmessage = (ev) => {
      let msg: Record<string, unknown> | null = null
      try {
        msg = asRecord(JSON.parse(String(ev.data)))
      }
      catch {
        return
      }
      if (!msg)
        return
      this.recvChain = this.recvChain.then(() => this.onServerMessage(msg as Record<string, unknown>)).catch(err => console.warn('[desk-web]', err))
    }
    ws.onerror = () => {
      // 随后会触发 onclose
    }
    ws.onclose = () => {
      if (this.ws === ws)
        this.ws = null
      this.clearTimers()
      if (this.finished || this.closed)
        return
      if (this.state !== 'active') {
        this.endFromPeer('connect-error', 'server-offline')
        return
      }
      console.warn('[desk-web] 信令连接已断开，媒体连接保持，稍后重连信令')
      if (!this.signalLost) {
        this.signalLost = true
        // 通知页面走断线重连提示；信令恢复后还能接上被控端 ICE 重启的 offer，恢复不了再由页面整条重连
        try {
          this.opts.onSignalLost?.()
        }
        catch {
          // ignore
        }
      }
      this.scheduleReconnect()
    }
  }

  private scheduleReconnect(): void {
    if (this.finished || this.closed || this.reconnectTimer)
      return
    const delay = this.reconnectDelay
    this.reconnectDelay = Math.min(RECONNECT_MAX_MS, Math.round(this.reconnectDelay * 1.8))
    this.reconnectTimer = setTimeout(() => {
      this.reconnectTimer = undefined
      if (!this.finished && !this.closed && !this.ws)
        this.openSocket()
    }, delay)
  }

  private registerMessage(): Record<string, unknown> {
    const msg: Record<string, unknown> = {
      type: 'register',
      name: this.opts.deviceName,
      platform: this.opts.platform,
      version: VERSION,
    }
    const id = load(STORE_DEVICE_ID)
    const key = load(STORE_DEVICE_KEY)
    if (isDeviceId(id) && /^[0-9a-f]{16,128}$/i.test(key)) {
      msg.deviceId = id
      msg.deviceKey = key
    }
    return msg
  }

  private sendRaw(msg: Record<string, unknown>): boolean {
    const ws = this.ws
    if (!ws || ws.readyState !== WebSocket.OPEN)
      return false
    try {
      ws.send(JSON.stringify(msg))
      return true
    }
    catch {
      return false
    }
  }

  private enqueueSend(fn: () => Promise<void> | void): void {
    this.sendChain = this.sendChain.then(fn).catch(err => console.warn('[desk-web] 发送失败', err))
  }

  private deliver(data: Record<string, unknown>): void {
    if (this.subscriber) {
      try {
        this.subscriber(data)
      }
      catch (err) {
        console.warn('[desk-web] viewer 信号处理异常', err)
      }
      return
    }
    if (this.queue.length < MAX_SIGNAL_QUEUE)
      this.queue.push(data)
  }

  onSignal(cb: SignalHandler): void {
    this.subscriber = cb
    const pending = this.queue.splice(0)
    for (const data of pending) cb(data)
  }

  getSession(): Promise<ViewerSessionInfo> {
    return Promise.resolve(this.session)
  }

  private setIce(msg: Record<string, unknown>): void {
    const list = msg.iceServers
    if (Array.isArray(list))
      this.session.iceServers = list.slice(0, MAX_ICE_SERVERS)
    const raw = msg.iceTtl
    const ttl = typeof raw === 'number'
      ? raw
      : typeof raw === 'string'
        ? Number(raw.trim())
        : Number.NaN
    if (!Number.isFinite(ttl) || ttl <= 0)
      return
    const delay = Math.max(60_000, Math.floor((ttl * 1000) / 2))
    if (this.iceTimer)
      clearTimeout(this.iceTimer)
    this.iceTimer = setTimeout(() => {
      if (this.ws?.readyState === WebSocket.OPEN)
        this.sendRaw({ type: 'ice-refresh' })
    }, delay)
  }

  private async onServerMessage(msg: Record<string, unknown>): Promise<void> {
    const type = str(msg.type, 32)
    switch (type) {
      case 'registered': {
        const id = str(msg.deviceId, 16)
        const key = str(msg.deviceKey, 160)
        if (isDeviceId(id)) {
          this.deviceId = id
          save(STORE_DEVICE_ID, id)
          if (/^[0-9a-f]{16,128}$/i.test(key))
            save(STORE_DEVICE_KEY, key)
        }
        this.setIce(msg)
        const wasLost = this.signalLost
        this.signalLost = false
        if (!this.connectSent && !this.finished && !this.closed) {
          this.connectSent = true
          this.sendRaw({ type: 'connect', targetId: this.opts.peerId, connId: this.connId })
        }
        else if (this.state === 'active') {
          // 信令掉线后重连：告诉服务器这条已建立的会话还在（与被控端 / 桌面控制端信令重连时一致）
          this.sendRaw({ type: 'session-active', connId: this.connId })
          if (wasLost) {
            try {
              this.opts.onSignalingBack?.()
            }
            catch {
              // ignore
            }
          }
        }
        break
      }
      case 'ice-servers':
        this.setIce(msg)
        break
      case 'pong':
        break
      case 'signal': {
        if (str(msg.connId) !== this.connId)
          return
        const from = msg.from === undefined || msg.from === null || msg.from === ''
          ? this.opts.peerId
          : str(msg.from, 16)
        if (from !== this.opts.peerId)
          return
        const data = asRecord(msg.data)
        if (!data)
          return
        await this.onPeerSignal(data)
        break
      }
      case 'bye': {
        if (str(msg.connId) && str(msg.connId) !== this.connId)
          return
        const reason = str(msg.reason, 64) || 'peer-closed'
        this.endFromPeer('bye', reason)
        break
      }
      case 'connect-error': {
        if (str(msg.connId) && str(msg.connId) !== this.connId)
          return
        this.endFromPeer('connect-error', str(msg.reason, 32) || 'invalid')
        break
      }
      case 'relay-full': {
        if (str(msg.connId) && str(msg.connId) !== this.connId)
          return
        this.session.relayFull = true
        this.deliver({ kind: 'relay-full' })
        break
      }
      case 'kicked':
        this.endFromPeer('bye', 'kicked')
        break
      case 'error':
        console.warn('[desk-web] 信令服务器错误', str(msg.message, 200))
        break
      default:
        break
    }
  }

  private async onPeerSignal(data: Record<string, unknown>): Promise<void> {
    const kind = str(data.kind, 32)
    switch (kind) {
      case 'challenge':
        await this.onChallenge(data)
        break
      case 'auth-result':
        await this.onAuthResult(data)
        break
      case 'offer':
        await this.onOffer(data)
        break
      case 'ice': {
        if (this.state !== 'active')
          return
        const candidate = asRecord(data.candidate)
        if (candidate)
          this.deliver({ kind: 'ice', candidate })
        break
      }
      case 'host-action-state': {
        if (this.state === 'active')
          this.opts.onHostActionState?.(str(data.action, 32), data.active === true)
        break
      }
      case 'toast': {
        const msg = str(data.msg, 200)
        if (msg)
          this.deliver({ kind: 'toast', msg })
        break
      }
      case 'hangup': {
        if (this.state === 'active')
          this.deliver({ ...data })
        break
      }
      default: {
        if (this.state === 'active')
          this.deliver({ ...data })
        break
      }
    }
  }

  private async onChallenge(data: Record<string, unknown>): Promise<void> {
    const nonce = str(data.nonce, 128)
    if (nonce.length < 16 || !/^[0-9a-f]+$/i.test(nonce))
      return
    if (this.state !== 'connecting' && this.state !== 'auth')
      return
    this.nonce = nonce
    const ys = asRecord(data.ys)
    this.ys = ys
    this.pakeKeys = null
    this.state = 'auth'
    const hostName = str(data.hostName, 64)
    if (hostName)
      this.session.peerName = hostName
    const hostPlatform = validPlatform(data.hostPlatform)
    if (hostPlatform)
      this.session.peerPlatform = hostPlatform
    // 记住了这台设备的固定密码：第一个 challenge 自动用它认证（每个会话只试一次）
    // 对方没开固定密码（ys 里没有 fixed）时不试，免得白白消耗对方的失败次数；保存的密码保留
    const hasFixed = !!ys && typeof ys.fixed === 'string'
    const savedPw = !this.autoTried && hasFixed
      ? getSavedPassword(this.opts.peerId)
      : ''
    this.autoAuth = !!savedPw
    if (savedPw)
      this.autoTried = true
    this.rememberPw = false
    this.pendingPassword = null
    this.deliver({
      kind: 'challenge',
      nonce,
      hostName: this.session.peerName,
      hostPlatform: this.session.peerPlatform,
      autoAuth: this.autoAuth,
    })
    if (savedPw)
      void this.respondCode(savedPw, true)
  }

  private async onAuthResult(data: Record<string, unknown>): Promise<void> {
    const ok = data.ok === true
    if (!ok) {
      this.pakeKeys = null
      const reason = str(data.reason, 32) || 'bad-code'
      const wasAuto = this.autoAuth
      this.autoAuth = false
      this.rememberPw = false
      this.pendingPassword = null
      const out: Record<string, unknown> = {
        kind: 'auth-result',
        ok: false,
        reason,
      }
      if (typeof data.remaining === 'number')
        out.remaining = data.remaining
      if (wasAuto && reason === 'bad-code') {
        clearSavedPassword(this.opts.peerId)
        out.savedInvalid = true
        console.warn('[desk-web] 保存的固定密码已失效，已清除')
      }
      this.deliver(out)
      return
    }
    if (this.state !== 'auth')
      return
    const keys = this.pakeKeys
    this.pakeKeys = null
    const via = str(data.via, 16)
    const confirm = str(data.confirm, 64)
    const key = await viewerFinish(keys, via, confirm)
    if (!key) {
      console.warn('[desk-web] 被控端确认值校验失败，可能遭到中间人攻击')
      this.sendRaw({ type: 'bye', connId: this.connId, reason: 'insecure' })
      this.endFromPeer('bye', 'insecure')
      return
    }
    const matched = str(data.matched, 16)
    const auto = this.autoAuth
    this.autoAuth = false
    let saved = false
    if (!auto) {
      const pending = this.pendingPassword
      const decision = rememberDecision(this.rememberPw, via, matched)
      if (decision === 'clear') {
        clearSavedPassword(this.opts.peerId)
      }
      else if (decision === 'save' && pending) {
        saveSavedPassword(this.opts.peerId, pending)
        saved = true
      }
    }
    this.pendingPassword = null
    this.rememberPw = false
    this.key = key
    this.state = 'active'
    this.sendRaw({ type: 'session-active', connId: this.connId })
    const out: Record<string, unknown> = {
      kind: 'auth-result',
      ok: true,
      via,
      autoAuth: auto,
      pwSaved: saved,
    }
    if (matched)
      out.matched = matched
    this.deliver(out)
  }

  private async onOffer(data: Record<string, unknown>): Promise<void> {
    if (this.state !== 'active' || !this.key)
      return
    const sdp = sdpText(data.sdp)
    if (!sdp)
      return
    const fmac = str(data.fmac, 64)
    if (!(await verifyFingerprintMac(this.key, 'offer', sdp, fmac))) {
      console.warn('[desk-web] offer 的 DTLS 指纹校验失败，可能遭到中间人攻击')
      this.sendRaw({ type: 'bye', connId: this.connId, reason: 'insecure' })
      this.endFromPeer('bye', 'insecure')
      return
    }
    this.deliver({ kind: 'offer', sdp: data.sdp })
  }

  async submitCode(code: string, remember = false): Promise<void> {
    if (this.state !== 'auth' || !this.nonce || !this.ys)
      return
    this.autoAuth = false
    this.rememberPw = remember === true
    this.pendingPassword = remember === true
      ? code
      : null
    await this.respondCode(code, false)
  }

  /** 用 code 回应当前 challenge；fixedOnly = 用保存的密码自动认证（只回应 fixed 份额） */
  private async respondCode(code: string, fixedOnly: boolean): Promise<void> {
    if (this.state !== 'auth' || !this.nonce || !this.ys)
      return
    const ctx: Ctx = { nonce: this.nonce, hostId: this.opts.peerId, viewerId: this.deviceId }
    const ys = fixedOnly
      ? { fixed: this.ys.fixed }
      : this.ys
    this.nonce = null
    let r: ViewerResponse | null = null
    try {
      r = await viewerRespond(ys, code, ctx)
    }
    catch (err) {
      console.error('[desk-web] SPAKE2 计算失败', err)
    }
    this.pakeKeys = r ? r.keys : null
    const xs = r
      ? r.xs
      : {}
    const tags = r
      ? r.tags
      : {}
    this.enqueueSend(() => {
      const data: Record<string, unknown> = { kind: 'auth', xs, tags }
      if (this.h265)
        data.h265 = true
      this.sendRaw({
        type: 'signal',
        connId: this.connId,
        data,
      })
    })
  }

  /** 手机端快捷指令：走已认证的被控会话（signal.data.kind = host-action），不依赖 WebRTC 数据通道 */
  sendHostAction(action: string): boolean {
    if (action !== 'privacy' && action !== 'shutdown')
      return false
    if (this.state !== 'active')
      return false
    return this.sendRaw({
      type: 'signal',
      connId: this.connId,
      data: { kind: 'host-action', action },
    })
  }

  /** viewer.js 发来的信号：answer 补 fmac、relay 转 session-relay，其它按 active 门槛转发 */
  sendSignal(data: unknown): void {
    const d = asRecord(data)
    if (!d)
      return
    const kind = str(d.kind, 32)
    if (kind === 'relay') {
      if (this.state === 'active')
        this.sendRaw({ type: 'session-relay', connId: this.connId, on: d.on === true })
      return
    }
    if (kind !== 'answer' && kind !== 'ice' && kind !== 'hangup' && kind !== 'punch' && kind !== 'renegotiate')
      return
    if (kind === 'answer') {
      this.enqueueSend(async () => {
        if (this.state !== 'active' || !this.key)
          return
        const sdp = sdpText(d.sdp)
        if (!sdp)
          return
        const fmac = await fingerprintMac(this.key, 'answer', sdp)
        if (!fmac)
          return
        this.sendRaw({
          type: 'signal',
          connId: this.connId,
          data: { kind: 'answer', sdp: d.sdp, fmac },
        })
      })
      return
    }
    if (kind !== 'hangup' && this.state !== 'active')
      return
    this.enqueueSend(() => {
      this.sendRaw({ type: 'signal', connId: this.connId, data: d })
    })
  }

  /** viewer 自己判定结束：告诉对方并结束（页面保留「重新连接」按钮） */
  ended(reason: string): void {
    if (this.finished)
      return
    this.state = 'ended'
    this.finished = true
    this.enqueueSend(() => {
      this.sendRaw({ type: 'bye', connId: this.connId, reason: reason || 'closed' })
      this.closeSocket()
    })
  }

  /** 用户主动关闭窗口：发 bye、关信令并回到入口页 */
  close(reason: string): void {
    if (this.closed)
      return
    this.closed = true
    this.finished = true
    this.state = 'ended'
    this.enqueueSend(() => {
      this.sendRaw({ type: 'bye', connId: this.connId, reason: reason || 'closed' })
      this.closeSocket()
      try {
        window.location.href = './'
      }
      catch {
        // 非浏览器环境（单测）忽略
      }
    })
  }

  private endFromPeer(kind: 'bye' | 'connect-error', reason: string): void {
    if (this.finished || this.closed)
      return
    this.state = 'ended'
    this.finished = true
    this.deliver({ kind, reason })
    this.closeSocket()
  }

  private closeSocket(): void {
    this.clearTimers()
    if (this.reconnectTimer) {
      clearTimeout(this.reconnectTimer)
      this.reconnectTimer = undefined
    }
    const ws = this.ws
    this.ws = null
    if (ws && (ws.readyState === WebSocket.OPEN || ws.readyState === WebSocket.CONNECTING)) {
      try {
        ws.close()
      }
      catch {
        // ignore
      }
    }
  }

  private clearTimers(): void {
    if (this.pingTimer) {
      clearInterval(this.pingTimer)
      this.pingTimer = undefined
    }
    if (this.iceTimer) {
      clearTimeout(this.iceTimer)
      this.iceTimer = undefined
    }
  }
}

export { DEFAULT_SERVER }
