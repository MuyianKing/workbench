import { describe, expect, it } from 'vitest'
import {
  applyCursorScale,
  clampCursorScale,
  CURSOR_SIZE_CSS_VAR,
  CURSOR_SIZE_STORAGE_KEY,
  setCursorScale,
  storedCursorScale,
} from './cursor-size'

function makeStorage(initial: Record<string, string> = {}) {
  const map = new Map(Object.entries(initial))
  return {
    getItem: (key: string) => map.get(key) ?? null,
    setItem: (key: string, value: string) => { map.set(key, value) },
    raw: map,
  }
}

function makeRoot() {
  const props = new Map<string, string>()
  return {
    style: {
      setProperty: (name: string, value: string) => { props.set(name, value) },
      removeProperty: (name: string) => { props.delete(name) },
    },
    props,
  }
}

describe('cursor-size', () => {
  it('clamps and rounds to one decimal', () => {
    expect(clampCursorScale(0)).toBe(0.5)
    expect(clampCursorScale(5)).toBe(1.5)
    expect(clampCursorScale('1.46')).toBe(1.5)
    expect(clampCursorScale('abc')).toBe(0.5)
    expect(clampCursorScale(Number.NaN)).toBe(0.5)
    expect(clampCursorScale(null)).toBe(0.5)
    expect(clampCursorScale('')).toBe(0.5)
  })

  it('reads stored scale and falls back to default on invalid values', () => {
    expect(storedCursorScale(makeStorage({ [CURSOR_SIZE_STORAGE_KEY]: '0.8' }))).toBe(0.8)
    expect(storedCursorScale(makeStorage({ [CURSOR_SIZE_STORAGE_KEY]: '1.8' }))).toBe(1.5)
    expect(storedCursorScale(makeStorage({ [CURSOR_SIZE_STORAGE_KEY]: 'bad' }))).toBe(0.5)
    expect(storedCursorScale(makeStorage())).toBe(0.5)
  })

  it('persists scale and writes the CSS variable only when non-default', () => {
    const storage = makeStorage()
    const root = makeRoot()
    expect(setCursorScale(0.8, root, storage)).toBe(0.8)
    expect(storage.raw.get(CURSOR_SIZE_STORAGE_KEY)).toBe('0.8')
    expect(root.props.get(CURSOR_SIZE_CSS_VAR)).toBe('0.8')

    applyCursorScale(0.5, root)
    expect(root.props.has(CURSOR_SIZE_CSS_VAR)).toBe(false)
  })
})
