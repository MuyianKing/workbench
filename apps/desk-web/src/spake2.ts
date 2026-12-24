/**
 * PP远程验证码认证：SPAKE2（乘法群版本，RFC 3526 group 14）+ DTLS 指纹绑定（fmac）。
 *
 * 逐函数移植自 `apps/desktop/src-tauri/crates/ppdesk-auth`，与 Rust 版**字节级一致**，
 * 由 `apps/desktop/src-tauri/testdata/auth-vectors.json` 做单测对拍。
 *
 * 哈希优先走 WebCrypto（`crypto.subtle`）；局域网 `http://` 不是安全上下文时退回内置的
 * 纯 JS SHA-256 / SHA-512 / HMAC 实现（常量化自 FIPS 180-4 的素数根公式，启动时算一次）。
 */

export type VerifyType = 'temp' | 'fixed'

export interface Ctx {
  nonce: string
  hostId: string
  viewerId: string
}

export interface RandomSource {
  bytes: (n: number) => Uint8Array
}

export interface ViewerResponse {
  xs: Record<string, string>
  tags: Record<string, string>
  keys: Record<string, Uint8Array>
}

const VERIFY_TYPES: VerifyType[] = ['temp', 'fixed']
export const ELEM_HEX = 512

/** RFC 3526 2048-bit MODP Group 14 素数 */
const P_HEX = 'ffffffffffffffffc90fdaa22168c234c4c6628b80dc1cd1'
  + '29024e088a67cc74020bbea63b139b22514a08798e3404dd'
  + 'ef9519b3cd3a431b302b0a6df25f14374fe1356d6d51c245'
  + 'e485b576625e7ec6f44c42e9a637ed6b0bff5cb6f406b7ed'
  + 'ee386bfb5a899fa5ae9f24117c4b1fe649286651ece45b3d'
  + 'c2007cb8a163bf0598da48361c55d39a69163fa8fd24cf5f'
  + '83655d23dca3ad961c62f356208552bb9ed529077096966d'
  + '670c354e4abc9804f1746c08ca18217c32905e462e36ce3b'
  + 'e39e772c180e86039b2783a2ec07a28fb5c55df06f4c52c9'
  + 'de2bcbf6955817183995497cea956ae515d2261898fa0510'
  + '15728e5a8aacaa68ffffffffffffffff'

export interface Group {
  p: bigint
  q: bigint
  g: bigint
  m: bigint
  n: bigint
}

const encoder = new TextEncoder()

function utf8(s: string): Uint8Array {
  return encoder.encode(s)
}

function toArrayBuffer(bytes: Uint8Array): ArrayBuffer {
  const out = new ArrayBuffer(bytes.byteLength)
  new Uint8Array(out).set(bytes)
  return out
}

export function bytesToHex(bytes: Uint8Array): string {
  let out = ''
  for (const b of bytes) out += b.toString(16).padStart(2, '0')
  return out
}

export function hexToBytes(hex: string): Uint8Array | null {
  if (hex.length % 2 !== 0 || !/^[0-9a-f]*$/i.test(hex))
    return null
  const out = new Uint8Array(hex.length / 2)
  for (let i = 0; i < out.length; i++) out[i] = Number.parseInt(hex.slice(i * 2, i * 2 + 2), 16)
  return out
}

function bytesToBigInt(bytes: Uint8Array): bigint {
  let x = 0n
  for (const b of bytes) x = (x << 8n) | BigInt(b)
  return x
}

export function modPow(base: bigint, exp: bigint, mod: bigint): bigint {
  let result = 1n
  let b = base % mod
  let e = exp
  while (e > 0n) {
    if ((e & 1n) === 1n)
      result = (result * b) % mod
    b = (b * b) % mod
    e >>= 1n
  }
  return result
}

// ---------------------------------------------------------------- 纯 JS 哈希后备（无 WebCrypto 时）

function firstPrimes(count: number): number[] {
  const primes: number[] = []
  for (let n = 2; primes.length < count; n++) {
    let ok = true
    for (const p of primes) {
      if (p * p > n)
        break
      if (n % p === 0) {
        ok = false
        break
      }
    }
    if (ok)
      primes.push(n)
  }
  return primes
}

function integerRoot(n: bigint, k: bigint): bigint {
  if (n < 2n)
    return n
  const bits = n.toString(2).length
  let x = 1n << BigInt(Math.ceil(bits / Number(k)))
  for (;;) {
    const xk1 = x ** (k - 1n)
    const y = ((k - 1n) * x + n / xk1) / k
    if (y >= x)
      return x
    x = y
  }
}

