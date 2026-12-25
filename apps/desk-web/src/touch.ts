/**
 * 手机浏览器 / WebView 的触屏适配（触控板式鼠标）：
 * - 指针独立于手指、始终显示：屏幕上的箭头就是远端鼠标位置，单指滑动按位移相对移动它
 *   （手指滑多少，指针在画面上就移多少，可经「鼠标灵敏度」倍率 0.5~2.0 调整）；远端的 #remote-cursor 隐藏并由这里同步位置；
 * - 单指短按：在当前指针位置左键单击；同一位置约 400ms 内再次短按不向远端发点击，而是在双击位置
 *   打开 30×200 的滚动区（`#touch-scroll-pad`，命中区扩大到 44×200），在区内上下滑动合成鼠标滚轮事件
 *   （作用在当前指针位置，不移动指针）；单指按住约 360ms 后按下左键进入拖动，移动手指拖动、抬手松开；
 *   单指滑动超过 6px 只移动指针、不点击；
 * - 双指：轻点右击；捏合 / 双指平移只改本地 #video 的 CSS transform（缩放 1~5 倍），不向远端发指令；
 *   缩放后 viewer.js 用 getBoundingClientRect() 计算坐标，指针与远端位置自动对齐。
 * - 铺满模式（`body.fill-screen`）：`#video` 用 object-fit: cover，内容框按 max 缩放计算（与 viewer-main 的
 *   EDRtc 覆盖保持一致）。
 */

import { isFillScreen } from './fill-screen'
import { POINTER_SENSITIVITY_STORAGE_KEY, storedPointerSensitivity } from './pointer-sensitivity'

interface Point { x: number, y: number }

const MIN_ZOOM = 1
const MAX_ZOOM = 5
const SNAP_BACK_ZOOM = 1.03
const MOVE_THRESHOLD_PX = 6
const PINCH_MOVE_PX = 8
const HOLD_DRAG_MS = 360
const TWO_FINGER_TAP_MS = 400
const CLICK_FLASH_MS = 120
const DOUBLE_TAP_MS = 400
const DOUBLE_TAP_DIST_PX = 44
// 滚动区视觉 30×200（viewer-extra.css），触摸命中区横向扩大到 44
const SCROLL_PAD_WIDTH = 44
const SCROLL_PAD_HEIGHT = 200
const SCROLL_PAD_MARGIN = 8
// 手指位移（CSS px）→ 滚轮 delta：80px 行程约 6.4 格（Windows 每格 120 单位，浏览器约 100 delta）
const WHEEL_SENSITIVITY = 8

