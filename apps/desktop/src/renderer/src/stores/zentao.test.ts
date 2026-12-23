/**
 * 禅道 store：后台检查这条链上「改坏了不报错」的几条。
 *
 * 挑的都是静默失效类的问题：首轮把存量 Bug 全报成新增、取数失败却推进基线、
 * 通知发失败被吞掉不再重试、订阅晚于登记而漏掉启用时那一轮。
 *
 * 列表页与禅道页签都已经删掉（页面交给系统浏览器打开），所以这里不再断言 bugList：
 * 可见的结果只剩「弹不弹通知」「登记了什么周期」「错误文案」，以及开浏览器那一条命令的入参。
 *
 * 跑在 node 环境里：`window.__TAURI__` 用假桩（`invoke` 按命令名分发、
 * `event.listen` 收住事件处理器）。
 */
import { createPinia, setActivePinia } from 'pinia'
import { beforeEach, describe, expect, it } from 'vitest'
import { DEFAULT_SETTINGS } from '@/types'

/** 每一轮后端返回的 Bug 列表：逐轮换内容，模拟后台拿到的新结果 */
let rounds: Array<{ ok: boolean, bugs: unknown[] }>
let roundIndex = 0
/** zentao_notify 收到的每一次调用（sessionId, count, title） */
let notifyCalls: Array<[string, number, string]>
/** zentao_notify 是否失败（测「失败留待下轮重试」） */
let notifyFails = false
/** 已登记的检查事件处理器（适配层的 listen 会把 Tauri 的 { payload } 转一手） */
let checkHandlers: Array<(event: { payload: null }) => void>
/** 已登记的「通知被点、站点已打开」处理器 */
let openedHandlers: Array<(event: { payload: null }) => void>
/** zentao_watch 收到的周期（按顺序） */
let watchRegistrations: number[]
let logins: number
/** zentao_session 的返回值：本机会话（null = 没有，逼 store 登录） */
let sessionOverride: unknown
/** zentao_page 收到的参数（按顺序） */
let pageArgs: Array<Record<string, unknown>>
/** zentao_open_site 被调了几次 */
let openSiteCalls: number
/** 在浏览器里打开是否失败（模拟配置缺失） */
let openSiteFails = false
/** zentao_login 的返回值：模拟「重登后换了账号」 */
let loginOverride: unknown
/** 让下一次取数报「认证过期」，逼 store 重登 */
let authExpiresOnce = false
/** 凭据管理器里有没有禅道密码（zentao_key_state 的返回值） */
let keyConfigured = false

/** 假后端的「整份设置」：updateSettings 要回一份完整设置，store 直接拿它当新状态 */
let stubSettings: Record<string, unknown>

const SESSION = { id: 'session-1', baseUrl: 'https://zentao.example/zentao', account: 'alice' }

function bug(id: number, title = `Bug ${id}`) {
  return {
    id,
    title,
    status: 'active',
    severity: 2,
    pri: 1,
    openedDate: '2026-10-15 08:00:00',
    assignedTo: 'alice',
  }
}

function invoke(command: string, args?: Record<string, unknown>): Promise<unknown> {
  switch (command) {
    case 'zentao_session':
      return Promise.resolve(sessionOverride)
    case 'zentao_login':
      logins += 1
      return Promise.resolve(loginOverride ?? SESSION)
    case 'zentao_watch':
      watchRegistrations.push(Number(args?.pollMinutes))
      return Promise.resolve(null)
    case 'zentao_notify':
      notifyCalls.push([
        String(args?.sessionId),
        Number(args?.count),
        String(args?.title),
      ])
      return notifyFails
        ? Promise.reject('通知渠道不可用')
        : Promise.resolve(null)
    // 禅道的 /v1/products 在本部署下是空的：产品清单由后端从账号资料取，且只给 id
    case 'zentao_products':
      return Promise.resolve({
        page: 1,
        total: 1,
        limit: 1,
        products: [
          { id: 7 },
        ],
      })
    case 'zentao_open_site':
      openSiteCalls += 1
      return openSiteFails
        ? Promise.reject('禅道账号密码没配置')
        : Promise.resolve(null)
    case 'zentao_key_state':
      return Promise.resolve(keyConfigured)
    case 'zentao_page': {
      pageArgs.push({ ...args })
      const round = rounds[Math.min(roundIndex, rounds.length - 1)]
      roundIndex += 1
      if (authExpiresOnce) {
        authExpiresOnce = false
        return Promise.reject('ZENTAO_AUTH_EXPIRED:登录已失效')
      }
      if (!round || !round.ok)
        return Promise.reject('连接禅道失败，请检查地址与网络')
      return Promise.resolve({
        bugs: round.bugs,
        page: 1,
        total: round.bugs.length,
        limit: 100,
      })
    }
    default:
      return Promise.resolve(null)
  }
}

