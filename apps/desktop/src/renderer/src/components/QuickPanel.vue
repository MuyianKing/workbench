<script setup lang="ts">
import type { HomeCardId, QuickPanelRow, QuickPanelRows } from '@workbench/appearance'
import type { CSSProperties } from 'vue'
import { Close, EditPen, Refresh, Select } from '@element-plus/icons-vue'
/**
 * 快捷面板本体：独立置顶窗口（quick-panel.html）里画的就是这一块（见 docs/modules/quick-panel.md）。
 *
 * 与首页共用同一批卡片（components/home-cards.ts），按设置里的 quickPanelCards 勾选结果、
 * **固定单列、从上往下排（一行只放一块卡片）**，布局由 quickPanelLayout 算好
 * （packages/appearance/src/quick-panel.ts），这里只管照行画、拖边缘改宽与编辑行高。
 * 每行有自己的高度模式（固定像素 / 自适应）：编辑态切「固定 / 自适应」、拖下缘改固定高度；
 * 有自适应行时窗口由 Rust 撑满工作区可用高度，自适应行平分剩余空间；全是固定行时窗口贴合内容。
 * 卡片各自在行内自己滚；内容超过工作区时外层滚动。
 */
import {
  clampQuickPanelWidth,
  DEFAULT_QUICK_PANEL_CARDS,
  HOME_CARD_LABELS,
  QUICK_PANEL_HEADER_H,
  QUICK_PANEL_PADDING,
  QUICK_PANEL_WIDTH_DEFAULT,
  resizeRowHeight,
  sanitizeQuickPanelCards,
  sanitizeQuickPanelOrder,
  sanitizeQuickPanelRows,
} from '@workbench/appearance'
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import { HOME_CARD_COMPONENTS } from '@/components/home-cards'
import { startPointerDrag } from '@/composables/use-pointer-drag'
import { confirmAction, notifyError } from '@/notify'
import { useQuickPanelStore } from '@/stores/quick-panel'
import { useSettingsStore } from '@/stores/settings'

const quick = useQuickPanelStore()
const settings = useSettingsStore()

const gap = computed(() => settings.cardGap)

const rootStyle = computed(() => ({
  '--quick-header-h': `${QUICK_PANEL_HEADER_H}px`,
  '--quick-pad': `${QUICK_PANEL_PADDING}px`,
  '--quick-gap': `${gap.value}px`,
  '--card-alpha': quick.cardAlpha,
}))

/** 正在拖边缘改宽度（Esc 在这段时间里是「放弃拖动」，不是收起面板） */
const dragging = ref(false)
/** 正在拖某一行下缘改高度 */
const rowDragging = ref<QuickPanelRow['card'] | null>(null)
/** 编辑态：显示行高模式药丸与下缘把手，卡片内容不接指针 */
const editing = ref(false)

/** 进入编辑态时拍下的快捷面板配置，供「取消当次更改」整份退回 */
interface PanelConfigSnapshot {
  quickPanelRows: QuickPanelRows
  quickPanelOrder: HomeCardId[]
  quickPanelWidth: number
  quickPanelCards: HomeCardId[]
}

let editSnapshot: PanelConfigSnapshot | null = null

function snapshotPanelConfig(): PanelConfigSnapshot {
  const current = settings.settings
  return {
    quickPanelRows: sanitizeQuickPanelRows(current.quickPanelRows),
    quickPanelOrder: sanitizeQuickPanelOrder(current.quickPanelOrder),
    quickPanelWidth: clampQuickPanelWidth(current.quickPanelWidth),
    quickPanelCards: sanitizeQuickPanelCards(current.quickPanelCards),
  }
}

const bodyEl = ref<HTMLElement | null>(null)

