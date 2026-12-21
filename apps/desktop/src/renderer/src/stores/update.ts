import type { UpdateRelease } from '@/types'
import { isNewerVersion, updatePercent } from '@workbench/core'
import { defineStore } from 'pinia'
import { ref } from 'vue'
import { useSettingsStore } from './settings'

/**
 * 应用更新（设置 · 关于那一屏 + 顶栏提示）。
 *
 * **触发时机**：每次启动静默检查一次，以及关于页手动点「检查更新」。
 * 静默检查失败只写控制台、不动界面；手动检查与安装失败把原因留在 `error` 里由关于页显示。
 * 启动时先把上次落盘的 `lastUpdateRelease` 恢复出来（版本已不比当前应用新就清掉），
 * 这样本轮网络还没回来或检查失败时，顶栏圆点不会闪没。
 *
 * **状态只有一份**：顶栏那颗小圆点与关于页读同一个 `available`，装完 / 新版本没了都会同步。
 * 安装进度来自 Rust 的 `update:progress` 事件（按 64KB 节流）；Windows 上安装器拉起后
 * 进程会退出并自动重启，成功时 `install()` 的 Promise 通常不会回到这里。
 */
export const useUpdateStore = defineStore('update', () => {
  const settings = useSettingsStore()

  /** 正在检查（手动 / 静默共用，避免两次请求叠在一起） */
  const checking = ref(false)
  /** 正在下载或安装（界面禁用按钮并显示进度） */
  const installing = ref(false)
  /** 检查到的新版本；null = 没查过 / 已是最新 */
  const available = ref<UpdateRelease | null>(null)
  /** 手动检查过且已是最新（关于页给一句「已是最新版本」的反馈；静默检查不置位） */
  const upToDate = ref(false)
  /** 手动检查或安装失败的原因（静默检查失败不进这里） */
  const error = ref('')
  /** 下载进度（安装开始后才有） */
  const progress = ref<{ downloaded: number, total: number | null } | null>(null)
  /** 0~100；总大小未知时 null（进度条画不确定态） */
  const percent = ref<number | null>(null)

  let progressBound = false

  function bindProgress(): void {
    if (progressBound || !window.workbench?.onUpdateProgress)
      return
    progressBound = true
    window.workbench.onUpdateProgress((payload) => {
      if (!installing.value)
        return
      progress.value = {
        downloaded: payload.downloaded,
        total: payload.total,
      }
      percent.value = updatePercent(payload.downloaded, payload.total)
    })
  }

  /**
   * 检查一次更新。`manual` 为 false 是启动时的静默检查（失败只记控制台）。
   * 成功时更新 `available` 与上次检查时刻；失败时保留上一次查到的 available。
   */
  async function check(manual = false): Promise<boolean> {
    if (checking.value || installing.value)
      return false

    checking.value = true
    if (manual) {
      error.value = ''
      upToDate.value = false
    }
    let release: UpdateRelease | null | undefined
    try {
      const result = await window.workbench.checkUpdate()
      if (!result.ok) {
        if (manual)
          error.value = result.error ?? '检查更新失败'
        else
          console.warn('[workbench] 静默检查更新失败', result.error)
        return false
      }
      release = result.data ?? null
      available.value = release
      if (manual) {
        error.value = ''
        upToDate.value = release === null
      }
      return true
    }
    finally {
      checking.value = false
      // 成功时把查到的版本落盘（失败保留上次那份，别把已发现的更新清掉）
      if (release !== undefined)
        void settings.updateSettings({ lastUpdateRelease: release })
    }
  }

  /**
   * 把上次查到的可用更新恢复出来（启动时先摆出来，等本轮检查的结果覆盖它）。
   * 已经装上（版本不比当前应用新）就把落盘那份清掉，避免留着一个过期圆点。
   */
  async function restoreCachedRelease(): Promise<void> {
    const cached = settings.settings.lastUpdateRelease
    if (!cached || !window.workbench?.getAppVersion)
      return

    let currentVersion: string
    try {
      currentVersion = await window.workbench.getAppVersion()
    }
    catch {
      return
    }
    if (isNewerVersion(cached.version, currentVersion)) {
      available.value = cached
    }
    else {
      available.value = null
      void settings.updateSettings({ lastUpdateRelease: null })
    }
  }

  /** 启动时静默检查；开发态由调用方（App.vue）跳过，Rust 侧也会拒绝 */
  async function startSilentCheck(): Promise<void> {
    await restoreCachedRelease()
    bindProgress()
    await check(false)
  }

  /** 下载并安装已发现的新版本；失败时把原因留在 error 里 */
  async function install(): Promise<void> {
    if (installing.value || !available.value)
      return

    installing.value = true
    error.value = ''
    progress.value = { downloaded: 0, total: null }
    percent.value = null
    bindProgress()

    const result = await window.workbench.installUpdate()
    if (!result.ok) {
      installing.value = false
      progress.value = null
      percent.value = null
      error.value = result.error ?? '安装更新失败'
      return
    }

    // Windows 上安装器拉起后进程会退出（走不到这里）；非 Windows 或安装器被取消时才回到这
    installing.value = false
    progress.value = null
    percent.value = null
  }

  function clearError(): void {
    error.value = ''
  }

  return {
    checking,
    installing,
    available,
    upToDate,
    error,
    progress,
    percent,
    check,
    install,
    startSilentCheck,
    clearError,
  }
})
