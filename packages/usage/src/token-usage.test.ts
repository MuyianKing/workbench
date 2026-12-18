import type { TokenCounters, TokenDays, TokenShard } from './token-usage'
import { describe, expect, it } from 'vitest'
import { addCounters, bucketRangeOf, buildSeriesRange, cacheHitRate, combineShards, emptyCounters, flattenSources, formatPercent, formatTokensWan, isDateKey, maxCounters, mergeDays, monthKeyOf, normalizeProjectPath, presetLabel, projectKeyOf, projectLabelOf, pruneTokenDays, resolvePresetRange, sameShardContent, sanitizeShard, shareByModel, shareByProject, shareBySource, shareToolsOfProject, shortDayLabel, sumDays, sumRange, TOKEN_RANGE_PRESETS, totalTokens, UNKNOWN_PROJECT, weekKeyOf } from './token-usage'

function counters(overrides: Partial<TokenCounters> = {}): TokenCounters {
  return {
    ...emptyCounters(),
    ...overrides,
  }
}

function makeDays(entries: Array<[string, string, number]>): TokenDays {
  const days: TokenDays = {}
  for (const [date, model, input] of entries) {
    days[date] ??= {}
    days[date][model] = {
      ...emptyCounters(),
      inputTokens: input,
    }
  }
  return days
}

describe('计数运算', () => {
  it('addCounters 逐字段求和', () => {
    const sum = addCounters(counters({ inputTokens: 10, requests: 2 }), counters({ inputTokens: 5, requests: 3 }))
    expect(sum.inputTokens).toBe(15)
    expect(sum.requests).toBe(5)
  })

  it('maxCounters 逐字段取较大者', () => {
    const max = maxCounters(
      counters({ inputTokens: 100, outputTokens: 7, requests: 4 }),
      counters({ inputTokens: 60, outputTokens: 9, requests: 2 }),
    )
    expect(max).toEqual(counters({ inputTokens: 100, outputTokens: 9, requests: 4 }))
  })

  it('totalTokens 是五类计数之和,不含 requests', () => {
    expect(
      totalTokens(
        counters({
          inputTokens: 1,
          outputTokens: 2,
          reasoningTokens: 3,
          cacheReadTokens: 4,
          cacheWriteTokens: 5,
          requests: 99,
        }),
      ),
    ).toBe(15)
  })

  it('formatTokensWan 用中文数量级短写法,非法与非正数归零', () => {
    expect(formatTokensWan(0)).toBe('0')
    expect(formatTokensWan(-5)).toBe('0')
    expect(formatTokensWan(NaN)).toBe('0')
    expect(formatTokensWan(999)).toBe('999')
    expect(formatTokensWan(4363000)).toBe('436万')
    expect(formatTokensWan(12_800_000)).toBe('1280万')
    expect(formatTokensWan(331_900_000)).toBe('3.32亿')
    expect(formatTokensWan(692_000_000)).toBe('6.92亿')
    expect(formatTokensWan(2_100_000_000)).toBe('21亿')
    expect(formatTokensWan(76_000)).toBe('7.6万')
  })

  it('formatPercent 不足 1 显示 <1%,四舍五入到整数', () => {
    expect(formatPercent(0, 100)).toBe('0%')
    expect(formatPercent(1, 100)).toBe('1%')
    expect(formatPercent(0.5, 100)).toBe('<1%')
    expect(formatPercent(358_307_648, 361_844_917)).toBe('99%')
    expect(formatPercent(2_989_575, 361_844_917)).toBe('<1%')
    expect(formatPercent(1, 0)).toBe('0%')
    expect(formatPercent(NaN, 100)).toBe('0%')
  })

  it('cacheHitRate 是缓存读取占「读取 + 未命中输入」的比例', () => {
    expect(cacheHitRate(counters({ cacheReadTokens: 358, inputTokens: 2 }))).toBeCloseTo(0.994)
    expect(cacheHitRate(counters({ cacheReadTokens: 0, inputTokens: 10 }))).toBe(0)
    // 没有输入就没有命中率可言
    expect(cacheHitRate(emptyCounters())).toBe(0)
  })
})

