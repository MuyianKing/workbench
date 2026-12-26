/**
 * 快捷面板（见 docs/modules/quick-panel.md）：纯逻辑与口径一处定义。
 *
 * 面板是主窗口临时切出的一块置顶画布，展示首页那十块卡片里用户勾选的部分
 * （`quickPanelCards`，独立于首页的显示开关）。**固定单列、从上往下排，一行只放一块卡片**
 * （不做多列网格，也不随宽度重排）。这里收这几件事：宽度的区间与默认值、卡片清单的收敛、
 * 每块卡片在面板里的高度模式 / 高度（`quickPanelRows`，与首页行同一套 fixed / flex 两种模式）、
 * 以及「单列堆叠算总高」的布局纯函数 —— 渲染层照它画，Rust 照总高 / 填满工作区摆窗口。
 */
import type { CardMode, HomeCardId } from './theme'
import { CARD_HEIGHT_MIN, clampRowHeight, HOME_CARD_IDS, sanitizeCardMode } from './theme'

/** 面板宽度（逻辑像素）的上下限与默认值；设置里填、拖边缘也夹到这个区间 */
export const QUICK_PANEL_WIDTH_MIN = 200
export const QUICK_PANEL_WIDTH_MAX = 1400
export const QUICK_PANEL_WIDTH_DEFAULT = 390

/** 面板左右内边距、标题行高度（px），布局算总高与样式共用这一份 */
export const QUICK_PANEL_PADDING = 12
export const QUICK_PANEL_HEADER_H = 36

/**
 * 每块卡片在面板里的默认固定高度（px）。卡片内部自己滚（与首页行高同一条路），
 * 于是全是固定高度时单列堆叠的总高度是确定的 —— 不用等浏览器量完再改窗口大小，也跟宽度无关。
 * 按当前开发环境的配置固化。
 */
export const QUICK_PANEL_CARD_HEIGHTS: Record<HomeCardId, number> = {
  activity: 188,
  token: 300,
  system: 140,
  recent: 240,
  actions: 210,
  quick: 100,
  commands: 190,
  work: 280,
  news: 340,
  services: 136,
}

/** 面板里一块卡片的高度配置：固定像素或自适应（吃掉面板剩余高度） */
export interface QuickPanelRowConfig {
  mode: CardMode
  /**
   * 固定高度（px）。自适应模式下只留作「切回固定时的那个值」，不直接参与布局
   * （与首页 HomeRow.height 同一个口径）。
   */
  height: number
}

/** 十块卡片在快捷面板里的行高配置（按卡片 id 存，设置落本机数据文件） */
export type QuickPanelRows = Record<HomeCardId, QuickPanelRowConfig>

/** 没配过（老数据文件）时的默认行高：按开发环境配置固化，只有「我的项目」默认自适应 */
export const DEFAULT_QUICK_PANEL_ROWS: QuickPanelRows = Object.fromEntries(
  HOME_CARD_IDS.map(id => [
    id,
    {
      mode: id === 'recent'
        ? 'flex'
        : 'fixed',
      height: QUICK_PANEL_CARD_HEIGHTS[id],
    },
  ]),
) as QuickPanelRows

/** 没配过（老数据文件）时默认显示的卡片（当前开发环境的配置） */
export const DEFAULT_QUICK_PANEL_CARDS: readonly HomeCardId[] = [
  'activity',
  'recent',
  'quick',
  'services',
]

/** 没配过（老数据文件）时默认的完整卡片顺序（当前开发环境的配置） */
export const DEFAULT_QUICK_PANEL_ORDER: readonly HomeCardId[] = [
  'activity',
  'token',
  'system',
  'quick',
  'actions',
  'services',
  'commands',
  'work',
  'news',
  'recent',
]

/** 收敛面板宽度：非数字 / 非有限值回默认，其余夹到区间并取整 */
export function clampQuickPanelWidth(value: unknown): number {
  const base = typeof value === 'number' && Number.isFinite(value)
    ? Math.round(value)
    : QUICK_PANEL_WIDTH_DEFAULT
  return Math.min(QUICK_PANEL_WIDTH_MAX, Math.max(QUICK_PANEL_WIDTH_MIN, base))
}

/** 对外名字与其余 sanitize 一致 */
export function sanitizeQuickPanelWidth(value: unknown): number {
  return clampQuickPanelWidth(value)
}

/**
 * 收敛「面板显示哪几块卡片」：只认登记过的十块、去重、按 HOME_CARD_IDS 的顺序存。
 *
 * 不是数组（老数据文件没有这个字段）→ 按默认的四块（当前开发环境的配置）；
 * 给了数组但一块有效都没有 → 至少留第一块（与首页「至少留一块」同一条下限，界面里最后一颗开关是禁用的）。
 */
export function sanitizeQuickPanelCards(value: unknown): HomeCardId[] {
  if (!Array.isArray(value))
    return [...DEFAULT_QUICK_PANEL_CARDS]

  const picked = new Set<HomeCardId>()
  for (const item of value) {
    if (typeof item === 'string' && (HOME_CARD_IDS as readonly string[]).includes(item))
      picked.add(item as HomeCardId)
  }
  const ordered = HOME_CARD_IDS.filter(id => picked.has(id))
  return ordered.length
    ? ordered
    : [HOME_CARD_IDS[0]]
}

/** 收敛一块卡片的固定高度：夹到卡片下限与全局上限；非法值回退到该卡片的默认高度 */
function clampPanelRowHeight(value: unknown, card: HomeCardId): number {
  const base = typeof value === 'number' && Number.isFinite(value)
    ? Math.round(value)
    : DEFAULT_QUICK_PANEL_ROWS[card].height
  return clampRowHeight(base, CARD_HEIGHT_MIN[card])
}