beforeEach(() => {
  rounds = []
  roundIndex = 0
  notifyCalls = []
  notifyFails = false
  checkHandlers = []
  openedHandlers = []
  watchRegistrations = []
  logins = 0
  sessionOverride = null
  pageArgs = []
  openSiteCalls = 0
  openSiteFails = false
  loginOverride = null
  authExpiresOnce = false
  keyConfigured = false
  stubSettings = { ...DEFAULT_SETTINGS }

  const event = {
    listen: (name: string, handler: (event: { payload: null }) => void) => {
      if (name === 'zentao:check')
        checkHandlers.push(handler)
      if (name === 'zentao:opened')
        openedHandlers.push(handler)
      return Promise.resolve(() => {})
    },
  }
  ;(globalThis as { window?: unknown }).window = {
    matchMedia: () => ({ matches: false }),
    __TAURI__: {
      core: { invoke },
      event,
    },
    // 其余通道兜底（settings store 建好就会推程序名、跟一次背景图之类）；
    // updateSettings 必须回一份**完整**设置 —— store 直接拿它当新状态，
    // 缺字段（如 hiddenViews）会让其它 store 的 watch 抛错
    workbench: new Proxy({} as Record<string, unknown>, {
      get: (_target, key) => {
        if (key === 'getBootstrap')
          return () => null
        if (key === 'updateSettings') {
          return (patch: Record<string, unknown>) => {
            stubSettings = {
              ...stubSettings,
              ...patch,
            }
            return Promise.resolve({ ok: true, data: stubSettings })
          }
        }
        return () => Promise.resolve({ ok: true, data: {} })
      },
    }),
  }
  ;(globalThis as { document?: unknown }).document = {
    documentElement: {
      dataset: {},
      classList: {
        toggle: () => {},
      },
      style: {
        setProperty: () => {},
        removeProperty: () => {},
      },
    },
  }
  setActivePinia(createPinia())
})

// 桩必须在 import 之前就位，所以这里用动态导入
const { useZentaoStore } = await import('./zentao')
const { useSettingsStore } = await import('./settings')

/**
 * 让在途的 async 链跑完：一串 await 与回调要几个宏任务才落地。
 * 让出的是 `setImmediate` 而不是 `setTimeout(0)` —— Windows 上定时器有约 15.6ms 的地板，
 * 十二轮乘以每条用例的调用次数就是七秒的空等（实测 60 次 `setTimeout(0)` 932ms，`setImmediate` 1ms）。
 */
async function settle() {
  for (let i = 0; i < 12; i++)
    await new Promise(resolve => setImmediate(resolve))
}

async function bootStore() {
  const store = useZentaoStore()
  store.startWatch()
  await settle()
  return store
}

