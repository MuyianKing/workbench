import type { AppSettings, StoredSettings } from './types'
import { APPEARANCE_SETTING_KEYS, columnIds, columnOfRow, DEFAULT_APPEARANCE, DEFAULT_QUICK_PANEL_CARDS, DEFAULT_QUICK_PANEL_ORDER, DEFAULT_QUICK_PANEL_ROWS, DEFAULT_THEME, pickAppearance, QUICK_PANEL_WIDTH_DEFAULT, QUICK_PANEL_WIDTH_MAX, QUICK_PANEL_WIDTH_MIN, rowOf, sanitizeAppearanceSettings, sanitizeTheme, stripAppearance, TERMINAL_BUTTON_TOP_MAX } from '@workbench/appearance'
import { ZENTAO_POLL_MINUTES_DEFAULT } from '@workbench/zentao'
import { describe, expect, it } from 'vitest'
import { DEFAULT_STORED_SETTINGS, mergeSettingsAppearance, migrateAppearanceIntoTheme, sanitizeSettings, splitSettingsPatch } from './persisted-data'
import { DEFAULT_SETTINGS } from './types'

describe('git 页上次打开的仓库', () => {
  it('老数据文件里没有时是空串；路径去空白与末尾分隔符', () => {
    expect(sanitizeSettings({}).gitRepo).toBe('')
    expect(sanitizeSettings({ gitRepo: '  E:/repo/  ' }).gitRepo).toBe('E:/repo')
  })

  it('最近打开清单为空数组，逐项收敛并去重', () => {
    expect(sanitizeSettings({}).gitRepos).toEqual([])
    expect(sanitizeSettings({
      gitRepos: [
        ' E:/repo/',
        'e:\\repo\\',
        'E:/other',
        '',
        3,
      ],
    }).gitRepos)
      .toEqual(['E:/repo', 'E:/other'])
    expect(sanitizeSettings({ gitRepos: 'E:/repo' }).gitRepos).toEqual([])
  })
})

describe('设置里那颗悬浮按钮的位置', () => {
  it('老数据文件里没有这一项时回到「跟随终端面板」', () => {
    expect(sanitizeSettings({}).terminalButtonTop).toBeNull()
    expect(sanitizeSettings({ hotkey: 'Control+J' }).terminalButtonTop).toBeNull()
    expect(sanitizeSettings({ terminalButtonTop: '60' }).terminalButtonTop).toBeNull()
  })

  it('拖过的位置原样保留，越界的收敛到区间内', () => {
    expect(sanitizeSettings({ terminalButtonTop: 62.5 }).terminalButtonTop).toBe(62.5)
    expect(sanitizeSettings({ terminalButtonTop: -80 }).terminalButtonTop).toBe(3)
    expect(sanitizeSettings({ terminalButtonTop: 999 }).terminalButtonTop).toBe(TERMINAL_BUTTON_TOP_MAX)
  })

  it('开发期那个只存绝对值的 terminalDockTop 被清掉，且不顶替掉「跟随终端」', () => {
    const value = sanitizeSettings({ terminalDockTop: 50 }) as unknown as Record<string, unknown>
    expect('terminalDockTop' in value).toBe(false)
    expect(value.terminalButtonTop).toBeNull()
  })
})

/**
 * 行为记忆那几项（上次看的是哪一档 / 怎么排的 / 目录树摊开了哪几层）。
 *
 * 它们都会原样写回界面上的选中值，所以「老文件里没有」与「文件被手工改坏」两条路
 * 都得落到一个控件认得出的值上 —— 这是磁盘边界，测试直接打这里。
 */
