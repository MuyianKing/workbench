import type { WorkLogEntry, WorkLogStatus } from './work-log'
import { beforeEach, describe, expect, it } from 'vitest'
import { completedEntriesOn, createWorkLogEntry, dayMeta, DELETED_PROJECT_ID, emptyWorkLog, groupByProject, paginate, parseWorkLog, patchWorkLogEntry, rangeBounds, sanitizeWorkLogStatus, sanitizeWorkRange, sanitizeWorkRangeBounds, sanitizeWorkSort, timelineOf, toggleWorkLogStatus, WORK_PAGE_DAYS, WORK_RANGE_DEFAULT, WORK_RANGES, WORK_SORT_DEFAULT, WORK_SORTS } from './work-log'

/** 2026-09-15 是周二，本周 = 09-14（周一）~ 09-20（周日） */
const NOW = new Date(2026, 8, 15, 10, 30).getTime()

let counter = 0
const uuid = (): string => `id-${(counter += 1)}`

// counter 是模块级的，用例必须自包含：每条用例前归零，否则「补的 id 是 id-1」会依赖前面
// 有没有别的用例生成过 id，插入/调换用例顺序就挂。
beforeEach(() => {
  counter = 0
})

function entry(
  date: string,
  createdAt: number,
  content = '内容',
  projectId?: string,
  status: WorkLogStatus = 'done',
): WorkLogEntry {
  return {
    id: `e-${date}-${createdAt}`,
    date,
    content,
    status,
    createdAt,
    updatedAt: createdAt,
    ...(projectId
      ? { projectId }
      : {}),
  }
}

describe('parseWorkLog', () => {
  it('空文件退化成空日志', () => {
    expect(parseWorkLog(null, uuid, NOW)).toEqual(emptyWorkLog())
    expect(parseWorkLog({ entries: 'nope' }, uuid, NOW).entries).toEqual([])
  })

  it('内容为空的条目丢掉，必填项不会落成空记录', () => {
    const file = parseWorkLog({
      entries: [
        { date: '2026-09-15', content: '   ' },
      ],
    }, uuid, NOW)
    expect(file.entries).toEqual([])
  })

  it('缺 id 的条目补一个，重复 id 只留第一条', () => {
    const file = parseWorkLog(
      {
        entries: [
          { date: '2026-09-15', content: '甲' },
          { id: 'same', date: '2026-09-15', content: '乙' },
          { id: 'same', date: '2026-09-15', content: '丙' },
        ],
      },
      uuid,
      NOW,
    )
    expect(file.entries.map(item => [item.id, item.content])).toEqual([
      ['id-1', '甲'],
      ['same', '乙'],
    ])
  })

  it('日期写坏时回落到创建时间那一天，而不是丢掉整条', () => {
    const createdAt = new Date(2026, 8, 10, 9, 0).getTime()
    const file = parseWorkLog({
      entries: [
        { content: '甲', createdAt, date: '昨天' },
      ],
    }, uuid, NOW)
    expect(file.entries[0].date).toBe('2026-09-10')
  })

  it('时间戳缺失时按当前时间收敛，必填字段补全', () => {
    const file = parseWorkLog({
      entries: [
        { date: '2026-09-15', content: ' 甲 ' },
      ],
    }, uuid, NOW)
    expect(file.entries[0]).toMatchObject({
      content: '甲',
      createdAt: NOW,
      updatedAt: NOW,
      date: '2026-09-15',
    })
  })

  it('项目 id 为空串时不留下这个字段', () => {
    const file = parseWorkLog(
      {
        entries: [
          { date: '2026-09-15', content: '甲', projectId: '  ' },
        ],
      },
      uuid,
      NOW,
    )
    expect('projectId' in file.entries[0]).toBe(false)
  })

  it('v1 老文件照常读：补上空墓碑，版本升到 2', () => {
    const file = parseWorkLog({
      version: 1,
      entries: [
        { id: 'a', date: '2026-09-15', content: '甲' },
      ],
    }, uuid, NOW)
    expect(file.version).toBe(2)
    expect(file.tombstones).toEqual([])
    expect(file.entries.map(item => item.id)).toEqual(['a'])
  })

  it('同 id 的条目与墓碑只留新的那份', () => {
    const deleted = parseWorkLog({
      entries: [
        {
          id: 'x',
          date: '2026-09-15',
          content: '甲',
          createdAt: NOW - 100,
          updatedAt: NOW - 100,
        },
      ],
      tombstones: [
        { id: 'x', updatedAt: NOW, by: 'dev-a' },
      ],
    }, uuid, NOW)
    expect(deleted.entries).toEqual([])
    expect(deleted.tombstones.map(item => item.id)).toEqual(['x'])

    const editedAfter = parseWorkLog({
      entries: [
        {
          id: 'x',
          date: '2026-09-15',
          content: '甲',
          createdAt: NOW - 100,
          updatedAt: NOW,
        },
      ],
      tombstones: [
        { id: 'x', updatedAt: NOW - 50, by: 'dev-a' },
      ],
    }, uuid, NOW)
    expect(editedAfter.entries.map(item => item.id)).toEqual(['x'])
    expect(editedAfter.tombstones).toEqual([])
  })
})

