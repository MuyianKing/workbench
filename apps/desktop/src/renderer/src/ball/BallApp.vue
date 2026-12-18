<script setup lang="ts">
/**
 * 悬浮球：桌面上随便摆的一颗网速球，拖到屏幕左右那条边才收成一条竖流量条。
 *
 * 这个窗口是独立的 JS 上下文（见 float-ball.md）：只装适配层，不装 store、不 initState。
 * 窗口的尺寸与位置全在 Rust 侧（ball.rs），这里只做四件事：
 *
 *  一，每秒问一次 `net_counters`，用 `@workbench/net-meter` 把累计字节算成速率与显示值；
 *  二，鼠标进出时告诉 Rust 换哪副形态 —— 贴边的竖条 / 整颗球 / 悬停排行卡片；
 *      **浮在桌面上的球不收**（收起是「贴边」的形态），Rust 那边再拦一道；
 *  三，卡片态里每秒问一次 `net_process_usage`，按程序合并、排序出排行
 *      （排行每秒都问；内核网络 ETW 只有管理员能采 —— 应用清单已提权，
 *      拿不到就显示提示而不是「没流量」）；
 *  四，`pointerdown` 时喊一声 `ball_drag`，窗口由 **Rust 按光标位置自己搬**（见 ball.rs 的
 *      drag_loop）—— 系统那条 `data-tauri-drag-region` 的模态移动循环对这扇窗只画一个矩形
 *      轮廓、不搬里面的内容（用户报的「拖动的时候球不走，只有一个矩形边框在走」）。
 *      位置仍然一条都不经前端：这条命令跑到松手才返回，回包就是落定之后的状态。
 *
 * 卡片是**同一个窗口长大出来的**（Rust 按球的位置往屏内铺），没有第二个 HTML 入口：
 * 鼠标从球挪到排行上时还在同一扇窗里，不会触发「离开球 → 收起」。
 *
 * 尺寸单位：球与竖条的容器用百分比（窗口本身就是视口）；球里的字号用 px —— 卡片态下
 * 视口是 232×300，vmin 会跟着变成 232，同一套 vmin 字号会把球里的数字撑出球外。
 */
import type {
  BallAnchor,
  BallPresent,
  BallSide,
  NetCounters,
  NetRate,
  ProcessCounters,
  ProcessRate,
  ProcessUsageState,
  RankDirection,
} from '@workbench/net-meter'
import {
  dialShare,
  directionShare,
  formatSpeed,
  isBusy,
  processRates,
  rateOf,
  SAMPLE_INTERVAL_MS,
  smoothRate,
  tickMarks,
  topByDirection,
  totalRate,
} from '@workbench/net-meter'
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'

/**
 * 卡片淡出时长：窗口还是卡片那一档时先让面板淡出，动画走完再叫 Rust 缩窗口 ——
 * 否则缩窗口会把面板直接切掉，动画根本看不见。与下面 `.ranks-leave-active` 的 0.15s 对齐。
 */
const PANEL_ANIM_MS = 150
/**
 * 刚展开这一小段里收到的 mouseleave 不作数。
 *
 * 展开是「窗口长大 + 往屏内挪」同时发生的：卡片铺不下时球会跟着上移，指针可能正好
 * 被甩到窗外，于是立刻收到一个 mouseleave —— 不设这条就会「展开→收回→再展开」来回抖。
 * 只挡刚展开这一小段，正常移开立刻就开始淡出，不额外等。
 */
const OPEN_GUARD_MS = 120

/**
 * 形状与位置都以 Rust 那边为准，而它是异步取回来的。
 *
 * **拿到之前什么都不画**：一上来 `open` 还是 false，可窗口很可能已经是 76 见方的展开态
 * （浮在桌面上的球就是），那一帧会照收起态画成一条拉满窗口的竖条（一个怪圆饼）。
 * 窗口本来透明，空白一帧比画错一帧干净。
 */
