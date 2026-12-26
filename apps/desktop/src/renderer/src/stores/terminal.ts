import type { LogLine, ProcessLogEvent, ProcessLogPayload, ProcessStatusEvent, Result, RuntimeState, TerminalKind, TerminalOpenEvent } from '@/types'

import { clampTerminalButtonTop, clampTerminalHeight } from '@workbench/appearance'

import { describeHolder, RingLog, RUNNING_STATUS, terminalKey } from '@workbench/terminal'
import { defineStore } from 'pinia'
/**
 * 终端与运行态：底部面板的每个 Tab、每个项目的运行状态，以及它们的日志缓冲。
 *
 * 这一块从 `projects.ts` 拆出来，是因为它与「项目」本身几乎没有关系 —— 项目、独立命令、
 * 本机环境（npm 全局安装）三种东西共用同一套终端机制，日志的量级（5000 行环形缓冲、
 * 每帧批量写入）也自成一摊。
 *
 * 「检测运行状态」与「停止」的实现也在这里：它们操作的是运行态与端口，
 * 项目与独立命令只是同一件事的两个入口（见 `ProcessTarget`）。
 */
import { computed, markRaw, reactive, ref, watch } from 'vue'
import { confirmAction, notifyError, notifyInfo, notifySuccess, notifyWarning } from '@/notify'
import { DEFAULT_SETTINGS } from '@/types'
import { useSettingsStore } from './settings'

const LOG_LIMIT = 5000

/** 本机环境那个终端（npm 全局安装包管理器）的固定键，全局只有一个 */
export const SYSTEM_PM_TERMINAL = 'system::pm'

let logSeq = 0

/**
 * 日志缓冲区每次变化的计数。
 *
 * 缓冲区本身被 markRaw 掉、不参与响应式（5000 行的数组让 Vue 代理它纯属浪费），
 * 所以渲染层靠这个计数器知道「有新日志了」。放在 store 外面：
 * 一份就够 —— 面板同一时刻只渲染一个终端的日志。
 */
const logVersion = ref(0)

/** 终端键后缀：一种操作一个终端 */
export type TerminalKey = 'start' | 'build' | 'install' | 'command' | `custom:${number}`

/**
 * 一个终端 = 某个项目的一类操作。
 * 同一个项目的「启动」和「打包」各占一个终端，输出互不覆盖。
 */
export interface TerminalState {
  key: string
  projectId: string
  kind: TerminalKind
  label: string
  status: ProcessStatusEvent['status']
  pid?: number
  currentCommand?: string
  startedAt?: number
  durationMs?: number
  exitCode?: number | null
  port?: number
  /**
   * 输出缓冲：定长环形，且被 markRaw 掉（刻意不参与响应式）。
   * 用 ring 而不是数组，是为了避开写满之后每行一次 `splice(0, 1)` 的整体搬移；
   * 想看它的变化请依赖 `logVersion`。
   */
  logs: RingLog<LogLine>
}

/**
 * 一个「有运行状态、能按端口检测、能被停止」的目标。
 *
 * 项目与独立命令在这三件事上完全是同一回事，差别只在提示文案里怎么称呼它 ——
 * 把这层差异收成下面几个字段（都是数据，不是逻辑），检测与停止的实现就只用写一遍。
 * 拆开之前这是两段各 45 行、只有 6 处字符串不同的镜像代码。
 */
export interface ProcessTarget {
  /** 运行态、终端键都挂在这个 id 上（项目的 id 或命令的 id） */
  id: string
  /** 用户认得出的名字，弹窗里用 */
  name: string
  /** 状态提示里的主语（「项目」「命令」） */
  subject: string
  /** 这次检测 / 停止针对哪一类操作（项目是启动 / 打包 / 安装 / 自定义命令，独立命令是 command） */
  lane: TerminalKey
  /** 命令自己配置、或项目上次运行记下的监听端口；没有就退回运行态里记着的那个 */
  port?: number
  /** 没有端口可查时的提示语 */
  noPortHint: string
  /** 它自己在跑、不必再探时的提示语 */
  busyHint: string
}

/**
 * 端口探测结果。`running` 之外还要带 `known`：探测本身失败（超时 / 通道出错）时
 * 端口状态是未知的，调用方不能当成「空闲」去清掉记着的端口 —— 清了以后下次启动的
 * 残留清理会把还在跑的 dev server 当残留杀掉（见 projects.detect 与 orphan 的规则）。
 */
