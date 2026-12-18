/**
 * 设置 / 布局 store 的几条约定。
 *
 * 挑的都是「落盘只送该送的那几个字段」「先在本地夹到区间内」这类**改坏了不报错**、
 * 只会在下次启动时才露馅的东西。
 *
 * 跑在 node 环境里，桩分三处：
 *  - `window.workbench` 用 Proxy 兜底 —— store 一建好就会立刻推一次程序名、跟一次背景图，
 *    用例只关心其中两条通道，其余给个空实现即可；
 *  - `document` 给最小桩（主题落在 `documentElement` 上）；
 *  - `@/notify` 换成假的：它底下是 Element Plus，node 里没必要真加载。
 */
import { clampWidth, DEFAULT_THEME } from '@workbench/appearance'
import { createPinia, setActivePinia } from 'pinia'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { DEFAULT_SETTINGS } from '@/types'

vi.mock('@/notify', () => ({
  notifyError: vi.fn(),
  notifySuccess: vi.fn(),
  notifyWarning: vi.fn(),
}))

/** updateThemeConfig 收到的补丁：用来钉「只送了该送的字段」 */
let themePatches: Array<Record<string, unknown>>
/** 载入时两条通道的先后顺序 */
let loadOrder: string[]
/** 主题落地时对 <html> 的 class 切换：用来钉「同一个主题只落一次」 */
let classToggle: ReturnType<typeof vi.fn>
/** 适配层那侧累积的主题状态：updateThemeConfig 把补丁并进它、回合并后的整份 */
let currentTheme: Record<string, unknown>

beforeEach(() => {
  themePatches = []
  loadOrder = []
  classToggle = vi.fn()
  currentTheme = {
    ...structuredClone(DEFAULT_THEME),
  }
  const workbench = new Proxy({} as Record<string, unknown>, {
    get: (_target, key) => {
      if (key === 'getBootstrap')
        return () => null
      if (key === 'getSettings') {
        return async () => {
          loadOrder.push('settings')
          return {
            ok: true,
            data: structuredClone(DEFAULT_SETTINGS),
          }
        }
      }
      if (key === 'getThemeConfig') {
        return async () => {
          loadOrder.push('theme')
          return {
            ok: true,
            data: structuredClone(currentTheme),
          }
        }
      }
      if (key === 'updateSettings') {
        return async (patch: Record<string, unknown>) => ({
          ok: true,
          data: {
            ...DEFAULT_SETTINGS,
            ...patch,
          },
        })
      }
      if (key === 'updateThemeConfig') {
        return (patch: Record<string, unknown>) => {
          themePatches.push(patch)
          currentTheme = {
            ...currentTheme,
            ...patch,
          }
          // 真适配层回的是合并后的整份 theme.json；这里把补丁铺在累积主题上凑一份
          return Promise.resolve({
            ok: true,
            data: structuredClone(currentTheme),
          })
        }
      }
      return () => Promise.resolve({ ok: true, data: {} })
    },
  })

  ;(globalThis as { window?: unknown }).window = {
    matchMedia: () => ({
      matches: false,
      addEventListener: () => {},
    }),
    workbench,
  }
  ;(globalThis as { document?: unknown }).document = {
    documentElement: {
      dataset: {},
      classList: { toggle: classToggle },
      style: {
        setProperty: () => {},
        removeProperty: () => {},
      },
    },
  }

  setActivePinia(createPinia())
})

// 桩必须在 import 之前就位，所以这里用动态导入
const { useSettingsStore } = await import('./settings')