describe('行为记忆那几项设置', () => {
  it('老数据文件里没有时落到默认档', () => {
    const value = sanitizeSettings({})
    expect(value.projectSort).toBe('recent')
    expect(value.workRange).toBe('today')
    expect(value.workRangeCustom).toBeNull()
    expect(value.workSort).toBe('project')
    expect(value.noteTreeExpanded).toEqual([])
  })

  it('认得出的取值原样保留', () => {
    const value = sanitizeSettings({
      projectSort: 'name',
      workRange: 'month',
      workRangeCustom: { from: '2026-09-01', to: '2026-09-15' },
      workSort: 'project',
      noteTreeExpanded: ['工作', '工作/周报'],
    })
    expect(value.projectSort).toBe('name')
    expect(value.workRange).toBe('month')
    expect(value.workRangeCustom).toEqual({ from: '2026-09-01', to: '2026-09-15' })
    expect(value.workSort).toBe('project')
    expect(value.noteTreeExpanded).toEqual(['工作', '工作/周报'])
  })

  it('认不出的取值回默认，摊开的路径按笔记那套收敛', () => {
    const value = sanitizeSettings({
      projectSort: 'size',
      workRange: 3,
      workRangeCustom: { from: '2026-9-1', to: 3 },
      workSort: null,
      noteTreeExpanded: ['工作\\周报', '../越界', '', '工作/周报'],
    })
    expect(value.projectSort).toBe('recent')
    expect(value.workRange).toBe('today')
    expect(value.workRangeCustom).toBeNull()
    expect(value.workSort).toBe('project')
    expect(value.noteTreeExpanded).toEqual(['工作/周报'])
  })

  /** 外观那一批要留在 theme.json 里；这几项反过来必须留在数据文件里，不能被当成外观摘掉 */
  it('它们不是外观项，不会被 stripAppearance 摘掉', () => {
    const value = sanitizeSettings({
      appearance: { projectSort: 'name' },
      projectSort: 'created',
    })
    expect(value.projectSort).toBe('created')
  })
})

describe('隐私屏设置', () => {
  it('老数据文件里没有时默认关、热键取默认串', () => {
    const value = sanitizeSettings({})
    expect(value.privacyScreenEnabled).toBe(false)
    expect(value.privacyScreenHotkey).toBe(DEFAULT_SETTINGS.privacyScreenHotkey)
  })

  it('开与自定义热键原样保留，空热键回默认', () => {
    expect(sanitizeSettings({ privacyScreenEnabled: true, privacyScreenHotkey: 'Control+Alt+P' }).privacyScreenHotkey)
      .toBe('Control+Alt+P')
    expect(sanitizeSettings({ privacyScreenEnabled: true, privacyScreenHotkey: '  ' }).privacyScreenHotkey)
      .toBe(DEFAULT_SETTINGS.privacyScreenHotkey)
  })
})

describe('快捷面板设置', () => {
  it('老数据文件里没有时按开发环境固化的默认值（启用、F2、390、四块卡片）', () => {
    const value = sanitizeSettings({})
    expect(value.quickPanelEnabled).toBe(true)
    expect(value.quickPanelHotkey).toBe(DEFAULT_SETTINGS.quickPanelHotkey)
    expect(value.quickPanelWidth).toBe(QUICK_PANEL_WIDTH_DEFAULT)
    expect(value.quickPanelSimplified).toBe(false)
    expect(value.quickPanelCards).toEqual([...DEFAULT_QUICK_PANEL_CARDS])
    expect(value.quickPanelRows).toEqual(DEFAULT_QUICK_PANEL_ROWS)
    expect(value.quickPanelOrder).toEqual([...DEFAULT_QUICK_PANEL_ORDER])
  })

  it('空白与非法值收敛，合法取值原样保留', () => {
    const value = sanitizeSettings({
      quickPanelEnabled: true,
      quickPanelHotkey: '  ',
      quickPanelWidth: 99999,
      quickPanelSimplified: true,
      quickPanelCards: ['news', 'news', 'activity', 'bogus'],
      quickPanelRows: {
        activity: { mode: 'flex', height: 999999 },
        news: { mode: 'bogus', height: 1 },
      },
      quickPanelOrder: ['news', 'bogus', 'news'],
    })
    expect(value.quickPanelEnabled).toBe(true)
    expect(value.quickPanelHotkey).toBe(DEFAULT_SETTINGS.quickPanelHotkey)
    expect(value.quickPanelWidth).toBe(QUICK_PANEL_WIDTH_MAX)
    expect(value.quickPanelSimplified).toBe(true)
    expect(value.quickPanelCards).toEqual(['activity', 'news'])
    expect(value.quickPanelRows.activity.mode).toBe('flex')
    expect(value.quickPanelRows.activity.height).toBeGreaterThan(1000)
    expect(value.quickPanelRows.news.mode).toBe('fixed')
    expect(value.quickPanelRows.news.height).toBeGreaterThan(1)
    expect(value.quickPanelOrder.slice(0, 2)).toEqual(['news', 'activity'])
    expect(value.quickPanelOrder).toHaveLength(10)

    expect(sanitizeSettings({ quickPanelWidth: 1 }).quickPanelWidth).toBe(QUICK_PANEL_WIDTH_MIN)
    expect(sanitizeSettings({ quickPanelCards: [] }).quickPanelCards).toHaveLength(1)
    expect(sanitizeSettings({ quickPanelHotkey: 'Control+Shift+Q' }).quickPanelHotkey).toBe('Control+Shift+Q')
  })

  it('六项都按本机设置存进数据文件，不会掉进外观白名单', () => {
    const rows = {
      ...DEFAULT_QUICK_PANEL_ROWS,
      activity: { mode: 'flex' as const, height: 200 },
    }
    const { settings: stored, appearance } = splitSettingsPatch({
      quickPanelEnabled: true,
      quickPanelHotkey: 'Control+Shift+Q',
      quickPanelWidth: 900,
      quickPanelSimplified: true,
      quickPanelCards: ['activity'],
      quickPanelRows: rows,
    })
    expect(appearance).toEqual({})
    expect(stored).toEqual({
      quickPanelEnabled: true,
      quickPanelHotkey: 'Control+Shift+Q',
      quickPanelWidth: 900,
      quickPanelSimplified: true,
      quickPanelCards: ['activity'],
      quickPanelRows: rows,
    })
  })
})

