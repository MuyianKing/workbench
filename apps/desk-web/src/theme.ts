/**
 * 网页控制端的深色 / 浅色主题（入口页与会话页共用）。
 *
 * - 选定结果存 `localStorage` 的 `desk-web.theme`（`dark` / `light`，默认浅色）；
 * - 页面地址带 `?theme=light` / `?theme=dark` 时以地址为准（便于预览与分享链接）；
 * - 由 `applyTheme` 把结果写到 `<html data-theme="light">`，`theme.css` 的语义令牌随属性切换；
 *   深色时移除该属性，回到 `:root` 的深色令牌。
 */

export type ThemeName = 'dark' | 'light'

export const THEME_STORAGE_KEY = 'desk-web.theme'
export const THEME_QUERY_KEY = 'theme'

export interface ThemeStorage {
  getItem: (key: string) => string | null
  setItem: (key: string, value: string) => void
}

export interface ThemeRoot {
  dataset: { theme?: string }
}

export function parseTheme(value: unknown): ThemeName | null {
  return value === 'light' || value === 'dark'
    ? value
    : null
}

function defaultStorage(): ThemeStorage | null {
  try {
    return globalThis.localStorage ?? null
  }
  catch {
    return null
  }
}

function defaultRoot(): ThemeRoot | null {
  return typeof document === 'undefined'
    ? null
    : document.documentElement as unknown as ThemeRoot
}

/** 只认地址里的 theme 参数；缺省或非法返回 null */
export function themeFromSearch(search: string): ThemeName | null {
  try {
    return parseTheme(new URLSearchParams(search).get(THEME_QUERY_KEY))
  }
  catch {
    return null
  }
}

/** 只认本机存的主题；缺省、非法或存储不可用返回 null */
export function storedTheme(storage?: ThemeStorage | null): ThemeName | null {
  try {
    return parseTheme((storage ?? defaultStorage())?.getItem(THEME_STORAGE_KEY))
  }
  catch {
    return null
  }
}

/** 最终生效的主题：地址参数 > 本机存储 > 浅色 */
export function readTheme(search = '', storage?: ThemeStorage | null): ThemeName {
  return themeFromSearch(search) ?? storedTheme(storage) ?? 'light'
}

export function applyTheme(theme: ThemeName, root?: ThemeRoot | null): void {
  const el = root ?? defaultRoot()
  if (!el)
    return
  if (theme === 'light')
    el.dataset.theme = 'light'
  else
    delete el.dataset.theme
  // Android 壳首页显示系统状态栏 / 导航栏，按网页主题同步图标明暗
  try {
    const native = (globalThis as unknown as {
      DeskNative?: { setSystemBarTheme?: (value: string) => void }
    }).DeskNative
    native?.setSystemBarTheme?.(theme)
  }
  catch {
    // 浏览器环境没有原生桥
  }
}

/** 切换并记住主题 */
export function setTheme(theme: ThemeName, root?: ThemeRoot | null, storage?: ThemeStorage | null): void {
  applyTheme(theme, root)
  try {
    (storage ?? defaultStorage())?.setItem(THEME_STORAGE_KEY, theme)
  }
  catch {
    // 隐私模式或禁用 localStorage：本次页面内仍生效
  }
}