describe('落盘收敛', () => {
  it('sanitizeShard 对坏数据逐层丢弃,缺字段补默认', () => {
    const clean = sanitizeShard({
      version: 3,
      updatedAt: 123,
      sources: {
        'zcode': {
          days: {
            '2026-09-13': {
              'glm-5': { inputTokens: 10, requests: 2 },
            },
            'not-a-date': {
              'glm-5': { inputTokens: 5 },
            },
            '2026-09-14': {
              'glm-5': { inputTokens: 'oops' },
            },
          },
        },
        '': { days: {} },
      },
    })

    expect(clean.updatedAt).toBe(123)
    expect(Object.keys(clean.sources)).toEqual(['zcode'])
    const day13 = clean.sources.zcode.days['2026-09-13']
    expect(day13['glm-5'].inputTokens).toBe(10)
    expect(day13['glm-5'].requests).toBe(2)
    // 非法日期被丢弃;计数非法落成 0
    expect(clean.sources.zcode.days['not-a-date']).toBeUndefined()
    expect(clean.sources.zcode.days['2026-09-14']['glm-5'].inputTokens).toBe(0)
  })

  it('旧快照里多余的 credits 字段被丢弃,其余字段照旧收敛', () => {
    const clean = sanitizeShard({
      version: 7,
      sources: {
        zcode: {
          days: {
            '2026-09-13': {
              'glm-5': { credits: 0.78379939, requests: 2.9 },
            },
          },
        },
      },
    })

    const counters = clean.sources.zcode.days['2026-09-13']['glm-5']
    expect(counters).not.toHaveProperty('credits')
    expect(counters.requests).toBe(2)
  })

  it('v7 老分片照常读进来,项目层是空的,模型口径照旧', () => {
    const shard = sanitizeShard({
      version: 7,
      device: 'dev-1',
      sources: {
        zcode: {
          days: {
            '2026-09-13': {
              'glm-5': { inputTokens: 10 },
            },
          },
        },
      },
    })

    expect(shard.sources.zcode.days['2026-09-13']['glm-5'].inputTokens).toBe(10)
    // 老分片没有按项目的计数:只当空的,下一次实读按本机日志补上
    expect(shard.sources.zcode.projects).toEqual({})
  })

  it('项目层同样逐层收敛:坏日期与空路径丢掉', () => {
    const shard = sanitizeShard({
      version: 8,
      sources: {
        zcode: {
          days: {},
          projects: {
            '2026-09-13': {
              'E:\\muyian\\Workbench': { inputTokens: 10 },
              '': { inputTokens: 30 },
            },
            'not-a-date': {
              'E:\\muyian\\Workbench': { inputTokens: 5 },
            },
          },
        },
      },
    })

    expect(shard.sources.zcode.projects['2026-09-13']['E:\\muyian\\Workbench'].inputTokens).toBe(10)
    expect(shard.sources.zcode.projects['2026-09-13']['']).toBeUndefined()
    expect(shard.sources.zcode.projects['not-a-date']).toBeUndefined()
  })

  it('v6 老分片照常读进来,token 计数不变', () => {
    const shard = sanitizeShard({
      version: 6,
      device: 'dev-1',
      name: '办公室',
      sources: {
        zcode: {
          days: {
            '2026-09-13': {
              'glm-5': { inputTokens: 10 },
            },
          },
        },
      },
    })

    expect(shard.sources.zcode.days['2026-09-13']['glm-5'].inputTokens).toBe(10)
  })

  it('v3 老文件照常读进来,设备信息由 fallback 补齐', () => {
    const shard = sanitizeShard(
      {
        version: 3,
        updatedAt: 7,
        sources: {
          zcode: {
            days: {
              '2026-09-13': {
                'glm-5': { inputTokens: 10 },
              },
            },
          },
        },
      },
      { device: 'dev-1', name: '办公室' },
    )

    // 口径没变,历史必须留住 —— 这里要是整份弃用,用户攒下的一年快照就没了
    expect(shard.version).toBe(8)
    expect(shard.device).toBe('dev-1')
    expect(shard.name).toBe('办公室')
    expect(shard.sources.zcode.days['2026-09-13']['glm-5'].inputTokens).toBe(10)
  })

  it('v5 分片也照常读进来,多出来的外观字段被忽略', () => {
    // 外观已经搬去 config/ 目录(见 sync-config.ts),老分片里那份不再需要:
    // 读它只会让同一份配置有两处来源,而那边是整份采用、这边根本没法合
    const shard = sanitizeShard({
      version: 5,
      device: 'dev-3',
      name: '书房',
      updatedAt: 9,
      sources: {},
      appearance: {
        settings: { theme: 'light' },
      },
    })

    expect(shard.version).toBe(8)
    expect(shard).not.toHaveProperty('appearance')
  })

  it('分片自带的设备信息优先于 fallback', () => {
    const shard = sanitizeShard(
      {
        version: 4,
        device: 'dev-2',
        name: '笔记本',
        sources: {},
      },
      { device: 'dev-1', name: '办公室' },
    )
    expect(shard.device).toBe('dev-2')
    expect(shard.name).toBe('笔记本')
  })

  it('版本不在兼容表里(v1 的厂商层结构)整份弃用,下次实读自愈', () => {
    const v1 = {
      version: 1,
      updatedAt: 123,
      sources: {
        zcode: {
          days: {
            '2026-09-13': {
              zhipu: {
                'glm-5': { inputTokens: 10 },
              },
            },
          },
        },
      },
    }
    expect(sanitizeShard(v1)).toEqual({
      version: 8,
      device: '',
      name: '',
      updatedAt: 0,
      sources: {},
    })
  })

  it('sanitizeShard 对 null / 数组 / 数字等整份坏数据回空分片', () => {
    const empty = {
      version: 8,
      device: '',
      name: '',
      updatedAt: 0,
      sources: {},
    }
    expect(sanitizeShard(null)).toEqual(empty)
    expect(sanitizeShard([1, 2])).toEqual(empty)
    expect(sanitizeShard(42)).toEqual(empty)
  })

  it('isDateKey 只认 YYYY-MM-DD', () => {
    expect(isDateKey('2026-09-13')).toBe(true)
    expect(isDateKey('2026-9-3')).toBe(false)
    expect(isDateKey('2026-09')).toBe(false)
    expect(isDateKey(20260913)).toBe(false)
  })
})

