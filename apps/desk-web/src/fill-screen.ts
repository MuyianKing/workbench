/**
 * 远程画面显示方式（铺满 / 适应）：
 * - `fill`：`#video { object-fit: cover }` 裁切铺满屏幕（横屏时去左右黑边、漏出刘海区域）；
 * - `fit`：完整显示整个远端屏幕，超出比例处留黑边；
 * - `auto`（默认）：横屏铺满、竖屏适应，避免竖屏裁掉大半桌面。
 * 选择存 `localStorage` 的 `desk-web.fillMode`；仅触屏设备生效（桌面浏览器保持完整画面）。
 */

const FILL_MODE_KEY = 'desk-web.fillMode'

export type FillMode = 'auto' | 'fill' | 'fit'

export function resolveFillScreen(mode: FillMode, landscape: boolean): boolean {
  return mode === 'fill' || (mode === 'auto' && landscape)
}

function isTouchDevice(): boolean {
  return 'ontouchstart' in window
}

export function readFillMode(): FillMode {
  try {
    const raw = localStorage.getItem(FILL_MODE_KEY)
    if (raw === 'fill' || raw === 'fit' || raw === 'auto')
      return raw
  }
  catch {
    // ignore
  }
  return 'auto'
}

export function isFillScreen(): boolean {
  return document.body.classList.contains('fill-screen')
}

function notifyLayoutChanged(): void {
  const video = document.getElementById('video')
  video?.dispatchEvent(new Event('resize'))
}

/** 按当前模式 / 横竖屏 / 设备类型刷新 body 上的 `fill-screen` 类，返回是否铺满 */
export function applyFillScreen(): boolean {
  const mode = readFillMode()
  const landscape = window.innerWidth > window.innerHeight
  const fill = isTouchDevice() && resolveFillScreen(mode, landscape)
  const changed = document.body.classList.toggle('fill-screen', fill)
  if (changed)
    notifyLayoutChanged()
  return fill
}

export function toggleFillScreen(): boolean {
  const next: FillMode = isFillScreen()
    ? 'fit'
    : 'fill'
  try {
    localStorage.setItem(FILL_MODE_KEY, next)
  }
  catch {
    // ignore
  }
  return applyFillScreen()
}

/** 启动时套用并监听横竖屏变化（auto 模式下横屏自动铺满、竖屏切回适应） */
export function installFillScreen(): void {
  applyFillScreen()
  window.addEventListener('resize', () => {
    applyFillScreen()
  })
}
