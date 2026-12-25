/**
 * 手机端键盘输入面板 + 右侧可收起工具栏：
 * - 右侧竖排工具栏：退格（专门删除对方输入框里的字，长按连续删）、键盘图标（展开 / 收起输入面板）、
 *   收起把手（工具栏本身可收成右边缘把手）。
 * - 输入框唤起手机系统输入法（中文 / 英文切换、候选词、长按退格都交给系统输入法），
 *   文本框随内容自动长高，完整预览当前要发送的全部文字。
 * - 面板里只保留文本框和下方一排（状态提示 + 收起 + 发送），输入框上方不放其他操作。
 * - 点「发送」优先走被控端直接键入：被控端在 ctrl 报 `input-caps.text` 时把整段文字经
 *   `ppdesk-type-text` 交给 viewer.js 发 `{t:'type', text}`（按 Unicode 逐字注入，不依赖剪贴板，
 *   锁屏 / 密码框不能粘贴时也能输入）；旧版被控端没有该能力时回退原流程：写系统剪贴板，
 *   由 bridge 的剪贴板读取事件确认 viewer.js 已把 `clip` 发往被控端，再在当前指针位置发 Ctrl+V 粘贴。
 */

const CLIP_READ_TIMEOUT_MS = 1500
// 被控端收到 clip 后在 spawn_blocking 里写系统剪贴板，留一点时间再发 Ctrl+V
const PASTE_DELAY_MS = 320
const REPEAT_DELAY_MS = 420
const REPEAT_INTERVAL_MS = 70
const MAX_TYPE_CHARS = 4096
const RAIL_Y_KEY = 'desk-web.sideRailY'
const RAIL_DRAG_PX = 6

function fireKey(type: 'keydown' | 'keyup', code: string, key: string): void {
  window.dispatchEvent(new KeyboardEvent(type, {
    code,
    key,
    bubbles: true,
    cancelable: true,
  }))
}

function tapRemoteKey(code: string): void {
  fireKey('keydown', code, code)
  fireKey('keyup', code, code)
}

interface BridgeApi {
  writeClipboard?: (text: string) => Promise<void>
  hostCaps?: { text?: boolean }
}

