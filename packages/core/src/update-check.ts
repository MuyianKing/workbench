/**
 * 应用更新检查的纯逻辑：启动时静默检查的间隔判定与下载进度换算。
 *
 * 真正的网络请求、版本比较（semver）与验签在 Rust 侧 `update.rs` / tauri-plugin-updater；
 * 这里只留界面与 store 用得着、且值得单测的小规则。
 */

/** 启动时静默检查的最小间隔：一天最多一次（上次尝试失败也算一次，离线时不会每次启动都打请求） */
export const UPDATE_CHECK_INTERVAL_MS = 24 * 60 * 60 * 1000

/**
 * 这次启动要不要静默检查更新。
 *
 * `lastCheckedAt` 是上一次尝试检查的时刻（毫秒，0 = 从没查过）；非法值 / 负数一律当没查过。
 * 时钟被往回调（now < lastCheckedAt）时按间隔未到处理，避免反复触发。
 */
export function shouldSilentUpdateCheck(lastCheckedAt: number, now: number): boolean {
  if (!Number.isFinite(lastCheckedAt) || lastCheckedAt <= 0)
    return true
  return now - lastCheckedAt >= UPDATE_CHECK_INTERVAL_MS
}

/**
 * 下载进度百分比（0~100 取整）；总大小未知（null / 0）或输入非法时回 null（界面画不确定态）。
 */
export function updatePercent(downloaded: number, total: number | null): number | null {
  if (total === null || !Number.isFinite(total) || total <= 0)
    return null
  if (!Number.isFinite(downloaded) || downloaded <= 0)
    return 0
  return Math.min(100, Math.round(downloaded / total * 100))
}