describe('快照合并与修剪', () => {
  it('mergeDays 取并集且逐字段取大者:上游清理后重读变小不缩水', () => {
    const existing = makeDays([
      ['2026-09-12', 'glm-5', 500],
      ['2026-09-13', 'glm-5', 100],
    ])
    const incoming = makeDays([
      // 12 日的记录被上游清理,重读只剩 300
      ['2026-09-12', 'glm-5', 300],
      // 13 日正常增长
      ['2026-09-13', 'glm-5', 180],
    ])

    const merged = mergeDays(existing, incoming)
    expect(merged['2026-09-12']['glm-5'].inputTokens).toBe(500)
    expect(merged['2026-09-13']['glm-5'].inputTokens).toBe(180)
  })

  it('mergeDays 合并双方各自独有的日期与模型', () => {
    const existing = makeDays([
      ['2026-09-12', 'glm-5', 10],
    ])
    const incoming = makeDays([
      ['2026-09-13', 'glm-flash', 20],
    ])

    const merged = mergeDays(existing, incoming)
    expect(merged['2026-09-12']['glm-5'].inputTokens).toBe(10)
    expect(merged['2026-09-13']['glm-flash'].inputTokens).toBe(20)
  })

  it('pruneTokenDays 丢掉窗口外的天数', () => {
    const days = makeDays([
      ['2020-01-01', 'glm-5', 1],
      ['2026-09-01', 'glm-5', 2],
    ])
    const pruned = pruneTokenDays(days, new Date(2026, 8, 13))
    expect(pruned['2020-01-01']).toBeUndefined()
    expect(pruned['2026-09-01']).toBeDefined()
  })
})

describe('跨工具合并', () => {
  it('flattenSources 跨工具同天同模型相加', () => {
    const data = sanitizeShard({
      version: 3,
      sources: {
        zcode: {
          days: {
            '2026-09-13': {
              'glm-5': { inputTokens: 10 },
            },
          },
        },
        claude: {
          days: {
            '2026-09-13': {
              'glm-5': { inputTokens: 5 },
              'claude': { inputTokens: 7 },
            },
          },
        },
      },
    })

    const days = flattenSources(data)
    expect(days['2026-09-13']['glm-5'].inputTokens).toBe(15)
    expect(days['2026-09-13'].claude.inputTokens).toBe(7)
  })
})