export function installVirtualKeyboard(): void {
  if (!('ontouchstart' in window) || document.getElementById('osk'))
    return

  const rail = document.createElement('div')
  rail.id = 'side-toolbar'
  rail.innerHTML = [
    '<button type="button" id="btn-backspace" class="side-btn" title="删除对方输入框里的字（长按连续删除）" aria-label="删除对方输入框里的字">',
    '<svg viewBox="0 0 24 24"><path d="M21 5H9l-6 7 6 7h12a1 1 0 001-1V6a1 1 0 00-1-1z"/><path d="M12 9l5 5M17 9l-5 5"/></svg>',
    '</button>',
    '<button type="button" id="btn-osk" class="side-btn" title="打开键盘输入" aria-label="打开键盘输入">',
    '<svg viewBox="0 0 24 24"><rect x="3" y="6" width="18" height="12" rx="2"/><path d="M7 10h.01M11 10h.01M15 10h.01M7 14h10"/></svg>',
    '</button>',
    '<button type="button" id="side-toolbar-toggle" class="side-btn side-toggle" title="收起右侧工具栏" aria-label="收起右侧工具栏" aria-expanded="true">',
    '<svg class="chev" viewBox="0 0 24 24"><path d="M9 6l6 6-6 6"/></svg>',
    '</button>',
  ].join('')
  document.body.appendChild(rail)
  rail.addEventListener('mousedown', e => e.preventDefault())

  const btn = document.getElementById('btn-osk') as HTMLButtonElement
  const backBtn = document.getElementById('btn-backspace') as HTMLButtonElement
  const railToggle = document.getElementById('side-toolbar-toggle') as HTMLButtonElement

  const panel = document.createElement('div')
  panel.id = 'osk'
  panel.setAttribute('role', 'group')
  panel.setAttribute('aria-label', '键盘输入')
  panel.innerHTML = [
    '<span class="osk-grip" aria-hidden="true"></span>',
    '<textarea id="osk-input" rows="1" placeholder="输入文字，发送到对方输入框" autocomplete="off" autocapitalize="off" spellcheck="false"></textarea>',
    '<div class="osk-bottom">',
    '<span id="osk-status" role="status"></span>',
    '<button type="button" id="osk-hide">收起</button>',
    '<button type="button" id="osk-send" class="primary">发送</button>',
    '</div>',
  ].join('')
  document.body.appendChild(panel)

  const input = document.getElementById('osk-input') as HTMLTextAreaElement
  const statusEl = document.getElementById('osk-status') as HTMLElement
  const hideBtn = document.getElementById('osk-hide') as HTMLButtonElement
  const sendBtn = document.getElementById('osk-send') as HTMLButtonElement

  let open = false
  let sending = false
  let pasteArmed = false
  let expectedText = ''
  let statusTimer = 0
  let clipTimer = 0
  let pasteTimer = 0
  let backspaceHold = 0
  let backspaceRepeat = 0
  let railFraction = 0.5
  try {
    const saved = Number(localStorage.getItem(RAIL_Y_KEY))
    if (Number.isFinite(saved) && saved > 0 && saved < 1)
      railFraction = saved
  }
  catch {
    // ignore
  }
  let railDrag: { pointerId: number, startY: number, startTop: number, moved: boolean } | null = null
  // 展开 / 收起右侧工具栏后，这次点击可能落在刚挪到手指下的键盘按钮上：短时间内吞掉这次 click
  let suppressRailClickUntil = 0

  const streaming = (): boolean => document.body.classList.contains('state-streaming')

  function setStatus(text: string): void {
    statusEl.textContent = text
    window.clearTimeout(statusTimer)
    if (text) {
      statusTimer = window.setTimeout(() => {
        statusEl.textContent = ''
      }, 2600)
    }
  }

  function autoGrow(): void {
    input.style.height = 'auto'
    const max = Math.max(64, Math.min(Math.round(window.innerHeight * 0.42), 220))
    input.style.height = `${Math.min(input.scrollHeight, max)}px`
  }

  function fireCtrlV(): void {
    fireKey('keydown', 'ControlLeft', 'Control')
    fireKey('keydown', 'KeyV', 'v')
    fireKey('keyup', 'KeyV', 'v')
    fireKey('keyup', 'ControlLeft', 'Control')
  }

  function stopBackspace(): void {
    window.clearTimeout(backspaceHold)
    window.clearInterval(backspaceRepeat)
    backspaceHold = 0
    backspaceRepeat = 0
    backBtn.classList.remove('active')
  }

  function setOpen(v: boolean): void {
    if (open === v)
      return
    open = v
    document.body.classList.toggle('osk-open', open)
    btn.classList.toggle('active', open)
    btn.title = open ? '收起键盘输入' : '打开键盘输入'
    window.clearTimeout(statusTimer)
    if (open) {
      setStatus('')
      autoGrow()
      input.focus({ preventScroll: true })
    }
    else {
      input.blur()
      setStatus('')
      pasteArmed = false
      sending = false
      window.clearTimeout(clipTimer)
      window.clearTimeout(pasteTimer)
      stopBackspace()
    }
  }

  function sendToRemote(): void {
    if (sending)
      return
    const text = input.value
    if (!text) {
      input.focus({ preventScroll: true })
      return
    }
    if (!streaming()) {
      setStatus('未连接')
      return
    }
    const bridge = (window as unknown as { ppdesk?: BridgeApi }).ppdesk
    if (bridge?.hostCaps?.text) {
      if (text.length > MAX_TYPE_CHARS) {
        setStatus('文字过长')
        return
      }
      const detail = { text, ok: false }
      window.dispatchEvent(new CustomEvent<{ text: string, ok: boolean }>('ppdesk-type-text', { detail }))
      if (!detail.ok) {
        setStatus('发送失败，请重试')
        return
      }
      input.value = ''
      autoGrow()
      setStatus('已发送')
      return
    }
    const clipBtn = document.getElementById('btn-clip')
    if (clipBtn && !clipBtn.classList.contains('on')) {
      setStatus('请先开启剪贴板同步')
      return
    }
    if (!bridge || typeof bridge.writeClipboard !== 'function') {
      setStatus('桥接不可用')
      return
    }
    sending = true
    pasteArmed = true
    expectedText = text
    setStatus('发送中…')
    Promise.resolve(bridge.writeClipboard(text)).then(() => {
      if (!pasteArmed)
        return
      // 合成失焦 / 回焦：触发 viewer.js onFocusClip → syncClipboardToPeer 把 clip 发给被控端
      window.dispatchEvent(new Event('blur'))
      window.dispatchEvent(new Event('focus'))
      window.clearTimeout(clipTimer)
      clipTimer = window.setTimeout(() => {
        if (!pasteArmed)
          return
        pasteArmed = false
        sending = false
        setStatus('发送超时，请重试')
      }, CLIP_READ_TIMEOUT_MS)
    }).catch(() => {
      pasteArmed = false
      sending = false
      setStatus('写入剪贴板失败')
    })
  }

  window.addEventListener('desk-web:clipboard-read', (e) => {
    if (!pasteArmed)
      return
    const detail = (e as CustomEvent<{ ok?: boolean, text?: string }>).detail || {}
    pasteArmed = false
    window.clearTimeout(clipTimer)
    if (!detail.ok || (typeof detail.text === 'string' && detail.text !== expectedText)) {
      sending = false
      setStatus(detail.ok ? '剪贴板内容不一致，请重试' : '读取剪贴板失败')
      return
    }
    window.clearTimeout(pasteTimer)
    pasteTimer = window.setTimeout(() => {
      pasteTimer = 0
      if (streaming())
        fireCtrlV()
      sending = false
      input.value = ''
      autoGrow()
      setStatus('已发送')
    }, PASTE_DELAY_MS)
  })

  function safeInsetPx(name: string): number {
    const raw = getComputedStyle(document.documentElement).getPropertyValue(name).trim()
    const v = Number.parseFloat(raw)
    return Number.isFinite(v)
      ? v
      : 0
  }

  function clampRailTop(top: number): number {
    const h = rail.getBoundingClientRect().height
    const min = 8 + safeInsetPx('--safe-top')
    const max = Math.max(min, window.innerHeight - h - 8 - safeInsetPx('--safe-bottom'))
    return Math.min(max, Math.max(min, top))
  }

  function setRailTop(top: number): void {
    const h = rail.getBoundingClientRect().height
    if (!h)
      return
    const clamped = clampRailTop(top)
    rail.style.top = `${Math.round(clamped)}px`
    rail.style.transform = 'none'
    railFraction = Math.min(1, Math.max(0, (clamped + h / 2) / window.innerHeight))
  }

  /** 按保存的纵向比例（0..1，中心点）摆好工具栏；收起 / 展开 / 转屏后都调一次 */
  function applyRailPosition(): void {
    if (railDrag)
      return
    const h = rail.getBoundingClientRect().height
    if (!h)
      return
    const top = clampRailTop(railFraction * window.innerHeight - h / 2)
    rail.style.top = `${Math.round(top)}px`
    rail.style.transform = 'none'
  }

  function saveRailPosition(): void {
    try {
      localStorage.setItem(RAIL_Y_KEY, railFraction.toFixed(4))
    }
    catch {
      // ignore
    }
  }

  function setRailCollapsed(v: boolean): void {
    if (rail.classList.contains('collapsed') === v)
      return
    rail.classList.toggle('collapsed', v)
    railToggle.title = v ? '展开右侧工具栏' : '收起右侧工具栏'
    railToggle.setAttribute('aria-label', railToggle.title)
    railToggle.setAttribute('aria-expanded', String(!v))
    requestAnimationFrame(applyRailPosition)
  }

  function toggleRail(): void {
    setRailCollapsed(!rail.classList.contains('collapsed'))
  }

  window.addEventListener('resize', () => {
    if (open)
      autoGrow()
    applyRailPosition()
  })

  btn.addEventListener('click', (e) => {
    e.preventDefault()
    e.stopPropagation()
    const next = !open
    setOpen(next)
    if (next)
      setRailCollapsed(true)
  })
  // 收起把手：点一下展开 / 收起；按住上下拖可把工具栏挪到右侧任意高度（位置按纵向比例记住）
  railToggle.addEventListener('pointerdown', (e) => {
    if (railDrag)
      return
    e.preventDefault()
    e.stopPropagation()
    railDrag = {
      pointerId: e.pointerId,
      startY: e.clientY,
      startTop: rail.getBoundingClientRect().top,
      moved: false,
    }
    try {
      railToggle.setPointerCapture(e.pointerId)
    }
    catch {
      // ignore
    }
  })
  railToggle.addEventListener('pointermove', (e) => {
    if (!railDrag || railDrag.pointerId !== e.pointerId)
      return
    const dy = e.clientY - railDrag.startY
    if (!railDrag.moved && Math.abs(dy) < RAIL_DRAG_PX)
      return
    railDrag.moved = true
    setRailTop(railDrag.startTop + dy)
    e.preventDefault()
  })
  const endRailDrag = (e: PointerEvent, cancelled: boolean): void => {
    if (!railDrag || railDrag.pointerId !== e.pointerId)
      return
    const moved = railDrag.moved
    railDrag = null
    try {
      railToggle.releasePointerCapture(e.pointerId)
    }
    catch {
      // ignore
    }
    if (moved) {
      saveRailPosition()
      return
    }
    if (!cancelled) {
      suppressRailClickUntil = Date.now() + 250
      window.setTimeout(() => {
        suppressRailClickUntil = 0
      }, 260)
      toggleRail()
    }
  }
  railToggle.addEventListener('pointerup', e => endRailDrag(e, false))
  railToggle.addEventListener('pointercancel', e => endRailDrag(e, true))
  rail.addEventListener('click', (e) => {
    if (Date.now() < suppressRailClickUntil) {
      suppressRailClickUntil = 0
      e.preventDefault()
      e.stopPropagation()
    }
  }, true)
  if ('ResizeObserver' in window) {
    new ResizeObserver(() => applyRailPosition()).observe(rail)
  }
  applyRailPosition()

  function bindPress(el: HTMLElement, fn: () => void): void {
    el.addEventListener('pointerdown', (e) => {
      e.preventDefault()
      e.stopPropagation()
      fn()
    })
  }

  backBtn.addEventListener('pointerdown', (e) => {
    e.preventDefault()
    e.stopPropagation()
    stopBackspace()
    backBtn.classList.add('active')
    if (streaming())
      tapRemoteKey('Backspace')
    backspaceHold = window.setTimeout(() => {
      backspaceHold = 0
      backspaceRepeat = window.setInterval(tapRemoteKey, REPEAT_INTERVAL_MS, 'Backspace')
    }, REPEAT_DELAY_MS)
  })
  window.addEventListener('pointerup', stopBackspace, true)
  window.addEventListener('pointercancel', stopBackspace, true)
  window.addEventListener('blur', stopBackspace)

  bindPress(hideBtn, () => setOpen(false))
  bindPress(sendBtn, sendToRemote)

  input.addEventListener('input', () => {
    autoGrow()
    setStatus('')
  })

  new MutationObserver(() => {
    if (open && !streaming())
      setOpen(false)
  }).observe(document.body, {
    attributes: true,
    attributeFilter: ['class'],
  })
}
