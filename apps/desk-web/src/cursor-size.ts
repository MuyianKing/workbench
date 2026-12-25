/**
 * 网页控制端的鼠标指针大小偏好（入口页设置与会话页光标共用）。
 *
 * - 用倍率表示：1 = 中等大小（触屏指针 24×34、远端光标 16×22），默认 0.5（最小），可调 0.5~1.5 倍；
 * - 落在 `localStorage` 的 `desk-web.cursorSize`（如 `0.8`），非法 / 缺省回退 0.5；
 * - 通过 `<html style="--cursor-scale">` 供 theme.css / viewer-extra.css 里的光标尺寸与预览使用，
 *   这样设置页的预览和会话页实际光标始终一致。
 */

export const CURSOR_SIZE_STORAGE_KEY = 'desk-web.cursorSize'
export const CURSOR_SIZE_CSS_VAR = '--cursor-scale'
export const CURSOR_SCALE_MIN = 0.5
export const CURSOR_SCALE_MAX = 1.5
export const CURSOR_SCALE_STEP = 0.1
export const CURSOR_SCALE_DEFAULT = 0.5

export interface CursorSizeStorage {
  getItem: (key: string) => string | null
  setItem: (key: string, value: string) => void
}

export interface CursorSizeRoot {
  style: { setProperty: (name: string, value: string) => void, removeProperty: (name: string) => void }
}

function defaultStorage(): CursorSizeStorage | null {
  try {
    return globalThis.localStorage ?? null
  }
  catch {
    return null
  }
}

function defaultRoot(): CursorSizeRoot | null {
  return typeof document === 'undefined'
    ? null
    : document.documentElement as unknown as CursorSizeRoot
}

export function clampCursorScale(value: unknown): number {
  if (value === null || value === undefined || value === '')
    return CURSOR_SCALE_DEFAULT
  const scale = typeof value === 'number'
    ? value
    : Number(value)
  if (!Number.isFinite(scale))
    return CURSOR_SCALE_DEFAULT
  const clamped = Math.min(CURSOR_SCALE_MAX, Math.max(CURSOR_SCALE_MIN, scale))
  return Math.round(clamped * 10) / 10
}

export function storedCursorScale(storage?: CursorSizeStorage | null): number {
  try {
    return clampCursorScale((storage ?? defaultStorage())?.getItem(CURSOR_SIZE_STORAGE_KEY))
  }
  catch {
    return CURSOR_SCALE_DEFAULT
  }
}

export function applyCursorScale(scale: number, root?: CursorSizeRoot | null): void {
  const el = root ?? defaultRoot()
  if (!el)
    return
  const value = clampCursorScale(scale)
  if (value === CURSOR_SCALE_DEFAULT)
    el.style.removeProperty(CURSOR_SIZE_CSS_VAR)
  else
    el.style.setProperty(CURSOR_SIZE_CSS_VAR, String(value))
}

/** 设置并记住鼠标大小（立即作用于当前页与之后打开的会话页） */
export function setCursorScale(scale: number, root?: CursorSizeRoot | null, storage?: CursorSizeStorage | null): number {
  const value = clampCursorScale(scale)
  applyCursorScale(value, root)
  try {
    (storage ?? defaultStorage())?.setItem(CURSOR_SIZE_STORAGE_KEY, String(value))
  }
  catch {
    // 隐私模式或禁用 localStorage：本次页面内仍生效
  }
  return value
}