describe('项目维度', () => {
  /** 项目页里的两条记录:一个是父目录,一个嵌在它下面(嵌套时取最具体的那个) */
  const PROJECTS = [
    { path: 'E:\\muyian', name: '怀安' },
    { path: 'E:\\muyian\\Workbench', name: 'workbench' },
  ]

  it('projectLabelOf 取路径最后一段,认不出的统一显示未归属', () => {
    expect(projectLabelOf('E:\\muyian\\Workbench')).toBe('Workbench')
    expect(projectLabelOf('E:/git-projects/ICU2.0/code/ICUClient/')).toBe('ICUClient')
    expect(projectLabelOf('')).toBe(UNKNOWN_PROJECT)
    expect(projectLabelOf(UNKNOWN_PROJECT)).toBe(UNKNOWN_PROJECT)
  })

  it('路径先归一再比:分隔符统一、末尾分隔符去掉,比对时忽略大小写', () => {
    expect(normalizeProjectPath('E:/muyian/Workbench/')).toBe('E:\\muyian\\Workbench')
    expect(projectKeyOf('e:\\MUYIAN\\Workbench')).toBe(projectKeyOf('E:\\muyian\\workbench'))
  })

  it('shareByProject 只列项目列表里的项目:子目录算进来、嵌套取最具体的一个', () => {
    const data = sanitizeShard({
      version: 8,
      sources: {
        zcode: {
          days: {},
          projects: makeDays([
            ['2026-09-13', 'E:\\muyian\\Workbench', 100],
          ]),
        },
        workbuddy: {
          days: {},
          projects: makeDays([
            ['2026-09-13', 'e:\\muyian\\workbench\\apps\\desktop', 50],
          ]),
        },
        codebuddy: {
          days: {},
          projects: makeDays([
            ['2026-09-13', 'E:\\muyian\\ui', 20],
            // 前缀像但不是同一条路径(少了分隔符),不能算进 Workbench
            ['2026-09-13', 'E:\\muyian\\Workbench2', 7],
            // 不在任何项目目录下:不占一行
            ['2026-09-13', 'E:\\other\\thing', 999],
          ]),
        },
      },
    })

    const shares = shareByProject(data, '2026-09-01', '2026-09-30', PROJECTS)
    expect(shares.map(s => [s.name, s.key, s.counters.inputTokens])).toEqual([
      ['workbench', 'E:\\muyian\\Workbench', 150],
      // Workbench2 不是 Workbench 的子目录(少了分隔符),归到父项目;E:\other 不在列表里
      ['怀安', 'E:\\muyian', 27],
    ])
  })

  it('shareToolsOfProject 只统计这个项目,按工具分开', () => {
    const data = sanitizeShard({
      version: 8,
      sources: {
        zcode: {
          days: {},
          projects: makeDays([
            ['2026-09-13', 'E:\\muyian\\Workbench', 100],
          ]),
        },
        workbuddy: {
          days: {},
          projects: makeDays([
            ['2026-09-13', 'e:\\muyian\\Workbench\\apps', 50],
          ]),
        },
        codebuddy: {
          days: {},
          projects: makeDays([
            ['2026-09-13', 'E:\\muyian\\ui', 7],
          ]),
        },
      },
    })

    const shares = shareToolsOfProject(data, 'e:\\muyian\\workbench', '2026-09-01', '2026-09-30', PROJECTS)
    expect(shares.map(s => [s.key, s.counters.inputTokens])).toEqual([
      ['zcode', 100],
      ['workbuddy', 50],
    ])
  })
})