const ready = ref(false)
/** 贴着屏幕哪一侧；null = 浮在桌面上（这时鼠标移开也只回整颗球、不收成竖条） */
const side = ref<BallSide | null>(null)
const open = ref(false)
/** 悬停展开的排行卡片（Rust 已经把窗口摆成卡片那一档） */
const card = ref(false)
/**
 * 卡片正在收起：面板已经撤下、窗口还是卡片那一档，等缩窗回包把 `card` 落成 false 才复位。
 * 中间别把面板画回来 —— `v-if="card && !panelOut"` 里 `card` 要到回包才变。
 */
const panelOut = ref(false)
/** 卡片里球靠哪一侧：另一边是排行 */
const anchor = ref<BallAnchor>('left')
/**
 * 手上正按着球在拖（`ball_drag` 那条命令还没回来）。
 *
 * 拖动期间窗口在跟着光标跑，中途的进进出出不是用户的意图 —— 一概不推形态：
 * 那几条命令都会顺手摆一次窗口，正好把球从手底下摆回原来的位置。
 */
const dragging = ref(false)
const rate = ref<NetRate>({ down: 0, up: 0 })
const link = ref({ down: 0, up: 0 })

/** 卡片里的排行：状态 + 每个程序最近的上下行速率（两页签共用这一份） */
const usageState = ref<ProcessUsageState>('starting')
const rankRates = ref<ProcessRate[]>([])
/** 卡片上的页签：上行 / 下行分开统计，默认看下行 */
const rankTab = ref<RankDirection>('down')
const rankTabs: { key: RankDirection, label: string }[] = [
  { key: 'down', label: '下行' },
  { key: 'up', label: '上行' },
]

/** 上一次的原始计数与时刻：速率靠两次的差算，不假设正好间隔一秒 */
let previous: NetCounters | null = null
let lastAt = 0
/** 排行的累计数快照与时刻（只在卡片打开时更新） */
let previousProcesses: ProcessCounters[] | null = null
let processAt = 0
let sampleTimer = 0
/**
 * 收起计时器只有一条用途：刚展开时的误 mouseleave 稍后复查。正常移开不走它，
 * 而是直接开始淡出、动画结束再缩窗口 —— 收起不再有 1.5 秒的静止等待。
 */
let openGuardTimer = 0
/** 淡出兜底计时器：after-leave 没来时到点也要缩窗 */
let panelTimer = 0
/** 淡出结束后要收回的目标形态（startCollapse 时算好，after-leave 用） */
let pendingCollapse: BallPresent | null = null
let openedAt = 0
/**
 * 上一次真的推给 Rust 的形态。
 *
 * 「还要不要再推一次」拿它判，不拿 `open` / `card`：那是**窗口的实际状态**，而每次切换
 * 各自要走一趟 IPC —— 收起还在路上时指针又移回球上，用实际状态判就会把那次展开吞掉
 * （窗口停在收起那一档、指针却明明在球上，得先把指针挪开再回来才好）。
 * 每次拿到回包（同步 / 推完）都拿实际状态对齐一遍：Rust 会自己改这一档（松手贴边就收起），
 * 不同步的话下次 hover 正好撞上那条判重，窗口明明收着、指针移上去却没反应。
 */
let requested: BallPresent | null = null

const mode = computed<BallPresent>(() => card.value
  ? 'card'
  : open.value ? 'open' : 'tucked')
/** 当前页签的排行（只列该方向真跑了的程序） */
const rankRows = computed(() => topByDirection(rankRates.value, rankTab.value))
/** 空列表怎么说：还在攒基准是「采样中」，有采集但是这一页没人动是「暂无流量」 */
const emptyText = computed(() => {
  if (usageState.value === 'starting' && !rankRates.value.length)
    return '采样中…'
  return rankTab.value === 'down'
    ? '暂无下行流量'
    : '暂无上行流量'
})
const downParts = computed(() => formatSpeed(rate.value.down))
const upParts = computed(() => formatSpeed(rate.value.up))
/**
 * 整条链路当作一条管子：分母取上下行里大的那条（同一块网卡两者一般相等）。
 * 点亮多少格 = 合计量在**当前量程**上的占比（量程自动换挡，见 net-meter 的 dialShare）——
 * 直取「占链路带宽比例」的话，千兆网里日常流量一格都亮不起来。
 * 点亮的那一段里靠前的是下行的份。
 */
