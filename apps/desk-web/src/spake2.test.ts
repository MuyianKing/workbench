import type { Ctx, RandomSource, VerifyType } from './spake2'
import { createHash, createHmac } from 'node:crypto'
import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { describe, expect, it } from 'vitest'
import {
  bytesToHex,
  fingerprintMac,
  group,
  hexToBytes,
  hmacSha256Pure,
  normalizeCode,
  parseElement,
  passwordScalar,
  scalarHex,
  sdpFingerprints,
  sha256Pure,
  sha512Pure,
  toHex,
  verifyFingerprintMac,
  viewerFinish,
  viewerRespond,
} from './spake2'

interface TypeVector {
  hostCode: string
  normalizedHostCode: string
  wHost: string
  yRandomBytes: string
  y: string
  Y: string
  viewerNormalizedCode?: string
  wViewer?: string
  xRandomBytes?: string
  x?: string
  X?: string
  keyViewer?: string
  tagViewer?: string
  keyInputViewer?: string
  Zviewer?: string
}

interface FullVector {
  name: string
  hostId: string
  viewerId: string
  nonce: string
  candidates: string[]
  viewerCode: string
  types: Partial<Record<VerifyType, TypeVector>>
  challenge: { kind: string, nonce: string, ys: Record<string, string> }
  auth: { kind: string, xs: Record<string, string>, tags: Record<string, string> }
  hostVerifyOk: boolean
  via: string | null
  sessionKey?: string
  hostConfirm?: string
  authResult?: Record<string, unknown>
  viewerFinishOk?: boolean
  fmacOffer?: string
  fmacAnswer?: string
}

interface VectorsFile {
  group: { p: string, q: string, M: string, N: string }
  normalize: Array<{ type: string, input: string, output: string, w: string }>
  parseElement: Array<{ name: string, hex: string, valid: boolean }>
  sdpFingerprints: Array<{ name: string, sdp: string, fingerprints: string }>
  fmacFixedKey: Array<{ name: string, keyHex: string, offer: string | null, answer: string | null }>
  vectors: FullVector[]
}

const vectors = JSON.parse(
  readFileSync(resolve(import.meta.dirname, '../../desktop/src-tauri/testdata/auth-vectors.json'), 'utf8'),
) as VectorsFile

class DetRandom implements RandomSource {
  private readonly seed: string
  private counter = 0

  constructor(seed: string) {
    this.seed = seed
  }

  bytes(n: number): Uint8Array {
    const out = new Uint8Array(n)
    let off = 0
    while (off < n) {
      const h = createHash('sha512').update(`${this.seed}|${this.counter}`).digest()
      this.counter++
      const take = Math.min(h.length, n - off)
      out.set(h.subarray(0, take), off)
      off += take
    }
    return out
  }
}