describe('跨设备合并', () => {
  /** 造一份设备分片;days 直接给「天 → 模型 → 输入量」 */
  function shard(device: string, updatedAt: number, days: TokenDays): TokenShard {
    return {
      version: 4,
      device,
      name: device,
      updatedAt,
      sources: {
        zcode: { days, projects: {} },
      },
    }
  }

  it('sumDays 同天同模型相加,各自独有的日期与模型都留着', () => {
    const a = makeDays([
      ['2026-09-13', 'glm-5', 10],
    ])
    const b = makeDays([
      ['2026-09-13', 'glm-5', 5],
      ['2026-09-13', 'glm-flash', 3],
      ['2026-09-14', 'glm-5', 7],
    ])

    const sum = sumDays(a, b)
    expect(sum['2026-09-13']['glm-5'].inputTokens).toBe(15)
    expect(sum['2026-09-13']['glm-flash'].inputTokens).toBe(3)
    expect(sum['2026-09-14']['glm-5'].inputTokens).toBe(7)
  })

  it('combineShards 跨设备求和而不是取最大:两台机器同一天的用量是两笔', () => {
    const now = new Date(2026, 8, 14)
    const data = combineShards(
      [
        shard('dev-a', 100, makeDays([
          ['2026-09-13', 'glm-5', 1000],
        ])),
        shard('dev-b', 200, makeDays([
          ['2026-09-13', 'glm-5', 400],
        ])),
      ],
      now,
    )

    expect(data.sources.zcode.days['2026-09-13']['glm-5'].inputTokens).toBe(1400)
    // updatedAt 取最新那台机器的时间,用于界面上的「更新于」
    expect(data.updatedAt).toBe(200)
  })

  it('combineShards 的项目层同样跨设备求和,老的 v7 分片只当没有项目', () => {
    const now = new Date(2026, 8, 14)
    const withProjects = (device: string, updatedAt: number, projects: TokenDays): TokenShard => ({
      version: 8,
      device,
      name: device,
      updatedAt,
      sources: {
        zcode: { days: {}, projects },
      },
    })
    const data = combineShards(
      [
        withProjects('dev-a', 100, makeDays([
          ['2026-09-13', 'E:\\muyian\\Workbench', 1000],
        ])),
        withProjects('dev-b', 200, makeDays([
          ['2026-09-13', 'e:\\muyian\\Workbench', 400],
        ])),
        shard('dev-c', 300, makeDays([
          ['2026-09-13', 'glm-5', 7],
        ])),
      ],
      now,
    )

    expect(data.sources.zcode.days['2026-09-13']['glm-5'].inputTokens).toBe(7)
    // 两台机器的同一目录相加;只有模型口径的旧分片不凭空造出项目
    expect(shareByProject(data, '2026-09-01', '2026-09-30', [
      { path: 'E:\\muyian\\Workbench', name: 'workbench' },
    ]).map(s => [s.key, s.counters.inputTokens]))
      .toEqual([
        ['E:\\muyian\\Workbench', 1400],
      ])
  })

  it('combineShards 丢掉窗口外的旧天:长期关机的那台机器不往图里塞陈年数据', () => {
    const now = new Date(2026, 8, 14)
    const data = combineShards(
      [
        shard('dev-a', 1, makeDays([
          ['2020-01-01', 'glm-5', 1],
        ])),
      ],
      now,
    )
    expect(data.sources.zcode.days['2020-01-01']).toBeUndefined()
  })

  it('反复合并同一批分片不会让数字越加越多(面板每轮刷新都重算,合计必须稳定)', () => {
    const now = new Date(2026, 8, 14)
    const shards = [
      shard('dev-a', 1, makeDays([
        ['2026-09-13', 'glm-5', 10],
      ])),
      shard('dev-b', 2, makeDays([
        ['2026-09-13', 'glm-5', 20],
      ])),
    ]
    const first = combineShards(shards, now)
    const second = combineShards(shards, now)

    expect(first.sources.zcode.days['2026-09-13']['glm-5'].inputTokens).toBe(30)
    expect(second).toEqual(first)
  })

  it('combineShards 没有任何分片时给一份空合计', () => {
    const data = combineShards([], new Date(2026, 8, 14))
    expect(data.sources).toEqual({})
    expect(data.updatedAt).toBe(0)
  })
})