describe('rangeBounds', () => {
  it('今天 / 昨天各自只有一天', () => {
    expect(rangeBounds('today', NOW)).toEqual({ from: '2026-09-15', to: '2026-09-15' })
    expect(rangeBounds('yesterday', NOW)).toEqual({ from: '2026-09-14', to: '2026-09-14' })
  })

  it('本周从周一起算、到周日止', () => {
    expect(rangeBounds('week', NOW)).toEqual({ from: '2026-09-14', to: '2026-09-20' })
  })

  it('上周是往回退一整周：上一个周一到上一个周日', () => {
    expect(rangeBounds('lastWeek', NOW)).toEqual({ from: '2026-09-07', to: '2026-09-13' })
    // 跨月、跨年都不该被自然月截断
    const newYear = new Date(2027, 0, 1, 12, 0).getTime()
    expect(rangeBounds('lastWeek', newYear)).toEqual({ from: '2026-12-21', to: '2026-12-27' })
  })

  it('周日属于本周的第一天之后 —— 上一周的周一才是本周起点', () => {
    const sunday = new Date(2026, 2, 1, 12, 0).getTime()
    expect(rangeBounds('week', sunday)).toEqual({ from: '2026-02-23', to: '2026-03-01' })
  })

  it('本月按自然月给满，闰年二月是 29 天', () => {
    expect(rangeBounds('month', NOW)).toEqual({ from: '2026-09-01', to: '2026-09-30' })
    const leap = new Date(2024, 1, 10, 12, 0).getTime()
    expect(rangeBounds('month', leap)).toEqual({ from: '2024-02-01', to: '2024-02-29' })
  })
})

describe('sanitizeWorkRangeBounds', () => {
  it('合法两端原样留下；反着的换回来', () => {
    expect(sanitizeWorkRangeBounds('2026-09-01', '2026-09-15'))
      .toEqual({ from: '2026-09-01', to: '2026-09-15' })
    expect(sanitizeWorkRangeBounds('2026-09-15', '2026-09-01'))
      .toEqual({ from: '2026-09-01', to: '2026-09-15' })
    expect(sanitizeWorkRangeBounds('2026-09-15', '2026-09-15'))
      .toEqual({ from: '2026-09-15', to: '2026-09-15' })
  })

  it('缺一端 / 格式不对就当没选过', () => {
    expect(sanitizeWorkRangeBounds('', '2026-09-15')).toBeNull()
    expect(sanitizeWorkRangeBounds('2026-09-15', undefined)).toBeNull()
    expect(sanitizeWorkRangeBounds('2026-9-1', '2026-09-15')).toBeNull()
    expect(sanitizeWorkRangeBounds(7, null)).toBeNull()
  })
})

