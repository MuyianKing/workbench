import { beforeEach, describe, expect, it, vi } from 'vitest'
import { useTokenUsage } from './use-token-usage'

vi.mock('@/stores/settings', () => ({
  useSettingsStore: () => ({
    syncUsageNow: vi.fn(async () => null),
  }),
}))

function fakeResult() {
  return {
    ok: true,
    data: { data: {}, sourceErrors: {}, sync: {} },
  } as any
}

describe('useTokenUsage 单飞刷新', () => {
  beforeEach(() => {
    vi.restoreAllMocks()
  })

  it('在途期间多次触发只读一次，收尾后补一次（不丢触发）', async () => {
    let calls = 0
    let release!: () => void
    const busy = new Promise<void>((resolve) => {
      release = resolve
    })
    const spy = vi.fn(async () => {
      calls++
      if (calls === 1)
        await busy // 第一次卡住，制造在途窗口
      return fakeResult()
    })
    vi.stubGlobal('window', {
      workbench: {
        getTokenUsage: spy,
        getTokenUsageSnapshot: vi.fn(async () => fakeResult()),
        onTokenSynced: vi.fn(() => () => {}),
      },
    })

    const usage = useTokenUsage()
    const first = usage.refresh()
    const second = usage.refresh() // 在途：共用第一次
    expect(spy).toHaveBeenCalledTimes(1)

    release()
    await Promise.all([first, second])
    // 第一次收尾时 trailing 为真 → 补一次，共两次
    expect(spy).toHaveBeenCalledTimes(2)
  })

  it('没有并发时每次触发各读一次', async () => {
    const spy = vi.fn(async () => fakeResult())
    vi.stubGlobal('window', {
      workbench: {
        getTokenUsage: spy,
        getTokenUsageSnapshot: vi.fn(async () => fakeResult()),
        onTokenSynced: vi.fn(() => () => {}),
      },
    })

    const usage = useTokenUsage()
    await usage.refresh()
    await usage.refresh()
    expect(spy).toHaveBeenCalledTimes(2)
  })
})