describe('禅道运行期配置', () => {
  it('默认与旧数据为空串，地址与账号只做 trim、不参与外观同步', () => {
    expect(DEFAULT_SETTINGS.zentaoBaseUrl).toBe('')
    expect(DEFAULT_SETTINGS.zentaoAccount).toBe('')
    expect(sanitizeSettings({}).zentaoBaseUrl).toBe('')
    expect(sanitizeSettings({}).zentaoAccount).toBe('')
    expect(sanitizeSettings({ zentaoBaseUrl: '  http://z.example/zentao/ ', zentaoAccount: ' alice ' })).toMatchObject({
      zentaoBaseUrl: 'http://z.example/zentao/',
      zentaoAccount: 'alice',
    })
    const stored = splitSettingsPatch({ zentaoBaseUrl: 'http://z.example/zentao/', zentaoAccount: 'alice' })
    expect(stored.appearance).toEqual({})
  })
})

describe('禅道检查间隔', () => {
  it('默认设置与旧数据都使用域包默认值', () => {
    expect(DEFAULT_SETTINGS.zentaoPollMinutes).toBe(ZENTAO_POLL_MINUTES_DEFAULT)
    expect(DEFAULT_STORED_SETTINGS.zentaoPollMinutes).toBe(ZENTAO_POLL_MINUTES_DEFAULT)
    expect(sanitizeSettings({}).zentaoPollMinutes).toBe(ZENTAO_POLL_MINUTES_DEFAULT)
    expect(sanitizeSettings(undefined).zentaoPollMinutes).toBe(ZENTAO_POLL_MINUTES_DEFAULT)
  })

  it.each([
    [0, 0],
    [1, 1],
    [15, 15],
    [1440, 1440],
    [-3, 1],
    [2000, 1440],
    [1.6, 2],
    [0.4, 0],
  ])('落盘值 %s 收敛为 %s 分钟', (raw, expected) => {
    expect(sanitizeSettings({ zentaoPollMinutes: raw }).zentaoPollMinutes).toBe(expected)
  })

  it.each([
    undefined,
    null,
    '30',
    Number.NaN,
    Number.POSITIVE_INFINITY,
    Number.NEGATIVE_INFINITY,
  ])(
    '非法落盘值 %s 回到域包默认值',
    (raw) => {
      expect(sanitizeSettings({ zentaoPollMinutes: raw }).zentaoPollMinutes).toBe(ZENTAO_POLL_MINUTES_DEFAULT)
    },
  )

  it.each([0, 45])('间隔 %s 只写本机设置，不参与外观同步', (zentaoPollMinutes) => {
    const { settings: stored, appearance } = splitSettingsPatch({
      zentaoPollMinutes,
      accentColor: '#3b82f6',
    })
    expect(stored).toEqual({ zentaoPollMinutes })
    expect(appearance).toEqual({ accentColor: '#3b82f6' })
    expect(splitSettingsPatch({ zentaoPollMinutes }).appearance).toEqual({})
    expect(APPEARANCE_SETTING_KEYS as readonly string[]).not.toContain('zentaoPollMinutes')
  })
})