const pipe = computed(() => Math.max(link.value.down, link.value.up))
const share = computed(() => dialShare(totalRate(rate.value), pipe.value))
const ticks = computed(() => tickMarks(share.value, directionShare(rate.value).down))
const busy = computed(() => isBusy(rate.value))
/** 收起态那条竖条：总高与刻度环同一条口径 */
const barPercent = computed(() => `${Math.round(share.value * 100)}%`)
/** 竖条上绿橙的分界：下行的份 */
const barSplit = computed(() => `${(directionShare(rate.value).down * 100).toFixed(1)}%`)

/** 把速率压成一行短文本（排行里一行要放两个值，单位不拆开） */
function speedLabel(bytesPerSec: number): string {
  const parts = formatSpeed(bytesPerSec)
  return `${parts.value}${parts.unit}`
}

async function sample(): Promise<void> {
  const result = await window.workbench.netCounters()
  if (!result.ok || !result.data)
    return

  const now = Date.now()
  const elapsed = now - lastAt
  const next = rateOf(previous, result.data, elapsed)
  previous = result.data
  lastAt = now
  link.value = { down: result.data.downLink, up: result.data.upLink }

  // 第一帧、以及间隔不合理（被节流 / 挂起）的那一帧都不更新读数：
  // 保留上一次的数，而不是把「五分钟的平均值」当成一个瞬时速度
  if (next)
    rate.value = smoothRate(rate.value, next)

  // 排行**每秒都问，不等卡片打开**：hover 进来直接画上一次的结果，不该先空一秒。
  // 采集会话本来就随球窗口活着，多问这一下只是读一份内存里的累计数（见 net_proc.rs）。
  await sampleProcesses()
}

/**
 * 读一次各程序的累计数，算出这一帧的排行。
 *
 * 状态不是 `ok`（没有权限 / 采集没起来）时清空排行：界面上「没权限」与
 * 「没流量」必须分得开，不能被一个空列表混过去。
 */
async function sampleProcesses(): Promise<void> {
  const result = await window.workbench.netProcessUsage()
  if (!result.ok || !result.data)
    return

  const now = Date.now()
  usageState.value = result.data.state
  if (result.data.state !== 'ok') {
    rankRates.value = []
    previousProcesses = null
    processAt = 0
    return
  }

  const rates = processRates(previousProcesses, result.data.processes, now - processAt)
  previousProcesses = result.data.processes
  processAt = now
  // null = 第一帧 / 间隔不合理：保留上一次的排行，等下一帧（这就是 hover 时不空的那份缓存）
  if (rates)
    rankRates.value = rates
}

/** 换形态：意图判重与回包对齐都在这里（见 requested 的说明） */
async function applyPresent(next: BallPresent): Promise<void> {
  if (requested === next)
    return
  requested = next
  const result = await window.workbench.ballPresent(next)
  // 等待期间又有新意图（例如淡出时指针又移回球上）：丢弃过期回包，别拿旧状态盖新的
  if (next !== requested)
    return
  if (!result.ok || !result.data) {
    // 没推成：把意图放开，下次进出还能再试一遍（不放开就再也不推了）
    requested = null
    return
  }
  open.value = result.data.open
  card.value = result.data.card
  side.value = result.data.side
  anchor.value = result.data.anchor
  // 推完以**实际状态**为准：Rust 可能没照办（浮着的球不收，见 onLeave）、也可能自己改过
  // （松手落到边上会自动收起，见 ball.rs 的 settle_drop）—— 记错了下一次进出就被判重吞掉
  requested = result.data.card
    ? 'card'
    : result.data.open ? 'open' : 'tucked'
  if (result.data.open)
    openedAt = Date.now()
  // 缩窗回包落定：卡片真的关了，面板复位，下次 hover 重新淡入
  if (!result.data.card)
    panelOut.value = false
}