/** 正在拖卡片换序：卡片 id、指针位置 / 抓取偏移 / 卡片尺寸，以及拖动中的顺序预览 */
const dragCard = ref<HomeCardId | null>(null)
const dragPoint = ref<{ x: number, y: number } | null>(null)
const dragOffset = ref({ x: 0, y: 0 })
const dragSize = ref({ width: 0, height: 0 })
const dragOrder = ref<HomeCardId[] | null>(null)

let cancelRowDrag: (() => void) | null = null
let cancelCardDrag: (() => void) | null = null

const DRAG_THRESHOLD = 4

function cellStyle(row: QuickPanelRow): CSSProperties {
  if (dragCard.value === row.card && dragPoint.value) {
    return {
      position: 'fixed',
      left: `${dragPoint.value.x - dragOffset.value.x}px`,
      top: `${dragPoint.value.y - dragOffset.value.y}px`,
      width: `${dragSize.value.width}px`,
      height: `${dragSize.value.height}px`,
      flex: 'none',
      zIndex: 200,
    }
  }
  return row.mode === 'flex'
    ? { flex: '1 1 0', minHeight: `${row.min}px`, height: 'auto' }
    : { flex: `0 0 ${row.height}px`, minHeight: `${row.min}px`, height: `${row.height}px` }
}

/** 拖动换序时的行顺序：没有拖动就用 store 算好的顺序，拖动中用本地预览 */
const displayRows = computed<QuickPanelRow[]>(() => {
  const order = dragOrder.value
  if (!order)
    return quick.layout.rows
  const byCard = new Map(quick.layout.rows.map(row => [row.card, row]))
  return order
    .map(id => byCard.get(id))
    .filter((row): row is QuickPanelRow => !!row)
})

function startEdit(): void {
  editSnapshot = snapshotPanelConfig()
  editing.value = true
}

function endEdit(): void {
  if (rowDragging.value || cancelCardDrag)
    return
  editing.value = false
  editSnapshot = null
}

/** 取消本次编辑里改过的卡片清单 / 顺序 / 行高 / 宽度，并退出编辑态 */
async function cancelEdit(): Promise<void> {
  if (rowDragging.value || cancelCardDrag)
    return
  const snapshot = editSnapshot
  if (!snapshot) {
    editing.value = false
    return
  }
  quick.cancelPreview()
  const ok = await settings.updateSettings({ ...snapshot })
  if (!ok)
    return
  editing.value = false
  editSnapshot = null
}

/** 恢复快捷面板默认配置（卡片清单 / 顺序 / 行高 / 宽度）；留在编辑态，可继续调或取消 */
async function resetPanelConfig(): Promise<void> {
  if (rowDragging.value || cancelCardDrag)
    return
  const ok = await confirmAction(
    '卡片清单、顺序、各行高度与面板宽度都会回到默认配置，本次编辑里的改动会被覆盖。',
    '恢复默认配置？',
    { confirmButtonText: '恢复默认' },
  )
  if (!ok)
    return
  quick.cancelPreview()
  await settings.updateSettings({
    quickPanelRows: sanitizeQuickPanelRows(undefined),
    quickPanelOrder: sanitizeQuickPanelOrder(undefined),
    quickPanelWidth: QUICK_PANEL_WIDTH_DEFAULT,
    quickPanelCards: [...DEFAULT_QUICK_PANEL_CARDS],
  })
}

/** Esc：拖动中交给对应拖拽循环去取消；编辑态退出编辑；平时收起面板 */
function onKeydown(event: KeyboardEvent): void {
  if (event.key !== 'Escape')
    return
  if (dragging.value || rowDragging.value || dragCard.value || cancelCardDrag)
    return
  event.preventDefault()
  if (editing.value) {
    endEdit()
    return
  }
  quick.closePanel()
}

/**
 * 拖左右边缘改宽度：pointerdown 后由 Rust 的 worker 线程按光标位移直接搬窗口
 * （不再逐帧 JS↔IPC 往返，拖动顺滑），回包才拿到最终宽度。
 * 拖右缘钉左缘、拖左缘钉右缘；Esc 放弃时 Rust 已把窗口退回原宽。
 */
