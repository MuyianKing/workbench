/**
 * 网页控制端「记住密码」：只保存对方的固定密码（与桌面版同一判据 rememberDecision）。
 *
 * 存在 localStorage 的 `desk-web.passwords`（设备 ID → 固定密码的 JSON 对象），用于下次自动认证；
 * 临时验证码每次会变，不保存。隐私模式 / 禁用存储时静默降级。
 */

export interface PasswordStorage {
  getItem: (key: string) => string | null
  setItem: (key: string, value: string) => void
  removeItem: (key: string) => void
}

export type RememberDecision = 'save' | 'clear' | 'keep'

export const PASSWORDS_STORAGE_KEY = 'desk-web.passwords'

/**
 * 认证成功后对这台设备保存的密码怎么处理（与 Rust `ppdesk_auth::remember_decision` 同规则）：
 * - 没勾「记住密码」→ 清除以前保存的；
 * - 被控端给了 matched 且与经 confirm 认证过的 via 不一致 → 不动（保守）；
 * - 只有这次确实用固定密码认证通过才保存；临时验证码不存。
 */
export function rememberDecision(remember: boolean, via: string, matched = ''): RememberDecision {
  if (!remember)
    return 'clear'
  if (matched && matched !== via)
    return 'keep'
  return via === 'fixed'
    ? 'save'
    : 'keep'
}

function validId(id: string): string {
  const digits = typeof id === 'string'
    ? id.replace(/\D/g, '')
    : ''
  return /^\d{9}$/.test(digits)
    ? digits
    : ''
}

function storageOrNull(storage?: PasswordStorage): PasswordStorage | null {
  if (storage)
    return storage
  try {
    return globalThis.localStorage ?? null
  }
  catch {
    return null
  }
}

function readAll(storage?: PasswordStorage): Record<string, string> {
  let raw = ''
  try {
    raw = storageOrNull(storage)?.getItem(PASSWORDS_STORAGE_KEY) ?? ''
  }
  catch {
    return {}
  }
  if (!raw)
    return {}
  let parsed: unknown
  try {
    parsed = JSON.parse(raw)
  }
  catch {
    return {}
  }
  if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed))
    return {}
  const out: Record<string, string> = {}
  for (const [key, value] of Object.entries(parsed as Record<string, unknown>)) {
    if (!/^\d{9}$/.test(key) || typeof value !== 'string' || !value)
      continue
    out[key] = value.slice(0, 64)
  }
  return out
}

function writeAll(map: Record<string, string>, storage?: PasswordStorage): void {
  try {
    const st = storageOrNull(storage)
    if (!st)
      return
    if (Object.keys(map).length === 0)
      st.removeItem(PASSWORDS_STORAGE_KEY)
    else
      st.setItem(PASSWORDS_STORAGE_KEY, JSON.stringify(map))
  }
  catch {
    // 隐私模式或禁用 localStorage：忽略
  }
}

export function getSavedPassword(id: string, storage?: PasswordStorage): string {
  const digits = validId(id)
  if (!digits)
    return ''
  return readAll(storage)[digits] ?? ''
}

export function saveSavedPassword(id: string, password: string, storage?: PasswordStorage): void {
  const digits = validId(id)
  if (!digits || typeof password !== 'string' || !password)
    return
  const map = readAll(storage)
  map[digits] = password.slice(0, 64)
  writeAll(map, storage)
}

export function clearSavedPassword(id: string, storage?: PasswordStorage): void {
  const digits = validId(id)
  if (!digits)
    return
  const map = readAll(storage)
  if (!(digits in map))
    return
  delete map[digits]
  writeAll(map, storage)
}

export function clearAllSavedPasswords(storage?: PasswordStorage): void {
  try {
    storageOrNull(storage)?.removeItem(PASSWORDS_STORAGE_KEY)
  }
  catch {
    // ignore
  }
}