describe('周期与聚合', () => {
  it('weekKeyOf 回到所在周的周一', () => {
    // 2026-09-13 是周日,所在周的周一是 09-07
    expect(weekKeyOf('2026-09-13')).toBe('2026-09-07')
    expect(weekKeyOf('2026-09-07')).toBe('2026-09-07')
    expect(weekKeyOf('2026-09-06')).toBe('2026-08-31')
  })

  it('monthKeyOf 取年月段', () => {
    expect(monthKeyOf('2026-09-13')).toBe('2026-09')
    expect(monthKeyOf('oops')).toBe('')
  })

  it('shortDayLabel 去掉前导零', () => {
    expect(shortDayLabel('2026-09-04')).toBe('9/4')
    expect(shortDayLabel('2026-12-31')).toBe('12/31')
    expect(shortDayLabel('oops')).toBe('')
  })

  it('buildSeriesRange 天视图:补零、从旧到新、区间外不累计', () => {
    const days = makeDays([
      ['2026-08-14', 'glm-5', 100], // 区间(08-15 起)之外
      ['2026-09-12', 'glm-5', 7],
      ['2026-09-13', 'glm-5', 8],
      ['2026-09-14', 'glm-5', 9], // 区间之外
    ])

    const { buckets, fromKey } = buildSeriesRange(days, 'day', '2026-08-15', '2026-09-13')
    expect(buckets).toHaveLength(30)
    expect(fromKey).toBe('2026-08-15')
    expect(buckets[0].key).toBe('2026-08-15')
    expect(buckets[0].counters.inputTokens).toBe(0)
    expect(buckets.at(-1)?.key).toBe('2026-09-13')
    expect(buckets.at(-1)?.counters.inputTokens).toBe(8)
    expect(buckets.at(-2)?.counters.inputTokens).toBe(7)
    expect(buckets.at(-2)?.label).toBe('9/12')
  })

  it('buildSeriesRange 周视图按周一分桶,首尾桶只统计区间内的天', () => {
    const days = makeDays([
      ['2026-09-06', 'glm-5', 8], // 上一周的周日,区间之外
      ['2026-09-07', 'glm-5', 1], // 周一,但早于区间起点(09-08),不进首桶
      ['2026-09-10', 'glm-5', 2], // 周四,首桶
      ['2026-09-15', 'glm-5', 5], // 下周二,末桶(09-14 那一周)
    ])

    const { buckets } = buildSeriesRange(days, 'week', '2026-09-08', '2026-09-15')
    expect(buckets.map(bucket => bucket.key)).toEqual(['2026-09-07', '2026-09-14'])
    expect(buckets[0].counters.inputTokens).toBe(2)
    expect(buckets[1].counters.inputTokens).toBe(5)
  })

  it('buildSeriesRange 月视图按自然月分桶', () => {
    const days = makeDays([
      ['2026-07-15', 'glm-5', 1],
      ['2026-08-02', 'glm-5', 2],
      ['2026-09-13', 'glm-5', 3],
    ])

    const { buckets, fromKey } = buildSeriesRange(days, 'month', '2026-07-10', '2026-09-13')
    expect(fromKey).toBe('2026-07-10')
    expect(buckets.map(bucket => bucket.key)).toEqual(['2026-07', '2026-08', '2026-09'])
    expect(buckets.map(bucket => bucket.label)).toEqual(['7月', '8月', '9月'])
    expect(buckets[0].counters.inputTokens).toBe(1)
    expect(buckets[2].counters.inputTokens).toBe(3)
  })

  it('buildSeriesRange 单天区间只有一根柱,跨年月份不出错', () => {
    const days = makeDays([
      ['2026-09-13', 'glm-5', 5],
      ['2027-01-02', 'glm-5', 6],
    ])

    const single = buildSeriesRange(days, 'day', '2026-09-13', '2026-09-13')
    expect(single.buckets).toHaveLength(1)
    expect(single.buckets[0].counters.inputTokens).toBe(5)

    const acrossYear = buildSeriesRange(days, 'month', '2026-11-05', '2027-01-20')
    expect(acrossYear.buckets.map(bucket => bucket.key)).toEqual(['2026-11', '2026-12', '2027-01'])
    expect(acrossYear.buckets.at(-1)?.counters.inputTokens).toBe(6)
  })

  it('buildSeriesRange 区间不合法返回空序列', () => {
    const days = makeDays([
      ['2026-09-13', 'glm-5', 5],
    ])
    expect(buildSeriesRange(days, 'day', '2026-09-14', '2026-09-13').buckets).toEqual([])
    expect(buildSeriesRange(days, 'day', 'oops', '2026-09-13').buckets).toEqual([])
    expect(buildSeriesRange(days, 'day', '2026-09-13', '').buckets).toEqual([])
  })

  it('sumRange 含两端', () => {
    const days = makeDays([
      ['2026-09-11', 'glm-5', 1],
      ['2026-09-12', 'glm-5', 2],
      ['2026-09-13', 'glm-5', 4],
    ])
    expect(sumRange(days, '2026-09-11', '2026-09-12').inputTokens).toBe(3)
    expect(sumRange(days, '2026-09-12', '2026-09-13').inputTokens).toBe(6)
    expect(sumRange(days, '2020-01-01', '2020-12-31').inputTokens).toBe(0)
  })

  it('bucketRangeOf 给出桶覆盖的日期区间:天当天、周到周日、月到月末', () => {
    expect(bucketRangeOf('2026-09-13', 'day')).toEqual({ fromKey: '2026-09-13', toKey: '2026-09-13' })
    // 2026-09-13 是周日,所在周桶的键是周一 09-07,区间到周日 09-13
    expect(bucketRangeOf('2026-09-07', 'week')).toEqual({ fromKey: '2026-09-07', toKey: '2026-09-13' })
    // 平月与闰年的月末:2026-02 非闰年到 28 号
    expect(bucketRangeOf('2026-09', 'month')).toEqual({ fromKey: '2026-09-01', toKey: '2026-09-30' })
    expect(bucketRangeOf('2026-02', 'month')).toEqual({ fromKey: '2026-02-01', toKey: '2026-02-28' })
    expect(bucketRangeOf('2024-02', 'month')).toEqual({ fromKey: '2024-02-01', toKey: '2024-02-29' })
    // 非法键返回空区间,调用方据此兜底
    expect(bucketRangeOf('oops', 'day')).toEqual({ fromKey: '', toKey: '' })
    expect(bucketRangeOf('2026-13', 'month')).toEqual({ fromKey: '', toKey: '' })
  })

  it('占比统计按模型合计并按总量降序', () => {
    const days: TokenDays = {
      '2026-09-13': {
        'glm-5': {
          ...emptyCounters(),
          inputTokens: 10,
          outputTokens: 2,
        },
        'glm-flash': {
          ...emptyCounters(),
          inputTokens: 50,
        },
      },
    }

    const models = shareByModel(days, '2026-09-01', '2026-09-30')
    expect(models.map(share => share.key)).toEqual(['glm-flash', 'glm-5'])
    expect(models[0].counters.inputTokens).toBe(50)
  })

  it('shareBySource 按工具合计:跨工具各自成行,零用量的工具不出现', () => {
    const data = sanitizeShard({
      version: 3,
      sources: {
        zcode: {
          days: {
            '2026-09-13': {
              'glm-5': { inputTokens: 10, outputTokens: 2 },
            },
          },
        },
        claude: {
          days: {
            '2026-09-13': {
              claude: { inputTokens: 30 },
            },
          },
        },
        codex: {
          days: {
            '2026-09-13': {
              codex: { inputTokens: 0 },
            },
          },
        },
      },
    })

    const shares = shareBySource(data, '2026-09-01', '2026-09-30')
    expect(shares.map(share => share.key)).toEqual(['claude', 'zcode'])
    expect(shares[0].counters.inputTokens).toBe(30)
    expect(shares[1].counters.outputTokens).toBe(2)
  })

  it('shareBySource 只列真有 token 的工具:请求次数一堆但 token 全是 0 的不出现', () => {
    const data = sanitizeShard({
      version: 7,
      sources: {
        zcode: {
          days: {
            '2026-09-13': {
              'glm-5': { inputTokens: 10 },
            },
          },
        },
        empty: {
          days: {
            '2026-09-13': {
              tool: { requests: 20 },
            },
          },
        },
      },
    })

    expect(shareBySource(data, '2026-09-01', '2026-09-30').map(s => s.key)).toEqual([
      'zcode',
    ])
  })
})