function shaConstants(words: 32 | 64): { k: bigint[], h: bigint[] } {
  const width = BigInt(words)
  const mask = (1n << width) - 1n
  const primes = firstPrimes(80)
  const frac = (p: number, root: number): bigint => {
    const value = BigInt(p) << (width * BigInt(root))
    return integerRoot(value, BigInt(root)) & mask
  }
  return {
    k: primes.map(p => frac(p, 3)),
    h: primes.slice(0, 8).map(p => frac(p, 2)),
  }
}

let sha256Const: { k: bigint[], h: bigint[] } | undefined
let sha512Const: { k: bigint[], h: bigint[] } | undefined

function getSha256Const(): { k: bigint[], h: bigint[] } {
  sha256Const ??= shaConstants(32)
  return sha256Const
}

function getSha512Const(): { k: bigint[], h: bigint[] } {
  sha512Const ??= shaConstants(64)
  return sha512Const
}

function padMessage(data: Uint8Array, blockSize: number, lengthBytes: number): Uint8Array {
  const total = Math.ceil((data.length + 1 + lengthBytes) / blockSize) * blockSize
  const out = new Uint8Array(total)
  out.set(data)
  out[data.length] = 0x80
  let v = BigInt(data.length) * 8n
  for (let i = 0; i < lengthBytes; i++) {
    out[total - 1 - i] = Number(v & 0xFFn)
    v >>= 8n
  }
  return out
}

function readWordBE(bytes: Uint8Array, off: number, bytesPerWord: number): bigint {
  let v = 0n
  for (let i = 0; i < bytesPerWord; i++) v = (v << 8n) | BigInt(bytes[off + i])
  return v
}

function writeWordBE(out: Uint8Array, off: number, value: bigint, bytesPerWord: number): void {
  let v = value
  for (let i = bytesPerWord - 1; i >= 0; i--) {
    out[off + i] = Number(v & 0xFFn)
    v >>= 8n
  }
}

function concatBytes(a: Uint8Array, b: Uint8Array): Uint8Array {
  const out = new Uint8Array(a.length + b.length)
  out.set(a)
  out.set(b, a.length)
  return out
}

/** 纯 JS SHA-256（局域网 http 等没有 WebCrypto 的环境用） */
export function sha256Pure(data: Uint8Array): Uint8Array {
  const { k, h } = getSha256Const()
  const mask = 0xFFFFFFFFn
  const rotr = (x: bigint, n: bigint): bigint => ((x >> n) | (x << (32n - n))) & mask
  const padded = padMessage(data, 64, 8)
  const H = h.slice()
  const w = Array.from({ length: 64 }).fill(0n) as bigint[]
  for (let off = 0; off < padded.length; off += 64) {
    for (let i = 0; i < 16; i++) w[i] = readWordBE(padded, off + i * 4, 4)
    for (let i = 16; i < 64; i++) {
      const s0 = rotr(w[i - 15], 7n) ^ rotr(w[i - 15], 18n) ^ (w[i - 15] >> 3n)
      const s1 = rotr(w[i - 2], 17n) ^ rotr(w[i - 2], 19n) ^ (w[i - 2] >> 10n)
      w[i] = (w[i - 16] + s0 + w[i - 7] + s1) & mask
    }
    let [a, b, c, d, e, f, g, hh] = H
    for (let i = 0; i < 64; i++) {
      const s1 = rotr(e, 6n) ^ rotr(e, 11n) ^ rotr(e, 25n)
      const ch = (e & f) ^ ((~e & mask) & g)
      const t1 = (hh + s1 + ch + k[i] + w[i]) & mask
      const s0 = rotr(a, 2n) ^ rotr(a, 13n) ^ rotr(a, 22n)
      const maj = (a & b) ^ (a & c) ^ (b & c)
      const t2 = (s0 + maj) & mask
      hh = g
      g = f
      f = e
      e = (d + t1) & mask
      d = c
      c = b
      b = a
      a = (t1 + t2) & mask
    }
    H[0] = (H[0] + a) & mask
    H[1] = (H[1] + b) & mask
    H[2] = (H[2] + c) & mask
    H[3] = (H[3] + d) & mask
    H[4] = (H[4] + e) & mask
    H[5] = (H[5] + f) & mask
    H[6] = (H[6] + g) & mask
    H[7] = (H[7] + hh) & mask
  }
  const out = new Uint8Array(32)
  for (let i = 0; i < 8; i++) writeWordBE(out, i * 4, H[i], 4)
  return out
}