describe('timelineOf', () => {
  const entries = [
    entry('2026-09-15', NOW - 60_000, '今天的后一条'),
    entry('2026-09-15', NOW - 120_000, '今天的前一条'),
    entry('2026-09-14', NOW - 86_400_000, '昨天'),
    entry('2026-08-31', NOW - 1_000_000_000, '上个月'),
  ]

  it('只留范围内的记录，按天分组', () => {
    const days = timelineOf(entries, 'week', NOW)
    expect(days.map(group => group.day)).toEqual(['2026-09-15', '2026-09-14'])
    expect(days[0].entries.map(item => item.content)).toEqual(['今天的后一条', '今天的前一条'])
  })

  it('范围外的一天整体不出现（没有记录的日子也不占一栏）', () => {
    expect(timelineOf(entries, 'today', NOW).map(group => group.day)).toEqual(['2026-09-15'])
    expect(timelineOf(entries, 'month', NOW).map(group => group.day)).toEqual([
      '2026-09-15',
      '2026-09-14',
    ])
  })

  it('没有记录时是空时间轴', () => {
    expect(timelineOf([], 'month', NOW)).toEqual([])
  })

  it('「自定义」档按给的两端收；没给区间时退回今天', () => {
    expect(
      timelineOf(entries, 'custom', NOW, { from: '2026-09-14', to: '2026-09-14' })
        .map(group => group.day),
    ).toEqual(['2026-09-14'])

    expect(
      timelineOf(entries, 'custom', NOW, { from: '2026-02-01', to: '2026-09-15' })
        .map(group => group.day),
    ).toEqual(['2026-09-15', '2026-09-14', '2026-08-31'])

    // 认不出 / 没给区间时退回今天：界面上不会出现「一段没有边界的时间」
    expect(timelineOf(entries, 'custom', NOW).map(group => group.day)).toEqual(['2026-09-15'])
  })

  it('「待办」档不分日期，只留还没做完的', () => {
    const mixed = [
      entry('2026-09-15', NOW - 60_000, '今天的待办', undefined, 'todo'),
      entry('2026-09-15', NOW - 120_000, '今天做完了的'),
      entry('2026-08-01', NOW - 2_000_000_000, '上上个月的待办', undefined, 'todo'),
    ]
    const days = timelineOf(mixed, 'todo', NOW)
    expect(days.map(group => group.day)).toEqual(['2026-09-15', '2026-08-01'])
    expect(days.flatMap(group => group.entries.map(item => item.content))).toEqual([
      '今天的待办',
      '上上个月的待办',
    ])
  })
})

describe('completedEntriesOn', () => {
  const entries = [
    entry('2026-09-15', NOW - 60_000, '今天后一条'),
    entry('2026-09-15', NOW - 120_000, '今天前一条'),
    entry('2026-09-15', NOW - 180_000, '今天还欠着的', undefined, 'todo'),
    entry('2026-09-14', NOW - 86_400_000, '昨天做完的'),
  ]

  it('只留那一天里已完成的记录，新的在前', () => {
    expect(completedEntriesOn(entries, '2026-09-15').map(item => item.content)).toEqual([
      '今天后一条',
      '今天前一条',
    ])
  })

  it('待办不算做完，别的日子也不算', () => {
    expect(completedEntriesOn(entries, '2026-09-13')).toEqual([])
    expect(completedEntriesOn([], '2026-09-15')).toEqual([])
  })

  it('不改动传入的数组', () => {
    completedEntriesOn(entries, '2026-09-15')
    expect(entries.map(item => item.content)).toEqual([
      '今天后一条',
      '今天前一条',
      '今天还欠着的',
      '昨天做完的',
    ])
  })
})

