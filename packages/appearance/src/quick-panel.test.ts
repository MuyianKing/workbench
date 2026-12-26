import { describe, expect, it } from 'vitest'
import {
  DEFAULT_QUICK_PANEL_CARDS,
  DEFAULT_QUICK_PANEL_ORDER,
  DEFAULT_QUICK_PANEL_ROWS,
  mergeQuickPanelOrder,
  QUICK_PANEL_CARD_HEIGHTS,
  QUICK_PANEL_HEADER_H,
  QUICK_PANEL_PADDING,
  QUICK_PANEL_WIDTH_DEFAULT,
  QUICK_PANEL_WIDTH_MAX,
  QUICK_PANEL_WIDTH_MIN,
  quickPanelLayout,
  sanitizeQuickPanelCards,
  sanitizeQuickPanelOrder,
  sanitizeQuickPanelRows,
  sanitizeQuickPanelWidth,
} from './quick-panel'
import { CARD_HEIGHT_MIN, HOME_CARD_IDS } from './theme'

describe('sanitizeQuickPanelWidth', () => {
  it('区间内取整返回', () => {
    expect(sanitizeQuickPanelWidth(760.4)).toBe(760)
    expect(sanitizeQuickPanelWidth(QUICK_PANEL_WIDTH_MIN)).toBe(QUICK_PANEL_WIDTH_MIN)
  })

  it('过小 / 过大夹到边界', () => {
    expect(sanitizeQuickPanelWidth(1)).toBe(QUICK_PANEL_WIDTH_MIN)
    expect(sanitizeQuickPanelWidth(99999)).toBe(QUICK_PANEL_WIDTH_MAX)
  })

  it('缺失 / 非法值回默认', () => {
    expect(sanitizeQuickPanelWidth(undefined)).toBe(QUICK_PANEL_WIDTH_DEFAULT)
    expect(sanitizeQuickPanelWidth('760')).toBe(QUICK_PANEL_WIDTH_DEFAULT)
    expect(sanitizeQuickPanelWidth(Number.NaN)).toBe(QUICK_PANEL_WIDTH_DEFAULT)
  })
})

describe('sanitizeQuickPanelCards', () => {
  it('老数据没有这个字段时按默认四块', () => {
    expect(sanitizeQuickPanelCards(undefined)).toEqual([...DEFAULT_QUICK_PANEL_CARDS])
    expect(sanitizeQuickPanelCards('activity')).toEqual([...DEFAULT_QUICK_PANEL_CARDS])
    expect(DEFAULT_QUICK_PANEL_CARDS).toEqual([
      'activity',
      'recent',
      'quick',
      'services',
    ])
  })

  it('只认登记过的 id、去重并按固定顺序排', () => {
    expect(sanitizeQuickPanelCards(['news', 'activity', 'news', 'bogus', 1]))
      .toEqual(['activity', 'news'])
  })

  it('一块有效卡片都没有时至少留第一块', () => {
    expect(sanitizeQuickPanelCards([])).toEqual([HOME_CARD_IDS[0]])
    expect(sanitizeQuickPanelCards(['bogus', null])).toEqual([HOME_CARD_IDS[0]])
  })
})

describe('sanitizeQuickPanelOrder', () => {
  it('老数据没有时按开发环境固化的默认顺序', () => {
    expect(sanitizeQuickPanelOrder(undefined)).toEqual([...DEFAULT_QUICK_PANEL_ORDER])
    expect(sanitizeQuickPanelOrder('bad')).toEqual([...DEFAULT_QUICK_PANEL_ORDER])
    expect(DEFAULT_QUICK_PANEL_ORDER.at(-1)).toBe('recent')
  })

  it('保留给定顺序、去重，缺的卡片补在末尾', () => {
    const order = sanitizeQuickPanelOrder(['news', 'activity', 'news', 'bogus', 1])
    expect(order.slice(0, 2)).toEqual(['news', 'activity'])
    expect(new Set(order)).toEqual(new Set(HOME_CARD_IDS))
    expect(order).toHaveLength(HOME_CARD_IDS.length)
  })
})

describe('mergeQuickPanelOrder', () => {
  it('只替换可见卡片占的槽位，隐藏卡片位置不动', () => {
    const base = sanitizeQuickPanelOrder(['activity', 'token', 'system', 'news'])
    const merged = mergeQuickPanelOrder(base, ['news', 'activity'])
    expect(merged.slice(0, 4)).toEqual(['news', 'token', 'system', 'activity'])
    expect(merged.slice(4)).toEqual(base.slice(4))
  })
})