/** 纯 JS SHA-512（局域网 http 等没有 WebCrypto 的环境用） */
export function sha512Pure(data: Uint8Array): Uint8Array {
  const { k, h } = getSha512Const()
  const mask = 0xFFFFFFFFFFFFFFFFn
  const rotr = (x: bigint, n: bigint): bigint => ((x >> n) | (x << (64n - n))) & mask
  const padded = padMessage(data, 128, 16)
  const H = h.slice()
  const w = Array.from({ length: 80 }).fill(0n) as bigint[]
  for (let off = 0; off < padded.length; off += 128) {
    for (let i = 0; i < 16; i++) w[i] = readWordBE(padded, off + i * 8, 8)
    for (let i = 16; i < 80; i++) {
      const s0 = rotr(w[i - 15], 1n) ^ rotr(w[i - 15], 8n) ^ (w[i - 15] >> 7n)
      const s1 = rotr(w[i - 2], 19n) ^ rotr(w[i - 2], 61n) ^ (w[i - 2] >> 6n)
      w[i] = (w[i - 16] + s0 + w[i - 7] + s1) & mask
    }
    let [a, b, c, d, e, f, g, hh] = H
    for (let i = 0; i < 80; i++) {
      const s1 = rotr(e, 14n) ^ rotr(e, 18n) ^ rotr(e, 41n)
      const ch = (e & f) ^ ((~e & mask) & g)
      const t1 = (hh + s1 + ch + k[i] + w[i]) & mask
      const s0 = rotr(a, 28n) ^ rotr(a, 34n) ^ rotr(a, 39n)
      const maj = (a & b) ^ (a & c) ^ (b & c)
      const t2 = (s0 + maj) & mask
      hh = g
      g = f
      f = e
      e = (d + t1) & mask
      d = c
      c = b
      b = a
      a = (t1 + t2) & mask
    }
    H[0] = (H[0] + a) & mask
    H[1] = (H[1] + b) & mask
    H[2] = (H[2] + c) & mask
    H[3] = (H[3] + d) & mask
    H[4] = (H[4] + e) & mask
    H[5] = (H[5] + f) & mask
    H[6] = (H[6] + g) & mask
    H[7] = (H[7] + hh) & mask
  }
  const out = new Uint8Array(64)
  for (let i = 0; i < 8; i++) writeWordBE(out, i * 8, H[i], 8)
  return out
}

export function hmacSha256Pure(key: Uint8Array, msg: Uint8Array): Uint8Array {
  const block = 64
  const k = key.length > block
    ? sha256Pure(key)
    : key
  const padKey = new Uint8Array(block)
  padKey.set(k)
  const ikey = new Uint8Array(block)
  const okey = new Uint8Array(block)
  for (let i = 0; i < block; i++) {
    ikey[i] = padKey[i] ^ 0x36
    okey[i] = padKey[i] ^ 0x5C
  }
  const inner = sha256Pure(concatBytes(ikey, msg))
  return sha256Pure(concatBytes(okey, inner))
}

function hasSubtle(): boolean {
  return typeof globalThis.crypto?.subtle?.digest === 'function'
}

async function digest(alg: 'SHA-256' | 'SHA-512', data: Uint8Array): Promise<Uint8Array> {
  if (hasSubtle()) {
    const out = await globalThis.crypto.subtle.digest(alg, toArrayBuffer(data))
    return new Uint8Array(out)
  }
  return alg === 'SHA-512'
    ? sha512Pure(data)
    : sha256Pure(data)
}

export async function sha512(data: Uint8Array): Promise<Uint8Array> {
  return digest('SHA-512', data)
}

export async function sha256(data: Uint8Array): Promise<Uint8Array> {
  return digest('SHA-256', data)
}

export async function hmacSha256(key: Uint8Array, msg: string | Uint8Array): Promise<Uint8Array> {
  const data = typeof msg === 'string'
    ? utf8(msg)
    : msg
  if (typeof globalThis.crypto?.subtle?.importKey === 'function') {
    const k = await globalThis.crypto.subtle.importKey('raw', toArrayBuffer(key), { name: 'HMAC', hash: 'SHA-256' }, false, ['sign'])
    const sig = await globalThis.crypto.subtle.sign('HMAC', k, toArrayBuffer(data))
    return new Uint8Array(sig)
  }
  return hmacSha256Pure(key, data)
}