async function onResizePointerDown(event: PointerEvent, handle: 'left' | 'right'): Promise<void> {
  if (event.button !== 0 || dragging.value || quick.closing)
    return
  event.preventDefault()

  dragging.value = true
  document.body.classList.add('is-resizing-quick-panel')
  try {
    const result = await window.workbench.resizeQuickPanelDrag(handle)
    if (!result.ok || !result.data) {
      notifyError(result.error ?? '调整快捷面板宽度失败')
      return
    }
    const drag = result.data
    // Esc 放弃时 Rust 已把窗口退回原宽，宽度没改过本地 store，直接结束
    if (drag.cancelled)
      return
    await quick.applyDraggedWidth(drag.width)
  }
  finally {
    dragging.value = false
    document.body.classList.remove('is-resizing-quick-panel')
  }
}

/**
 * 拖一行下缘改固定高度：过程中只改本地预览并同步窗口高度，松手才落盘；
 * Esc（composable 监听）或系统取消退回拖动前的高度。
 */
function onRowResizeDown(row: QuickPanelRow, event: PointerEvent): void {
  if (!editing.value || row.mode !== 'fixed' || rowDragging.value || quick.closing || event.button !== 0)
    return
  event.preventDefault()

  const startHeight = row.height
  let moved = false
  rowDragging.value = row.card
  cancelRowDrag = startPointerDrag({
    start: { x: event.clientX, y: event.clientY },
    bodyClass: 'is-resizing-quick-row',
    onMove: (moveEvent, start) => {
      moved = true
      quick.previewRowHeight(
        row.card,
        resizeRowHeight(startHeight, moveEvent.clientY - start.y, row.min),
      )
    },
    onEnd: (_last, cancelled) => {
      rowDragging.value = null
      cancelRowDrag = null
      if (!moved || cancelled) {
        quick.cancelPreview()
        return
      }
      void quick.commitRows()
    },
  })
}

/**
 * 编辑态拖卡片换序：超过阈值后把卡片固定成浮层跟手，按其它卡片原来的中线位置算插入位，
 * 本地实时换序（占位虚线跟着走）；松手把可见卡片的新顺序并回完整顺序落盘，Esc 放弃。
 */
function onCardPointerDown(row: QuickPanelRow, event: PointerEvent): void {
  if (!editing.value || event.button !== 0 || quick.closing || rowDragging.value || dragCard.value || cancelCardDrag || dragOrder.value)
    return
  const target = event.target as HTMLElement | null
  if (target?.closest('.quick__mode, .quick__resize'))
    return
  event.preventDefault()

  const cell = event.currentTarget as HTMLElement
  const rect = cell.getBoundingClientRect()
  const start = { x: event.clientX, y: event.clientY }
  const initialOrder = quick.layout.rows.map(item => item.card)
  const otherCenters = [
    ...(bodyEl.value?.querySelectorAll<HTMLElement>('.quick__cell') ?? []),
  ]
    .filter(el => el.dataset.quickCard !== row.card)
    .map((el) => {
      const box = el.getBoundingClientRect()
      return box.top + box.height / 2
    })

  let started = false
  cancelCardDrag = startPointerDrag({
    start,
    bodyClass: 'is-sorting-quick-cards',
    onMove: (moveEvent) => {
      if (!started) {
        if (Math.hypot(moveEvent.clientX - start.x, moveEvent.clientY - start.y) < DRAG_THRESHOLD)
          return
        started = true
        dragCard.value = row.card
        dragOrder.value = [...initialOrder]
        dragOffset.value = { x: start.x - rect.left, y: start.y - rect.top }
        dragSize.value = { width: rect.width, height: rect.height }
      }

      dragPoint.value = { x: moveEvent.clientX, y: moveEvent.clientY }
      const targetIndex = otherCenters.filter(center => moveEvent.clientY > center).length
      const current = dragOrder.value
      if (!current)
        return
      const from = current.indexOf(row.card)
      if (from === targetIndex)
        return
      const next = [...current]
      next.splice(from, 1)
      next.splice(targetIndex, 0, row.card)
      dragOrder.value = next
    },
    onEnd: (_last, cancelled) => {
      cancelCardDrag = null
      const finalOrder = dragOrder.value
      dragCard.value = null
      dragPoint.value = null
      if (!started || cancelled || !finalOrder) {
        dragOrder.value = null
        return
      }
      if (finalOrder.some((id, index) => id !== initialOrder[index])) {
        void quick.reorderCards(finalOrder).finally(() => {
          if (dragOrder.value === finalOrder)
            dragOrder.value = null
        })
        return
      }
      dragOrder.value = null
    },
  })
}