function dispatchMouseAt(target: EventTarget, type: string, p: Point, buttons: number, button = 0, detail = 1): void {
  target.dispatchEvent(new MouseEvent(type, {
    bubbles: true,
    cancelable: true,
    clientX: p.x,
    clientY: p.y,
    button,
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

function findTouch(list: TouchList, id: number): Touch | null {
  for (let i = 0; i < list.length; i++) {
    const t = list.item(i)
    if (t && t.identifier === id)
      return t
  }
  return null
}

function safeInset(name: string): number {
  const value = Number.parseFloat(getComputedStyle(document.documentElement).getPropertyValue(name))
  return Number.isFinite(value)
    ? value
    : 0
}

interface SingleState {
  start: Point
  last: Point
  moved: boolean
  /** 长按后左键保持按下（拖动中） */
  down: boolean
  holdTimer: number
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
  moved: boolean
  startedAt: number
}

/**
 * 触屏没有真实的鼠标离开：工具栏的线路详情（#tb-stats 的 .net-pop）与「更多」子菜单
 * 在纯 CSS :hover 下会粘住关不掉。这里改成点击切换 .open、点别处收起；
 * viewer-extra.css 在 (pointer: coarse) 下把对应的 :hover 规则关掉。
 */
function installTouchToolbarPopups(): void {
  const stats = document.getElementById('tb-stats')
  if (!stats)
    return
  const close = (): void => {
    stats.classList.remove('open')
  }
  document.addEventListener('touchstart', (e) => {
    const target = e.target
    if (stats.classList.contains('open') && !(target instanceof Element && target.closest('#tb-stats')))
      close()
  }, true)
  stats.addEventListener('click', (e) => {
    e.stopPropagation()
    stats.classList.toggle('open')
  })
  const wrap = document.getElementById('toolbar-wrap')
  if (wrap) {
    new MutationObserver(() => {
      if (wrap.classList.contains('collapsed'))
        close()
    }).observe(wrap, {
      attributes: true,
      attributeFilter: ['class'],
    })
  }
  new MutationObserver(() => {
    if (!document.body.classList.contains('state-streaming'))
      close()
  }).observe(document.body, {
    attributes: true,
    attributeFilter: ['class'],
  })
}

export function installTouchInput(): void {
  const found = document.getElementById('video')
  if (!found || !('ontouchstart' in window))
    return
  installTouchToolbarPopups()
  document.body.classList.add('touch-input')
  const video: HTMLElement = found
  const stage: HTMLElement = document.getElementById('stage') || video
  video.style.touchAction = 'none'
  video.style.transformOrigin = '0 0'

  // 独立指针：远端鼠标在画面上的位置（箭头热点在左上角），始终显示在画面上
  const cursorEl = document.createElement('div')
  cursorEl.id = 'touch-cursor'
  cursorEl.innerHTML = '<svg viewBox="0 0 16 22"><path d="M1 1v17l4.2-4.1 2.9 6.6 2.6-1.1-2.9-6.5H14z"/></svg>'
  document.body.appendChild(cursorEl)
  const remoteCursorEl = document.getElementById('remote-cursor')

  const scrollPad = document.createElement('div')
  scrollPad.id = 'touch-scroll-pad'
  scrollPad.innerHTML = [
    '<div class="scroll-pad-visual" aria-hidden="true">',
    '<svg viewBox="0 0 24 24"><path d="M6 15l6-6 6 6"/></svg>',
    '<span class="scroll-pad-grip"></span>',
    '<svg viewBox="0 0 24 24"><path d="M6 9l6 6 6-6"/></svg>',
    '</div>',
  ].join('')
  document.body.appendChild(scrollPad)

  let zoom = MIN_ZOOM
  let tx = 0
  let ty = 0
  let single: SingleState | null = null
  let pinch: PinchState | null = null
  // 双指结束后剩下那根手指在全部抬起前不再参与单指点击 / 移动；短促双指轻点在这期间补右击
  let ghost = false
  let ghostStart: Point | null = null
  let pendingRightTap = false
  let notifyRaf = 0
  // 远端鼠标位置（0..1 画面坐标），进入流式默认居中；本地相对移动与远端光标消息都会更新它
  let pointerNorm: Point = { x: 0.5, y: 0.5 }
  let pointerSensitivity = storedPointerSensitivity()
  let pointerShown = false
  let wasStreaming = false
  let lastTapAt = 0
  let lastTapPoint: Point | null = null
  let scrollPadOpen = false
  let scrollPadTouchId: number | null = null
  let scrollPadLast: Point | null = null
  let wheelAccumX = 0
  let wheelAccumY = 0

  const streaming = (): boolean => document.body.classList.contains('state-streaming')

  /** object-fit: contain（留黑边）或 cover（铺满裁切）下的内容缩放系数 */
  function contentScale(rect: { width: number, height: number }, vw: number, vh: number): number {
    return isFillScreen()
      ? Math.max(rect.width / vw, rect.height / vh)
      : Math.min(rect.width / vw, rect.height / vh)
  }

  function mapClientToNorm(p: Point): Point | null {
    const v = video as HTMLVideoElement
    const rect = video.getBoundingClientRect()
    const vw = v.videoWidth
    const vh = v.videoHeight
    if (!vw || !vh || !rect.width || !rect.height)
      return null
    const scale = contentScale(rect, vw, vh)
    const cw = vw * scale
    const ch = vh * scale
    const left = rect.left + (rect.width - cw) / 2
    const top = rect.top + (rect.height - ch) / 2
    const x = (p.x - left) / cw
    const y = (p.y - top) / ch
    if (x < 0 || x > 1 || y < 0 || y > 1)
      return null
    return { x, y }
  }

  /** 画面内容区域（考虑 object-fit 黑边 / 裁切与缩放 transform）在屏幕上的尺寸与左上角 */
  function pictureBox(): { left: number, top: number, width: number, height: number } | null {
    const v = video as HTMLVideoElement
    const rect = video.getBoundingClientRect()
    const vw = v.videoWidth
    const vh = v.videoHeight
    if (!vw || !vh || !rect.width || !rect.height)
      return null
    const scale = contentScale(rect, vw, vh)
    const cw = vw * scale
    const ch = vh * scale
    if (!cw || !ch)
      return null
    return {
      left: rect.left + (rect.width - cw) / 2,
      top: rect.top + (rect.height - ch) / 2,
      width: cw,
      height: ch,
    }
  }

  function normToClient(n: Point): Point | null {
    const box = pictureBox()
    if (!box)
      return null
    return { x: box.left + n.x * box.width, y: box.top + n.y * box.height }
  }

  function renderPointer(): void {
    const pt = normToClient(pointerNorm)
    let visible = streaming() && !!pt
    if (visible && pt) {
      const sr = stage.getBoundingClientRect()
      if (pt.x < sr.left || pt.x >= sr.right || pt.y < sr.top || pt.y >= sr.bottom)
        visible = false
    }
    if (visible && pt)
      cursorEl.style.transform = `translate3d(${Math.round(pt.x)}px, ${Math.round(pt.y)}px, 0)`
    if (visible !== pointerShown) {
      pointerShown = visible
      cursorEl.classList.toggle('show', visible)
    }
  }

  /** 手指位移（屏幕像素）→ 指针相对移动（按鼠标灵敏度倍率换算）；返回指针是否真的动了 */
  function movePointerBy(dx: number, dy: number): boolean {
    const box = pictureBox()
    if (!box)
      return false
    const nx = clamp(pointerNorm.x + (dx * pointerSensitivity) / box.width, 0, 1)
    const ny = clamp(pointerNorm.y + (dy * pointerSensitivity) / box.height, 0, 1)
    if (nx === pointerNorm.x && ny === pointerNorm.y)
      return false
    pointerNorm = { x: nx, y: ny }
    renderPointer()
    return true
  }

  function sendPointerMove(down: boolean): void {
    const pt = normToClient(pointerNorm)
    if (!pt)
      return
    dispatchMouseAt(video, 'mousemove', pt, down ? 1 : 0)
  }

  function moveAndNotify(dx: number, dy: number, down: boolean): void {
    if (!movePointerBy(dx, dy))
      return
    sendPointerMove(down)
  }

  function pressPointer(button: 0 | 2): void {
    const pt = normToClient(pointerNorm)
    if (!pt)
      return
    dispatchMouseAt(video, 'mousedown', pt, button === 0
      ? 1
      : 2, button, 1)
    cursorEl.classList.add('pressed')
  }

  function releasePointer(button: 0 | 2): void {
    const pt = normToClient(pointerNorm)
    if (pt)
      dispatchMouseAt(video, 'mouseup', pt, 0, button, 1)
    cursorEl.classList.remove('pressed')
  }

  function flashClick(): void {
    cursorEl.classList.add('clicked')
    window.setTimeout(() => cursorEl.classList.remove('clicked'), CLICK_FLASH_MS)
  }

  function clickPointer(button: 0 | 2): void {
    const pt = normToClient(pointerNorm)
    if (!pt)
      return
    dispatchMouseAt(video, 'mousedown', pt, button === 0
      ? 1
      : 2, button, 1)
    dispatchMouseAt(video, 'mouseup', pt, 0, button, 1)
    flashClick()
  }

  /** 合成 wheel 事件：作用在当前指针位置（viewer.js 按事件坐标检查是否在画面内并转发 wh） */
  function dispatchWheel(dx: number, dy: number): void {
    if (!streaming())
      return
    const pt = normToClient(pointerNorm)
    if (!pt)
      return
    video.dispatchEvent(new WheelEvent('wheel', {
      bubbles: true,
      cancelable: true,
      clientX: pt.x,
      clientY: pt.y,
      deltaX: dx,
      deltaY: dy,
      deltaMode: 0,
    }))
  }

  function openScrollPad(p: Point): void {
    if (!streaming())
      return
    const margin = SCROLL_PAD_MARGIN
    const minLeft = safeInset('--safe-left') + margin
    const maxLeft = Math.max(minLeft, window.innerWidth - safeInset('--safe-right') - SCROLL_PAD_WIDTH - margin)
    const minTop = safeInset('--safe-top') + margin
    const maxTop = Math.max(minTop, window.innerHeight - safeInset('--safe-bottom') - SCROLL_PAD_HEIGHT - margin)
    scrollPad.style.left = `${Math.round(clamp(p.x - SCROLL_PAD_WIDTH / 2, minLeft, maxLeft))}px`
    scrollPad.style.top = `${Math.round(clamp(p.y - SCROLL_PAD_HEIGHT / 2, minTop, maxTop))}px`
    scrollPad.classList.add('show')
    scrollPadOpen = true
    scrollPadTouchId = null
    scrollPadLast = null
    wheelAccumX = 0
    wheelAccumY = 0
    lastTapAt = 0
    lastTapPoint = null
  }

  function closeScrollPad(): void {
    if (!scrollPadOpen)
      return
    scrollPadOpen = false
    scrollPadTouchId = null
    scrollPadLast = null
    wheelAccumX = 0
    wheelAccumY = 0
    scrollPad.classList.remove('show', 'active')
    lastTapAt = 0
    lastTapPoint = null
  }

  scrollPad.addEventListener('touchstart', (e) => {
    if (!streaming() || e.touches.length !== 1)
      return
    e.preventDefault()
    e.stopPropagation()
    const t = e.touches[0]
    scrollPadTouchId = t.identifier
    scrollPadLast = touchPoint(t)
    wheelAccumX = 0
    wheelAccumY = 0
    scrollPad.classList.add('active')
  }, { passive: false })

  scrollPad.addEventListener('touchmove', (e) => {
    if (!scrollPadOpen || scrollPadTouchId === null)
      return
    e.preventDefault()
    e.stopPropagation()
    const t = findTouch(e.touches, scrollPadTouchId)
    if (!t)
      return
    const p = touchPoint(t)
    const last = scrollPadLast
    scrollPadLast = p
    if (!last)
      return
    // 手指上滑 = 页面向上滚（deltaY 为负）；横向同理
    wheelAccumX += (p.x - last.x) * WHEEL_SENSITIVITY
    wheelAccumY += (p.y - last.y) * WHEEL_SENSITIVITY
    const dx = Math.trunc(wheelAccumX)
    const dy = Math.trunc(wheelAccumY)
    if (dx || dy) {
      wheelAccumX -= dx
      wheelAccumY -= dy
      dispatchWheel(dx, dy)
    }
  }, { passive: false })

  const onScrollPadTouchEnd = (e: TouchEvent): void => {
    if (scrollPadTouchId === null || findTouch(e.touches, scrollPadTouchId))
      return
    e.preventDefault()
    e.stopPropagation()
    scrollPadTouchId = null
    scrollPadLast = null
    scrollPad.classList.remove('active')
  }
  scrollPad.addEventListener('touchend', onScrollPadTouchEnd, { passive: false })
  scrollPad.addEventListener('touchcancel', onScrollPadTouchEnd, { passive: false })

  /** 远端自己移动鼠标（上游 #remote-cursor 更新了 transform）：把独立指针同步过去 */
  function syncRemoteCursor(): void {
    if (!streaming() || !remoteCursorEl || !remoteCursorEl.classList.contains('show'))
      return
    const m = /translate\((-?[\d.]+)px,\s*(-?[\d.]+)px\)/.exec(remoteCursorEl.style.transform)
    if (!m)
      return
    const n = mapClientToNorm({
      x: Number(m[1]),
      y: Number(m[2]),
    })
    if (!n)
      return
    pointerNorm = n
    renderPointer()
  }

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
    renderPointer()
  }

  function cancelSingle(): void {
    if (!single)
      return
    const s = single
    single = null
    window.clearTimeout(s.holdTimer)
    if (s.down)
      releasePointer(0)
    cursorEl.classList.remove('pressed')
  }

  function resetView(): void {
    zoom = MIN_ZOOM
    tx = 0
    ty = 0
    pinch = null
    cancelSingle()
    applyTransform()
  }

  function startPinch(e: TouchEvent): void {
    cancelSingle()
    ghost = false
    ghostStart = null
    pendingRightTap = false
    lastTapAt = 0
    lastTapPoint = null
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
      moved: false,
      startedAt: Date.now(),
    }
  }

  function startSingle(t: Touch): void {
    const p = touchPoint(t)
    single = {
      start: p,
      last: p,
      moved: false,
      down: false,
      holdTimer: 0,
    }
    single.holdTimer = window.setTimeout(() => {
      if (!single || single.moved || pinch || !streaming())
        return
      single.down = true
      pressPointer(0)
    }, HOLD_DRAG_MS)
  }

  function singleMove(p: Point): void {
    if (!single)
      return
    const dx = p.x - single.last.x
    const dy = p.y - single.last.y
    single.last = p
    if (!single.moved) {
      if (Math.hypot(p.x - single.start.x, p.y - single.start.y) < MOVE_THRESHOLD_PX)
        return
      single.moved = true
      window.clearTimeout(single.holdTimer)
      lastTapAt = 0
      lastTapPoint = null
      moveAndNotify(p.x - single.start.x, p.y - single.start.y, single.down)
      return
    }
    moveAndNotify(dx, dy, single.down)
  }

  /** 结束单指：拖动中抬手松开左键；短按在当前指针位置点击；同一位置二次短按打开滚动区；划过（moved）什么都不点 */
  function singleOff(doClick: boolean): void {
    if (!single)
      return
    const s = single
    single = null
    window.clearTimeout(s.holdTimer)
    if (s.down) {
      releasePointer(0)
      lastTapAt = 0
      lastTapPoint = null
    }
    else if (doClick && !s.moved && streaming()) {
      const now = Date.now()
      const tap = s.start
      if (lastTapPoint
        && now - lastTapAt <= DOUBLE_TAP_MS
        && Math.hypot(tap.x - lastTapPoint.x, tap.y - lastTapPoint.y) <= DOUBLE_TAP_DIST_PX) {
        openScrollPad(tap)
      }
      else {
        lastTapAt = now
        lastTapPoint = tap
        clickPointer(0)
      }
    }
  }

  video.addEventListener('touchstart', (e) => {
    if (!streaming())
      return
    if (scrollPadOpen) {
      e.preventDefault()
      closeScrollPad()
      return
    }
    if (e.touches.length >= 2) {
      e.preventDefault()
      if (!pinch)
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
      const dist = distance(a, b)
      if (!pinch.moved) {
        if (Math.abs(dist - pinch.dist0) < PINCH_MOVE_PX && Math.hypot(mid.x - pinch.mid0.x, mid.y - pinch.mid0.y) < PINCH_MOVE_PX)
          return
        pinch.moved = true
      }
      const z = clamp(pinch.zoom0 * (dist / pinch.dist0), MIN_ZOOM, MAX_ZOOM)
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
    if (ghost) {
      if (pendingRightTap && ghostStart && e.touches[0]) {
        const p = touchPoint(e.touches[0])
        if (Math.hypot(p.x - ghostStart.x, p.y - ghostStart.y) > MOVE_THRESHOLD_PX)
          pendingRightTap = false
      }
      return
    }
    if (!single)
      return
    e.preventDefault()
    singleMove(touchPoint(e.touches[0]))
  }, { passive: false })

  const onTouchEnd = (e: TouchEvent, cancelled: boolean): void => {
    if (pinch) {
      e.preventDefault()
      if (e.touches.length < 2) {
        const moved = pinch.moved
        const short = Date.now() - pinch.startedAt < TWO_FINGER_TAP_MS
        pinch = null
        if (!moved && short) {
          if (e.touches.length === 0) {
            if (!cancelled && streaming())
              clickPointer(2)
            ghost = false
            pendingRightTap = false
          }
          else {
            ghost = true
            pendingRightTap = true
            ghostStart = e.touches[0]
              ? touchPoint(e.touches[0])
              : null
          }
        }
        else {
          ghost = e.touches.length > 0
          pendingRightTap = false
          ghostStart = ghost && e.touches[0]
            ? touchPoint(e.touches[0])
            : null
        }
        if (moved)
          applyTransform()
      }
      return
    }
    if (ghost) {
      if (e.touches.length === 0) {
        ghost = false
        const doRight = pendingRightTap
        pendingRightTap = false
        ghostStart = null
        if (doRight && !cancelled && streaming())
          clickPointer(2)
      }
      return
    }
    if (!single)
      return
    e.preventDefault()
    const t = e.changedTouches[0]
    if (t && !cancelled && single.moved && streaming()) {
      const p = touchPoint(t)
      moveAndNotify(p.x - single.last.x, p.y - single.last.y, single.down)
      single.last = p
    }
    singleOff(!cancelled)
  }

  video.addEventListener('touchend', e => onTouchEnd(e, false), { passive: false })
  video.addEventListener('touchcancel', e => onTouchEnd(e, true), { passive: false })
  video.addEventListener('resize', renderPointer)
  video.addEventListener('loadeddata', renderPointer)
  if (remoteCursorEl) {
    new MutationObserver(syncRemoteCursor).observe(remoteCursorEl, {
      attributes: true,
      attributeFilter: ['class', 'style'],
    })
  }

  window.addEventListener('resize', () => {
    closeScrollPad()
    if (Math.abs(zoom - MIN_ZOOM) > 0.001 || tx !== 0 || ty !== 0)
      resetView()
    else
      renderPointer()
  })
  window.addEventListener('storage', (e) => {
    if (e.key === POINTER_SENSITIVITY_STORAGE_KEY)
      pointerSensitivity = storedPointerSensitivity()
  })
  // 虚拟键盘打开 / 转屏 / 窗口尺寸变化会让 stage 收缩或放大，指针要重新投影并复位缩放
  if ('ResizeObserver' in window) {
    new ResizeObserver(() => {
      closeScrollPad()
      if (Math.abs(zoom - MIN_ZOOM) > 0.001 || tx !== 0 || ty !== 0) {
        resetView()
      }
      else {
        notifyLayout()
        renderPointer()
      }
    }).observe(stage)
  }
  const observer = new MutationObserver(() => {
    const now = streaming()
    if (!now) {
      cancelSingle()
      pinch = null
      ghost = false
      pendingRightTap = false
      ghostStart = null
      lastTapAt = 0
      lastTapPoint = null
      closeScrollPad()
      cursorEl.classList.remove('pressed', 'clicked')
      if (Math.abs(zoom - MIN_ZOOM) > 0.001 || tx !== 0 || ty !== 0)
        resetView()
      if (wasStreaming)
        pointerNorm = { x: 0.5, y: 0.5 }
    }
    else if (!wasStreaming) {
      pointerNorm = { x: 0.5, y: 0.5 }
    }
    if (document.body.classList.contains('osk-open'))
      closeScrollPad()
    wasStreaming = now
    renderPointer()
  })
  wasStreaming = streaming()
  observer.observe(document.body, {
    attributes: true,
    attributeFilter: ['class'],
  })
  renderPointer()
}