function onEnter(): void {
  if (dragging.value)
    return
  window.clearTimeout(openGuardTimer)
  window.clearTimeout(panelTimer)
  // 淡出到一半又移回来：撤销收起（窗口自始至终还是卡片那一档）
  panelOut.value = false
  pendingCollapse = null
  void applyPresent('card')
}

function onLeave(): void {
  // 拖着的时候指针从窗口上滑出去（贴边被夹住那一档）不算「移开」
  if (dragging.value)
    return
  window.clearTimeout(openGuardTimer)
  window.clearTimeout(panelTimer)
  // 贴边回竖条；浮着的**不收**，只回整颗球（收起是「贴边」的形态，
  // 屏幕中间摆着的一条 6×48 竖条既不像东西、也没地方可贴；Rust 那边也拦一道）。
  const target: BallPresent = side.value ? 'tucked' : 'open'
  if (!card.value) {
    void applyPresent(target)
    return
  }
  // 刚展开、窗口还在往屏内挪：这一帧的 mouseleave 可能是被挪出去的，稍后复查，
  // 期间指针回来（onEnter）就撤销。只挡这一小段，正常移开立刻开始淡出。
  const sinceOpen = Date.now() - openedAt
  if (sinceOpen < OPEN_GUARD_MS) {
    openGuardTimer = window.setTimeout(() => {
      if (card.value)
        startCollapse(target)
    }, OPEN_GUARD_MS - sinceOpen)
    return
  }
  startCollapse(target)
}

/** 开始收起：面板先淡出，走完再缩窗口（窗口在动画期间保持卡片那一档，否则动画会被切掉） */
function startCollapse(target: BallPresent): void {
  pendingCollapse = target
  panelOut.value = true
  // 兜底：after-leave 没来（浏览器节流等）也要收窗，不能停在卡片那一档
  panelTimer = window.setTimeout(finishCollapse, PANEL_ANIM_MS + 60)
}

/** 面板淡出结束：通知 Rust 缩窗；panelOut 留到回包把 card 落成 false 才复位 */
function onPanelLeft(): void {
  window.clearTimeout(panelTimer)
  finishCollapse()
}

function finishCollapse(): void {
  if (!panelOut.value)
    return
  const target = pendingCollapse
  pendingCollapse = null
  if (target)
    void applyPresent(target)
}

/**
 * 按下左键：把拖动交给 Rust（`ball_drag` 跑到松手才返回）。
 *
 * 卡片开着时 Rust 会先把窗口收回整颗球再拖（见 ball.rs 的 ball_drag）—— 拖的是一颗球，
 * 不是一整张卡片。不做 `preventDefault`（它会影响随后的 dblclick），文字选中由
 * `.shell` 上的 `user-select: none` 挡掉。回包里是**落定之后**的状态，顺手对齐一遍。
 */
async function onPointerDown(event: PointerEvent): Promise<void> {
  if (event.button !== 0 || dragging.value)
    return
  window.clearTimeout(openGuardTimer)
  window.clearTimeout(panelTimer)
  panelOut.value = false
  pendingCollapse = null
  dragging.value = true
  try {
    const result = await window.workbench.ballDrag()
    if (!result.ok || !result.data)
      return
    open.value = result.data.open
    card.value = result.data.card
    side.value = result.data.side
    anchor.value = result.data.anchor
    requested = result.data.card
      ? 'card'
      : result.data.open ? 'open' : 'tucked'
    if (result.data.open)
      openedAt = Date.now()
  }
  finally {
    dragging.value = false
  }
}

/** 双击把主界面唤出来（球本身是常驻的，主窗口可能收在托盘里） */
function openMain(): void {
  void window.workbench.ballOpenMain()
}

/**
 * 从 Rust 那边把状态读回来。
 *
 * 画哪一副样子**以窗口的实际状态为准**，不是以本地那几个 ref 为准：窗口尺寸是 Rust 设的，
 * 本地这份只是个镜像 —— 挂在 resize 上再读一次，任何不是这条 hover 路径改出来的变化
 * （松手贴边自动收起 / 摊开、卡片收回、改尺寸、以后加别的入口）都能自动跟上。
 */
