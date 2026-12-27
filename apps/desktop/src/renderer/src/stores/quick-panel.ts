import type { HomeCardId, QuickPanelRows } from '@workbench/appearance'
import { CARD_HEIGHT_MIN, cardSurfaceAlpha, clampQuickPanelWidth, clampRowHeight, mergeQuickPanelOrder, quickPanelLayout, sanitizeQuickPanelCards, sanitizeQuickPanelOrder, sanitizeQuickPanelRows } from '@workbench/appearance'
/**
 * 快捷面板（docs/modules/quick-panel.md）：主窗口侧的开关协调 + 面板窗口内的界面状态。
 *
 * 面板是**独立的置顶小窗**（Rust 侧 `quick-panel` 窗口），与主窗口互不影响：
 * - 主窗口这一份 store 负责热键开 / 关：算好面板宽高后叫 Rust 显示 / 收起独立窗口；
 * - 面板窗口里也有一份同源 store：`layout` / `width` 供界面用，`enterPanel` / `leavePanel`
 *   由 Rust 的显示 / 收起事件驱动，`closePanel` 经工作台 RPC 让主窗口收起面板。
 */
import { defineStore } from 'pinia'
import { computed, ref, watch } from 'vue'
import { notifyError } from '@/notify'
import { setQuickPanelHostOpen } from '@/workbench/quick-panel-host'
import { useSettingsStore } from './settings'

