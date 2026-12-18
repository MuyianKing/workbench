/**
 * 按程序的瞬时速率：宿主按 PID 报累计字节，这里合并成「程序 → 上下行速率」。
 *
 * 三件事都在这儿：
 *  - **按映像名合并**：Chrome / Edge 会开一长串进程，按 PID 排会全是同一个程序；
 *    Windows 的映像名大小写不敏感，合并键取小写。
 *  - **第一帧只立基准、不报速率**：新出现的进程没有上一帧的累计数，
 *    把它「从 0 到现在」当成一秒的速率会报出一个离谱的尖峰 —— 等下一帧再说。
 *  - **排序在前端之外**：行数、并列时的次序都定死在一个纯函数里，方便用例覆盖。
 *
 * 间隔的两条界与 `meter.ts` 的 `rateOf` 同口径（重复触发 / 被节流的那一帧不更新）。
 */

import type { ProcessCounters } from './wire'
import { MAX_INTERVAL_MS, MIN_INTERVAL_MS } from './meter'

/** 排行里的一行：按程序聚合后的瞬时速率（字节/秒） */
export interface ProcessRate {
  name: string
  down: number
  up: number
}

/** 排行按哪个方向排（卡片上那两页签） */
export type RankDirection = 'down' | 'up'

/** 悬浮球那张卡片里最多列几行 */
export const PROCESS_RANK_LIMIT = 6

/**
 * 按程序（映像名）合并多个 PID 的累计计数。
 *
 * 键是小写映像名；取不到名字的进程（权限 / 已退出）键是空串 —— 它们归到同一行，
 * 由界面统一显示成「未知程序」。合并后 `name` 保留第一次见到的写法（Windows 上大小写不固定）。
 */
function byName(processes: ProcessCounters[]): Map<string, ProcessCounters> {
  const merged = new Map<string, ProcessCounters>()
  for (const item of processes) {
    const key = item.name.toLowerCase()
    const current = merged.get(key)
    if (current) {
      current.inOctets += item.inOctets
      current.outOctets += item.outOctets
    }
    else {
      merged.set(key, { ...item, name: item.name })
    }
  }
  return merged
}

/**
 * 两次采样之间各程序的速率。
 *
 * 返回 `null` 表示这一帧不更新（第一帧、间隔不合理）；调用方保留上一次的排行。
 * 计数器倒着走（PID 被复用、宿主重置）按 0 算；没有上一帧基准的新进程也先跳过。
 * 只返回**这一帧真的动了**的程序 —— 排行里不该有一直停在 0 的名字。
 */
export function processRates(
  previous: ProcessCounters[] | null,
  current: ProcessCounters[],
  elapsedMs: number,
): ProcessRate[] | null {
  if (!previous)
    return null
  if (!Number.isFinite(elapsedMs) || elapsedMs < MIN_INTERVAL_MS || elapsedMs > MAX_INTERVAL_MS)
    return null

  const seconds = elapsedMs / 1000
  const before = byName(previous)
  const rows: ProcessRate[] = []
  for (const [key, now] of byName(current)) {
    const old = before.get(key)
    if (!old)
      continue
    const down = Math.max(0, now.inOctets - old.inOctets) / seconds
    const up = Math.max(0, now.outOctets - old.outOctets) / seconds
    if (down + up <= 0)
      continue
    rows.push({ name: now.name, down, up })
  }
  return rows
}

/**
 * 取某个方向的前几行。
 *
 * **上下行分开统计**：该方向没动的程序（0）不进这一页 —— 上行榜里不该出现只下载的程序；
 * 于是同一个程序可能只出现在一页、也可能两页都在。同值时按下行降序兜底，读数稳定。
 * 返回副本，不改调用方那份。
 */
export function topByDirection(
  rows: ProcessRate[],
  direction: RankDirection,
  limit = PROCESS_RANK_LIMIT,
): ProcessRate[] {
  const value = (row: ProcessRate): number => direction === 'down'
    ? row.down
    : row.up
  return [...rows]
    .filter(row => value(row) > 0)
    .sort((a, b) => value(b) - value(a) || b.down - a.down)
    .slice(0, Math.max(0, limit))
}