describe('布局落盘只送该送的字段', () => {
  it('笔记树宽度先在本地夹到区间内，落盘只带这一个字段', async () => {
    const store = useSettingsStore()

    store.setThemeWidth('noteTreeWidth', -100)
    expect(store.themeConfig.noteTreeWidth).toBe(clampWidth('noteTreeWidth', -100))

    await store.commitThemeWidth('noteTreeWidth')
    expect(themePatches).toEqual([
      {
        noteTreeWidth: clampWidth('noteTreeWidth', -100),
      },
    ])
  })

  it('视频树收起状态没变时直接回 true，不写盘', async () => {
    const store = useSettingsStore()
    const before = store.themeConfig.videoTreeCollapsed

    expect(await store.setVideoTreeCollapsed(before)).toBe(true)
    expect(themePatches).toEqual([])

    expect(await store.setVideoTreeCollapsed(!before)).toBe(true)
    expect(themePatches).toEqual([
      { videoTreeCollapsed: !before },
    ])
  })

  it('aI 页的名字跟着设置里的程序名走', () => {
    const store = useSettingsStore()

    store.settings.appName = '小助手'
    expect(store.viewLabelOf('ai')).toBe('小助手')
  })
})

describe('布局编辑的取消', () => {
  // themeConfig 是 Vue 响应式代理，structuredClone 不了；布局全是 JSON-safe 数据，JSON 深拷贝够用
  const clone = <T>(value: T): T => JSON.parse(JSON.stringify(value)) as T

  it('取消把间距与栏结构整份退回进入编辑前的样子', async () => {
    const store = useSettingsStore()
    await store.loadAppearance()

    const gapBefore = store.themeConfig.cardGap
    const colsBefore = clone(store.themeConfig.columns)
    const cardsBefore = clone(store.themeConfig.cards)

    store.beginLayoutEdit()
    // 编辑态里连改几样：改间距、改行高模式（都即时落盘），叠加出一份和基线不同的布局
    await store.setCardGap(30)
    await store.toggleRowMode(colsBefore[0].rows[0].id)

    expect(store.themeConfig.cardGap).not.toBe(gapBefore)

    await store.cancelLayoutEdit()

    expect(store.themeConfig.cardGap).toBe(gapBefore)
    expect(store.themeConfig.columns).toEqual(colsBefore)
    expect(store.themeConfig.cards).toEqual(cardsBefore)
    // 取消落盘的是进入前的那份（三字段补丁）
    const last = themePatches.at(-1)!
    expect(last).toMatchObject({
      cardGap: gapBefore,
      columns: colsBefore,
      cards: cardsBefore,
    })
  })

  it('完成后再取消不生效：快照已丢弃', async () => {
    const store = useSettingsStore()
    await store.loadAppearance()

    store.beginLayoutEdit()
    await store.setCardGap(22)
    store.endLayoutEdit() // 完成：保留改动、丢弃快照
    const beforeCancel = store.themeConfig.cardGap
    const patchesBeforeCancel = themePatches.length

    await store.cancelLayoutEdit()

    expect(store.themeConfig.cardGap).toBe(beforeCancel)
    expect(themePatches.length).toBe(patchesBeforeCancel)
  })

  it('每次进入编辑都重拍快照，不残留上一次的', async () => {
    const store = useSettingsStore()
    await store.loadAppearance()

    store.beginLayoutEdit()
    await store.setCardGap(31)
    store.endLayoutEdit() // 保留为 31

    const baseline = store.themeConfig.cardGap
    store.beginLayoutEdit() // 重拍：基线上一次结束后的 31
    await store.setCardGap(9)
    await store.cancelLayoutEdit()

    expect(store.themeConfig.cardGap).toBe(baseline)
  })
})

describe('主题与载入顺序', () => {
  it('同一个主题再推一次不重复落地（一次切换只开一个转场）', () => {
    const store = useSettingsStore()
    classToggle.mockClear()

    store.applyTheme('dark', { animate: false })
    store.applyTheme('dark', { animate: false })

    expect(classToggle).toHaveBeenCalledTimes(1)
  })

  it('先拉设置、再拉首页布局：外观决定首帧', async () => {
    const store = useSettingsStore()

    await store.loadAppearance()
    expect(loadOrder).toEqual(['settings', 'theme'])
  })
})