onMounted(() => {
  window.addEventListener('keydown', onKeydown)
})

onBeforeUnmount(() => {
  window.removeEventListener('keydown', onKeydown)
  cancelRowDrag?.()
  cancelRowDrag = null
  cancelCardDrag?.()
  cancelCardDrag = null
})
</script>

<template>
  <div class="quick" :class="{ 'is-closing': quick.closing }" :style="rootStyle">
    <header class="quick__head">
      <span class="quick__title">快捷面板</span>
      <button
        v-if="!editing"
        class="quick__head-btn"
        type="button"
        title="编辑卡片顺序、高度与自适应模式"
        aria-label="编辑布局"
        @click="startEdit"
      >
        <el-icon><EditPen /></el-icon>
      </button>
      <template v-else>
        <button
          class="quick__head-btn"
          type="button"
          title="取消当次更改"
          aria-label="取消当次更改"
          @click="cancelEdit"
        >
          <el-icon><Close /></el-icon>
        </button>
        <button
          class="quick__head-btn"
          type="button"
          title="恢复默认配置"
          aria-label="恢复默认配置"
          @click="resetPanelConfig"
        >
          <el-icon><Refresh /></el-icon>
        </button>
        <button
          class="quick__head-btn is-active"
          type="button"
          title="完成编辑"
          aria-label="完成编辑"
          @click="endEdit"
        >
          <el-icon><Select /></el-icon>
        </button>
      </template>
    </header>

    <div ref="bodyEl" class="quick__body" :class="{ 'is-editing': editing, 'is-dragging': !!dragCard }">
      <template v-for="row in displayRows" :key="row.card">
        <!-- 拖动换序时的占位：高度就是被拖卡片现在的尺寸，浮层卡片跟手 -->
        <div
          v-if="dragCard === row.card"
          class="quick__drop-gap"
          :style="{ height: `${dragSize.height}px` }"
        />

        <div
          class="quick__cell"
          :class="{
            'is-flex': row.mode === 'flex',
            'is-editing': editing,
            'is-floating': dragCard === row.card,
          }"
          :data-quick-card="row.card"
          :style="cellStyle(row)"
          @pointerdown="onCardPointerDown(row, $event)"
        >
          <div class="quick__card">
            <component :is="HOME_CARD_COMPONENTS[row.card]" />
          </div>

          <template v-if="editing">
            <span class="quick__label">{{ HOME_CARD_LABELS[row.card] }}</span>
            <button
              class="quick__mode"
              type="button"
              :title="
                row.mode === 'flex'
                  ? '这一行是自适应高度，点一下改为固定高度'
                  : '这一行是固定高度，点一下改为自适应'
              "
              @click.stop="quick.toggleRowMode(row.card)"
            >
              <template v-if="row.mode === 'flex'">
                自适应
              </template>
              <template v-else>
                {{ row.height }}px
              </template>
            </button>
            <!-- 只有固定高度才需要手动拉高度 -->
            <span
              v-if="row.mode === 'fixed'"
              class="quick__resize"
              title="拖动调整这一行的高度"
              @pointerdown="onRowResizeDown(row, $event)"
            />
          </template>
        </div>
      </template>
    </div>

    <span
      class="quick__edge quick__edge--left"
      title="拖动调整面板宽度"
      aria-hidden="true"
      @pointerdown="onResizePointerDown($event, 'left')"
    />
    <span
      class="quick__edge quick__edge--right"
      title="拖动调整面板宽度"
      aria-hidden="true"
      @pointerdown="onResizePointerDown($event, 'right')"
    />
  </div>