describe('禅道后台检查', () => {
  it('启动登记周期，且订阅先于登记（启用时那轮用来立基线，不能漏）', async () => {
    const settings = useSettingsStore()
    settings.settings.zentaoPollMinutes = 30
    await bootStore()
    expect(checkHandlers).toHaveLength(1)
    expect(watchRegistrations).toEqual([30])

    rounds = [
      {
        ok: true,
        bugs: [
          bug(1),
          bug(2),
        ],
      },
    ]
    checkHandlers[0]({ payload: null })
    await settle()
    // 首次建立基线，不弹通知
    expect(notifyCalls).toEqual([])
    expect(logins).toBe(1)
    expect(pageArgs[0]?.browse).toBe('assigntome')
  })

  it('新增才通知：旧编号重新指派也算，且汇总条数与首条标题', async () => {
    await bootStore()
    rounds = [
      {
        ok: true,
        bugs: [
          bug(1),
        ],
      },
    ]
    checkHandlers[0]({ payload: null })
    await settle()
    expect(notifyCalls).toEqual([])

    // 老编号 1 还在，新增 2、5；列表按编号降序，通知正文取排最前的那条（编号最大的新增）
    rounds = [
      {
        ok: true,
        bugs: [
          bug(1),
          bug(2),
          bug(5),
        ],
      },
    ]
    checkHandlers[0]({ payload: null })
    await settle()
    expect(notifyCalls).toHaveLength(1)
    expect(notifyCalls[0][0]).toBe('session-1')
    expect(notifyCalls[0][1]).toBe(2)
    expect(notifyCalls[0][2]).toBe('Bug 5')
  })

  it('取数失败不推进基线：下一轮仍能认出中间新增的', async () => {
    const store = await bootStore()
    rounds = [
      {
        ok: true,
        bugs: [
          bug(1),
        ],
      },
    ]
    checkHandlers[0]({ payload: null })
    await settle()

    rounds = [
      { ok: false, bugs: [] },
    ]
    checkHandlers[0]({ payload: null })
    await settle()
    expect(notifyCalls).toEqual([])
    expect(store.error).toContain('禅道')

    rounds = [
      {
        ok: true,
        bugs: [
          bug(1),
          bug(2),
        ],
      },
    ]
    checkHandlers[0]({ payload: null })
    await settle()
    expect(notifyCalls).toHaveLength(1)
    expect(notifyCalls[0][1]).toBe(1)
  })

  it('通知发失败留着下轮重试，且成功时不会把同一批报两遍', async () => {
    const store = await bootStore()
    rounds = [
      {
        ok: true,
        bugs: [
          bug(1),
        ],
      },
    ]
    checkHandlers[0]({ payload: null })
    await settle()

    notifyFails = true
    rounds = [
      {
        ok: true,
        bugs: [
          bug(1),
          bug(2),
        ],
      },
    ]
    checkHandlers[0]({ payload: null })
    await settle()
    expect(notifyCalls).toHaveLength(1)
    expect(store.error).toBe('通知渠道不可用')

    // 下一轮：没有新 Bug，但待发的那批还在 —— 重试一次
    notifyFails = false
    checkHandlers[0]({ payload: null })
    await settle()
    expect(notifyCalls).toHaveLength(2)
    expect(notifyCalls[1][1]).toBe(1)
    expect(store.error).toBe('')

    // 再一轮：已经发过了，不再重复
    checkHandlers[0]({ payload: null })
    await settle()
    expect(notifyCalls).toHaveLength(2)
  })

  it('间隔设成 0 就不再后台取数', async () => {
    const settings = useSettingsStore()
    await bootStore()
    settings.settings.zentaoPollMinutes = 0
    await settle()
    rounds = [
      {
        ok: true,
        bugs: [
          bug(1),
        ],
      },
    ]
    checkHandlers[0]({ payload: null })
    await settle()
    expect(roundIndex).toBe(0)
    expect(notifyCalls).toEqual([])
  })

  it('取数在途时并发调用共用同一轮，不各开一条', async () => {
    await bootStore()
    rounds = [
      {
        ok: true,
        bugs: [
          bug(1),
        ],
      },
    ]
    checkHandlers[0]({ payload: null })
    checkHandlers[0]({ payload: null })
    await settle()
    // 一次完整取数只读一个 Bug 页：并发两条若各开一轮会是两倍
    expect(roundIndex).toBe(1)
    expect(notifyCalls).toEqual([])
  })
})

describe('禅道入口', () => {
  it('打开成功不报错，失败把原因带回给调用方', async () => {
    const store = await bootStore()
    expect(await store.open()).toBe('')
    expect(openSiteCalls).toBe(1)
    expect(store.error).toBe('')

    openSiteFails = true
    expect(await store.open()).toBe('禅道账号密码没配置')
    expect(store.error).toBe('禅道账号密码没配置')
  })

  it('换账号重登后基线重立：那一轮不把新账号的存量报成新增', async () => {
    await bootStore()
    rounds = [
      {
        ok: true,
        bugs: [
          bug(5),
        ],
      },
    ]
    checkHandlers[0]({ payload: null })
    await settle()

    // 认证过期 → 重登，回来的却是另一个账号：基线作废，重新建立
    authExpiresOnce = true
    loginOverride = { id: 'session-2', baseUrl: SESSION.baseUrl, account: 'bob' }
    rounds = [
      {
        ok: true,
        bugs: [
          bug(9),
        ],
      },
    ]
    checkHandlers[0]({ payload: null })
    await settle()
    expect(logins).toBe(2)
    expect(notifyCalls).toEqual([])
  })
})

