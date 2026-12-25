import { describe, expect, it } from 'vitest'
import {
  clampPointerSensitivity,
  POINTER_SENSITIVITY_STORAGE_KEY,
  setPointerSensitivity,
  storedPointerSensitivity,
} from './pointer-sensitivity'

function makeStorage(initial: Record<string, string> = {}) {
  const map = new Map(Object.entries(initial))
  return {
    getItem: (key: string) => map.get(key) ?? null,
    setItem: (key: string, value: string) => { map.set(key, value) },
    raw: map,
  }
}

describe('pointer-sensitivity', () => {
  it('clamps and rounds to one decimal', () => {
    expect(clampPointerSensitivity(0)).toBe(0.5)
    expect(clampPointerSensitivity(5)).toBe(2)
    expect(clampPointerSensitivity('1.46')).toBe(1.5)
    expect(clampPointerSensitivity('abc')).toBe(2)
    expect(clampPointerSensitivity(Number.NaN)).toBe(2)
    expect(clampPointerSensitivity(null)).toBe(2)
    expect(clampPointerSensitivity('')).toBe(2)
  })

  it('reads stored sensitivity and falls back to default on invalid values', () => {
    expect(storedPointerSensitivity(makeStorage({ [POINTER_SENSITIVITY_STORAGE_KEY]: '1.4' }))).toBe(1.4)
    expect(storedPointerSensitivity(makeStorage({ [POINTER_SENSITIVITY_STORAGE_KEY]: 'bad' }))).toBe(2)
    expect(storedPointerSensitivity(makeStorage())).toBe(2)
  })

  it('persists sensitivity', () => {
    const storage = makeStorage()
    expect(setPointerSensitivity(1.6, storage)).toBe(1.6)
    expect(storage.raw.get(POINTER_SENSITIVITY_STORAGE_KEY)).toBe('1.6')
  })
})