/**
 * 外观配置的分流与搬家：哪些设置住在 theme.json、老数据怎么搬过去、渲染层看到的那份怎么合出来。
 *
 * 盯的是三类不会报错、只看结果不对的问题：
 *  - 白名单漏了一项，那项就再也不落盘（改一次设置、重启就回到默认值）；
 *  - 分流写错了地方，数据文件里留下一份永远不会被采纳的副本；
 *  - 老数据没搬过去，升级一次用户的主题色 / 背景 / 终端高度静悄悄回到默认。
 *
 * 这组测试原先在 @workbench/appearance 包里，桥接函数（merge / split / migrate）随
 * monorepo 化搬进了 persisted-data.ts —— 它们吃 AppSettings / StoredSettings，那是应用级类型。
 */
function settings(patch: Partial<AppSettings> = {}): AppSettings {
  return {
    ...DEFAULT_SETTINGS,
    ...patch,
  }
}

describe('哪些设置算外观', () => {
  it('白名单里的项一个都不能少（漏了就再也存不下去）', () => {
    // 每一项都必须真的存在于 AppSettings 里（拼错了这里会先挂）
    for (const key of APPEARANCE_SETTING_KEYS) {
      expect(DEFAULT_SETTINGS).toHaveProperty(key)
    }

    // 反过来：这几项是「换台机器就不成立」的，绝不能进外观
    const stored = DEFAULT_STORED_SETTINGS as Record<string, unknown>
    for (const key of [
      'hotkey',
      'hotkeyEnabled',
      'launchAtLogin',
      'tokenSyncRepo',
      'activeView',
    ]) {
      expect(stored).toHaveProperty(key)
      expect(APPEARANCE_SETTING_KEYS as readonly string[]).not.toContain(key)
    }
  })

  it('默认外观就是默认设置里那一批，不另立一份口径', () => {
    expect(DEFAULT_APPEARANCE).toEqual(pickAppearance(DEFAULT_SETTINGS))
    expect(mergeSettingsAppearance(DEFAULT_STORED_SETTINGS, undefined)).toEqual(DEFAULT_SETTINGS)
  })

  it('摘掉外观项之后剩下的就是数据文件该存的那部分', () => {
    const stored = stripAppearance(settings({ accentColor: '#ef4444', hotkey: 'Control+J' }))

    expect(stored).not.toHaveProperty('accentColor')
    expect(stored.hotkey).toBe('Control+J')
  })
})

describe('按落点拆一份设置补丁', () => {
  it('外观归主题文件，其余归数据文件，没提到的键两边都不出现', () => {
    const { settings: stored, appearance } = splitSettingsPatch({
      accentColor: '#3b82f6',
      terminalHeight: 300,
      activeView: 'projects',
    })

    expect(appearance).toEqual({ accentColor: '#3b82f6', terminalHeight: 300 })
    expect(stored).toEqual({ activeView: 'projects' })
  })

  it('只改非外观项时外观那一半是空的（调用方据此决定要不要动主题文件）', () => {
    const { settings: stored, appearance } = splitSettingsPatch({ hotkeyEnabled: false })
    expect(Object.keys(appearance)).toHaveLength(0)
    expect(stored).toEqual({ hotkeyEnabled: false })
  })

  it('导航菜单那一项算外观：住在 theme.json 里，跟着配置一起同步', () => {
    const { settings: stored, appearance } = splitSettingsPatch({
      hiddenViews: ['notes'],
      activeView: 'projects',
    })

    expect(appearance).toEqual({
      hiddenViews: ['notes'],
    })
    // 当前页留在数据文件里：「这台机器上次停在哪儿」换台机器就不成立
    expect(stored).toEqual({ activeView: 'projects' })
    expect(DEFAULT_STORED_SETTINGS).not.toHaveProperty('hiddenViews')
  })

  it('关掉的页一样要过收敛（手改过的主题文件可能写着认不出来的 id）', () => {
    expect(sanitizeAppearanceSettings({
      hiddenViews: ['notes', 'nope', 'notes'],
    }).hiddenViews).toEqual([
      'notes',
    ])
    expect(sanitizeAppearanceSettings({ hiddenViews: 'notes' }).hiddenViews).toEqual([])
  })

  it('导航栏顺序同样算外观，也要收敛成一个完整排列', () => {
    const { appearance } = splitSettingsPatch({
      viewOrder: ['notes', 'home'],
    })
    expect(appearance).toEqual({
      viewOrder: ['notes', 'home'],
    })

    // 认不出来的丢掉，落下的按默认顺序补到末尾；不是数组就回默认
    expect(sanitizeAppearanceSettings({
      viewOrder: ['notes', 'nope', 'home'],
    }).viewOrder).toEqual([
      'notes',
      'home',
      'work',
      'git',
      'gateway',
      'mail',
      'projects',
      'ai',
      'kb',
      'skills',
      'vault',
      'video',
      'styles',
      'etf',
      'env',
      'remote',
    ])
    expect(sanitizeAppearanceSettings({ viewOrder: 'notes' }).viewOrder.length).toBe(16)
  })

  it('合回来的设置与拆之前一致', () => {
    const before = settings({ accentColor: '#ef4444', hotkey: 'Control+J', terminalHeight: 250 })
    const patch = { accentColor: '#22c55e', terminalHeight: 320 } as Partial<AppSettings>
    const { settings: stored, appearance } = splitSettingsPatch(patch)

    const merged = mergeSettingsAppearance(
      {
        ...(stripAppearance(before) as StoredSettings),
        ...stored,
      },
      {
        ...pickAppearance(before),
        ...appearance,
      },
    )
    expect(merged).toEqual({
      ...before,
      ...patch,
    })
  })
})

