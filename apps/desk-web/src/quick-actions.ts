/**
 * 手机端会话页的左侧快捷操作抽屉：默认收起成贴左边缘的 16×52 把手，位置在垂直中间，
 * 按住把手可上下拖动调整高度并记住纵向比例（与右侧工具栏同一套交互口径）。
 * 展开后只显示两个纯图标按钮：「一键黑屏（隐私屏）」与「一键关机」，没有文字。
 * 关机不可撤销，点击后先弹确认弹窗，确认才发送指令。
 *
 * 指令走已通过 SPAKE2 认证的被控会话信令（`signal.data.kind = host-action`），
 * 不依赖 WebRTC 数据通道。黑屏图标的点亮状态由被控端回报的 `host-action-state` 驱动：
 * 已经黑屏时 `.qa-btn.on` 亮起，没黑屏时与常规按钮一致。点击黑屏按钮即切换，
 * 因此「已经黑屏」时再点一次就是恢复。
 *
 * 只在触屏设备上插入（与右侧键盘工具栏同一判据），桌面浏览器不显示。
 */

import { createDeferredActions } from './deferred-actions'

interface QuickActionSession {
  sendHostAction: (action: string) => boolean
}

const DRAWER_ID = 'quick-actions'
const TOGGLE_ID = 'quick-actions-toggle'
const POSITION_KEY = 'desk-web.quickActionsY'
const DRAG_PX = 6

interface Metrics {
  height: number
  viewportH: number
  safeTop: number
  safeBottom: number
}