describe('groupByProject', () => {
  // 名字用 ASCII：栏序是「名字序」，而跨语言的名字怎么排是运行时的排序规则说了算
  // （Node 与 WebView 可能不同），测试只钉住规则本身，不钉某个语言环境对汉字与拉丁字母的偏好
  const projects = [
    { id: 'p1', name: 'Alpha' },
    { id: 'p2', name: 'Beta' },
    { id: 'p3', name: 'Gamma' },
  ]
  const entries = [
    entry('2026-09-15', NOW - 60_000, '今天的后一条', 'p2'),
    entry('2026-09-15', NOW - 120_000, '今天的前一条', 'p1'),
    entry('2026-09-14', NOW - 86_400_000, '昨天的', 'p2'),
    entry('2026-09-13', NOW - 200_000_000, '没关联的'),
    entry('2026-09-12', NOW - 300_000_000, '项目没了的', 'gone'),
    entry('2026-08-31', NOW - 1_000_000_000, '上个月', 'p1'),
  ]

  it('一个项目一栏，栏内从新到旧', () => {
    const groups = groupByProject(entries, 'month', NOW, projects)
    expect(groups[0].projectId).toBe('p1')
    expect(groups[0].entries.map(item => item.content)).toEqual(['今天的前一条'])
    expect(groups[1].projectId).toBe('p2')
    expect(groups[1].entries.map(item => item.content)).toEqual(['今天的后一条', '昨天的'])
  })

  it('范围外的记录不出现', () => {
    const groups = groupByProject(entries, 'today', NOW, projects)
    expect(groups.map(group => group.projectId)).toEqual(['p1', 'p2'])
    expect(groups.flatMap(group => group.entries)).toHaveLength(2)

    // 本周（09-14 起）里没有 09-13 之后那两条，所以只有两个项目栏
    expect(groupByProject(entries, 'week', NOW, projects).map(group => group.projectId)).toEqual([
      'p1',
      'p2',
    ])
  })

  it('「自定义」档同样按日期收', () => {
    const groups = groupByProject(entries, 'custom', NOW, projects, {
      from: '2026-09-14',
      to: '2026-09-15',
    })
    expect(groups.map(group => group.projectId)).toEqual(['p1', 'p2'])
    expect(groups.flatMap(group => group.entries)).toHaveLength(3)
  })

  it('已删除的项目合并成一栏，未关联单独一栏，都排在已知项目之后', () => {
    const groups = groupByProject(entries, 'month', NOW, projects)
    expect(groups.map(group => group.projectId)).toEqual([
      'p1',
      'p2',
      null,
      DELETED_PROJECT_ID,
    ])
    expect(groups[2].entries[0].content).toBe('没关联的')
    expect(groups[3].entries[0].content).toBe('项目没了的')
  })

  it('项目栏按名字排，与传入顺序无关', () => {
    const shuffled = [projects[2], projects[0], projects[1]]
    expect(
      groupByProject(entries, 'month', NOW, shuffled).map(group => group.projectId),
    ).toEqual(['p1', 'p2', null, DELETED_PROJECT_ID])
  })

  it('没有记录时是空列表', () => {
    expect(groupByProject([], 'month', NOW, projects)).toEqual([])
  })

  it('「待办」档里只剩待办，仍按项目分栏', () => {
    const mixed = [
      entry('2026-09-15', NOW - 60_000, 'p1 的待办', 'p1', 'todo'),
      entry('2026-09-15', NOW - 120_000, 'p1 做完了的', 'p1'),
      entry('2026-08-02', NOW - 2_000_000_000, 'p2 上个月的待办', 'p2', 'todo'),
    ]
    const groups = groupByProject(mixed, 'todo', NOW, projects)
    expect(groups.map(group => group.projectId)).toEqual(['p1', 'p2'])
    expect(groups.flatMap(group => group.entries.map(item => item.content))).toEqual([
      'p1 的待办',
      'p2 上个月的待办',
    ])
  })
})

describe('paginate', () => {
  const days = Array.from({ length: 10 }, (_item, index) => index + 1)

  it('按页大小切分', () => {
    expect(paginate(days, 2, WORK_PAGE_DAYS)).toEqual({
      items: [8, 9, 10],
      page: 2,
      pages: 2,
    })
  })

  it('页码越界时夹回有效范围（换了范围之后页数会变少）', () => {
    expect(paginate(days, 9, 4).page).toBe(3)
    expect(paginate(days, 0, 4).page).toBe(1)
  })

  it('空列表是「第 1 页，共 1 页」', () => {
    expect(paginate([], 3, 5)).toEqual({ items: [], page: 1, pages: 1 })
  })
})

