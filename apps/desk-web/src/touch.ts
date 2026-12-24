/**
 * 手机浏览器 / WebView 的触屏适配：
 * - 单指：合成 viewer.js 监听的鼠标事件（点击 / 拖动，发送 md / mm / mu）；按下延迟到短按计时或开始拖动，避免双指捏合时误点远端；
 * - 双指：只改变本地 #video 的 CSS transform（缩放 1~5 倍 + 平移），不向远端发任何指令；
 *   缩放后 viewer.js 用 getBoundingClientRect() 计算坐标，因此输入与远端光标位置都自动对齐。
 */

interface Point { x: number, y: number }

const MIN_ZOOM = 1
const MAX_ZOOM = 5
const TAP_DELAY_MS = 80
const MOVE_THRESHOLD_PX = 6
const SNAP_BACK_ZOOM = 1.03

function dispatchMouseAt(target: EventTarget, type: string, p: Point, buttons: number, detail = 1): void {
  target.dispatchEvent(new MouseEvent(type, {
    bubbles: true,
    cancelable: true,
    clientX: p.x,
    clientY: p.y,
    button: 0,
    buttons,
    detail,
  }))
}

function touchPoint(t: Touch): Point {
  return { x: t.clientX, y: t.clientY }
}

function midpoint(a: Touch, b: Touch): Point {
  return { x: (a.clientX + b.clientX) / 2, y: (a.clientY + b.clientY) / 2 }
}

function distance(a: Touch, b: Touch): number {
  return Math.hypot(a.clientX - b.clientX, a.clientY - b.clientY)
}

function clamp(v: number, min: number, max: number): number {
  return Math.min(max, Math.max(min, v))
}

interface SingleState {
  start: Point
  last: Point
  down: boolean
  timer: number
}

interface PinchState {
  dist0: number
  mid0: Point
  zoom0: number
  tx0: number
  ty0: number
  baseX: number
  baseY: number
  width: number
  height: number
}