describe('sanitizeQuickPanelRows', () => {
  it('老数据没有这个字段时按开发环境固化的默认行高（我的项目自适应）', () => {
    const rows = sanitizeQuickPanelRows(undefined)
    expect(rows).toEqual(DEFAULT_QUICK_PANEL_ROWS)
    expect(rows.activity).toEqual({ mode: 'fixed', height: QUICK_PANEL_CARD_HEIGHTS.activity })
    expect(rows.recent).toEqual({ mode: 'flex', height: QUICK_PANEL_CARD_HEIGHTS.recent })
    expect(sanitizeQuickPanelRows('bad')).toEqual(DEFAULT_QUICK_PANEL_ROWS)
  })

  it('保留合法的固定 / 自适应模式与高度', () => {
    const rows = sanitizeQuickPanelRows({
      activity: { mode: 'flex', height: 260 },
      news: { mode: 'fixed', height: 420 },
    })
    expect(rows.activity).toEqual({ mode: 'flex', height: 260 })
    expect(rows.news).toEqual({ mode: 'fixed', height: 420 })
    expect(rows.system).toEqual(DEFAULT_QUICK_PANEL_ROWS.system)
  })

  it('非法模式回固定、高度夹到卡片下限与上限、非数字回默认', () => {
    const rows = sanitizeQuickPanelRows({
      activity: { mode: 'auto', height: 1 },
      system: { mode: 'fixed', height: 999999 },
      token: { mode: 'flex', height: 'bad' },
    })
    expect(rows.activity).toEqual({ mode: 'fixed', height: CARD_HEIGHT_MIN.activity })
    expect(rows.system.height).toBeGreaterThan(1000)
    expect(rows.token).toEqual({ mode: 'flex', height: QUICK_PANEL_CARD_HEIGHTS.token })
  })
})

describe('quickPanelLayout', () => {
  it('固定单列：每块卡片一行、按传入顺序从上往下排', () => {
    const cards = ['activity', 'token', 'system'] as const
    const rows = sanitizeQuickPanelRows(undefined)
    const layout = quickPanelLayout(cards, rows, 8)
    expect(layout.rows.map(row => row.card)).toEqual(['activity', 'token', 'system'])
    expect(layout.rows.map(row => row.height)).toEqual(cards.map(id => QUICK_PANEL_CARD_HEIGHTS[id]))
    expect(layout.fill).toBe(false)
  })

  it('总高 = 标题行 + 上下内边距 + 各行高 + 行间距，与宽度无关', () => {
    const cards = ['activity', 'token', 'system'] as const
    const gap = 10
    const layout = quickPanelLayout(cards, sanitizeQuickPanelRows(undefined), gap)
    const rowsHeight = cards.reduce((sum, id) => sum + QUICK_PANEL_CARD_HEIGHTS[id], 0) + gap * (cards.length - 1)
    expect(layout.height).toBe(QUICK_PANEL_HEADER_H + QUICK_PANEL_PADDING + rowsHeight + QUICK_PANEL_PADDING)
  })

  it('自适应行按卡片下限计基准高度，并标记 fill', () => {
    const cards = ['activity', 'news'] as const
    const gap = 8
    const rows = sanitizeQuickPanelRows({
      activity: { mode: 'fixed', height: 200 },
      news: { mode: 'flex', height: 999 },
    })
    const layout = quickPanelLayout(cards, rows, gap)
    expect(layout.fill).toBe(true)
    expect(layout.rows[1].mode).toBe('flex')
    const rowsHeight = 200 + CARD_HEIGHT_MIN.news + gap
    expect(layout.height).toBe(QUICK_PANEL_HEADER_H + QUICK_PANEL_PADDING + rowsHeight + QUICK_PANEL_PADDING)
  })

  it('只有一块卡片时没有行间距', () => {
    const layout = quickPanelLayout(['news'], sanitizeQuickPanelRows(undefined), 8)
    expect(layout.height)
      .toBe(QUICK_PANEL_HEADER_H + QUICK_PANEL_PADDING + QUICK_PANEL_CARD_HEIGHTS.news + QUICK_PANEL_PADDING)
  })

  it('没有卡片时只剩标题与内边距，不出现负高度', () => {
    const layout = quickPanelLayout([], sanitizeQuickPanelRows(undefined), 8)
    expect(layout.rows).toEqual([])
    expect(layout.fill).toBe(false)
    expect(layout.height).toBe(QUICK_PANEL_HEADER_H + QUICK_PANEL_PADDING * 2)
  })

  it('非法间距按 0 处理', () => {
    const cards = ['activity', 'token'] as const
    const layout = quickPanelLayout(cards, sanitizeQuickPanelRows(undefined), Number.NaN)
    const rowsHeight = cards.reduce((sum, id) => sum + QUICK_PANEL_CARD_HEIGHTS[id], 0)
    expect(layout.height).toBe(QUICK_PANEL_HEADER_H + QUICK_PANEL_PADDING + rowsHeight + QUICK_PANEL_PADDING)
  })
})