describe('老数据搬家', () => {
  it('主题文件里还没有外观时，从数据文件的设置里搬过去', () => {
    const legacyTheme = { version: 2, cardGap: 14, cards: {} }
    const legacySettings = { accentColor: '#ef4444', terminalHeight: 320, hotkey: 'Control+J' }

    const migrated = sanitizeTheme(migrateAppearanceIntoTheme(legacyTheme, legacySettings))

    expect(migrated.appearance.accentColor).toBe('#ef4444')
    expect(migrated.appearance.terminalHeight).toBe(320)
    // 布局与其余设置都照旧（搬外观不能顺手把布局清了）
    expect(migrated.cardGap).toBe(14)
  })

  it('主题文件里已经有外观时不再搬（否则每次启动都把新值覆盖回老的）', () => {
    const theme = {
      version: 2,
      appearance: { accentColor: '#22c55e' },
    }
    const raw = migrateAppearanceIntoTheme(theme, { accentColor: '#ef4444' })

    // 同一份对象原样返回：调用方据此判断「没搬家，不用落盘」
    expect(raw).toBe(theme)
    expect(sanitizeTheme(raw).appearance.accentColor).toBe('#22c55e')
  })

  it('两处都没有外观时返回原值，不做无意义的落盘', () => {
    const theme = { version: 2 }
    expect(migrateAppearanceIntoTheme(theme, { hotkey: 'Control+J' })).toBe(theme)
    expect(migrateAppearanceIntoTheme(null, null)).toBeNull()
  })

  it('搬过来的值一样要过收敛（老数据文件可能是手改过的）', () => {
    const migrated = migrateAppearanceIntoTheme(
      { version: 2 },
      { theme: 'neon', cardOpacity: 999, terminalHeight: 'tall' },
    )
    const appearance = sanitizeTheme(migrated).appearance

    expect(appearance.theme).toBe(DEFAULT_APPEARANCE.theme)
    expect(appearance.cardOpacity).toBe(100)
    expect(appearance.terminalHeight).toBe(DEFAULT_APPEARANCE.terminalHeight)
  })

  it('单个 mailAccount 搬成 mailAccounts 清单，旧字段不再写回', () => {
    const value = sanitizeSettings({
      mailAccount: {
        address: 'A@163.com',
        imapHost: 'imap.163.com',
        imapPort: 993,
        smtpHost: 'smtp.163.com',
        smtpPort: 465,
      },
    })
    expect(value.mailAccounts).toHaveLength(1)
    expect(value.mailAccounts[0].address).toBe('a@163.com')
    expect(value.mailAccounts[0].imapHost).toBe('imap.163.com')
    // 授权码按地址住在凭据管理器里，搬清单不用动它；旧字段清掉免得一直写回
    expect('mailAccount' in (value as unknown as Record<string, unknown>)).toBe(false)
  })

  it('mailAccounts 清单照常收敛：没地址的丢、按地址去重', () => {
    const value = sanitizeSettings({
      mailAccounts: [
        { address: 'a@163.com' },
        { address: 'a@163.com' },
        { imapHost: 'x' },
        { address: 'b@qq.com' },
      ],
    })
    expect(value.mailAccounts.map(account => account.address)).toEqual(['a@163.com', 'b@qq.com'])
    expect(value.mailAccounts[1].imapHost).toBe('imap.qq.com')
  })

  it('通讯录照常收敛：没地址的丢、按地址去重（先来的名字留着）', () => {
    const value = sanitizeSettings({
      mailContacts: [
        { name: '张三', address: 'A@163.com' },
        { name: '别名', address: 'a@163.com' },
        { name: '没地址' },
      ],
    })
    expect(value.mailContacts).toEqual([
      { name: '张三', address: 'a@163.com' },
    ])
    expect(sanitizeSettings({}).mailContacts).toEqual([])
  })

  it('后台检查周期：没填回默认 30，0 保留为关闭，其余夹进范围', () => {
    expect(sanitizeSettings({}).mailPollMinutes).toBe(30)
    expect(sanitizeSettings({ mailPollMinutes: 0 }).mailPollMinutes).toBe(0)
    expect(sanitizeSettings({ mailPollMinutes: 10 }).mailPollMinutes).toBe(10)
    expect(sanitizeSettings({ mailPollMinutes: 1 }).mailPollMinutes).toBe(1)
    expect(sanitizeSettings({ mailPollMinutes: -3 }).mailPollMinutes).toBe(1)
    expect(sanitizeSettings({ mailPollMinutes: 'x' }).mailPollMinutes).toBe(30)
  })

  it('两边都没有时清单是空的（出口关闭）', () => {
    expect(sanitizeSettings({}).mailAccounts).toEqual([])
  })

  it('原始数据的来源：老数据文件里没有就是空清单（来源只来自外部映射）', () => {
    expect(sanitizeSettings({}).kbRawSources).toEqual([])
  })

  it('原始数据的来源逐项收敛：缺项丢掉、同名去重、指到知识库文件夹里的按没配处理', () => {
    const value = sanitizeSettings({
      kbDir: 'E:/muyian/agent',
      kbRawSources: [
        { root: 'E:/muyian/agent', name: 'mu-ui', dir: 'D:/work/mu-ui' },
        { root: 'E:/muyian/agent', name: 'mu-ui', dir: 'D:/other' },
        { root: 'E:/muyian/agent', name: 'v2', dir: 'E:\\muyian\\agent\\data\\raw\\v2' },
        { name: '没有 root', dir: 'D:/x' },
      ],
    })
    expect(value.kbRawSources).toEqual([
      { root: 'E:/muyian/agent', name: 'mu-ui', dir: 'D:/work/mu-ui' },
      { root: 'E:/muyian/agent', name: 'v2', dir: '' },
    ])
  })
})

