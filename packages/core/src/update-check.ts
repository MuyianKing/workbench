/**
 * 应用更新检查的纯逻辑：版本号比较与下载进度换算。
 *
 * 真正的网络请求与验签在 Rust 侧 `update.rs` / tauri-plugin-updater；
 * 这里只留界面与 store 用得着、且值得单测的小规则。
 */

/**
 * 比较两个 semver 版本号（返回 <0 / 0 / >0）；认不出回 null。
 * 容忍前缀 `v` 与 `+build` 尾缀；预发布标签按 semver 规则低于同号正式版。
 */
export function compareVersions(a: string, b: string): number | null {
  const parse = (version: string) => {
    const match = /^v?(\d+)\.(\d+)\.(\d+)(?:-([0-9A-Za-z.-]+))?(?:\+[0-9A-Za-z.-]+)?$/.exec(version.trim())
    if (!match)
      return null
    return {
      core: [
        Number(match[1]),
        Number(match[2]),
        Number(match[3]),
      ] as const,
      pre: match[4]
        ? match[4].split('.')
        : null,
    }
  }
  const pa = parse(a)
  const pb = parse(b)
  if (!pa || !pb)
    return null
  for (let i = 0; i < 3; i++) {
    if (pa.core[i] !== pb.core[i])
      return pa.core[i] - pb.core[i]
  }
  if (pa.pre === null && pb.pre === null)
    return 0
  if (pa.pre === null)
    return 1
  if (pb.pre === null)
    return -1
  const len = Math.min(pa.pre.length, pb.pre.length)
  for (let i = 0; i < len; i++) {
    const x = pa.pre[i]!
    const y = pb.pre[i]!
    if (x === y)
      continue
    const xn = /^\d+$/.test(x)
    const yn = /^\d+$/.test(y)
    if (xn && yn)
      return Number(x) - Number(y)
    if (xn !== yn) {
      return xn
        ? -1
        : 1
    }
    return x < y
      ? -1
      : 1
  }
  return pa.pre.length - pb.pre.length
}

/** `candidate` 是否比 `current` 新（版本号认不出时按否处理） */
export function isNewerVersion(candidate: string, current: string): boolean {
  const cmp = compareVersions(candidate, current)
  return cmp !== null && cmp > 0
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
