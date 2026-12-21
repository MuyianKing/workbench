import type { UpdateRelease } from '@/types'
import { shouldSilentUpdateCheck, updatePercent } from '@workbench/core'
import { defineStore } from 'pinia'
import { ref } from 'vue'
import { useSettingsStore } from './settings'

/**
 * 应用更新（设置 · 关于那一屏 + 顶栏提示）。
 *
 * **触发时机**：启动时静默检查一次（一天最多一次，时刻落 `lastUpdateCheckAt`；
 * 上次失败也算一次，离线时不会每次启动都打请求），以及关于页手动点「检查更新」。
 * 静默检查失败只写控制台、不动界面；手动检查与安装失败把原因留在 `error` 里由关于页显示。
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
    if (manual)
      error.value = ''
    try {
      const result = await window.workbench.checkUpdate()
      if (!result.ok) {
        if (manual)
          error.value = result.error ?? '检查更新失败'
        else
          console.warn('[workbench] 静默检查更新失败', result.error)
        return false
      }
      available.value = result.data ?? null
      if (manual)
        error.value = ''
      return true
    }
    finally {
      checking.value = false
      // 一天最多一次的静默节流按「尝试时刻」算：失败也记，避免离线时每次启动都打一次请求
      void settings.updateSettings({
        lastUpdateCheckAt: Date.now(),
      })
    }
  }

  /** 启动时静默检查（一天最多一次）；开发态由调用方（App.vue）跳过，Rust 侧也会拒绝 */
  async function startSilentCheck(): Promise<void> {
    if (!shouldSilentUpdateCheck(settings.settings.lastUpdateCheckAt, Date.now()))
      return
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
    error,
    progress,
    percent,
    check,
    install,
    startSilentCheck,
    clearError,
  }
})