describe('theme.json 的整份收敛（适配层视角）', () => {
  it('老主题文件（没有外观、没有时间戳）也能读进来，布局不动', () => {
    const legacy = {
      version: 3,
      cardGap: 14,
      columns: [
        { id: 'col-1', width: 320 },
        { id: 'col-2', width: null },
      ],
      cards: {
        quick: {
          column: 'col-2',
          order: 0,
          mode: 'fixed',
          height: 120,
        },
      },
    }
    const theme = sanitizeTheme(legacy)

    expect(theme.cardGap).toBe(14)
    expect(columnIds(theme.columns)).toEqual(['col-1', 'col-2'])
    expect(theme.columns.map(column => column.width)).toEqual([320, null])
    expect(columnOfRow(theme.columns, theme.cards.quick.row)?.id).toBe('col-2')
    expect(rowOf(theme.columns, theme.cards.quick.row)).toEqual({
      id: theme.cards.quick.row,
      mode: 'fixed',
      height: 120,
    })
    expect(theme.appearance).toEqual(DEFAULT_APPEARANCE)
    expect(theme.updatedAt).toBe(0)
  })

  it('时间戳只认正数，其余归 0（表示时间未知）', () => {
    expect(sanitizeTheme({ version: DEFAULT_THEME.version, updatedAt: 1234 }).updatedAt).toBe(1234)
    expect(sanitizeTheme({ version: DEFAULT_THEME.version, updatedAt: -5 }).updatedAt).toBe(0)
  })
})