describe('createWorkLogEntry', () => {
  it('内容必填，空白内容建不出来', () => {
    expect(createWorkLogEntry({ date: '2026-09-15', content: '  ' }, uuid, NOW)).toBeNull()
  })

  it('日期非法时按今天落，项目为空则不带该字段', () => {
    const created = createWorkLogEntry({ date: '不是日期', content: '甲', projectId: '' }, uuid, NOW)
    expect(created).toMatchObject({ date: '2026-09-15', content: '甲', createdAt: NOW })
    expect(created && 'projectId' in created).toBe(false)
  })

  it('不传状态就是「已完成」，显式传待办则尊重它', () => {
    expect(createWorkLogEntry({ date: '2026-09-15', content: '甲' }, uuid, NOW)?.status).toBe('done')
    expect(
      createWorkLogEntry({ date: '2026-09-15', content: '甲', status: 'todo' }, uuid, NOW)?.status,
    ).toBe('todo')
  })

  it('状态传了认不出来的值也按已完成落盘', () => {
    const created = createWorkLogEntry(
      { date: '2026-09-15', content: '甲', status: 'doing' as never },
      uuid,
      NOW,
    )
    expect(created?.status).toBe('done')
  })

  it('写入设备 id 与项目名（有项目时才带名字）', () => {
    const created = createWorkLogEntry(
      {
        date: '2026-09-15',
        content: '甲',
        projectId: 'p1',
        projectName: ' 项目甲 ',
        by: 'dev-a',
      },
      uuid,
      NOW,
    )
    expect(created).toMatchObject({ projectId: 'p1', projectName: '项目甲', by: 'dev-a' })

    const withoutProject = createWorkLogEntry(
      {
        date: '2026-09-15',
        content: '甲',
        projectName: '项目甲',
        by: 'dev-a',
      },
      uuid,
      NOW,
    )
    expect(withoutProject && 'projectName' in withoutProject).toBe(false)
  })
})

describe('状态', () => {
  it('两档之间来回切', () => {
    expect(toggleWorkLogStatus('done')).toBe('todo')
    expect(toggleWorkLogStatus('todo')).toBe('done')
  })

  it('认不出来的取值按「已完成」处理', () => {
    expect(sanitizeWorkLogStatus('doing')).toBe('done')
    expect(sanitizeWorkLogStatus(undefined)).toBe('done')
    expect(sanitizeWorkLogStatus('todo')).toBe('todo')
  })

  it('老数据文件里没有这个字段时，读出来是「已完成」', () => {
    const file = parseWorkLog({
      entries: [
        { date: '2026-09-15', content: '甲' },
      ],
    }, uuid, NOW)
    expect(file.entries[0].status).toBe('done')
  })

  it('切状态算一次真实改动：刷新 updatedAt', () => {
    const base = entry('2026-09-15', NOW - 1000, '甲', undefined, 'done')
    const next = patchWorkLogEntry(base, { status: 'todo' }, NOW)
    expect(next.status).toBe('todo')
    expect(next.updatedAt).toBe(NOW)

    // 状态没变、别的也没变，不算改动
    expect(patchWorkLogEntry(base, { status: 'done' }, NOW)).toBe(base)
  })
})

describe('patchWorkLogEntry', () => {
  const base = entry('2026-09-15', NOW - 1000, '原内容')

  it('内容真的变了才刷新 updatedAt', () => {
    const same = patchWorkLogEntry(base, { content: '原内容' }, NOW)
    expect(same).toBe(base)

    const changed = patchWorkLogEntry(base, { content: '新内容' }, NOW)
    expect(changed.updatedAt).toBe(NOW)
    expect(changed.createdAt).toBe(base.createdAt)
  })

  it('显式传 null 表示清掉所属项目', () => {
    const withProject = { ...base, projectId: 'p1' }
    expect('projectId' in patchWorkLogEntry(withProject, { projectId: null }, NOW)).toBe(false)
  })

  it('内容被清空时保持原值，不写一条空记录', () => {
    expect(patchWorkLogEntry(base, { content: '   ' }, NOW)).toBe(base)
  })

  it('日期非法时保持原日期', () => {
    expect(patchWorkLogEntry(base, { date: '后天' }, NOW).date).toBe('2026-09-15')
  })

  it('同一毫秒连改也保证 updatedAt 严格递增', () => {
    const next = patchWorkLogEntry({ ...base, updatedAt: NOW }, { content: '新内容' }, NOW)
    expect(next.updatedAt).toBe(NOW + 1)
  })

  it('项目名跟着项目一起改：换项目给名字、清项目连名字一起清', () => {
    const withProject = {
      ...base,
      projectId: 'p1',
      projectName: '项目甲',
      by: 'dev-a',
    }

    expect(patchWorkLogEntry(withProject, { projectId: 'p2', projectName: '项目乙' }, NOW))
      .toMatchObject({ projectId: 'p2', projectName: '项目乙', by: 'dev-a' })

    // 换了项目却没给名字（认不出的 id）：不拿旧项目的名字张冠李戴
    expect(patchWorkLogEntry(withProject, { projectId: 'p2' }, NOW).projectName).toBeUndefined()

    const cleared = patchWorkLogEntry(withProject, { projectId: null }, NOW)
    expect('projectId' in cleared).toBe(false)
    expect('projectName' in cleared).toBe(false)
  })

  it('没动项目时保留原来的项目名（编辑内容不会把它洗掉）', () => {
    const withProject = { ...base, projectId: 'p1', projectName: '项目甲' }
    expect(patchWorkLogEntry(withProject, { content: '新内容' }, NOW).projectName).toBe('项目甲')
  })
})

