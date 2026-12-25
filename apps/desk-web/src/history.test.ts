import { describe, expect, it } from 'vitest'
import {
  clearConnectionHistory,
  formatDeviceId,
  HISTORY_STORAGE_KEY,
  readConnectionHistory,
  recordConnection,
  removeConnection,
} from './history'

function memoryStorage() {
  const data = new Map<string, string>()
  return {
    getItem: (key: string) => data.get(key) ?? null,
    setItem: (key: string, value: string) => { data.set(key, value) },
    removeItem: (key: string) => { data.delete(key) },
  }
}

describe('formatDeviceId', () => {
  it('按 3-3-3 分组并截掉多余数字', () => {
    expect(formatDeviceId('123456789')).toBe('123 456 789')
    expect(formatDeviceId('1234567890')).toBe('123 456 789')
  })
})

describe('连接历史', () => {
  it('按最后连接时间倒序、按设备 ID 去重', () => {
    const storage = memoryStorage()
    recordConnection({ id: '111111111', name: 'A', platform: 'win' }, 100, storage)
    recordConnection({ id: '222222222', name: 'B', platform: 'mac' }, 200, storage)
    recordConnection({ id: '111111111', name: 'A2', platform: 'win' }, 300, storage)
    expect(readConnectionHistory(storage)).toEqual([
      {
        id: '111111111',
        name: 'A2',
        platform: 'win',
        lastConnectedAt: 300,
      },
      {
        id: '222222222',
        name: 'B',
        platform: 'mac',
        lastConnectedAt: 200,
      },
    ])
  })

  it('更新时保留已有名称与平台，缺省名称回落为分组后的设备 ID', () => {
    const storage = memoryStorage()
    recordConnection({ id: '111111111', name: '书房电脑', platform: 'win' }, 100, storage)
    recordConnection({ id: '111111111' }, 200, storage)
    recordConnection({ id: '333333333' }, 300, storage)
    expect(readConnectionHistory(storage)).toEqual([
      {
        id: '333333333',
        name: '333 333 333',
        platform: '',
        lastConnectedAt: 300,
      },
      {
        id: '111111111',
        name: '书房电脑',
        platform: 'win',
        lastConnectedAt: 200,
      },
    ])
  })

  it('坏数据、非法 ID 与坏设备条目被忽略，最多保留 20 条', () => {
    const storage = memoryStorage()
    storage.setItem(HISTORY_STORAGE_KEY, '{"bad":true}')
    expect(readConnectionHistory(storage)).toEqual([])
    storage.setItem(HISTORY_STORAGE_KEY, JSON.stringify([
      { id: '123', name: 'x', lastConnectedAt: 1 },
      {
        id: '123456789',
        name: 42,
        platform: [],
        lastConnectedAt: 'nope',
      },
      null,
    ]))
    expect(readConnectionHistory(storage)).toEqual([
      {
        id: '123456789',
        name: '',
        platform: '',
        lastConnectedAt: 0,
      },
    ])
    for (let i = 0; i < 25; i++) {
      recordConnection({
        id: String(100000000 + i),
      }, 1000 + i, storage)
    }
    const list = readConnectionHistory(storage)
    expect(list).toHaveLength(20)
    expect(list[0].id).toBe('100000024')
  })

  it('删除单条与清空', () => {
    const storage = memoryStorage()
    recordConnection({ id: '111111111', name: 'A' }, 100, storage)
    recordConnection({ id: '222222222', name: 'B' }, 200, storage)
    expect(removeConnection('111111111', storage).map(e => e.id)).toEqual(['222222222'])
    clearConnectionHistory(storage)
    expect(readConnectionHistory(storage)).toEqual([])
  })
})