describe('时间维度预设', () => {
  /** 固定锚点:2026-09-14 下午,跨天与跨月都由这个时刻推 */
  const NOW = new Date(2026, 8, 14, 15, 30)

  it('近 7 天 / 近 30 天含今天,长度分别是 7 与 30 天', () => {
    expect(resolvePresetRange('last7', NOW)).toEqual({ fromKey: '2026-09-08', toKey: '2026-09-14' })
    expect(resolvePresetRange('last30', NOW)).toEqual({ fromKey: '2026-08-16', toKey: '2026-09-14' })
  })

  it('本月从 1 号起算,上月是整月', () => {
    expect(resolvePresetRange('thisMonth', NOW)).toEqual({ fromKey: '2026-09-01', toKey: '2026-09-14' })
    expect(resolvePresetRange('lastMonth', NOW)).toEqual({ fromKey: '2026-08-01', toKey: '2026-08-31' })
  })

  it('上月跨年、月末三十一天、闰年二月都对', () => {
    // 3 月 31 日退一个月是 2 月,不能落到 3 月 3 日
    expect(resolvePresetRange('lastMonth', new Date(2026, 2, 31))).toEqual({
      fromKey: '2026-02-01',
      toKey: '2026-02-28',
    })
    expect(resolvePresetRange('lastMonth', new Date(2027, 0, 5))).toEqual({
      fromKey: '2026-12-01',
      toKey: '2026-12-31',
    })
    expect(resolvePresetRange('lastMonth', new Date(2028, 2, 10))).toEqual({
      fromKey: '2028-02-01',
      toKey: '2028-02-29',
    })
  })

  it('全部与自定义都没有固定区间,时间戳非法时返回 null', () => {
    // 「全部」的起点是快照里最早有数的那天,只有面板知道,解析函数只报「没有字面区间」
    expect(resolvePresetRange('all', NOW)).toBeNull()
    expect(resolvePresetRange('custom', NOW)).toBeNull()
    expect(resolvePresetRange('last7', new Date(NaN))).toBeNull()
  })

  it('面板里的六档与界面名一一对应', () => {
    expect(TOKEN_RANGE_PRESETS.map(option => option.key)).toEqual([
      'last7',
      'last30',
      'thisMonth',
      'lastMonth',
      'all',
      'custom',
    ])
    for (const option of TOKEN_RANGE_PRESETS) {
      expect(presetLabel(option.key)).toBe(option.label)
    }
  })
})