export interface DetectResult {
  running: boolean
  /** 这次是否真的问到了端口占用；false = 探测失败，端口状态未知 */
  known: boolean
}

/** 端口探测失败的记录：同一端口 60 秒内只写一条，避免窗口反复聚焦刷爆 error.log */
const lastPortProbeLog = new Map<number, number>()

function logPortProbeFailure(port: number, target: ProcessTarget, error: string): void {
  const now = Date.now()
  if (now - (lastPortProbeLog.get(port) ?? 0) < 60_000)
    return
  lastPortProbeLog.set(port, now)
  void window.workbench.logError(
    `[端口探测] ${target.subject}「${target.name}」端口 ${port} 探测失败：${error}；保留原端口记录不清空`,
  )
}

/** 端口被谁占着，拼成一句给人看的说明 */

export const useTerminalStore = defineStore('terminal', () => {
  const settingsStore = useSettingsStore()

  /** 项目 / 命令的运行态（汇总后的那一份，键是它们的 id；卡片状态胶囊 / 筛选 / 命令卡片读它） */
  const runtimes = reactive<Record<string, RuntimeState>>({})
  /**
   * 分项运行态：目标 id → 操作类别 → 该类操作自己的状态。
   *
   * 一个项目可以同时挂着几条会话（dev server 在跑、又点了一次打包），运行态必须按类别分开记：
   * 混成一份时后起的那条会盖掉先起的，卡片上「启动」变成「停止」、停止还停错对象。
   * 卡片 / 抽屉上的启动、打包、安装、自定义命令按钮各读各的那一项。
   */
  const laneRuntimes = reactive<Record<string, Partial<Record<TerminalKey, RuntimeState>>>>({})
  /** 终端表：键是 `${projectId}::${kindKey}` */
  const terminals = reactive<Record<string, TerminalState>>({})
  /** Tab 顺序 = 创建顺序 */
  const terminalOrder = ref<string[]>([])
  const activeTerminal = ref<string | null>(null)

  /**
   * 终端面板是否收起。
   *
   * 面板本身只在「有终端」时才出现，所以应用刚启动时底部什么都没有（默认隐藏）。
   * 收起不是「缩矮」，而是整块收进窗口右侧那颗悬浮按钮里（见 TerminalPanel 的 .dock）——
   * 按钮上带着运行状态点，收起后仍看得出还有命令在跑；点它就把面板放回来。
   */
  const terminalCollapsed = ref(true)

  /** 面板展开时的高度（px）；拖动中只改这个 ref，松手才落盘 */
  const terminalHeight = ref(DEFAULT_SETTINGS.terminalHeight)

  /**
   * 收起后那颗悬浮按钮的纵向位置（占窗口高度的百分比；null = 跟随终端面板）。
   * 与终端高度同一套做法：拖动中只改本地临时值，松手才经这里落盘。
   */
  const terminalButtonTop = ref(DEFAULT_SETTINGS.terminalButtonTop)

  // 设置是异步载入的（也随时可能被设置窗口改写），跟着它同步一次
  watch(
    () => settingsStore.settings.terminalHeight,
    (value) => {
      terminalHeight.value = clampTerminalHeight(value)
    },
    { immediate: true },
  )

  watch(
    () => settingsStore.settings.terminalButtonTop,
    (value) => {
      terminalButtonTop.value = clampTerminalButtonTop(value)
    },
    { immediate: true },
  )

  /** 拖完 / 键盘微调后落地：界面先跟手，磁盘异步写 */
  async function setTerminalHeight(px: number): Promise<void> {
    const next = clampTerminalHeight(px)
    terminalHeight.value = next
    if (next === settingsStore.settings.terminalHeight)
      return

    await settingsStore.updateSettings({ terminalHeight: next })
  }

  async function setTerminalButtonTop(top: number | null): Promise<void> {
    const next = clampTerminalButtonTop(top)
    terminalButtonTop.value = next
    if (next === settingsStore.settings.terminalButtonTop)
      return

    await settingsStore.updateSettings({ terminalButtonTop: next })
  }

  function setActiveTerminal(key: string | null): void {
    activeTerminal.value = key
  }

  function setTerminalCollapsed(value: boolean): void {
    terminalCollapsed.value = value
  }

  // ---------- 运行态 ----------

  /** 没跑过的分项共享这一份只读空闲态（不参与写入） */
  const IDLE_LANE: RuntimeState = { status: 'idle' }

  function runtimeOf(id: string): RuntimeState {
    if (!runtimes[id])
      runtimes[id] = { status: 'idle' }
    return runtimes[id]
  }

  /** 某一类操作自己的运行态（没跑过就是空闲）；只读，改动走 ensureLane */
  function laneRuntimeOf(id: string, lane: TerminalKey): RuntimeState {
    return laneRuntimes[id]?.[lane] ?? IDLE_LANE
  }

  /** 取（没有就建）某类操作的运行态，供内部写状态 */
  function ensureLane(id: string, lane: TerminalKey): RuntimeState {
    let lanes = laneRuntimes[id]
    if (!lanes) {
      lanes = {}
      laneRuntimes[id] = lanes
    }
    let state = lanes[lane]
    if (!state) {
      state = { status: 'idle' }
      lanes[lane] = state
    }
    return state
  }

  /** 运行态分项的类别名：start / build / install / command，自定义命令归 custom */
  function laneKind(lane: TerminalKey): TerminalKind {
    return lane === 'start' || lane === 'build' || lane === 'install' || lane === 'command'
      ? lane
      : 'custom'
  }

  /** 终端键后缀就是分项键（`${id}::start` → start，`${id}::custom:0` → custom:0） */
  function laneKeyOfTerminal(terminal: string): TerminalKey {
    const at = terminal.lastIndexOf('::')
    return (at === -1
      ? terminal
      : terminal.slice(at + 2)) as TerminalKey
  }

  /** 汇总展示时忙碌分项的优先级：开发服务 > 打包 > 安装 > 独立命令 / 自定义命令 */
  function laneRank(lane: TerminalKey): number {
    if (lane === 'start')
      return 0
    if (lane === 'build')
      return 1
    if (lane === 'install')
      return 2
    if (lane === 'command')
      return 3
    return 4
  }

  /**
   * 把分项状态汇总成目标级运行态（卡片状态胶囊 / 筛选 / 命令卡片读它）。
   *
   * 有分项在跑就按优先级取一个（先启动的 dev server，其次打包…）；都没在跑时取最后变化的
   * 那一项（`lastLane`），状态胶囊才说得出「打包成功」「启动失败」。汇总只读不写分项。
   */
  function syncRuntime(id: string, lastLane?: TerminalKey): void {
    const lanes = laneRuntimes[id]
    const rt = runtimeOf(id)

    let picked: { lane: TerminalKey, state: RuntimeState } | undefined
    if (lanes) {
      const active = (Object.entries(lanes) as Array<[TerminalKey, RuntimeState]>)
        .filter(([, state]) => RUNNING_STATUS.includes(state.status))
        .sort(([a], [b]) => laneRank(a) - laneRank(b))
      const first = active[0]
      if (first)
        picked = { lane: first[0], state: first[1] }
      else if (lastLane && lanes[lastLane])
        picked = { lane: lastLane, state: lanes[lastLane]! }
    }

    rt.status = picked?.state.status ?? 'idle'
    rt.kind = picked
      ? laneKind(picked.lane)
      : undefined
    rt.pid = picked?.state.pid
    rt.currentCommand = picked?.state.currentCommand
    rt.startedAt = picked?.state.startedAt
    rt.durationMs = picked?.state.durationMs
    rt.exitCode = picked?.state.exitCode
    rt.port = picked?.state.port
    rt.external = picked?.state.external
  }

  /** 目标（项目 / 独立命令）被移除时连带清掉它的运行态；直写另一个 store 的对象要经这里 */
  function forgetRuntime(id: string): void {
    delete runtimes[id]
    delete laneRuntimes[id]
  }

  /** 等某一类操作离开运行态（重启时用，避免 stop 之后立刻 start 撞上「已有命令在执行中」） */
  function waitForIdle(id: string, lane: TerminalKey = 'start', timeoutMs = 8000): Promise<boolean> {
    return new Promise((resolve) => {
      const deadline = Date.now() + timeoutMs
      const tick = (): void => {
        const status = laneRuntimes[id]?.[lane]?.status ?? 'idle'
        if (!RUNNING_STATUS.includes(status)) {
          resolve(true)
          return
        }
        if (Date.now() > deadline) {
          resolve(false)
          return
        }
        window.setTimeout(tick, 100)
      }
      tick()
    })
  }

  // ---------- 终端 ----------

  function terminalKeyOf(projectId: string, key: TerminalKey): string {
    return terminalKey(projectId, key)
  }

  function terminalOf(key: string): TerminalState | undefined {
    return terminals[key]
  }

  /** 某个目标当前有哪些终端（自定义命令按索引各一个） */
  function terminalsOfProject(projectId: string): TerminalState[] {
    return terminalOrder.value
      .map(key => terminals[key])
      .filter((item): item is TerminalState => !!item && item.projectId === projectId)
  }

  /**
   * 新建一个终端状态。
   * 日志缓冲必须 markRaw：否则 5000 行的数组会被 Vue 整个包成响应式代理，
   * 每写一行都在触发器里走一遍转换。
   */
  function createTerminal(
    key: string,
    projectId: string,
    kind: TerminalKind,
    label: string,
  ): TerminalState {
    return {
      key,
      projectId,
      kind,
      label,
      status: 'idle',
      logs: markRaw(new RingLog<LogLine>(LOG_LIMIT)),
    }
  }

  function ensureTerminal(event: TerminalOpenEvent): TerminalState {
    const existing = terminals[event.terminal]
    if (existing) {
      // 名称可能被改过（自定义命令改名），顺手同步
      existing.label = event.label
      return existing
    }

    const created = createTerminal(event.terminal, event.projectId, event.kind, event.label)
    terminals[event.terminal] = created
    terminalOrder.value = [...terminalOrder.value, event.terminal]
    return created
  }

  /**
   * 打开（或复用）本机环境那个终端，并把它切到前台。
   *
   * 它不属于任何项目，所以主进程不会推 terminal-open —— 整个生命周期都在渲染层，
   * 复用同一套 Tab / 日志 / 滚动机制，安装 npm 全局包时用户看到的就是熟悉的面板。
   */
  function openSystemTerminal(label: string): TerminalState {
    const existing = terminals[SYSTEM_PM_TERMINAL]
    if (existing) {
      existing.label = label
      return existing
    }

    const created = createTerminal(SYSTEM_PM_TERMINAL, '', 'system', label)
    terminals[SYSTEM_PM_TERMINAL] = created
    terminalOrder.value = [...terminalOrder.value, SYSTEM_PM_TERMINAL]

    activeTerminal.value = SYSTEM_PM_TERMINAL
    terminalCollapsed.value = false
    return created
  }

  /** 往系统终端补一行输出；走批量通道，与项目日志同一套节奏 */
  function appendSystemLog(text: string, stream: LogLine['stream'] = 'out'): void {
    if (!terminals[SYSTEM_PM_TERMINAL])
      return
    pushPending({
      terminal: SYSTEM_PM_TERMINAL,
      projectId: '',
      stream,
      text,
      time: new Date().toLocaleTimeString('zh-CN', { hour12: false }),
    })
    scheduleFlush()
  }

  /**
   * 报告系统终端的状态（environment store 安装全局包时调用）。
   *
   * 系统终端不经过主进程的状态事件，它的 status / 当前命令 / 起止只能由渲染层这边写；
   * 写入口收敛在这一个 action 里 —— 字段口径与 onStatus 的终端级状态一致，
   * 只覆盖调用方给到的字段（收尾时不带 currentCommand，那行命令还该留在 Tab 上）。
   */
  function setSystemTerminalStatus(
    status: ProcessStatusEvent['status'],
    fields: {
      currentCommand?: string
      startedAt?: number | undefined
      durationMs?: number
    } = {},
  ): void {
    const target = terminals[SYSTEM_PM_TERMINAL]
    if (!target)
      return
    target.status = status
    if ('currentCommand' in fields)
      target.currentCommand = fields.currentCommand
    if ('startedAt' in fields)
      target.startedAt = fields.startedAt
    if ('durationMs' in fields)
      target.durationMs = fields.durationMs
  }

  function onTerminalOpen(event: TerminalOpenEvent): void {
    ensureTerminal(event)
    activeTerminal.value = event.terminal
    terminalCollapsed.value = false
  }

  /** 关掉一个终端；正在跑的那个不允许关，否则进程还在却再也看不到输出 */
  function closeTerminal(key: string): void {
    const target = terminals[key]
    if (!target)
      return
    if (RUNNING_STATUS.includes(target.status)) {
      notifyWarning('该终端正在执行命令，请先停止再关闭')
      return
    }

    delete terminals[key]
    terminalOrder.value = terminalOrder.value.filter(item => item !== key)
    // 丢弃尚未写入的批次，避免关掉后又冒出来
    dropPendingOf(key)

    if (activeTerminal.value === key) {
      activeTerminal.value = terminalOrder.value[terminalOrder.value.length - 1] ?? null
    }
  }

  /**
   * 日志按帧批量写入。
   *
   * Rust 侧已经按帧聚合过一次（见 src-tauri/src/session.rs），这里再兜一层是因为
   * 同一条通道上还混着系统提示与安装输出；而且批次到了以后要一次性写进环形缓冲、
   * 只把版本号加一次，让 Vue 每帧至多重新渲染一次。
   */
  const pendingLogs: ProcessLogEvent[] = []
  let flushScheduled = false
  let flushTimer: number | null = null

  /**
   * 攒着的日志上限。
   *
   * 窗口最小化到托盘时 rAF 停摆、定时器也被浏览器降到每分钟一次，这期间高产的
   * dev server 能攒下几万条事件；恢复窗口时那一次整批 flush 要在主线程上全建一遍，
   * 界面会卡住。环形缓冲本来只保留最近 5000 行，所以超了整段丢最旧的即可。
   */
  const PENDING_LIMIT = 20000
  const PENDING_DROP = 5000

  /** 定时兜底的间隔：正常一帧内 rAF 就把它冲掉了，这个值只在 rAF 不来时才有意义 */
  const FLUSH_FALLBACK_MS = 200

  function pushPending(event: ProcessLogEvent): void {
    if (pendingLogs.length >= PENDING_LIMIT)
      pendingLogs.splice(0, PENDING_DROP)
    pendingLogs.push(event)
  }

  function dropPendingOf(key: string): void {
    for (let i = pendingLogs.length - 1; i >= 0; i -= 1) {
      if (pendingLogs[i].terminal === key)
        pendingLogs.splice(i, 1)
    }
  }

  function scheduleFlush(): void {
    if (flushScheduled)
      return
    flushScheduled = true
    requestAnimationFrame(flushLogs)
    // 兜底：窗口藏在托盘里时 Chromium 不再给 rAF，只等它日志就永远不落进缓冲
    flushTimer = window.setTimeout(flushLogs, FLUSH_FALLBACK_MS)
  }

  function flushLogs(): void {
    flushScheduled = false
    if (flushTimer !== null) {
      window.clearTimeout(flushTimer)
      flushTimer = null
    }
    if (!pendingLogs.length)
      return

    const batch = pendingLogs.splice(0, pendingLogs.length)

    // 同一帧里同一个终端可能来好几条，先归堆再整批写入
    const grouped = new Map<string, LogLine[]>()
    for (const event of batch) {
      // 终端被用户关掉了就丢弃后续输出，不要凭日志把它复活
      if (!terminals[event.terminal])
        continue

      let list = grouped.get(event.terminal)
      if (!list) {
        list = []
        grouped.set(event.terminal, list)
      }
      list.push({
        id: ++logSeq,
        time: event.time,
        stream: event.stream,
        text: event.text,
      })
    }

    if (!grouped.size)
      return

    for (const [key, list] of grouped) {
      terminals[key]?.logs.pushMany(list)
    }
    // 版本号只加一次：这一帧新增的所有行共用一个渲染批次
    logVersion.value += 1
  }

  function onLog(payload: ProcessLogPayload): void {
    // 主进程批量通道推的是一整批；单条直发的是系统提示这类零散消息
    const events = Array.isArray(payload)
      ? payload
      : [payload]

    for (const event of events) {
      if (terminals[event.terminal]) {
        pushPending(event)
        continue
      }

      // 系统 / 错误提示可能来自命令之外的动作（如「打开产物目录」），没有绑定到
      // 具体命令终端。落到该项目当前已有的任一终端，免得这些信息凭空消失；
      // 已关闭的终端不在 terminalOrder 里，所以不会把已关的 Tab 复活。
      if (event.stream !== 'sys' && event.stream !== 'err')
        continue

      const fallback = terminalOrder.value
        .map(key => terminals[key])
        .find(item => item && item.projectId === event.projectId)
      if (fallback)
        pushPending({ ...event, terminal: fallback.key })
    }

    if (pendingLogs.length)
      scheduleFlush()
  }

  function onStatus(event: ProcessStatusEvent): void {
    // 终端级状态先取出来：目标级状态要借它认「这次状态来自哪一类」
    const target = terminals[event.terminal]
    const lane = laneKeyOfTerminal(event.terminal)
    const laneRt = ensureLane(event.projectId, lane)

    // 分项级状态：启动 / 打包 / 安装 / 自定义命令各记各的，互不覆盖
    laneRt.status = event.status
    laneRt.pid = event.pid
    laneRt.currentCommand = event.currentCommand
    laneRt.startedAt = event.startedAt
    laneRt.durationMs = event.durationMs
    laneRt.exitCode = event.exitCode
    laneRt.port = event.port ?? laneRt.port
    // 事件只可能来自 Workbench 自己的子进程，这一项之前探测出来的「外部运行」到此为止
    laneRt.external = false

    const ended = event.status === 'idle' || event.status === 'failed' || event.status === 'success'
    if (ended) {
      laneRt.startedAt = undefined
      if (event.status !== 'failed')
        laneRt.pid = undefined
      // 开发服务结束：端口随会话一起失效（下次启动由日志里认出的新端口写回）
      if (lane === 'start')
        laneRt.port = undefined
    }

    // 目标级状态：卡片 / 抽屉 / 筛选读汇总后的那一份
    syncRuntime(event.projectId, lane)

    // 终端级状态：Tab 上的圆点与耗时
    if (!target)
      return
    target.status = event.status
    target.pid = event.pid
    target.currentCommand = event.currentCommand
    target.startedAt = event.startedAt
    target.durationMs = event.durationMs
    target.exitCode = event.exitCode
    target.port = event.port ?? target.port

    if (ended) {
      target.startedAt = undefined
      if (event.status !== 'failed')
        target.pid = undefined
      if (target.kind === 'start')
        target.port = undefined
    }

    if (RUNNING_STATUS.includes(event.status))
      terminalCollapsed.value = false
  }

  function onClear(payload: { terminal: string }): void {
    clearTerminalLogs(payload.terminal)
  }

  /**
   * 清空一个终端的显示。
   *
   * 尚未写入的批次一并丢弃：清空之后又从缓冲里冒出来几行旧输出，看着像没清干净
   * （与 closeTerminal 里同一条道理）。清空本身也是一次变化，版本号要跟着动，
   * 否则旧行会留在 DOM 上。
   */
  function clearTerminalLogs(key: string): void {
    const target = terminals[key]
    if (!target)
      return

    dropPendingOf(key)
    target.logs.clear()
    logVersion.value += 1
  }

  /** 切到某个终端并把面板展开 */
  function focusTerminal(projectId: string, key: TerminalKey): void {
    const terminal = terminalKeyOf(projectId, key)
    // 主进程的 terminal-open 会补齐终端；这里先把选中态与展开状态准备好
    activeTerminal.value = terminal
    terminalCollapsed.value = false
  }

  /** 目标被移除 / 删除时，连带清掉它的终端 */
  function dropTerminalsOf(projectId: string): void {
    for (const key of [...terminalOrder.value]) {
      if (terminals[key]?.projectId === projectId) {
        delete terminals[key]
      }
    }
    terminalOrder.value = terminalOrder.value.filter(key => !!terminals[key])
    if (activeTerminal.value && !terminals[activeTerminal.value]) {
      activeTerminal.value = terminalOrder.value[terminalOrder.value.length - 1] ?? null
    }
  }

  // ---------- 端口：检测运行状态 / 停止 ----------

  /**
   * 起命令前确认监听端口没有被别人占着。
   *
   * 占着就问一次「结束进程并启动」—— 这多半是上次没关干净的开发服务；用户取消或结束失败都返回
   * false，调用方直接中止启动。端口空着但本地还记着「外部运行中」时，顺手把状态收回来。
   * 项目启动与命令卡片启动共用这一套，两边的确认文案与行为才一致。
   */
  async function ensurePortFree(id: string, lane: TerminalKey, port: number | undefined): Promise<boolean> {
    if (!port)
      return true

    const check = await window.workbench.checkPort(port)
    if (!check.ok || !check.data) {
      // 问不到占用情况就放行：拦着不让启动比「可能撞端口」更糟
      console.warn('检测端口失败', check.error)
      return true
    }
    const info = check.data
    const rt = ensureLane(id, lane)
    if (!info.inUse) {
      if (rt.external) {
        // 端口已经空出来，之前探测到的「外部运行中」不再成立
        rt.status = 'idle'
        rt.external = false
        rt.pid = undefined
        rt.port = undefined
        syncRuntime(id, lane)
      }
      return true
    }

    const agreed = await confirmAction(
      `端口 ${port} 已被 ${describeHolder(info)} 占用，是否结束该进程后重新启动？`,
      '端口被占用',
      { confirmButtonText: '结束进程并启动' },
    )
    if (!agreed)
      return false

    const killed = await window.workbench.killPortProcess(port)
    if (!killed.ok) {
      notifyError(killed.error ?? '结束占用进程失败')
      return false
    }
    return true
  }

  /**
   * 检测一个目标是否已经在运行。判据是端口占用：优先用它配置的端口，
   * 没配置就回退到本次会话里从启动日志识别到的那个。
   *
   * 命中的分项打上 external 标记 —— 这种进程没有 Workbench 的句柄，也没有日志，
   * 卡片上的「停止」会改成按端口结束。
   *
   * silent 用于启动时的批量检测：只更新状态，不打扰用户。
   */
  async function detectTarget(
    target: ProcessTarget,
    options: { silent?: boolean } = {},
  ): Promise<DetectResult> {
    const rt = ensureLane(target.id, target.lane)
    // Workbench 自己启动的进程，状态本来就准，不必再探；
    // 而探测出来的「外部运行中」只是个快照，要重新确认（服务可能已经被人停了）
    if (!rt.external && RUNNING_STATUS.includes(rt.status)) {
      if (!options.silent)
        notifyInfo(target.busyHint)
      return { running: true, known: true }
    }

    const port = target.port ?? rt.port
    if (!port) {
      if (!options.silent)
        notifyWarning(target.noPortHint)
      return { running: false, known: false }
    }

    const check = await window.workbench.checkPort(port)
    if (!check.ok || !check.data) {
      // 探测本身失败（超时 / 通道出错）：端口状态未知，绝不能当成空闲去清记录。
      // 写 error.log 留证，调用方据此保留端口不清（见 projects.detect）。
      const error = check.error ?? '未知错误'
      console.warn('检测端口失败', error)
      logPortProbeFailure(port, target, error)
      return { running: false, known: false }
    }
    const info = check.data
    if (info.inUse) {
      rt.status = 'running'
      rt.external = true
      rt.port = port
      rt.pid = info.pid ?? undefined
      syncRuntime(target.id, target.lane)
      if (!options.silent) {
        notifySuccess(
          `端口 ${port} 已被 ${describeHolder(info)} 占用，${target.subject}已在运行`,
        )
      }
      return { running: true, known: true }
    }

    // 端口确认空闲：之前探测到的外部运行已经结束，把状态收回来
    if (rt.external) {
      rt.status = 'idle'
      rt.external = false
      rt.pid = undefined
      rt.port = undefined
      syncRuntime(target.id, target.lane)
    }
    if (!options.silent)
      notifyInfo(`端口 ${port} 空闲，${target.subject}未在运行`)
    return { running: false, known: true }
  }

  /**
   * 停止一个目标。
   *
   * 探测到的外部服务没有进程句柄，只能按端口结束 —— 杀的是 Workbench 之外的进程，
   * 所以先确认一次。真正的停止动作由调用方给：项目与命令走的是不同的通道
   * （项目按目标类别命中对应会话，命令只有一条）。
   */
  async function stopTarget(
    target: ProcessTarget,
    stop: () => Promise<Result<null>>,
  ): Promise<boolean> {
    const rt = laneRuntimes[target.id]?.[target.lane]

    // 按端口结束只针对「这一类是外部探测出来的那份运行态」：同一项目里别的类别
    // （打包 / 安装 / 另一条会话）照旧走下面的 stop()。
    if (rt?.external && rt.port && rt.status === 'running') {
      const agreed = await confirmAction(
        `将结束【${target.name}】占用【${rt.port}】端口。确定吗？`,
        '结束外部进程',
        { confirmButtonText: '结束进程' },
      )
      if (!agreed)
        return false

      const killed = await window.workbench.killPortProcess(rt.port)
      if (!killed.ok) {
        notifyError(killed.error ?? '结束进程失败')
        return false
      }
      rt.status = 'idle'
      rt.external = false
      rt.pid = undefined
      rt.port = undefined
      syncRuntime(target.id, target.lane)
      return true
    }

    const result = await stop()
    if (!result.ok) {
      notifyError(result.error ?? '停止失败')
      return false
    }
    return true
  }

  /**
   * 启动命令自己退出、按端口也没探到服务：把这次启动落成失败。
   *
   * 只由 projects store 在启动退出复核后调用（见 `verifyStartResult`）；端口探测失败（未知）
   * 时不要用 —— 那可能是服务还没起来，不是启动失败。
   */
  function failStart(id: string): void {
    const rt = ensureLane(id, 'start')
    rt.status = 'failed'
    rt.external = false
    rt.pid = undefined
    rt.startedAt = undefined
    syncRuntime(id, 'start')

    for (const target of terminalsOfProject(id)) {
      if (target.kind !== 'start')
        continue
      target.status = 'failed'
      target.pid = undefined
      target.startedAt = undefined
    }
  }

  // ---------- 事件订阅 ----------

  /** 后端推来的日志 / 状态 / 终端开关都归这里管（由 store 的 init 统一调用） */
  function installListeners(): void {
    window.workbench.onLog(onLog)
    window.workbench.onStatus(onStatus)
    window.workbench.onTerminalOpen(onTerminalOpen)
    window.workbench.onClear(onClear)
    // npm 全局安装的输出原样进系统终端（「最后一行顶在卡片上」那份由环境 store 自己订阅）
    window.workbench.onPmInstallLog(event => appendSystemLog(event.text))
  }

  // ---------- 派生数据 ----------

  /** 终端面板里的 Tab，按创建顺序 */
  const terminalList = computed(() =>
    terminalOrder.value
      .map(key => terminals[key])
      .filter((item): item is TerminalState => !!item),
  )

  /** 当前选中的终端 */
  const activeTerminalState = computed(() =>
    activeTerminal.value
      ? terminals[activeTerminal.value] ?? null
      : null,
  )

  /**
   * 当前终端的日志快照。
   *
   * 显式依赖 logVersion：缓冲数组被 markRaw 掉了，Vue 看不见它的写入，
   * 这个计数器就是「有新行」的信号。调用方拿到的是一个新数组，
   * 不该拿去写，只用于渲染与导出。
   */
  const activeLogs = computed<LogLine[]>(() => {
    void logVersion.value
    return activeTerminalState.value?.logs.toArray() ?? []
  })

  return {
    // 运行态
    runtimes,
    runtimeOf,
    laneRuntimeOf,
    laneKind,
    forgetRuntime,
    waitForIdle,
    // 终端
    terminals,
    terminalList,
    terminalOf,
    terminalsOfProject,
    terminalKeyOf,
    activeTerminal,
    setActiveTerminal,
    activeTerminalState,
    activeLogs,
    /**
     * 日志缓冲区的变化计数（见文件顶部的 logVersion）。
     * 缓冲区本身不参与响应式，依赖它才能知道「有新的日志行」。
     */
    logVersion,
    terminalCollapsed,
    setTerminalCollapsed,
    terminalHeight,
    setTerminalHeight,
    terminalButtonTop,
    setTerminalButtonTop,
    ensureTerminal,
    openSystemTerminal,
    appendSystemLog,
    setSystemTerminalStatus,
    closeTerminal,
    focusTerminal,
    clearTerminalLogs,
    dropTerminalsOf,
    installListeners,
    // 端口
    ensurePortFree,
    detectTarget,
    stopTarget,
    failStart,
  }
})