export const useQuickPanelStore = defineStore('quick-panel', () => {
  const settings = useSettingsStore()

  /** 面板是否在显示（主窗口用它对热键做开 / 关切换；面板窗口由 enterPanel / leavePanel 维护） */
  const open = ref(false)
  /** 主窗口持有的「面板开着」标记（只有主窗口 openPanel 成功才置真；布局变化同步用它判据） */
  const hostOpen = ref(false)
  /** 面板窗口的收起态（滑出期间不再接指针） */
  const closing = ref(false)
  /** 面板宽度（逻辑像素） */
  const width = ref(clampQuickPanelWidth(settings.settings.quickPanelWidth))

  watch(
    () => settings.settings.quickPanelWidth,
    (value) => {
      width.value = clampQuickPanelWidth(value)
    },
  )

  /** 十块卡片的完整排列顺序（隐藏的也留着位置，再显示回到原处） */
  const order = computed<HomeCardId[]>(() =>
    sanitizeQuickPanelOrder(settings.settings.quickPanelOrder),
  )

  /** 显示的卡片：只认首页十块里的、至少留一块，按拖动后的顺序排（收敛在 @workbench/appearance 的 quick-panel.ts） */
  const cards = computed<HomeCardId[]>(() => {
    const visible = new Set(sanitizeQuickPanelCards(settings.settings.quickPanelCards))
    return order.value.filter(id => visible.has(id))
  })

  /** 卡片高度配置（固定 / 自适应） */
  const rows = computed<QuickPanelRows>(() =>
    sanitizeQuickPanelRows(settings.settings.quickPanelRows),
  )

  /**
   * 拖行下缘期间的临时行高：只活在面板窗口这一侧，松手才落盘。
   * 拖动时窗口高度要跟着内容走，所以预览直接参与 `layout`。
   */
  const previewRows = ref<QuickPanelRows | null>(null)

  const effectiveRows = computed<QuickPanelRows>(() => previewRows.value ?? rows.value)

  /** 单列堆叠布局（每块卡片一行；固定按像素、自适应按卡片下限，见 quickPanelLayout） */
  const layout = computed(() =>
    quickPanelLayout(cards.value, effectiveRows.value, settings.cardGap),
  )

  /** 卡片底色浓度与主窗口一致（token 变量由 App.vue 写在 .app 上，独立窗口面板自己带） */
  const cardAlpha = computed(() => String(cardSurfaceAlpha(settings.cardOpacity)))

  // 面板开着时主窗口设置里改了宽度 / 卡片清单 / 间距 / 行高：按新尺寸同步独立窗口（保持当前左缘，不跳）
  watch(
    [
      () => width.value,
      () => layout.value.height,
      () => layout.value.fill,
    ],
    () => {
      if (hostOpen.value)
        void window.workbench.resizeQuickPanel(width.value, layout.value.height, layout.value.fill)
    },
  )

  /** 连续触发的窗口尺寸同步（拖行高时每帧都在变）：上一次回包前的新值只留最后一个 */
  let syncingSize = false
  let syncSizeAgain = false

  async function syncWindowSize(): Promise<void> {
    if (syncingSize) {
      syncSizeAgain = true
      return
    }
    syncingSize = true
    try {
      do {
        syncSizeAgain = false
        const result = await window.workbench.resizeQuickPanel(
          width.value,
          layout.value.height,
          layout.value.fill,
        )
        if (!result.ok) {
          notifyError(result.error ?? '调整快捷面板尺寸失败')
          break
        }
      } while (syncSizeAgain)
    }
    finally {
      syncingSize = false
    }
  }

  let opening = false

  /** 主窗口：热键呼出（Rust 建 / 复用独立面板窗、滑入；不碰主窗口） */
  async function openPanel(): Promise<void> {
    if (open.value || opening || closing.value)
      return
    opening = true
    setQuickPanelHostOpen(true)
    try {
      const result = await window.workbench.openQuickPanel(
        width.value,
        layout.value.height,
        layout.value.fill,
      )
      if (!result.ok) {
        setQuickPanelHostOpen(false)
        notifyError(result.error ?? '打开快捷面板失败')
        return
      }
      open.value = true
      hostOpen.value = true
    }
    finally {
      opening = false
    }
  }

  /** 收起当前面板（主窗口热键 / 面板内 Esc 或关闭按钮都走这条；经 Rust 滑出后隐藏） */
  async function closePanel(): Promise<void> {
    if (!open.value || closing.value)
      return
    closing.value = true
    previewRows.value = null
    try {
      const result = await window.workbench.closeQuickPanel()
      if (!result.ok) {
        notifyError(result.error ?? '收起快捷面板失败')
        return
      }
      open.value = false
    }
    finally {
      closing.value = false
      hostOpen.value = false
      setQuickPanelHostOpen(false)
    }
  }

  function togglePanel(): void {
    if (open.value)
      void closePanel()
    else
      void openPanel()
  }

  /** 面板窗口：Rust 通知要显示（刷新数据、清掉上次的收起态） */
  function enterPanel(): void {
    open.value = true
    closing.value = false
    previewRows.value = null
  }

  /** 面板窗口：Rust 通知要收起（标记收起态，窗口滑出） */
  function leavePanel(): void {
    closing.value = true
    previewRows.value = null
  }

  /** Rust 侧收起后通知主窗口：复位开关状态（含面板内 Alt+F4 等） */
  function handleHostClosed(): void {
    closing.value = false
    open.value = false
    hostOpen.value = false
    previewRows.value = null
    setQuickPanelHostOpen(false)
  }

  /** 拖边缘松手：以 Rust 返回的最终客户区宽度更新本地并落盘（经 RPC 让主窗口的 settings store 同步） */
  async function applyDraggedWidth(finalWidth: number): Promise<void> {
    const clamped = clampQuickPanelWidth(finalWidth)
    const changed = clamped !== settings.settings.quickPanelWidth
    width.value = clamped
    if (changed)
      await settings.updateSettings({ quickPanelWidth: clamped })
  }

  /**
   * 拖动某一行下缘时预览高度（只改本地，并同步拖窗高）；
   * 松手由调用方走 `commitRows` 落盘，Esc / 取消走 `cancelPreview` 回原值。
   */
  function previewRowHeight(id: HomeCardId, height: number): void {
    const next = sanitizeQuickPanelRows({
      ...effectiveRows.value,
      [id]: {
        mode: 'fixed',
        height: clampRowHeight(height, CARD_HEIGHT_MIN[id]),
      },
    })
    previewRows.value = next
    if (open.value)
      void syncWindowSize()
  }

  function cancelPreview(): void {
    if (!previewRows.value)
      return
    previewRows.value = null
    if (open.value)
      void syncWindowSize()
  }

  /** 落盘当前预览的行高（成功后 settings 同步回来，预览一并清掉） */
  async function commitRows(): Promise<void> {
    const pending = previewRows.value
    if (!pending)
      return
    const ok = await settings.updateSettings({ quickPanelRows: pending })
    previewRows.value = null
    if (!ok && open.value)
      void syncWindowSize()
  }

  /** 拖动换序收手：把可见卡片的新顺序并回完整顺序，隐藏卡片位置不动 */
  async function reorderCards(visibleOrder: HomeCardId[]): Promise<void> {
    const next = mergeQuickPanelOrder(order.value, visibleOrder)
    await settings.updateSettings({ quickPanelOrder: next })
  }

  /** 切换某一块卡片的高度模式（固定 / 自适应）；切换前后固定高度值留着，切回固定用原值 */
  async function toggleRowMode(id: HomeCardId): Promise<void> {
    const current = effectiveRows.value[id]
    const next = sanitizeQuickPanelRows({
      ...effectiveRows.value,
      [id]: {
        mode: current.mode === 'flex'
          ? 'fixed'
          : 'flex',
        height: current.height,
      },
    })
    previewRows.value = null
    await settings.updateSettings({ quickPanelRows: next })
  }

  return {
    open,
    closing,
    width,
    cards,
    order,
    rows,
    layout,
    cardAlpha,
    openPanel,
    closePanel,
    togglePanel,
    enterPanel,
    leavePanel,
    handleHostClosed,
    applyDraggedWidth,
    previewRowHeight,
    cancelPreview,
    commitRows,
    toggleRowMode,
    reorderCards,
    syncWindowSize,
  }
})