</template>

<style scoped>
.quick {
  position: relative;
  display: flex;
  flex-direction: column;
  height: 100%;
  min-height: 0;
  overflow: hidden;
  border-radius: var(--r-lg);
  background: var(--bg-canvas);
  color: var(--ink);
  animation: quick-in 200ms ease-out both;
}

/*
 * 呼出：原生窗口从鼠标那一侧滑入（Rust animate_rect），内容同时淡入；
 * 收起：窗口向外滑出，内容同步淡出 —— 一起走完再换回主窗口，不突兀跳变。
 */
.quick.is-closing {
  pointer-events: none;
  /* 前 40ms 保持不透明，等窗口滑出去一截再淡出：避免最后阶段只剩一块空画布底色在屏上滑 */
  animation: quick-out 110ms ease-in 40ms both;
}

@keyframes quick-in {
  from {
    opacity: 0;
  }

  to {
    opacity: 1;
  }
}

@keyframes quick-out {
  from {
    opacity: 1;
  }

  to {
    opacity: 0;
  }
}

@media (prefers-reduced-motion: reduce) {
  .quick,
  .quick.is-closing {
    animation: none;
  }
}

.quick__head {
  display: flex;
  align-items: center;
  gap: var(--sp-2);
  height: var(--quick-header-h);
  padding: 0 var(--quick-pad);
  flex-shrink: 0;
}

.quick__title {
  flex: 1 1 auto;
  min-width: 0;
  font-size: var(--fs-meta);
  font-weight: 600;
  color: var(--ink);
}

.quick__head-btn {
  display: inline-flex;
  flex-shrink: 0;
  align-items: center;
  justify-content: center;
  width: 26px;
  height: 26px;
  padding: 0;
  border: 0;
  border-radius: var(--r-sm);
  background: transparent;
  color: var(--ink-2);
  cursor: pointer;
}

.quick__head-btn:hover {
  background: var(--bg-subtle);
  color: var(--ink);
}

/* 编辑中：图标按钮实心，和「在编辑态」这件事一眼对得上 */
.quick__head-btn.is-active {
  background: var(--ink);
  color: var(--ink-inverse);
}

.quick__head-btn.is-active:hover {
  background: var(--ink);
  color: var(--ink-inverse);
}

.quick__body {
  display: flex;
  flex-direction: column;
  gap: var(--quick-gap);
  flex: 1 1 auto;
  min-height: 0;
  padding: 0 var(--quick-pad) var(--quick-pad);
  overflow-y: auto;
}

/* 单列堆叠：一行就这一格（高度 / 自适应由 quickPanelLayout 与 cellStyle 决定） */
.quick__cell {
  position: relative;
  display: flex;
  flex-direction: column;
  flex-shrink: 0;
  min-width: 0;
  min-height: 0;
}

/* 编辑态：行描虚线、卡片可按住拖动换序，内容不接指针（按钮与把手在内容之上） */
.quick__body.is-editing .quick__cell {
  cursor: grab;
  user-select: none;
}

.quick__body.is-editing .quick__cell.is-floating {
  cursor: grabbing;
}

.quick__cell.is-editing {
  outline: 1px dashed var(--border-strong);
  outline-offset: -1px;
  border-radius: var(--r-lg);
}

/* 拖动卡片换序：原位置的占位虚线框与服务底；被拖的那张钉在指针下面 */
.quick__drop-gap {
  flex-shrink: 0;
  border: 1px dashed var(--border-strong);
  border-radius: var(--r-lg);
  background: var(--bg-subtle);
  opacity: 0.45;
}