export function installTouchInput(): void {
  const found = document.getElementById('video')
  if (!found || !('ontouchstart' in window))
    return
  const video: HTMLElement = found
  const stage: HTMLElement = document.getElementById('stage') || video
  video.style.touchAction = 'none'
  video.style.transformOrigin = '0 0'

  let zoom = MIN_ZOOM
  let tx = 0
  let ty = 0
  let single: SingleState | null = null
  let pinch: PinchState | null = null
  // 双指结束时可能先抬起一根手指：剩下那根在全部抬起前不再触发单指点击
  let ghost = false
  let notifyRaf = 0

  const streaming = (): boolean => document.body.classList.contains('state-streaming')

  function notifyLayout(): void {
    if (notifyRaf)
      return
    notifyRaf = requestAnimationFrame(() => {
      notifyRaf = 0
      // viewer.js 的 video 'resize' 监听只会重画远端光标，不会触发窗口级 resize 逻辑
      video.dispatchEvent(new Event('resize'))
    })
  }

  function clampPan(): void {
    const width = video.clientWidth || stage.clientWidth || window.innerWidth
    const height = video.clientHeight || stage.clientHeight || window.innerHeight
    const current = video.getBoundingClientRect()
    const baseX = current.left - tx
    const baseY = current.top - ty
    const sRect = stage.getBoundingClientRect()
    const minTx = sRect.right - baseX - width * zoom
    const maxTx = sRect.left - baseX
    const minTy = sRect.bottom - baseY - height * zoom
    const maxTy = sRect.top - baseY
    tx = clamp(tx, Math.min(minTx, maxTx), Math.max(minTx, maxTx))
    ty = clamp(ty, Math.min(minTy, maxTy), Math.max(minTy, maxTy))
  }

  function applyTransform(): void {
    if (zoom <= SNAP_BACK_ZOOM) {
      zoom = MIN_ZOOM
      tx = 0
      ty = 0
    }
    video.style.transform = zoom === MIN_ZOOM
      ? ''
      : `translate3d(${tx}px, ${ty}px, 0) scale(${zoom})`
    notifyLayout()
  }

  function resetView(): void {
    zoom = MIN_ZOOM
    tx = 0
    ty = 0
    pinch = null
    singleOff(false)
    applyTransform()
  }

  function startPinch(e: TouchEvent): void {
    if (single)
      singleOff(false)
    const a = e.touches[0]
    const b = e.touches[1]
    const rect = video.getBoundingClientRect()
    pinch = {
      dist0: Math.max(distance(a, b), 1),
      mid0: midpoint(a, b),
      zoom0: zoom,
      tx0: tx,
      ty0: ty,
      baseX: rect.left - tx,
      baseY: rect.top - ty,
      width: video.clientWidth || stage.clientWidth || window.innerWidth,
      height: video.clientHeight || stage.clientHeight || window.innerHeight,
    }
    ghost = false
  }

  function startSingle(t: Touch): void {
    const p = touchPoint(t)
    single = {
      start: p,
      last: p,
      down: false,
      timer: 0,
    }
    dispatchMouseAt(video, 'mousemove', p, 0)
    single.timer = window.setTimeout(() => {
      if (!single || single.down || pinch || !streaming())
        return
      single.down = true
      dispatchMouseAt(video, 'mousedown', single.start, 1)
    }, TAP_DELAY_MS)
  }

  function singleMove(p: Point): void {
    if (!single)
      return
    single.last = p
    if (!single.down) {
      if (Math.hypot(p.x - single.start.x, p.y - single.start.y) < MOVE_THRESHOLD_PX)
        return
      window.clearTimeout(single.timer)
      single.down = true
      dispatchMouseAt(video, 'mousedown', single.start, 1)
    }
    dispatchMouseAt(video, 'mousemove', p, 1)
  }

  /** 结束单指；未按下时按需补一次点击（短按） */
  function singleOff(sendClick: boolean): void {
    if (!single)
      return
    const s = single
    single = null
    window.clearTimeout(s.timer)
    if (!streaming())
      return
    if (s.down) {
      dispatchMouseAt(video, 'mousemove', s.last, 1)
      dispatchMouseAt(video, 'mouseup', s.last, 0)
    }
    else if (sendClick) {
      dispatchMouseAt(video, 'mousedown', s.last, 1)
      dispatchMouseAt(video, 'mouseup', s.last, 0)
    }
  }

  video.addEventListener('touchstart', (e) => {
    if (!streaming())
      return
    if (e.touches.length >= 2) {
      e.preventDefault()
      startPinch(e)
      return
    }
    if (e.touches.length !== 1 || ghost || pinch)
      return
    e.preventDefault()
    startSingle(e.touches[0])
  }, { passive: false })

  video.addEventListener('touchmove', (e) => {
    if (pinch) {
      if (e.touches.length < 2)
        return
      e.preventDefault()
      const a = e.touches[0]
      const b = e.touches[1]
      const mid = midpoint(a, b)
      const z = clamp(pinch.zoom0 * (distance(a, b) / pinch.dist0), MIN_ZOOM, MAX_ZOOM)
      // 保持起始两指中点下的画面内容跟随当前两指中点（同时实现捏合缩放与双指平移）
      const contentX = (pinch.mid0.x - pinch.baseX - pinch.tx0) / pinch.zoom0
      const contentY = (pinch.mid0.y - pinch.baseY - pinch.ty0) / pinch.zoom0
      zoom = z
      tx = mid.x - pinch.baseX - contentX * z
      ty = mid.y - pinch.baseY - contentY * z
      clampPan()
      applyTransform()
      return
    }
    if (!single || ghost)
      return
    e.preventDefault()
    singleMove(touchPoint(e.touches[0]))
  }, { passive: false })

  const onTouchEnd = (e: TouchEvent, cancelled: boolean): void => {
    if (pinch) {
      e.preventDefault()
      if (e.touches.length < 2) {
        pinch = null
        ghost = e.touches.length > 0
        if (ghost)
          singleOff(false)
        applyTransform()
      }
      return
    }
    if (ghost) {
      if (e.touches.length === 0)
        ghost = false
      return
    }
    if (!single)
      return
    e.preventDefault()
    const t = e.changedTouches[0]
    if (t)
      single.last = touchPoint(t)
    singleOff(!cancelled)
  }

  video.addEventListener('touchend', e => onTouchEnd(e, false), { passive: false })
  video.addEventListener('touchcancel', e => onTouchEnd(e, true), { passive: false })

  window.addEventListener('resize', () => {
    if (Math.abs(zoom - MIN_ZOOM) > 0.001 || tx !== 0 || ty !== 0)
      resetView()
  })
  const observer = new MutationObserver(() => {
    if (!streaming() && (Math.abs(zoom - MIN_ZOOM) > 0.001 || tx !== 0 || ty !== 0))
      resetView()
  })
  observer.observe(document.body, {
    attributes: true,
    attributeFilter: ['class'],
  })
}