async function syncContext(): Promise<void> {
  const result = await window.workbench.ballContext()
  if (result.ok && result.data) {
    side.value = result.data.side
    open.value = result.data.open
    card.value = result.data.card
    anchor.value = result.data.anchor
    requested = result.data.card
      ? 'card'
      : result.data.open ? 'open' : 'tucked'
  }
  // 取不到也放行：宁可先画成收起态，也别让窗口一直空着（取不到就已经有别的问题了）
  ready.value = true
}

onMounted(async () => {
  await syncContext()
  await sample()
  sampleTimer = window.setInterval(() => void sample(), SAMPLE_INTERVAL_MS)
  // 收起 / 展开 / 卡片都是窗口 resize：跟着它把状态对齐
  window.addEventListener('resize', onResize)
})

function onResize(): void {
  void syncContext()
}

onBeforeUnmount(() => {
  window.clearInterval(sampleTimer)
  window.clearTimeout(openGuardTimer)
  window.clearTimeout(panelTimer)
  window.removeEventListener('resize', onResize)
})
</script>

<template>
  <!-- 形状还没从 Rust 取回来之前什么都不画（见 ready 的说明） -->
  <div
    v-if="ready"
    class="shell"
    :class="[`shell--${mode}`, `shell--anchor-${anchor}`, { 'is-busy': busy }]"
    @mouseenter="onEnter"
    @mouseleave="onLeave"
  >
    <!-- 球：收起是一条双色竖条；展开 / 卡片里是整颗刻度球 -->
    <div
      class="ball"
      :class="[open ? 'ball--open' : 'ball--tucked']"
      @pointerdown="onPointerDown"
      @dblclick="openMain"
    >
      <div v-if="!open" class="tab">
        <span class="tab__bar">
          <span
            class="tab__fill"
            :style="{ 'height': barPercent, '--split': barSplit }"
          />
        </span>
      </div>

      <template v-else>
        <svg class="dial" viewBox="0 0 76 76" aria-hidden="true">
          <line
            v-for="(tick, index) in ticks"
            :key="index"
            class="tick"
            :class="`tick--${tick.state}`"
            :x1="tick.x1"
            :y1="tick.y1"
            :x2="tick.x2"
            :y2="tick.y2"
          />
        </svg>
        <span class="hub">
          <span class="hub__hero">
            <span class="hub__arrow hub__arrow--down">↓</span>
            <span class="hub__value">{{ downParts.value }}</span>
            <span class="hub__unit">{{ downParts.unit }}</span>
          </span>
          <span class="hub__sub">
            <span class="hub__arrow hub__arrow--up">↑</span>
            <span class="hub__value">{{ upParts.value }}</span>
            <span class="hub__unit">{{ upParts.unit }}</span>
          </span>
        </span>
      </template>
    </div>

    <!--
      卡片：程序排行（上行 / 下行两个页签，各排各的）。
      `panelOut` 时窗口还没缩（球不挪窝），只是面板先撤掉，淡出走完才收窗。
    -->
    <Transition name="ranks" @after-leave="onPanelLeft">
      <section v-if="card && !panelOut" class="ranks">
        <header class="ranks__head">
          <span class="ranks__title">程序排行</span>
          <div class="ranks__tabs" role="tablist" aria-label="排行方向">
            <button
              v-for="tab in rankTabs"
              :key="tab.key"
              type="button"
              role="tab"
              class="ranks__tab"
              :class="{ 'is-active': rankTab === tab.key }"
              :aria-selected="rankTab === tab.key"
              @click="rankTab = tab.key"
            >
              {{ tab.label }}
            </button>
          </div>
        </header>

        <div v-if="usageState === 'need-privilege'" class="ranks__notice">
          <strong>没有采集权限</strong>
          <span>Workbench 需要以管理员身份运行</span>
        </div>

        <div v-else-if="usageState === 'failed'" class="ranks__notice">
          <strong>采样没起来</strong>
          <span>稍后再看，或查 error.log</span>
        </div>

        <div v-else-if="!rankRows.length" class="ranks__empty">
          <svg class="ranks__glyph" viewBox="0 0 24 24" aria-hidden="true">
            <path d="M3 15c4 0 4-6 8-6s4 6 8 6" />
            <path d="M3 19c4 0 4-4 8-4s4 4 8 4" />
          </svg>
          <span>{{ emptyText }}</span>
        </div>

        <ol v-else class="ranks__list">
          <li v-for="(row, index) in rankRows" :key="row.name" class="rank">
            <span class="rank__no">{{ index + 1 }}</span>
            <span class="rank__name" :title="row.name || '未知程序'">{{ row.name || '未知程序' }}</span>
            <span
              class="rank__value"
              :class="rankTab === 'down' ? 'rank__value--down' : 'rank__value--up'"
            >
              {{ speedLabel(rankTab === 'down' ? row.down : row.up) }}
            </span>
          </li>
        </ol>
      </section>
    </Transition>
  </div>