/**
 * 「这一轮要不要落盘」的判据。
 *
 * 面板每 60 秒实读一轮，每轮都整份重写 JSON 是白费的 I/O；但该写的一次也不能少 ——
 * 少一次就是老结构永远升不上来（sanitizeShard 只把补齐的结果留在内存里）。
 * 所以这个比较必须**稳定到「写回去再读出来一定判等」**，否则退化成每轮都写。
 */
describe('落盘判据', () => {
  it('内容一致判等，键序不同也算一致', () => {
    const a = {
      version: 7,
      device: 'd1',
      sources: {
        zcode: { days: {} },
      },
    }
    const b = {
      sources: {
        zcode: { days: {} },
      },
      device: 'd1',
      version: 7,
    }
    expect(sameShardContent(a, b)).toBe(true)
  })

  it('版本号、设备名、任一计数不同都判不等', () => {
    const base = {
      version: 7,
      device: 'd1',
      sources: {
        zcode: { days: {} },
      },
    }
    expect(sameShardContent(base, { ...base, version: 3 })).toBe(false)
    expect(sameShardContent(base, { ...base, device: 'd2' })).toBe(false)
    expect(
      sameShardContent(base, {
        version: 7,
        device: 'd1',
        sources: {
          zcode: { days: {} },
          codebuddy: { days: {} },
        },
      }),
    ).toBe(false)
  })

  it('多一个键、少一个键都判不等', () => {
    expect(sameShardContent({ a: 1 }, { a: 1, b: 2 })).toBe(false)
    expect(sameShardContent({ a: 1, b: 2 }, { a: 1 })).toBe(false)
  })

  it('null 与非对象一律判不等，不抛错', () => {
    expect(sameShardContent(null, { a: 1 })).toBe(false)
    expect(sameShardContent({ a: 1 }, null)).toBe(false)
    expect(sameShardContent(undefined, {})).toBe(false)
    expect(sameShardContent({ a: 1 }, 'x')).toBe(false)
    // 磁盘上什么都没有（首次运行）与空对象也不等价：那份得写下去
    expect(sameShardContent(null, {})).toBe(false)
    expect(sameShardContent(null, null)).toBe(true) // 两边都没有才算等价，不写
  })

  it('落盘再读回来判等，不会每轮都写', () => {
    const shard = sanitizeShard(
      {
        version: 7,
        updatedAt: 123,
        sources: {
          zcode: {
            days: {
              '2026-09-13': {
                'glm-5': { inputTokens: 10, requests: 2 },
              },
            },
          },
        },
      },
      { device: 'dev-local', name: '本机' },
    )
    // 序列化再解析一遍，模拟「写盘 → 下次启动读回来」这一圈
    const roundTripped: unknown = JSON.parse(JSON.stringify(shard))
    expect(sameShardContent(roundTripped, shard)).toBe(true)
  })
})