describe('workLogSource', () => {
  it('合法来源落盘保留：哈希转小写、去重、非哈希丢掉', () => {
    const file = parseWorkLog({
      entries: [
        {
          date: '2026-09-15',
          content: '从提交生成',
          source: {
            kind: 'git',
            commits: ['AAA1111', 'aaa1111', 'nope', 7],
          },
        },
      ],
    }, uuid, NOW)

    expect(file.entries[0].source).toEqual({
      kind: 'git',
      commits: ['aaa1111'],
    })
  })

  it('认不出的来源整块丢掉，不影响这条记录', () => {
    const file = parseWorkLog({
      entries: [
        {
          date: '2026-09-15',
          content: '甲',
          source: {
            kind: 'svn',
            commits: ['aaa1111'],
          },
        },
        {
          date: '2026-09-15',
          content: '乙',
          source: { kind: 'git', commits: [] },
        },
      ],
    }, uuid, NOW)

    expect(file.entries[0].source).toBeUndefined()
    expect(file.entries[1].source).toBeUndefined()
  })

  it('手工编辑（patch）保留来源，去重仍然认得这些提交', () => {
    const base: WorkLogEntry = {
      ...entry('2026-09-15', NOW - 1000, '- 上午'),
      source: {
        kind: 'git',
        commits: ['aaa1111'],
      },
    }

    expect(patchWorkLogEntry(base, { content: '- 上午\n\n- 下午' }, NOW).source)
      .toEqual({
        kind: 'git',
        commits: ['aaa1111'],
      })
  })
})

describe('dayMeta', () => {
  it('给出日期、星期与相对今天的说法', () => {
    expect(dayMeta('2026-09-15', NOW)).toEqual({ title: '9月15日', weekday: '周二', relative: '今天' })
    expect(dayMeta('2026-09-14', NOW).relative).toBe('昨天')
    expect(dayMeta('2026-09-13', NOW).relative).toBe('前天')
    expect(dayMeta('2026-09-01', NOW).relative).toBe('')
  })
})

describe('范围与维度作为设置项', () => {
  it('默认档位是「今天 + 按项目」', () => {
    expect(WORK_RANGE_DEFAULT).toBe('today')
    expect(WORK_SORT_DEFAULT).toBe('project')
  })

  it('认得出的取值原样留下', () => {
    for (const value of WORK_RANGES) expect(sanitizeWorkRange(value)).toBe(value)
    for (const value of WORK_SORTS) expect(sanitizeWorkSort(value)).toBe(value)
  })

  /** 这两个值会被写回分段控件与下拉的选中值，认不出的值在那儿会让控件一个都不选中 */
  it('认不出的一律回默认', () => {
    expect(sanitizeWorkRange('quarter')).toBe(WORK_RANGE_DEFAULT)
    expect(sanitizeWorkRange(undefined)).toBe(WORK_RANGE_DEFAULT)
    expect(sanitizeWorkRange(null)).toBe(WORK_RANGE_DEFAULT)
    expect(sanitizeWorkRange(7)).toBe(WORK_RANGE_DEFAULT)
    expect(sanitizeWorkSort('status')).toBe(WORK_SORT_DEFAULT)
    expect(sanitizeWorkSort(undefined)).toBe(WORK_SORT_DEFAULT)
    expect(sanitizeWorkSort({})).toBe(WORK_SORT_DEFAULT)
  })
})