</template>

<style scoped>
/* 窗口本身就是视口：底必须真透明（窗口是 transparent 的，压一层底色就把桌面挡掉了） */
.shell {
  position: relative;
  box-sizing: border-box;
  width: 100%;
  height: 100%;
  background: transparent;
  font-family: var(--font-mono);
  /* 按下就开始拖窗口（见 onPointerDown）：不许顺手把数字 / 进程名框选出来 */
  user-select: none;
}

/*
  球与卡片是**两层各自绝对定位**的块，谁也不撑外层容器的高度：
  窗口尺寸恒等于可见形状（见 float-ball.md），球 / 卡片各自按档位摆进窗口，
  面板淡出时从 DOM 撤下也不会让球挪一下。
*/
.ball {
  position: absolute;
  /* 收起 / 展开就是整扇窗：球填满窗口（6×48 竖条 / 76×76 整球） */
  inset: 0;
  display: flex;
  box-sizing: border-box;
  align-items: center;
  justify-content: center;
}

/*
  卡片那一档：窗口是 232×300，球固定在上面那一角 76×76，卡片从球下面 8px 开始铺满余下。
  两层不重叠，各自定位 —— 面板进出场动画只动卡片这层，球纹丝不动。
*/
.shell--card .ball {
  top: 0;
  right: auto;
  bottom: auto;
  left: 0;
  width: 76px;
  height: 76px;
  border-radius: 50%;
}

.shell--card.shell--anchor-right .ball {
  left: auto;
  right: 0;
}

/*
  展开态是**一整颗玻璃球**：刻度环画在这层玻璃上，不是飘在桌面上。
  没有这层底的话，未点亮的那几十格（8% 白）压在浅色桌面上等于没有，
  整圈看着只剩亮起来的一段 —— 设计稿里那圈「暗刻度」就是这么来的。

  **外面那圈投影只能不要**：窗口就是这 76×76，而投影（模糊 22、下移 10）一定画到窗口外面去，
  系统会把多出来的部分齐着窗口边切掉 —— 落在桌面上就是一个「中间圆、四边直的灰方块」，
  四个角尤其明显。球填满窗口时没有哪种投影能不越界，所以这层深度只留内侧高光。
*/
.ball--open {
  border-radius: 50%;
  background:
    radial-gradient(118% 118% at 28% -8%, rgb(92 108 130 / 55%), rgb(24 30 38 / 96%) 58%),
    #151a22;
  border: 1px solid rgb(255 255 255 / 5.5%);
  box-shadow: inset 0 1px 0 rgb(255 255 255 / 9%);
}

/* ---------- 收起：就一条竖流量条 ---------- */

/*
  收起态**只有那条竖条**：外面没有半圆底、没有边框、没有阴影（窗口尺寸就是它的尺寸，
  多出来的透明区域会把桌面上的点击吃掉）。所以「底」这一层只负责排版与拖动。
*/
.tab {
  display: flex;
  box-sizing: border-box;
  width: 100%;
  height: 100%;
  align-items: center;
  justify-content: center;
}