async function hmacHex(key: Uint8Array, msg: string): Promise<string> {
  return bytesToHex(await hmacSha256(key, msg))
}

/** 群元素编码：512 字符小写 hex，左补 0 */
export function toHex(x: bigint): string {
  return x.toString(16).padStart(ELEM_HEX, '0')
}

/** 标量 / w 的 hex：不补零的小写 hex */
export function scalarHex(x: bigint): string {
  return x.toString(16)
}

async function hashToGroupWith(p: bigint, label: string): Promise<bigint> {
  const parts: Uint8Array[] = []
  for (let i = 0; i < 5; i++) parts.push(await sha512(utf8(`${label}|${i}`)))
  const buf = new Uint8Array(parts.reduce((n, x) => n + x.byteLength, 0))
  let off = 0
  for (const part of parts) {
    buf.set(part, off)
    off += part.byteLength
  }
  const h = bytesToBigInt(buf) % p
  return modPow(h, 2n, p)
}

let groupPromise: Promise<Group> | undefined

export function group(): Promise<Group> {
  if (!groupPromise) {
    groupPromise = (async () => {
      const p = BigInt(`0x${P_HEX}`)
      const q = (p - 1n) >> 1n
      const g = 2n
      const m = await hashToGroupWith(p, 'PPDesk SPAKE2 M v1')
      const n = await hashToGroupWith(p, 'PPDesk SPAKE2 N v1')
      return { p, q, g, m, n }
    })()
  }
  return groupPromise
}

export function isJsSpace(c: string): boolean {
  return /\s/.test(c)
}

function isJsLineTerminator(c: string): boolean {
  return c === '\n' || c === '\r' || c === '\u2028' || c === '\u2029'
}

/**
 * 验证码规整：临时码去掉全部空白并转大写（不区分大小写）；固定密码只去首尾空白，区分大小写。
 * JS 正则 `\s` 与 `String.prototype.trim` 的空白集合与 Rust 版 `is_js_space` 一致。
 */
export function normalizeCode(t: VerifyType, code: string): string {
  if (t === 'temp')
    return code.replace(/\s+/g, '').toUpperCase()
  return code.replace(/^\s+|\s+$/g, '')
}

/** w = BE(sha512(utf8('PPDesk-pw|' + type + '|' + normalizeCode(type, code)))) mod q */
export async function passwordScalar(t: VerifyType, code: string): Promise<bigint> {
  const g = await group()
  const h = await sha512(utf8(`PPDesk-pw|${t}|${normalizeCode(t, code)}`))
  return bytesToBigInt(h) % g.q
}

/** 解析并校验群元素：正好 512 hex 字符、1 < x < p-1、x^q mod p == 1；不合法返回 null */
export async function parseElement(hex: string): Promise<bigint | null> {
  if (hex.length !== ELEM_HEX || !/^[0-9a-f]+$/i.test(hex))
    return null
  const g = await group()
  const x = BigInt(`0x${hex}`)
  if (x <= 1n || x >= g.p - 1n)
    return null
  if (modPow(x, g.q, g.p) !== 1n)
    return null
  return x
}

const osRandom: RandomSource = {
  bytes(n: number): Uint8Array {
    const out = new Uint8Array(n)
    globalThis.crypto.getRandomValues(out)
    return out
  },
}

/** 随机标量 = BE(40 字节) mod q，≤1 时重取 */
export async function randScalar(rng: RandomSource = osRandom): Promise<bigint> {
  const g = await group()
  for (;;) {
    const s = bytesToBigInt(rng.bytes(40)) % g.q
    if (s > 1n)
      return s
  }
}

export function keyInput(ctx: Ctx, t: VerifyType, x: bigint, y: bigint, z: bigint, w: bigint): string {
  return [
    'PPDesk-SPAKE2-v1',
    t,
    ctx.nonce,
    ctx.hostId,
    ctx.viewerId,
    toHex(x),
    toHex(y),
    toHex(z),
    scalarHex(w),
  ].join('|')
}

/**
 * 控制端：用用户输入的码对每个合法的 Y 计算 X、会话密钥和确认值；一个都没有时返回 null。
 * `ys` 为 challenge 里的 `{temp?: 512hex, fixed?: 512hex}`。
 */
