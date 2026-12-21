import { createPinia, setActivePinia } from 'pinia'
import { beforeEach, describe, expect, it, vi } from 'vitest'

/**
 * 应用更新 store 的几条约定：每次启动静默检查、手动失败与静默失败分开、
 * 上次查到的更新跨重启恢复、安装进度事件只在安装中生效、安装失败要能复位状态。
 *
 * settings store 换成最小桩（只读 lastUpdateRelease、写回 updateSettings）；
 * window.workbench 只桩更新相关通道，其余不碰。
 */
interface CachedRelease { version: string, currentVersion: string, body: string | null }
const settingsStub = {
  settings: { lastUpdateRelease: null as CachedRelease | null | undefined },
  updateSettings: vi.fn(async (_patch: Record<string, unknown>) => ({ ok: true })),
}

vi.mock('./settings', () => ({
  useSettingsStore: () => settingsStub,
}))

const checkUpdate = vi.fn()
const installUpdate = vi.fn()
const getAppVersion = vi.fn()
let progressHandler: ((payload: { downloaded: number, total: number | null }) => void) | null = null

beforeEach(() => {
  settingsStub.settings = { lastUpdateRelease: null }
  settingsStub.updateSettings.mockClear()
  checkUpdate.mockReset()
  installUpdate.mockReset()
  getAppVersion.mockReset()
  getAppVersion.mockResolvedValue('0.6.1')
  progressHandler = null
  ;(globalThis as { window?: unknown }).window = {
    workbench: {
      checkUpdate,
      installUpdate,
      getAppVersion,
      onUpdateProgress: (fn: (payload: { downloaded: number, total: number | null }) => void) => {
        progressHandler = fn
        return () => {}
      },
    },
  }
  setActivePinia(createPinia())
})

const { useUpdateStore } = await import('./update')

describe('检查更新', () => {
  it('手动检查发现新版本：记下版本与上次检查时刻', async () => {
    checkUpdate.mockResolvedValue({
      ok: true,
      data: { version: '0.7.0', currentVersion: '0.6.1', body: '更新说明' },
    })
    const store = useUpdateStore()

    await store.check(true)

    expect(store.available).toEqual({ version: '0.7.0', currentVersion: '0.6.1', body: '更新说明' })
    expect(store.error).toBe('')
    expect(settingsStub.updateSettings).toHaveBeenCalledTimes(1)
    expect(settingsStub.updateSettings).toHaveBeenCalledWith({
      lastUpdateRelease: { version: '0.7.0', currentVersion: '0.6.1', body: '更新说明' },
    })
  })

  it('手动检查已是最新：置 upToDate 给关于页一句反馈，静默检查不置位', async () => {
    checkUpdate.mockResolvedValue({ ok: true, data: null })
    const store = useUpdateStore()

    await store.check(false)
    expect(store.upToDate).toBe(false)

    await store.check(true)
    expect(store.upToDate).toBe(true)
    expect(store.available).toBeNull()
    expect(store.error).toBe('')
  })

  it('手动检查失败：把原因留在 error 里', async () => {
    checkUpdate.mockResolvedValue({ ok: false, error: '连不上更新服务器（GitHub）' })
    const store = useUpdateStore()

    expect(await store.check(true)).toBe(false)
    expect(store.error).toBe('连不上更新服务器（GitHub）')
    expect(store.upToDate).toBe(false)
  })

  it('静默检查失败：不写 error、保留已发现的新版本，也不清掉落盘的版本', async () => {
    checkUpdate.mockResolvedValueOnce({
      ok: true,
      data: { version: '0.7.0', currentVersion: '0.6.1', body: null },
    })
    const store = useUpdateStore()
    await store.check(false)

    checkUpdate.mockResolvedValueOnce({ ok: false, error: '超时' })
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => {})
    await store.check(false)
    warn.mockRestore()

    expect(store.error).toBe('')
    expect(store.available?.version).toBe('0.7.0')
    expect(settingsStub.updateSettings).toHaveBeenCalledTimes(1)
  })

  it('启动静默检查每次都发请求，并先恢复上次落盘的新版本', async () => {
    const cached = { version: '0.7.0', currentVersion: '0.6.1', body: '更新说明' }
    settingsStub.settings = { lastUpdateRelease: cached }
    checkUpdate.mockResolvedValue({ ok: false, error: '超时' })
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => {})
    const store = useUpdateStore()

    await store.startSilentCheck()
    warn.mockRestore()

    expect(checkUpdate).toHaveBeenCalledTimes(1)
    expect(store.available).toEqual(cached)
  })

  it('启动时落盘的版本已装上：不恢复旧结果，并清掉落盘那份', async () => {
    const cached = { version: '0.7.0', currentVersion: '0.6.1', body: null }
    settingsStub.settings = { lastUpdateRelease: cached }
    getAppVersion.mockResolvedValue('0.7.0')
    checkUpdate.mockResolvedValue({ ok: false, error: '超时' })
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => {})
    const store = useUpdateStore()

    await store.startSilentCheck()
    warn.mockRestore()

    expect(store.available).toBeNull()
    expect(settingsStub.updateSettings).toHaveBeenCalledWith({ lastUpdateRelease: null })
  })
})

describe('下载并安装', () => {
  it('进度事件换算成百分比；安装失败复位安装态并留下原因', async () => {
    checkUpdate.mockResolvedValue({
      ok: true,
      data: { version: '0.7.0', currentVersion: '0.6.1', body: null },
    })
    let finish: (value: { ok: boolean, error?: string }) => void = () => {}
    installUpdate.mockReturnValue(new Promise((resolve) => {
      finish = resolve
    }))

    const store = useUpdateStore()
    await store.check(true)

    const pending = store.install()
    expect(store.installing).toBe(true)
    expect(store.percent).toBeNull()
    expect(progressHandler).not.toBeNull()

    progressHandler?.({ downloaded: 50, total: 200 })
    expect(store.percent).toBe(25)
    expect(store.progress).toEqual({ downloaded: 50, total: 200 })

    finish({ ok: false, error: '更新包签名校验失败，已中止安装' })
    await pending

    expect(store.installing).toBe(false)
    expect(store.progress).toBeNull()
    expect(store.percent).toBeNull()
    expect(store.error).toBe('更新包签名校验失败，已中止安装')
  })

  it('没查到新版本时点安装什么都不做', async () => {
    const store = useUpdateStore()
    await store.install()
    expect(installUpdate).not.toHaveBeenCalled()
  })
})