.quick__cell.is-floating {
  z-index: 200;
  pointer-events: none;
  opacity: 0.94;
  outline: 1px solid var(--ink);
  outline-offset: 0;
  border-radius: var(--r-lg);
  background: var(--bg-canvas);
  box-shadow: 0 14px 34px rgba(17, 21, 27, 0.22);
}

.quick__cell.is-floating .quick__mode,
.quick__cell.is-floating .quick__resize {
  display: none;
}

.quick__body.is-editing .quick__card {
  pointer-events: none;
}

/* 卡片外壳撑满这一格：编辑态的按钮 / 把手是它的兄弟节点，不受这条规则影响 */
.quick__card {
  display: flex;
  flex-direction: column;
  flex: 1 1 auto;
  min-width: 0;
  min-height: 0;
}

/*
 * 卡片根（.panel 等）撑满外壳：固定高度与卡内滚动都交给卡片自己。
 * 这里用 :deep 是因为卡片根节点的 scoped 属性由子组件模板决定，直接选择器打不到。
 */
.quick__card > :deep(*) {
  flex: 1 1 auto;
  height: 100%;
  min-width: 0;
  min-height: 0;
}

/* ---------- 编辑态：行标签 / 高度模式药丸 / 下缘把手 ---------- */

.quick__label {
  position: absolute;
  top: 6px;
  left: 6px;
  z-index: 2;
  padding: 2px 8px;
  border-radius: var(--r-pill);
  background: var(--ink);
  color: var(--ink-inverse);
  font-size: var(--fs-micro);
  line-height: 16px;
  white-space: nowrap;
  pointer-events: none;
}

.quick__mode {
  position: absolute;
  top: 6px;
  right: 6px;
  z-index: 3;
  padding: 2px 8px;
  border: 1px solid var(--border-strong);
  border-radius: var(--r-pill);
  background: var(--bg-surface);
  color: var(--ink-2);
  font-family: var(--font-mono);
  font-size: var(--fs-micro);
  line-height: 16px;
  cursor: pointer;
}

.quick__mode:hover {
  border-color: var(--ink);
  color: var(--ink);
}

/* 自适应时按钮实心，一眼看出这一行在吃剩余高度 */
.quick__cell.is-flex .quick__mode {
  border-color: transparent;
  background: var(--ink);
  color: var(--ink-inverse);
}

.quick__resize {
  position: absolute;
  left: 50%;
  bottom: -4px;
  z-index: 3;
  width: 34px;
  height: 8px;
  transform: translateX(-50%);
  border: 1px solid var(--ink);
  border-radius: var(--r-pill);
  background: var(--bg-surface);
  cursor: ns-resize;
}

.quick__resize:hover {
  background: var(--ink);
}

/* ---------- 左右拖宽热区 ---------- */

.quick__edge {
  position: absolute;
  top: 0;
  bottom: 0;
  z-index: 20;
  width: 10px;
  cursor: ew-resize;
}

.quick__edge--left {
  left: 0;
}

.quick__edge--right {
  right: 0;
}

/* 悬停 / 拖动时在边缘描一道细线，说明这里可以拖（不挡内容：热区只有 10px） */
.quick__edge::after {
  content: '';
  position: absolute;
  top: 50%;
  left: 50%;
  width: 4px;
  height: 36px;
  transform: translate(-50%, -50%);
  border-radius: var(--r-pill);
  background: transparent;
  transition: background 0.15s ease;
}

.quick__edge:hover::after {
  background: var(--border-strong);
}

:global(.is-resizing-quick-panel) {
  cursor: ew-resize;
  user-select: none;
}

:global(.is-resizing-quick-row) {
  cursor: ns-resize;
  user-select: none;
}

:global(.is-sorting-quick-cards),
:global(.is-sorting-quick-cards *) {
  cursor: grabbing !important;
  user-select: none;
}
</style>