.tab__bar {
  display: flex;
  box-sizing: border-box;
  width: 100%;
  height: 100%;
  align-items: flex-end;
  justify-content: center;
  overflow: hidden;
  border-radius: 999px;
  /* 轨道得自己够实：没有半圆底之后，9% 白压在浅色桌面上等于没有 */
  background: rgb(21 26 34 / 92%);
  border: 1px solid rgb(255 255 255 / 8%);
}

.tab__fill {
  width: 100%;
  border-radius: 999px;
  /* 绿是下行的份、橙是上行的份，分界由 --split 给（见 script 里的 barSplit） */
  background: linear-gradient(
    180deg,
    var(--st-ok) 0 var(--split, 60%),
    var(--st-run) var(--split, 60%) 100%
  );
  transition: height 0.9s linear;
}

/* 静止：条退成一条中性色，球看起来是「睡着了」而不是还在报 0 */
.shell:not(.is-busy) .tab__fill {
  background: rgb(255 255 255 / 16%);
}

/* ---------- 展开：刻度环 ---------- */

.dial {
  position: absolute;
  inset: 0;
  width: 100%;
  height: 100%;
}

/* 刻度粗细与半径都在 dial.ts 里定（viewBox 是 76，窗口也就是 76 逻辑像素，1:1） */
.tick {
  stroke: rgb(255 255 255 / 8%);
  stroke-width: 1.7;
  stroke-linecap: round;
}

.tick--down {
  stroke: var(--st-ok);
}

.tick--up {
  stroke: var(--st-run);
}

/* 静止：亮的格全退成暗轨道（刻度本身本来就不亮），数字一起降级 */
.shell:not(.is-busy) .tick--down,
.shell:not(.is-busy) .tick--up {
  stroke: rgb(255 255 255 / 8%);
}

/* 中心那颗抬起来的钮：两层高差是这套设计的主心骨（见 float-ball.md） */
.hub {
  position: relative;
  display: flex;
  box-sizing: border-box;
  width: 62%;
  height: 62%;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  border-radius: 50%;
  background: linear-gradient(180deg, #2a3340 0%, #1a212a 58%, #151a22 100%);
  box-shadow:
    inset 0 1px 0 rgb(255 255 255 / 8%),
    inset 0 -1px 0 rgb(0 0 0 / 45%),
    0 2px 5px rgb(0 0 0 / 50%);
  letter-spacing: -0.02em;
}

.hub__hero,
.hub__sub {
  display: flex;
  align-items: baseline;
  white-space: nowrap;
}

/*
  字号用 px，不用 vmin：卡片态下视口是 232×300，vmin 会变成 232 —— 同一套 vmin 字号在卡片里
  会把球里的数字撑成四十多像素。球本身永远是 76 逻辑像素（窗口 76 或卡片里的 76px 槽），
  px 就是设计稿那一档。
*/
.hub__hero {
  color: var(--ink);
  font-size: 15.2px;
  font-weight: 500;
  font-variant-numeric: tabular-nums;
}

.hub__sub {
  margin-top: 1.8px;
  color: var(--ink-3);
  font-size: 10.9px;
  font-variant-numeric: tabular-nums;
}

/* 单位缩到 0.72 倍、降到 62% 不透明度：主角是数值，单位只是一句备注 */
.hub__unit {
  margin-left: 0.8px;
  opacity: 0.62;
}

.hub__arrow {
  margin-right: 2.3px;
  font-size: 10.9px;
}

.hub__arrow--down {
  color: var(--st-ok);
}

.hub__arrow--up {
  color: var(--st-run);
  opacity: 0.9;
}

/* 静止时数字一起降级 */
.shell:not(.is-busy) .hub__hero {
  color: var(--ink-3);
}

.shell:not(.is-busy) .hub__arrow {
  color: var(--ink-3);
}

/* ---------- 卡片：程序排行 ---------- */

.ranks {
  /* 绝对定位在球下方 8px：两层互不撑开，面板进出场只动这一层 */
  position: absolute;
  top: 84px;
  right: 0;
  bottom: 0;
  left: 0;
  display: flex;
  flex-direction: column;
  box-sizing: border-box;
  padding: 12px;
  border-radius: 16px;
  background:
    radial-gradient(120% 100% at 20% -10%, rgb(92 108 130 / 42%), rgb(24 30 38 / 96%) 60%),
    #151a22;
  border: 1px solid rgb(255 255 255 / 6%);
  /* 投影一定画到窗口外（会被切掉），只留内侧高光 —— 同球的处理 */
  box-shadow: inset 0 1px 0 rgb(255 255 255 / 8%);
}

/*
  出入场：淡入 + 从下方轻微滑入。窗口在动画期间保持卡片那一档，
  淡出走完（after-leave）才收窗 —— 否则缩窗会把面板直接切掉，动画看不见。
*/
.ranks.ranks-enter-active {
  transition: opacity 0.18s var(--ease-out), transform 0.18s var(--ease-out);
}

.ranks.ranks-leave-active {
  transition: opacity 0.15s var(--ease-out), transform 0.15s var(--ease-out);
}

.ranks.ranks-enter-from,
.ranks.ranks-leave-to {
  opacity: 0;
  transform: translateY(6px);
}

/* reduced-motion 兜底：这个入口只引 tokens.css，自己的动画要自己关 */
@media (prefers-reduced-motion: reduce) {
  .ranks.ranks-enter-active,
  .ranks.ranks-leave-active {
    transition: none;
  }
}

.ranks__head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  color: var(--ink-3);
  font-size: 10.5px;
  letter-spacing: 0.04em;
}