describe('ppdesk auth vectors', () => {
  it('pure hash fallback matches node:crypto', () => {
    const enc = new TextEncoder()
    const key = enc.encode('test-key')
    for (const text of [
      '',
      'abc',
      'a'.repeat(200),
      '中文测试',
    ]) {
      const bytes = enc.encode(text)
      expect(bytesToHex(sha256Pure(bytes)), `sha256 ${text.length}`).toBe(createHash('sha256').update(bytes).digest('hex'))
      expect(bytesToHex(sha512Pure(bytes)), `sha512 ${text.length}`).toBe(createHash('sha512').update(bytes).digest('hex'))
      expect(bytesToHex(hmacSha256Pure(key, bytes)), `hmac ${text.length}`).toBe(createHmac('sha256', key).update(bytes).digest('hex'))
    }
  })

  it('group parameters', async () => {
    const g = await group()
    expect(g.p.toString(16)).toBe(vectors.group.p)
    expect(g.q.toString(16)).toBe(vectors.group.q)
    expect(toHex(g.m)).toBe(vectors.group.M)
    expect(toHex(g.n)).toBe(vectors.group.N)
  })

  it('normalize and w', async () => {
    for (const c of vectors.normalize) {
      const t = c.type as VerifyType
      expect(normalizeCode(t, c.input), `normalize ${c.input}`).toBe(c.output)
      expect(scalarHex(await passwordScalar(t, c.input)), `w ${c.input}`).toBe(c.w)
    }
  })

  it('parseElement cases', async () => {
    for (const c of vectors.parseElement) {
      expect((await parseElement(c.hex)) !== null, c.name).toBe(c.valid)
    }
  })

  it('sdp fingerprints and fmac', async () => {
    const sdps = new Map<string, string>()
    for (const c of vectors.sdpFingerprints) {
      sdps.set(c.name, c.sdp)
      expect(sdpFingerprints(c.sdp), c.name).toBe(c.fingerprints)
    }
    for (const c of vectors.fmacFixedKey) {
      const key = hexToBytes(c.keyHex)
      expect(key, c.name).not.toBeNull()
      if (!key)
        continue
      const sdp = sdps.get(c.name) ?? ''
      expect(await fingerprintMac(key, 'offer', sdp), `${c.name} offer`).toBe(c.offer)
      expect(await fingerprintMac(key, 'answer', sdp), `${c.name} answer`).toBe(c.answer)
      if (c.offer) {
        expect(await verifyFingerprintMac(key, 'offer', sdp, c.offer.toUpperCase())).toBe(true)
        expect(await verifyFingerprintMac(key, 'answer', sdp, c.offer)).toBe(false)
      }
      else {
        expect(await verifyFingerprintMac(key, 'offer', sdp, '0'.repeat(64))).toBe(false)
      }
    }
  })

  it('viewer SPAKE2 full vectors', async () => {
    for (const vec of vectors.vectors) {
      const ctx: Ctx = { nonce: vec.nonce, hostId: vec.hostId, viewerId: vec.viewerId }
      const rng = new DetRandom(`ppdesk-vector|${vec.name}|viewer`)
      const vr = await viewerRespond(vec.challenge.ys, vec.viewerCode, ctx, rng)
      expect(vr, vec.name).not.toBeNull()
      if (!vr)
        continue
      for (const t of ['temp', 'fixed'] as VerifyType[]) {
        const tv = vec.types[t]
        if (!tv) {
          expect(vr.xs[t]).toBeUndefined()
          continue
        }
        expect(vr.xs[t], `${vec.name} ${t} X`).toBe(tv.X)
        expect(vr.xs[t], `${vec.name} ${t} auth.xs`).toBe(vec.auth.xs[t])
        expect(vr.tags[t], `${vec.name} ${t} tag`).toBe(tv.tagViewer)
        expect(vr.tags[t], `${vec.name} ${t} auth.tags`).toBe(vec.auth.tags[t])
        expect(bytesToHex(vr.keys[t]), `${vec.name} ${t} key`).toBe(tv.keyViewer)
      }
      const fin = await viewerFinish(vr.keys, vec.via ?? '', vec.hostConfirm ?? '')
      if (vec.viewerFinishOk) {
        expect(fin, `${vec.name} viewerFinish`).not.toBeNull()
        expect(bytesToHex(fin ?? new Uint8Array())).toBe(vec.sessionKey)
        const wrong = await viewerFinish(vr.keys, vec.via ?? '', '0'.repeat(64))
        expect(wrong, `${vec.name} wrong confirm`).toBeNull()
        const offerSdp = vectors.sdpFingerprints.find(c => c.name === 'offer-dup-case')?.sdp ?? ''
        const answerSdp = vectors.sdpFingerprints.find(c => c.name === 'answer-two-algos-lf')?.sdp ?? ''
        const key = fin ?? new Uint8Array()
        expect(await fingerprintMac(key, 'offer', offerSdp), `${vec.name} fmacOffer`).toBe(vec.fmacOffer)
        expect(await fingerprintMac(key, 'answer', answerSdp), `${vec.name} fmacAnswer`).toBe(vec.fmacAnswer)
      }
      else {
        expect(fin, `${vec.name} viewerFinish should fail`).toBeNull()
      }
    }
  })
})