describe('禅道未读角标', () => {
  it('后台发现的新增累加到角标，列表里消失的编号自动剔除并落盘', async () => {
    const store = await bootStore()
    rounds = [
      {
        ok: true,
        bugs: [
          bug(1),
        ],
      },
    ]
    checkHandlers[0]({ payload: null })
    await settle()
    // 首轮只立基线，不把存量报成未读
    expect(store.unread).toBe(0)

    rounds = [
      {
        ok: true,
        bugs: [
          bug(1),
          bug(2),
          bug(5),
        ],
      },
    ]
    checkHandlers[0]({ payload: null })
    await settle()
    expect(store.unread).toBe(2)
    expect(stubSettings.zentaoUnreadBugs).toEqual([5, 2])

    // 5 被解决 / 改派：它不再需要看，角标掉回 1，落盘同步
    rounds = [
      {
        ok: true,
        bugs: [
          bug(1),
          bug(2),
        ],
      },
    ]
    checkHandlers[0]({ payload: null })
    await settle()
    expect(store.unread).toBe(1)
    expect(stubSettings.zentaoUnreadBugs).toEqual([2])
  })

  it('首轮建立基线不清掉上次没看完的未读（跨重启保留），编号不在列表里才掉出去', async () => {
    const settings = useSettingsStore()
    settings.settings.zentaoUnreadBugs = [7]
    const store = await bootStore()
    expect(store.unread).toBe(1)

    rounds = [
      {
        ok: true,
        bugs: [
          bug(1),
          bug(7),
        ],
      },
    ]
    checkHandlers[0]({ payload: null })
    await settle()
    expect(store.unread).toBe(1)

    rounds = [
      {
        ok: true,
        bugs: [
          bug(1),
        ],
      },
    ]
    checkHandlers[0]({ payload: null })
    await settle()
    expect(store.unread).toBe(0)
  })

  it('点开禅道（顶栏图标）清零角标，并把待发通知一起作废', async () => {
    const store = await bootStore()
    rounds = [
      {
        ok: true,
        bugs: [
          bug(1),
        ],
      },
    ]
    checkHandlers[0]({ payload: null })
    await settle()

    notifyFails = true
    rounds = [
      {
        ok: true,
        bugs: [
          bug(1),
          bug(2),
        ],
      },
    ]
    checkHandlers[0]({ payload: null })
    await settle()
    expect(store.unread).toBe(1)

    // 通知还发不出去的时候点开禅道：角标清零，那批也不再重试
    expect(await store.open()).toBe('')
    expect(store.unread).toBe(0)
    notifyFails = false
    checkHandlers[0]({ payload: null })
    await settle()
    expect(notifyCalls).toHaveLength(1)
    await settle()
    expect(stubSettings.zentaoUnreadBugs).toEqual([])
  })

  it('系统通知被点（Rust 已在浏览器打开站点）同样算看过：角标清零', async () => {
    const store = await bootStore()
    rounds = [
      {
        ok: true,
        bugs: [
          bug(1),
        ],
      },
    ]
    checkHandlers[0]({ payload: null })
    await settle()

    rounds = [
      {
        ok: true,
        bugs: [
          bug(1),
          bug(2),
          bug(3),
        ],
      },
    ]
    checkHandlers[0]({ payload: null })
    await settle()
    expect(store.unread).toBe(2)

    expect(openedHandlers).toHaveLength(1)
    openedHandlers[0]({ payload: null })
    await settle()
    expect(store.unread).toBe(0)
  })

  it('保存配置后重算入口是否显示、丢掉旧会话并静默重立基线', async () => {
    const settings = useSettingsStore()
    settings.settings.zentaoBaseUrl = 'http://z.example/zentao/'
    settings.settings.zentaoAccount = 'alice'
    settings.settings.zentaoPollMinutes = 30
    const store = await bootStore()
    // 首屏快照里没配置；密码也没配时重算仍是不显示
    expect(store.configured).toBe(false)
    await store.reloadConfig()
    await settle()
    expect(store.configured).toBe(false)

    // 先立一轮旧基线
    rounds = [
      {
        ok: true,
        bugs: [
          bug(1),
        ],
      },
    ]
    checkHandlers[0]({ payload: null })
    await settle()
    expect(logins).toBe(1)

    // 保存配置后：密码已配，立刻重新登录并取一轮（旧会话丢掉）
    keyConfigured = true
    rounds = [
      {
        ok: true,
        bugs: [
          bug(1),
          bug(2),
        ],
      },
    ]
    await store.reloadConfig()
    await settle()
    expect(store.configured).toBe(true)
    expect(logins).toBe(2)
    expect(notifyCalls).toHaveLength(0)
    expect(store.unread).toBe(0)
  })
})