/* 上行 / 下行两个小页签：分段控件，选中的那块浮起来一档 */
.ranks__tabs {
  display: flex;
  gap: 2px;
  padding: 2px;
  border-radius: 999px;
  background: rgb(255 255 255 / 6%);
}

.ranks__tab {
  padding: 1px 8px;
  border: none;
  border-radius: 999px;
  background: transparent;
  color: var(--ink-3);
  font: inherit;
  font-size: 10px;
  line-height: 1.5;
  cursor: pointer;
}

.ranks__tab.is-active {
  background: rgb(255 255 255 / 12%);
  color: var(--ink);
}

.ranks__list {
  margin: 6px 0 0;
  padding: 0;
  list-style: none;
}

.rank {
  display: flex;
  height: 27px;
  align-items: center;
  gap: 7px;
  border-bottom: 1px solid rgb(255 255 255 / 5%);
  font-size: 11.5px;
  font-variant-numeric: tabular-nums;
}

.rank:last-child {
  border-bottom: none;
}

.rank__no {
  width: 10px;
  flex: none;
  color: var(--ink-3);
  font-size: 10px;
  opacity: 0.75;
}

.rank__name {
  flex: 1;
  overflow: hidden;
  color: var(--ink);
  text-overflow: ellipsis;
  white-space: nowrap;
}

.rank__value {
  flex: none;
  font-size: 10.5px;
}

/* 两页签各排各的：下行用绿、上行用橙，与球上的箭头同一套色 */
.rank__value--down {
  color: var(--st-ok);
}

.rank__value--up {
  color: var(--st-run);
}

.ranks__notice,
.ranks__empty {
  display: flex;
  flex: 1;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 4px;
  color: var(--ink-3);
  font-size: 10.5px;
  line-height: 1.5;
  text-align: center;
}

.ranks__notice strong {
  color: var(--ink);
  font-size: 11.5px;
  font-weight: 500;
}

.ranks__glyph {
  width: 22px;
  height: 22px;
  fill: none;
  stroke: rgb(255 255 255 / 18%);
  stroke-width: 1.6;
  stroke-linecap: round;
}

@media (prefers-reduced-motion: reduce) {
  .tab__fill {
    transition: none;
  }
}
</style>