export function installQuickActions(session: QuickActionSession): void {
  if (!('ontouchstart' in window) || document.getElementById(DRAWER_ID))
    return

  const drawer = document.createElement('div')
  drawer.id = DRAWER_ID
  drawer.className = 'collapsed'
  drawer.innerHTML = [
    '<button type="button" class="qa-btn" data-action="privacy" title="一键黑屏 / 恢复" aria-label="一键黑屏 / 恢复" aria-pressed="false">',
    '<svg viewBox="0 0 24 24" aria-hidden="true"><rect x="2.5" y="4" width="19" height="13" rx="2"/><path d="M2.5 17l4-4M21.5 17l-4-4M9 21h6"/></svg>',
    '</button>',
    '<button type="button" class="qa-btn danger" data-action="shutdown" title="一键关机" aria-label="一键关机">',
    '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M12 3v9"/><path d="M6.5 6.5a8 8 0 1011 0"/></svg>',
    '</button>',
    `<button type="button" id="${TOGGLE_ID}" class="qa-toggle" title="展开快捷操作" aria-label="展开快捷操作" aria-expanded="false">`,
    '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M9 6l6 6-6 6"/></svg>',
    '</button>',
  ].join('')
  document.body.appendChild(drawer)
  drawer.addEventListener('mousedown', e => e.preventDefault())

  const toggle = document.getElementById(TOGGLE_ID) as HTMLButtonElement
  const privacyBtn = drawer.querySelector<HTMLButtonElement>('[data-action="privacy"]')!
  // 提示挂在 body 上：抽屉自身带 transform，若作为它的子元素，fixed 会相对抽屉而非视口
  const status = document.createElement('div')
  status.className = 'qa-status'
  status.setAttribute('role', 'status')
  document.body.appendChild(status)

  // 关机确认弹窗：同样挂在 body 上，盖住整屏
  const confirm = document.createElement('div')
  confirm.id = 'qa-confirm'
  confirm.className = 'qa-confirm'
  confirm.hidden = true
  confirm.innerHTML = [
    '<div class="qa-confirm-card" role="dialog" aria-modal="true" aria-labelledby="qa-confirm-title" aria-describedby="qa-confirm-desc">',
    '<div class="qa-confirm-title" id="qa-confirm-title">确认关闭电脑？</div>',
    '<div class="qa-confirm-desc" id="qa-confirm-desc">确认后会向对方电脑发送关机指令，10 秒后关机，未保存的工作可能丢失。</div>',
    '<div class="qa-confirm-actions">',
    '<button type="button" class="btn ghost" data-choice="cancel">取消</button>',
    '<button type="button" class="btn danger" data-choice="confirm">确认关机</button>',
    '</div>',
    '</div>',
  ].join('')
  document.body.appendChild(confirm)
  confirm.addEventListener('mousedown', e => e.preventDefault())
  confirm.addEventListener('click', e => e.stopPropagation())
  const cancelBtn = confirm.querySelector<HTMLButtonElement>('[data-choice="cancel"]')!
  const confirmBtn = confirm.querySelector<HTMLButtonElement>('[data-choice="confirm"]')!

  let confirmOpen = false
  let confirmReturnFocus: HTMLElement | null = null

  function openShutdownConfirm(): void {
    if (confirmOpen)
      return
    confirmOpen = true
    const active = document.activeElement
    confirmReturnFocus = active instanceof HTMLElement
      ? active
      : null
    confirm.hidden = false
    cancelBtn.focus()
  }

  function closeShutdownConfirm(): void {
    if (!confirmOpen)
      return
    confirmOpen = false
    confirm.hidden = true
    confirmReturnFocus?.focus()
    confirmReturnFocus = null
  }

  let fraction = 0.5
  try {
    const saved = Number(localStorage.getItem(POSITION_KEY))
    if (Number.isFinite(saved) && saved > 0 && saved < 1)
      fraction = saved
  }
  catch {
    // ignore
  }

  let drag: {
    pointerId: number
    startY: number
    lastY: number
    startTop: number
    moved: boolean
    metrics: Metrics
  } | null = null
  let dragRaf = 0
  let statusTimer: ReturnType<typeof setTimeout> | undefined
  let privacyActive = false

  function safeInsetPx(name: string): number {
    const raw = getComputedStyle(document.documentElement).getPropertyValue(name).trim()
    const n = Number.parseFloat(raw)
    return Number.isFinite(n)
      ? n
      : 0
  }

  function readMetrics(): Metrics | null {
    const h = drawer.getBoundingClientRect().height
    if (!h)
      return null
    return {
      height: h,
      viewportH: window.innerHeight,
      safeTop: safeInsetPx('--safe-top'),
      safeBottom: safeInsetPx('--safe-bottom'),
    }
  }

  function clampTop(top: number, m: Metrics): number {
    const min = 8 + m.safeTop
    const max = Math.max(min, m.viewportH - m.height - 8 - m.safeBottom)
    return Math.min(max, Math.max(min, top))
  }

  function setTransform(top: number): void {
    drawer.style.transform = `translate3d(0, ${Math.round(top)}px, 0)`
  }

  function setTop(top: number, m: Metrics): void {
    const clamped = clampTop(top, m)
    setTransform(clamped)
    fraction = Math.min(1, Math.max(0, (clamped + m.height / 2) / m.viewportH))
  }

  function applyPosition(): void {
    if (drag)
      return
    const m = readMetrics()
    if (m)
      setTransform(clampTop(fraction * m.viewportH - m.height / 2, m))
  }

  function setOpen(open: boolean): void {
    const collapsed = !open
    if (drawer.classList.contains('collapsed') === collapsed)
      return
    drawer.classList.toggle('collapsed', collapsed)
    toggle.title = collapsed ? '展开快捷操作' : '收起快捷操作'
    toggle.setAttribute('aria-label', toggle.title)
    toggle.setAttribute('aria-expanded', String(!collapsed))
    if (collapsed)
      actions.disarm()
    else
      actions.arm()
    requestAnimationFrame(applyPosition)
  }

  // 展开后下一次 pointerdown 才给图标绑事件：展开把手那一下的合成 click 落到首按钮时它还无处理器
  let actionController: AbortController | null = null
  const actions = createDeferredActions(() => {
    actionController = new AbortController()
    const signal = actionController.signal
    drawer.querySelectorAll<HTMLButtonElement>('.qa-btn').forEach((btn) => {
      btn.addEventListener('click', (e) => {
        e.stopPropagation()
        const action = btn.dataset.action ?? ''
        if (action !== 'privacy' && action !== 'shutdown')
          return
        if (action === 'shutdown') {
          openShutdownConfirm()
          return
        }
        if (session.sendHostAction(action)) {
          showStatus(privacyActive ? '已发送恢复指令' : '已发送黑屏指令')
          setOpen(false)
        }
        else {
          showStatus('连接未就绪')
        }
      }, { signal })
    })
  }, () => {
    actionController?.abort()
    actionController = null
  })

  function showStatus(text: string): void {
    status.textContent = text
    status.classList.add('show')
    if (statusTimer)
      clearTimeout(statusTimer)
    statusTimer = setTimeout(() => status.classList.remove('show'), 2200)
  }

  function setPrivacyActive(active: boolean): void {
    privacyActive = active
    privacyBtn.classList.toggle('on', active)
    privacyBtn.setAttribute('aria-pressed', String(active))
    privacyBtn.title = active ? '退出黑屏' : '一键黑屏'
    privacyBtn.setAttribute('aria-label', privacyBtn.title)
  }

  window.addEventListener('quick-actions:privacy-state', (e) => {
    const detail = (e as CustomEvent<{ active?: boolean }>).detail
    if (typeof detail?.active === 'boolean')
      setPrivacyActive(detail.active)
  })

  toggle.addEventListener('pointerdown', (e) => {
    if (drag)
      return
    e.preventDefault()
    e.stopPropagation()
    const m = readMetrics()
    if (!m)
      return
    drag = {
      pointerId: e.pointerId,
      startY: e.clientY,
      lastY: e.clientY,
      startTop: drawer.getBoundingClientRect().top,
      moved: false,
      metrics: m,
    }
    try {
      toggle.setPointerCapture(e.pointerId)
    }
    catch {
      // ignore
    }
  })

  toggle.addEventListener('pointermove', (e) => {
    if (!drag || drag.pointerId !== e.pointerId)
      return
    const coalesced = typeof e.getCoalescedEvents === 'function'
      ? e.getCoalescedEvents()
      : []
    const y = coalesced.length
      ? coalesced[coalesced.length - 1].clientY
      : e.clientY
    drag.lastY = y
    if (!drag.moved && Math.abs(y - drag.startY) < DRAG_PX)
      return
    drag.moved = true
    if (!dragRaf) {
      dragRaf = requestAnimationFrame(() => {
        dragRaf = 0
        if (!drag)
          return
        setTop(drag.startTop + (drag.lastY - drag.startY), drag.metrics)
      })
    }
    e.preventDefault()
  })

  const endDrag = (e: PointerEvent, cancelled: boolean): void => {
    if (!drag || drag.pointerId !== e.pointerId)
      return
    if (dragRaf) {
      cancelAnimationFrame(dragRaf)
      dragRaf = 0
      setTop(drag.startTop + (drag.lastY - drag.startY), drag.metrics)
    }
    const moved = drag.moved
    drag = null
    try {
      toggle.releasePointerCapture(e.pointerId)
    }
    catch {
      // ignore
    }
    if (moved) {
      try {
        localStorage.setItem(POSITION_KEY, fraction.toFixed(4))
      }
      catch {
        // ignore
      }
      return
    }
    if (!cancelled)
      setOpen(drawer.classList.contains('collapsed'))
  }
  toggle.addEventListener('pointerup', e => endDrag(e, false))
  toggle.addEventListener('pointercancel', e => endDrag(e, true))
  toggle.addEventListener('lostpointercapture', (e) => {
    if (drag)
      endDrag(e, true)
  })

  cancelBtn.addEventListener('click', closeShutdownConfirm)
  confirmBtn.addEventListener('click', () => {
    closeShutdownConfirm()
    if (session.sendHostAction('shutdown')) {
      showStatus('已发送关机指令')
      setOpen(false)
    }
    else {
      showStatus('连接未就绪')
    }
  })
  confirm.addEventListener('click', (e) => {
    if (e.target === confirm)
      closeShutdownConfirm()
  })
  window.addEventListener('keydown', (e) => {
    if (e.key !== 'Escape' || !confirmOpen)
      return
    e.preventDefault()
    e.stopPropagation()
    closeShutdownConfirm()
  })

  window.addEventListener('resize', applyPosition)
  new MutationObserver(() => {
    if (!document.body.classList.contains('state-streaming')) {
      setOpen(false)
      closeShutdownConfirm()
    }
  }).observe(document.body, {
    attributes: true,
    attributeFilter: ['class'],
  })
}
