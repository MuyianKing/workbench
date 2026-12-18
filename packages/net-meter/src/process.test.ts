import type { ProcessCounters } from './wire'
import { describe, expect, it } from 'vitest'
import { processRates, topByDirection } from './process'

function row(pid: number, name: string, inOctets: number, outOctets: number): ProcessCounters {
  return { pid, name, inOctets, outOctets }
}

describe('processRates', () => {
  it('第一帧只立基准，不报速率', () => {
    expect(processRates(null, [
      row(1, 'chrome.exe', 100, 50),
    ], 1000)).toBeNull()
  })

  it('按映像名合并多个 PID，大小写不敏感', () => {
    const before = [
      row(1, 'chrome.exe', 1000, 200),
      row(2, 'Chrome.exe', 500, 100),
    ]
    const now = [
      row(1, 'chrome.exe', 3000, 400),
      row(2, 'Chrome.exe', 1500, 200),
    ]
    // 两个进程各跑了 2000 / 200 字节，合并后是一行
    expect(processRates(before, now, 1000)).toEqual([
      { name: 'chrome.exe', down: 3000, up: 300 },
    ])
  })

  it('新出现的进程没有基准，这一帧先跳过', () => {
    const before = [
      row(1, 'a.exe', 0, 0),
    ]
    const now = [
      row(1, 'a.exe', 1000, 0),
      row(2, 'b.exe', 9000, 9000),
    ]
    expect(processRates(before, now, 1000)).toEqual([
      { name: 'a.exe', down: 1000, up: 0 },
    ])
  })

  it('计数器倒着走按 0 算，不报负速率', () => {
    const before = [
      row(1, 'a.exe', 5000, 5000),
    ]
    const now = [
      row(1, 'a.exe', 10, 10),
    ]
    expect(processRates(before, now, 1000)).toEqual([])
  })

  it('没动的程序不进排行', () => {
    const before = [
      row(1, 'a.exe', 1000, 1000),
      row(2, 'b.exe', 1000, 1000),
    ]
    const now = [
      row(1, 'a.exe', 2000, 2000),
      row(2, 'b.exe', 1000, 1000),
    ]
    expect(processRates(before, now, 1000)).toEqual([
      { name: 'a.exe', down: 1000, up: 1000 },
    ])
  })

  it('间隔不合理（重复触发 / 被节流）时这一帧不更新', () => {
    const before = [
      row(1, 'a.exe', 0, 0),
    ]
    const now = [
      row(1, 'a.exe', 1000, 0),
    ]
    expect(processRates(before, now, 50)).toBeNull()
    expect(processRates(before, now, 60_000)).toBeNull()
  })

  it('取不到名字的进程合并成一行（名字为空串）', () => {
    const before = [
      row(1, '', 0, 0),
      row(2, '', 0, 0),
    ]
    const now = [
      row(1, '', 100, 0),
      row(2, '', 300, 0),
    ]
    expect(processRates(before, now, 1000)).toEqual([
      { name: '', down: 400, up: 0 },
    ])
  })
})

describe('topByDirection', () => {
  const rows = [
    { name: 'a.exe', down: 100, up: 100 },
    { name: 'b.exe', down: 400, up: 0 },
    { name: 'c.exe', down: 0, up: 500 },
    { name: 'd.exe', down: 200, up: 0 },
  ]

  it('下行与上行各排各的', () => {
    expect(topByDirection(rows, 'down', 3).map(item => item.name)).toEqual(['b.exe', 'd.exe', 'a.exe'])
    expect(topByDirection(rows, 'up', 3).map(item => item.name)).toEqual(['c.exe', 'a.exe'])
  })

  it('该方向没动的程序不进这一页', () => {
    // 上行榜里不该出现只下载的 b / d
    expect(topByDirection(rows, 'up').map(item => item.name)).not.toContain('b.exe')
    expect(topByDirection(rows, 'up').map(item => item.name)).not.toContain('d.exe')
  })

  it('截断到 limit，且不改原数组', () => {
    const top = topByDirection(rows, 'down', 1)
    expect(top).toHaveLength(1)
    expect(rows.map(item => item.name)).toEqual(['a.exe', 'b.exe', 'c.exe', 'd.exe'])
  })
})
