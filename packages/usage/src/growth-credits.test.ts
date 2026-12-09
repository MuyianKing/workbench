import type { GrowthCreditGrant } from './growth-credits'
import { describe, expect, it } from 'vitest'
import { dailyCreditSeries, dailyGrowthCredits, todayGrantedCredits } from './growth-credits'

/** 2026-10-29 10:00 UTC+8 的 Unix 秒 */
const NOW = Date.UTC(2026, 9, 29, 2) / 1000

function grant(overrides: Partial<GrowthCreditGrant> = {}): GrowthCreditGrant {
  return {
    // 2026-10-29 00:30 UTC+8
    createdAt: Date.UTC(2026, 9, 28, 16, 30) / 1000,
    credit: 100,
    source: 'daily_checkin',
    name: 'CodeBuddy个人版国内运营裂变包',
    reason: '',
    ...overrides,
  }
}

describe('dailyGrowthCredits', () => {
  it('按发放日（UTC+8）相加，窗口是最近 30 天含今天', () => {
    const days = dailyGrowthCredits([
      {
        grants: [
          grant(),
          grant({ credit: 5, source: 'growth_travel' }),
        ],
      },
      {
        grants: [
          grant(),
          // 2026-10-28 00:00 UTC+8
          grant({ createdAt: Date.UTC(2026, 9, 27, 16, 0) / 1000, credit: 2 }),
        ],
      },
    ], 30, NOW)

    expect(days).toHaveLength(30)
    expect(days[0].date).toBe('2026-09-30')
    expect(days.at(-1)).toEqual({ date: '2026-10-29', credit: 205, active: true })
    expect(days.find(item => item.date === '2026-10-28')).toEqual({
      date: '2026-10-28',
      credit: 2,
      active: true,
    })
    expect(days.find(item => item.date === '2026-10-01')).toEqual({
      date: '2026-10-01',
      credit: 0,
      active: false,
    })
  })

  it('凌晨的包按 UTC+8 落到当天，不按本机时区', () => {
    // 2026-10-29 00:30 UTC+8 就是 10-28 16:30 UTC
    const days = dailyGrowthCredits([{ grants: [grant({ credit: 7 })] }], 30, NOW)
    expect(days.at(-1)).toEqual({ date: '2026-10-29', credit: 7, active: true })
  })

  it('窗口外的旧包、非福利包与坏数据都不进图', () => {
    const days = dailyGrowthCredits([
      {
        grants: [
          // 2026-09-29 23:59 UTC+8：窗口（09-30 起）之外
          grant({ createdAt: Date.UTC(2026, 8, 29, 15, 59) / 1000, credit: 999 }),
          grant({ credit: 1500, source: 'welcome_gift', name: 'CodeBuddy个人版拉新权益包' }),
          grant({ credit: 500, source: '', name: 'CodeBuddy个人版个人体验版' }),
          grant({ createdAt: Number.NaN, credit: 100 }),
        ],
      },
    ], 30, NOW)
    expect(days.reduce((sum, item) => sum + item.credit, 0)).toBe(0)
  })

  it('没有 grantSource 的裂变包也算福利', () => {
    const days = dailyGrowthCredits([
      { grants: [grant({ credit: 500, source: '', name: 'CodeBuddy个人版国内运营裂变包' })] },
    ], 30, NOW)
    expect(days.at(-1)?.credit).toBe(500)
  })

  it('一条发放都没有时仍铺满日历，由界面给空态', () => {
    const days = dailyGrowthCredits([], 30, NOW)
    expect(days).toHaveLength(30)
    expect(days.every(item => item.credit === 0 && !item.active)).toBe(true)
    expect(days.at(-1)?.date).toBe('2026-10-29')
  })
})

describe('dailyCreditSeries', () => {
  it('同一天相加、缺的天补 0、窗口外的点丢掉', () => {
    const days = dailyCreditSeries([
      { date: '2026-10-29', credit: 100 },
      { date: '2026-10-29', credit: 50 },
      { date: '2026-10-27', credit: 7 },
      { date: '2026-09-29', credit: 999 },
      { date: '2026-10-30', credit: 999 },
    ], 30, NOW)

    expect(days).toHaveLength(30)
    expect(days[0].date).toBe('2026-09-30')
    expect(days.at(-1)).toEqual({ date: '2026-10-29', credit: 150, active: true })
    expect(days.find(item => item.date === '2026-10-27')).toEqual({
      date: '2026-10-27',
      credit: 7,
      active: true,
    })
    expect(days.find(item => item.date === '2026-10-28')).toEqual({
      date: '2026-10-28',
      credit: 0,
      active: false,
    })
  })

  it('负分与非有限值当成没有', () => {
    const days = dailyCreditSeries([
      { date: '2026-10-29', credit: -5 },
      { date: '2026-10-29', credit: Number.NaN },
    ], 30, NOW)
    expect(days.at(-1)).toEqual({ date: '2026-10-29', credit: 0, active: false })
  })
})

describe('todayGrantedCredits', () => {
  it('只加今天发放的正数积分，跨日的与负分都不算', () => {
    const sources = [{
      grants: [
        grant({ createdAt: Date.UTC(2026, 9, 29, 1) / 1000, credit: 100 }), // 今天 09:00
        grant({ createdAt: NOW, credit: 50 }),
        grant({ createdAt: Date.UTC(2026, 9, 29, 16, 30) / 1000, credit: 20 }), // 昨天 00:30
        grant({ createdAt: NOW, credit: -5 }),
        grant({ createdAt: 0, credit: 999 }),
      ],
    }]
    expect(todayGrantedCredits(sources, NOW)).toBe(150)
  })

  it('多个账号一起加，空流水给 0', () => {
    const sources = [
      { grants: [grant({ credit: 30 })] },
      { grants: [grant({ credit: 70 })] },
      { grants: [] },
    ]
    expect(todayGrantedCredits(sources, NOW)).toBe(100)
    expect(todayGrantedCredits([], NOW)).toBe(0)
  })
})
