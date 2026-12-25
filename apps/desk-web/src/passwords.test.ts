import { describe, expect, it } from 'vitest'
import {
  clearAllSavedPasswords,
  clearSavedPassword,
  getSavedPassword,
  PASSWORDS_STORAGE_KEY,
  rememberDecision,
  saveSavedPassword,
} from './passwords'

function memoryStorage() {
  const data = new Map<string, string>()
  return {
    getItem: (key: string) => data.get(key) ?? null,
    setItem: (key: string, value: string) => { data.set(key, value) },
    removeItem: (key: string) => { data.delete(key) },
  }
}

describe('rememberDecision（与 Rust remember_decision 同规则）', () => {
  it('勾了记住密码且确实用固定密码认证通过才保存', () => {
    expect(rememberDecision(true, 'fixed', 'fixed')).toBe('save')
    expect(rememberDecision(true, 'fixed')).toBe('save')
  })

  it('临时验证码与 matched 不一致不保存也不清除', () => {
    expect(rememberDecision(true, 'temp', 'temp')).toBe('keep')
    expect(rememberDecision(true, 'temp')).toBe('keep')
    expect(rememberDecision(true, 'fixed', 'temp')).toBe('keep')
    expect(rememberDecision(true, 'fixed', '')).toBe('save')
  })

  it('没勾记住密码就清除以前保存的', () => {
    expect(rememberDecision(false, 'fixed', 'fixed')).toBe('clear')
    expect(rememberDecision(false, 'temp')).toBe('clear')
  })
})

describe('已保存的固定密码', () => {
  it('按设备 ID 存取；覆盖与单条 / 全部清除', () => {
    const storage = memoryStorage()
    saveSavedPassword('111111111', 'OldPass!1', storage)
    expect(getSavedPassword('111111111', storage)).toBe('OldPass!1')
    saveSavedPassword('111111111', 'NewPass!2', storage)
    saveSavedPassword('222222222', 'Other#3', storage)
    expect(getSavedPassword('111111111', storage)).toBe('NewPass!2')
    expect(getSavedPassword('222222222', storage)).toBe('Other#3')
    clearSavedPassword('111111111', storage)
    expect(getSavedPassword('111111111', storage)).toBe('')
    expect(getSavedPassword('222222222', storage)).toBe('Other#3')
    clearAllSavedPasswords(storage)
    expect(getSavedPassword('222222222', storage)).toBe('')
    expect(storage.getItem(PASSWORDS_STORAGE_KEY)).toBeNull()
  })

  it('非法 ID / 空密码不写入，坏数据与非法条目被忽略', () => {
    const storage = memoryStorage()
    saveSavedPassword('123', 'abc', storage)
    saveSavedPassword('111111111', '', storage)
    expect(storage.getItem(PASSWORDS_STORAGE_KEY)).toBeNull()
    storage.setItem(PASSWORDS_STORAGE_KEY, 'not json')
    expect(getSavedPassword('111111111', storage)).toBe('')
    storage.setItem(PASSWORDS_STORAGE_KEY, JSON.stringify({
      111111111: 'OkPass!1',
      222222222: 42,
      333333: 'TooShort',
      444444444: '',
    }))
    expect(getSavedPassword('111111111', storage)).toBe('OkPass!1')
    expect(getSavedPassword('222222222', storage)).toBe('')
    expect(getSavedPassword('333333', storage)).toBe('')
    expect(getSavedPassword('444444444', storage)).toBe('')
  })
})