export async function viewerRespond(
  ys: Record<string, unknown>,
  code: string,
  ctx: Ctx,
  rng: RandomSource = osRandom,
): Promise<ViewerResponse | null> {
  const g = await group()
  const xs: Record<string, string> = {}
  const tags: Record<string, string> = {}
  const keys: Record<string, Uint8Array> = {}
  let any = false
  for (const t of VERIFY_TYPES) {
    const raw = ys[t]
    if (typeof raw !== 'string')
      continue
    const bigY = await parseElement(raw)
    if (!bigY)
      continue
    const w = await passwordScalar(t, code)
    const x = await randScalar(rng)
    const bigX = (modPow(g.g, x, g.p) * modPow(g.m, w, g.p)) % g.p
    const base = (bigY * modPow(g.n, g.q - w, g.p)) % g.p
    const z = modPow(base, x, g.p)
    const key = await sha256(utf8(keyInput(ctx, t, bigX, bigY, z, w)))
    const tag = await hmacHex(key, 'viewer-confirm')
    xs[t] = toHex(bigX)
    tags[t] = tag
    keys[t] = key
    any = true
  }
  return any
    ? { xs, tags, keys }
    : null
}

/** 常数时间比较两个 hex 串：长度相同、a 是 hex；大小写不敏感 */
export function safeEqualHex(a: string, b: string): boolean {
  if (a.length !== b.length || a.length === 0 || !/^[0-9a-f]+$/i.test(a))
    return false
  const x = hexToBytes(a.toLowerCase())
  const y = hexToBytes(b.toLowerCase())
  if (!x || !y || x.length !== y.length)
    return false
  let diff = 0
  for (let i = 0; i < x.length; i++) diff |= x[i] ^ y[i]
  return diff === 0
}

/** 控制端：校验 auth-result 里的被控端确认值，返回协商出的会话密钥 */
export async function viewerFinish(keys: Record<string, Uint8Array> | null, via: string, confirm: string): Promise<Uint8Array | null> {
  if (!keys)
    return null
  const key = keys[via]
  if (!key)
    return null
  const expected = await hmacHex(key, 'host-confirm')
  return safeEqualHex(confirm, expected)
    ? key
    : null
}

function matchFingerprintAt(s: string, start: number): [string, string] | null {
  const prefix = 'a=fingerprint:'
  if (!s.startsWith(prefix, start))
    return null
  let i = start + prefix.length
  const algoStart = i
  while (i < s.length && /[A-Z0-9-]/i.test(s[i])) i++
  if (i === algoStart)
    return null
  const algo = s.slice(algoStart, i)
  const wsStart = i
  while (i < s.length && isJsSpace(s[i])) i++
  if (i === wsStart)
    return null
  const fpStart = i
  while (i < s.length && /[0-9A-F:]/i.test(s[i])) i++
  if (i === fpStart)
    return null
  const fp = s.slice(fpStart, i)
  // `\s*$`：后面的空白段要么一直到串尾，要么其中含行终止符（$ 在终止符前成立）
  let ok = false
  for (let j = i; j < s.length; j++) {
    const c = s[j]
    if (isJsLineTerminator(c)) {
      ok = true
      break
    }
    if (!isJsSpace(c))
      break
  }
  if (!ok) {
    let allSpace = true
    for (let j = i; j < s.length; j++) {
      if (!isJsSpace(s[j])) {
        allSpace = false
        break
      }
    }
    ok = allSpace
  }
  if (!ok)
    return null
  return [
    algo.toLowerCase(),
    fp.toUpperCase(),
  ]
}

/** 从 SDP 中提取 DTLS 指纹：`algo小写 + ' ' + 指纹大写`，去重，按字节序排序，逗号连接；没有返回 "" */
export function sdpFingerprints(sdp: string): string {
  const set = new Set<string>()
  let lineStart = true
  for (let i = 0; i < sdp.length; i++) {
    if (lineStart) {
      const hit = matchFingerprintAt(sdp, i)
      if (hit)
        set.add(`${hit[0]} ${hit[1]}`)
    }
    lineStart = isJsLineTerminator(sdp[i])
  }
  return Array.from(set).sort().join(',')
}

/** 给 offer/answer 计算指纹 MAC；SDP 里没有指纹时返回 null */
export async function fingerprintMac(key: Uint8Array, role: string, sdp: string): Promise<string | null> {
  const fps = sdpFingerprints(sdp)
  if (!fps)
    return null
  return hmacHex(key, `fp|${role}|${fps}`)
}

export async function verifyFingerprintMac(key: Uint8Array, role: string, sdp: string, mac: string): Promise<boolean> {
  const expected = await fingerprintMac(key, role, sdp)
  return expected !== null && safeEqualHex(mac, expected)
}
