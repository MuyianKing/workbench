/**
 * 网页控制端的触屏鼠标指针灵敏度（手指滑动距离 → 指针移动距离的倍率）。
 *
 * - 1 = 标准（手指滑多少屏幕像素，指针就移动多少）；默认 2.0（快），可调 0.5~2.0 倍；
 * - 落在 `localStorage` 的 `desk-web.mouseSensitivity`，非法 / 缺省回退 2；
 * - `touch.ts` 在安装时读取，并监听 `storage` 变化实时生效。
 */

export const POINTER_SENSITIVITY_STORAGE_KEY = 'desk-web.mouseSensitivity'
export const POINTER_SENSITIVITY_MIN = 0.5
export const POINTER_SENSITIVITY_MAX = 2
export const POINTER_SENSITIVITY_STEP = 0.1
export const POINTER_SENSITIVITY_DEFAULT = 2

export interface PointerSensitivityStorage {
  getItem: (key: string) => string | null
  setItem: (key: string, value: string) => void
}

function defaultStorage(): PointerSensitivityStorage | null {
  try {
    return globalThis.localStorage ?? null
  }
  catch {
    return null
  }
}

export function clampPointerSensitivity(value: unknown): number {
  if (value === null || value === undefined || value === '')
    return POINTER_SENSITIVITY_DEFAULT
  const scale = typeof value === 'number'
    ? value
    : Number(value)
  if (!Number.isFinite(scale))
    return POINTER_SENSITIVITY_DEFAULT
  const clamped = Math.min(POINTER_SENSITIVITY_MAX, Math.max(POINTER_SENSITIVITY_MIN, scale))
  return Math.round(clamped * 10) / 10
}

export function storedPointerSensitivity(storage?: PointerSensitivityStorage | null): number {
  try {
    return clampPointerSensitivity((storage ?? defaultStorage())?.getItem(POINTER_SENSITIVITY_STORAGE_KEY))
  }
  catch {
    return POINTER_SENSITIVITY_DEFAULT
  }
}

export function setPointerSensitivity(value: number, storage?: PointerSensitivityStorage | null): number {
  const sensitivity = clampPointerSensitivity(value)
  try {
    (storage ?? defaultStorage())?.setItem(POINTER_SENSITIVITY_STORAGE_KEY, String(sensitivity))
  }
  catch {
    // 隐私模式或禁用 localStorage：本次页面内仍生效
  }
  return sensitivity
}
