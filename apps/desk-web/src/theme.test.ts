import type { ThemeRoot, ThemeStorage } from './theme'
import { describe, expect, it } from 'vitest'
import {
  applyTheme,
  parseTheme,
  readTheme,
  setTheme,
  storedTheme,
  THEME_STORAGE_KEY,
  themeFromSearch,

} from './theme'

function memoryStorage(initial: Record<string, string> = {}): ThemeStorage & { data: Map<string, string> } {
  const data = new Map(Object.entries(initial))
  return {
    data,
    getItem: key => data.get(key) ?? null,
    setItem: (key, value) => { data.set(key, value) },
  }
}

function fakeRoot(): ThemeRoot & { dataset: Record<string, string> } {
  return { dataset: {} }
}

describe('parseTheme / themeFromSearch / storedTheme', () => {
  it('只接受 dark 与 light', () => {
    expect(parseTheme('light')).toBe('light')
    expect(parseTheme('dark')).toBe('dark')
    expect(parseTheme('blue')).toBeNull()
    expect(parseTheme('')).toBeNull()
    expect(parseTheme(null)).toBeNull()
    expect(parseTheme(undefined)).toBeNull()
  })

  it('uRLSearchParams 取 theme 参数，非法值返回 null', () => {
    expect(themeFromSearch('?theme=light')).toBe('light')
    expect(themeFromSearch('peerId=1&theme=dark')).toBe('dark')
    expect(themeFromSearch('?theme=auto')).toBeNull()
    expect(themeFromSearch('')).toBeNull()
  })

  it('本机存储缺省 / 坏值 / 抛异常都返回 null', () => {
    expect(storedTheme(memoryStorage())).toBeNull()
    expect(storedTheme(memoryStorage({ [THEME_STORAGE_KEY]: 'light' }))).toBe('light')
    expect(storedTheme(memoryStorage({ [THEME_STORAGE_KEY]: 'sepia' }))).toBeNull()
    const broken: ThemeStorage = {
      getItem: () => { throw new Error('blocked') },
      setItem: () => { throw new Error('blocked') },
    }
    expect(storedTheme(broken)).toBeNull()
  })
})

describe('readTheme', () => {
  it('地址参数优先于本机存储', () => {
    const storage = memoryStorage({ [THEME_STORAGE_KEY]: 'light' })
    expect(readTheme('?theme=dark', storage)).toBe('dark')
    expect(readTheme('?theme=light', memoryStorage({ [THEME_STORAGE_KEY]: 'dark' }))).toBe('light')
  })

  it('无地址参数时取本机存储，最后回落浅色', () => {
    expect(readTheme('', memoryStorage({ [THEME_STORAGE_KEY]: 'light' }))).toBe('light')
    expect(readTheme('', memoryStorage({ [THEME_STORAGE_KEY]: 'dark' }))).toBe('dark')
    expect(readTheme('', memoryStorage())).toBe('light')
    expect(readTheme('?theme=auto', memoryStorage({ [THEME_STORAGE_KEY]: 'light' }))).toBe('light')
  })
})

describe('applyTheme / setTheme', () => {
  it('浅色写 data-theme="light"，深色移除属性', () => {
    const root = fakeRoot()
    applyTheme('light', root)
    expect(root.dataset.theme).toBe('light')
    applyTheme('dark', root)
    expect('theme' in root.dataset).toBe(false)
  })

  it('setTheme 同时写属性和本机存储', () => {
    const root = fakeRoot()
    const storage = memoryStorage()
    setTheme('light', root, storage)
    expect(root.dataset.theme).toBe('light')
    expect(storage.data.get(THEME_STORAGE_KEY)).toBe('light')
    setTheme('dark', root, storage)
    expect(root.dataset.theme).toBeUndefined()
    expect(storage.data.get(THEME_STORAGE_KEY)).toBe('dark')
  })

  it('存储不可用时 setTheme 仍能改当前页面主题', () => {
    const root = fakeRoot()
    const broken: ThemeStorage = {
      getItem: () => null,
      setItem: () => { throw new Error('quota') },
    }
    expect(() => setTheme('light', root, broken)).not.toThrow()
    expect(root.dataset.theme).toBe('light')
  })
})