/** 面板卡片的显示顺序：十块卡片的完整排列；拖动换序只改这个字段，与首页布局互不影响 */
export function sanitizeQuickPanelOrder(value: unknown): HomeCardId[] {
  if (!Array.isArray(value))
    return [...DEFAULT_QUICK_PANEL_ORDER]

  const seen = new Set<HomeCardId>()
  const ordered: HomeCardId[] = []
  for (const item of value) {
    if (typeof item === 'string' && (HOME_CARD_IDS as readonly string[]).includes(item)) {
      const id = item as HomeCardId
      if (!seen.has(id)) {
        seen.add(id)
        ordered.push(id)
      }
    }
  }
  if (!ordered.length)
    return [...DEFAULT_QUICK_PANEL_ORDER]
  for (const id of HOME_CARD_IDS) {
    if (!seen.has(id))
      ordered.push(id)
  }
  return ordered
}

/**
 * 把可见卡片的新顺序并回完整顺序：可见卡片在 `order` 里占据的那些槽位按 `visibleOrder` 依次替换，
 * 隐藏的卡片位置不动（再显示时仍落在原来的位置附近）。
 */
export function mergeQuickPanelOrder(
  order: readonly HomeCardId[],
  visibleOrder: readonly HomeCardId[],
): HomeCardId[] {
  const base = sanitizeQuickPanelOrder(order)
  const replacements: HomeCardId[] = []
  const seen = new Set<HomeCardId>()
  for (const item of visibleOrder) {
    if ((HOME_CARD_IDS as readonly string[]).includes(item) && !seen.has(item)) {
      seen.add(item)
      replacements.push(item)
    }
  }
  let cursor = 0
  return base.map((id) => {
    if (!seen.has(id))
      return id
    const next = replacements[cursor] ?? id
    cursor += 1
    return next
  })
}

/**
 * 收敛面板里十块卡片的高度配置：每块都保证有一份合法配置。
 *
 * 缺项 / 认不出的模式按固定高度 + 默认高度；高度夹到卡片下限与 `ROW_HEIGHT_MAX`。
 * 这块卡片在设置里被隐藏了也照样保留配置，再打开时回到原来的高度。
 */
export function sanitizeQuickPanelRows(value: unknown): QuickPanelRows {
  const input = (value && typeof value === 'object' && !Array.isArray(value)
    ? value
    : {}) as Record<string, unknown>
  const rows = {} as QuickPanelRows
  for (const id of HOME_CARD_IDS) {
    const raw = input[id]
    const entry = raw && typeof raw === 'object' && !Array.isArray(raw)
      ? raw as Partial<QuickPanelRowConfig>
      : undefined
    rows[id] = {
      mode: sanitizeCardMode(entry?.mode, DEFAULT_QUICK_PANEL_ROWS[id].mode),
      height: clampPanelRowHeight(entry?.height, id),
    }
  }
  return rows
}

/** 面板里的一行：固定只有一块卡片（单列堆叠） */
export interface QuickPanelRow {
  card: HomeCardId
  mode: CardMode
  /** 固定模式下的像素高度；自适应模式下是留存值（布局按 min 计基准高度） */
  height: number
  /** 这一行的最小高度（卡片下限，见主题包的 CARD_HEIGHT_MIN） */
  min: number
}

export interface QuickPanelLayout {
  rows: QuickPanelRow[]
  /**
   * 是否至少要撑满工作区可用高度：只要有一行自适应就是 true，
   * 窗口高度交给 Rust 按目标屏工作区撑满、剩余高度由前端 flex 分给自适应行。
   */
  fill: boolean
  /**
   * 面板内容本身需要的高度（逻辑像素）：固定行按像素、自适应行按下限。
   * 全是固定行时就是窗口高度；有自适应行时是窗口的最小高度（窗口实际取工作区可用高度）。
   */
  height: number
}

/**
 * 单列布局：一行一块卡片、从上往下排。固定行按自己的像素高，自适应行按卡片下限计基准，
 * 所有自适应行平分窗口剩余高度（CSS flex: 1 1 0 + min-height）。
 *
 * **只要有一行自适应，`fill` 就为 true**：独立小窗没有外层「剩余高度」，
 * 由 Rust 把窗口高撑到目标屏工作区可用高度，前端再把标题行与内边距之外的空间分给自适应行。
 * 全是固定行时与旧版一样按内容算总高，与宽度无关（改宽度不重排、不重算高度）。
 *
 * 间距传设置里的「卡片间距」（`cardGap`）。
 */
export function quickPanelLayout(
  cards: readonly HomeCardId[],
  rows: QuickPanelRows,
  gap: number,
): QuickPanelLayout {
  const safeGap = Number.isFinite(gap)
    ? Math.max(0, Math.round(gap))
    : 0
  const list: QuickPanelRow[] = cards.map((card) => {
    const config = rows[card] ?? DEFAULT_QUICK_PANEL_ROWS[card]
    return {
      card,
      mode: config.mode,
      height: clampPanelRowHeight(config.height, card),
      min: CARD_HEIGHT_MIN[card],
    }
  })

  const rowsHeight = list.reduce(
    (sum, row) => sum + (row.mode === 'flex'
      ? row.min
      : row.height),
    0,
  ) + Math.max(0, list.length - 1) * safeGap
  const height = QUICK_PANEL_HEADER_H + QUICK_PANEL_PADDING + rowsHeight + QUICK_PANEL_PADDING

  return {
    rows: list,
    fill: list.some(row => row.mode === 'flex'),
    height,
  }
}
