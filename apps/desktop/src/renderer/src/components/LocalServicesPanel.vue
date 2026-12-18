<script setup lang="ts">
import type { EnvServiceId } from '@workbench/environment'
import type { EnvService } from '@/types'
import { Refresh, Star, Warning } from '@element-plus/icons-vue'
import { formatConnections, formatUptime } from '@workbench/environment'
/**
 * 首页「本地服务」卡片：**只画固定到首页的那几个服务**（MySQL / Redis）的紧凑版。
 *
 * 固定与否在环境配置页每张服务卡上那颗星标按钮上切换（`stores/environment.ts` 的
 * `toggleServiceHome`），本机设置项 `envHomeServices` 落盘。固定的服务**停着也在** ——
 * 这一行右侧那颗「启动」就是首页的一键启动；没固定的不画，一个都没固定时给空态指路。
 *
 * 与环境配置页是同一份快照、同一套启停动作，这里只把「状态、端口、跑了多久」压成一行：
 * 身份图标 + 名称版本 + 「端口 · 已运行 · 连接」+ 状态与动作。详情（配置文件、数据目录、
 * 可执行文件）留在环境配置页，卡片不重复一遍。
 *
 * **在运行与否仍以端口 + 映像名判定**（Rust `env.rs`），这里不做任何推断；启动 / 停止期间
 * 状态换成琥珀色的「启动中… / 停止中…」，动作结束后以重扫回来的快照为准，不看命令退出码。
 *
 * 有固定的服务时，进卡片扫一次（首页是默认页，多数时候等于应用起来就扫），之后每次切回
 * 首页再问一次 —— 30 秒内重复进页面由 store 拦下，不反复起探测线程。一个都没固定时不扫
 * （卡片只是空态）；之后固定了一个，watch 立刻补扫。手动刷新走标题栏那颗按钮。
 */
import { computed, onActivated, onMounted, watch } from 'vue'
import EnvGlyph from '@/components/env/EnvGlyph.vue'
import PanelLoading from '@/components/PanelLoading.vue'
import { useEnvironmentStore } from '@/stores/environment'
import { useNavStore } from '@/stores/nav'

const environment = useEnvironmentStore()
const nav = useNavStore()

/** 固定到首页的服务 id（顺序取设置里那份收敛过的清单） */
const pinnedIds = computed(() => environment.homeServices)
const services = computed(() => (environment.envSnapshot?.services ?? [])
  .filter(service => pinnedIds.value.includes(service.id as EnvServiceId)))
const runningCount = computed(() =>
  services.value.filter(service => service.state === 'running').length,
)

/** 固定的服务还没扫出快照、也还没报错 = 第一次扫描还没回来（卡片挂载时已发起） */
const loading = computed(() =>
  pinnedIds.value.length > 0 && !environment.envSnapshot && !environment.envError,
)
/** 第一次扫描就失败、拿不到旧结果：如实说检测失败，不画成「没有服务」 */
const failed = computed(() =>
  pinnedIds.value.length > 0 && !environment.envSnapshot && Boolean(environment.envError),
)

/** mounted 与 activated 挨着各来一次，用闸只放一个（与环境页同一模式） */
let entering = false

async function enter(): Promise<void> {
  // 一个都没固定：这张卡只是空态，不必为它起探测线程
  if (!pinnedIds.value.length || entering)
    return
  entering = true
  try {
    await environment.scanEnv()
  }
  finally {
    entering = false
  }
}

onMounted(() => {
  void enter()
})

onActivated(() => {
  void enter()
})

// 在环境配置页刚固定一个：卡片还活着（KeepAlive），立刻补一次扫描
watch(() => pinnedIds.value.join(','), () => void enter())

function refresh(): void {
  void environment.scanEnv(true)
}

/** 空态里那颗按钮：去环境配置页挑服务（固定到首页的开关在服务卡上） */
function openEnv(): void {
  void nav.setActiveView('env')
}

type Tone = 'run' | 'busy' | 'idle' | 'fail'
type RowAction = 'start' | 'stop' | 'choose' | 'refresh'

interface ServiceRow {
  service: EnvService
  kind: EnvServiceId
  status: string
  tone: Tone
  /** 端口 / 运行时长 / 连接数那句话 */
  metrics: string
  action: RowAction | null
  actionLabel: string
}

const ACTION_LABELS: Record<RowAction, string> = {
  start: '启动',
  stop: '停止',
  choose: '选择程序',
  refresh: '重新检测',
}

/**
 * 一行服务的状态。动作态优先于探测结果：正在启动时端口可能还没通，
 * 这时候显示「已停止」会让人以为这一下没生效。
 */
function statusOf(state: string): { text: string, tone: Tone } {
  switch (state) {
    case 'starting':
      return { text: '启动中…', tone: 'busy' }
    case 'stopping':
      return { text: '停止中…', tone: 'busy' }
    case 'running':
      return { text: '运行中', tone: 'run' }
    case 'stopped':
      return { text: '已停止', tone: 'idle' }
    case 'missing':
      return { text: '未检测到', tone: 'idle' }
    case 'conflict':
      return { text: '端口被占用', tone: 'fail' }
    default:
      return { text: '检测失败', tone: 'fail' }
  }
}

/** 动作入口跟着状态走：运行中只能停、已停止只能启、找不到程序先选程序、端口冲突 / 检测失败先重扫 */
function actionOf(state: string): RowAction | null {
  if (state === 'running')
    return 'stop'
  if (state === 'stopped')
    return 'start'
  if (state === 'missing')
    return 'choose'
  if (state === 'conflict' || state === 'unknown')
    return 'refresh'
  return null
}

/** 端口那一行短说：运行中补上时长与连接数，其余的只说端口与状态里的人话 */
function metricsOf(service: EnvService, state: string): string {
  const port = `端口 ${service.port}`
  if (state === 'running')
    return `${port} · 已运行 ${formatUptime(service.uptimeSecs)} · ${formatConnections(service.connections)} 连接`
  if (state === 'conflict')
    return `${port} · 被其他程序占用`
  if (state === 'missing')
    return `${port} · 没找到可执行文件`
  if (state === 'unknown')
    return `${port} · 检测失败`
  return port
}

const rows = computed<ServiceRow[]>(() => services.value.map((service) => {
  const action = environment.envAction?.id === service.id
    ? environment.envAction.kind
    : null
  const state = action
    ?? ([
      'running',
      'stopped',
      'missing',
      'conflict',
      'unknown',
    ].includes(service.state)
      ? service.state
      : 'unknown')
  const status = statusOf(state)
  const rowAction = action
    ? null
    : actionOf(state)
  return {
    service,
    kind: service.id as EnvServiceId,
    status: status.text,
    tone: status.tone,
    metrics: metricsOf(service, state),
    action: rowAction,
    actionLabel: rowAction ? ACTION_LABELS[rowAction] : '',
  }
}))

function act(row: ServiceRow): void {
  if (row.action === 'start')
    void environment.startService(row.service.id)
  else if (row.action === 'stop')
    void environment.stopService(row.service.id)
  else if (row.action === 'choose')
    void environment.chooseServiceExecutable(row.service.id)
  else if (row.action === 'refresh')
    refresh()
}
</script>

<template>
  <article class="panel">
    <header class="panel__head">
      <span class="eyebrow">本地服务</span>
      <span v-if="services.length" class="head__count">
        {{ runningCount }} / {{ services.length }} 运行中
      </span>
      <button
        v-if="pinnedIds.length"
        class="head__refresh"
        type="button"
        :disabled="environment.envScanning"
        title="重新检测本地服务"
        aria-label="重新检测本地服务"
        @click="refresh"
      >
        <el-icon><Refresh /></el-icon>
      </button>
    </header>

    <PanelLoading v-if="loading" text="正在检测本地服务…" />

    <div v-else-if="failed" class="panel__empty">
      <el-icon class="empty__icon">
        <Warning />
      </el-icon>
      <span>本地服务检测失败</span>
      <button class="panel__link" type="button" @click="refresh">
        重新检测
      </button>
    </div>

    <div v-else-if="!pinnedIds.length" class="panel__empty">
      <el-icon class="empty__icon">
        <Star />
      </el-icon>
      <span>还没有固定到首页的服务</span>
      <span class="pin-empty__hint">在环境配置里点「固定到首页」</span>
      <button class="panel__link" type="button" @click="openEnv">
        去环境配置
      </button>
    </div>

    <div v-else-if="!rows.length" class="panel__empty">
      <el-icon class="empty__icon">
        <Warning />
      </el-icon>
      <span>没有可管理的本地服务</span>
    </div>

    <ul v-else class="svcs panel__scroll">
      <li
        v-for="row in rows"
        :key="row.service.id"
        class="svc"
        :class="`env-${row.service.id}`"
        :title="row.service.note || ''"
      >
        <span class="svc__glyph">
          <EnvGlyph :kind="row.kind" />
        </span>

        <div class="svc__main">
          <div class="svc__line">
            <span class="svc__name truncate">{{ row.service.name }}</span>
            <span v-if="row.service.version" class="svc__ver">{{ row.service.version }}</span>
          </div>
          <div class="svc__metrics mono" :title="row.metrics">
            {{ row.metrics }}
          </div>
        </div>

        <div class="svc__side">
          <span class="status" :class="`status--${row.tone}`">
            <i class="dot" />
            {{ row.status }}
          </span>
          <el-button
            v-if="row.action"
            class="svc__act"
            link
            size="small"
            :type="row.action === 'start' ? 'primary' : undefined"
            @click="act(row)"
          >
            {{ row.actionLabel }}
          </el-button>
        </div>
      </li>
    </ul>
  </article>
</template>

<style scoped>
/* 卡片高度由外层给定：面板填满它，服务行多了在中间那块滚动区里滚 */
.panel {
  flex: 1 1 auto;
  min-height: 0;
}

.eyebrow {
  margin-right: auto;
}

.head__count {
  flex: none;
  color: var(--ink-3);
  font-size: var(--fs-micro);
  font-variant-numeric: tabular-nums;
  white-space: nowrap;
}

.head__refresh {
  display: grid;
  flex-shrink: 0;
  place-items: center;
  width: 20px;
  height: 20px;
  padding: 0;
  border: 0;
  background: transparent;
  color: var(--ink-3);
  font-size: 12px;
  cursor: pointer;
  transition: color 0.15s ease;
}

.head__refresh:hover:not(:disabled) {
  color: var(--ink);
}

.head__refresh:disabled {
  cursor: default;
  opacity: 0.5;
}

/* 空态第二行：说清「去哪儿固定」，比正文轻一档 */
.pin-empty__hint {
  max-width: 32ch;
  color: var(--ink-3);
  font-size: var(--fs-micro);
  line-height: 1.6;
}

/* 空态图标压一档：这张卡只有 160px 高，32px 的图会把三行字顶出卡片 */
.panel__empty .empty__icon {
  font-size: 26px;
}

/* ---------- 服务清单 ---------- */

.svcs {
  display: flex;
  flex-direction: column;
  gap: var(--sp-3);
  flex: 1 1 auto;
  min-height: 0;
  margin-block: 0;
  padding-left: 0;
  overflow-y: auto;
  list-style: none;
}

.svc {
  display: flex;
  align-items: center;
  gap: var(--sp-2);
  min-width: 0;
}

/* 身份色只落在这枚图标底与图标上（--env-accent 来自 global.css 的 .env-mysql / .env-redis） */
.svc__glyph {
  display: grid;
  flex: none;
  place-items: center;
  width: 24px;
  height: 24px;
  padding: 5px;
  border-radius: 7px;
  background: color-mix(in srgb, var(--env-accent) 14%, transparent);
  color: var(--env-accent);
  box-shadow: inset 0 0 0 1px color-mix(in srgb, var(--env-accent) 12%, transparent);
}

.svc__main {
  flex: 1 1 auto;
  min-width: 0;
}

.svc__line {
  display: flex;
  align-items: baseline;
  gap: var(--sp-2);
  min-width: 0;
}

.svc__name {
  flex: none;
  color: var(--ink);
  font-size: var(--fs-meta);
  font-weight: 600;
}

.svc__ver {
  min-width: 0;
  overflow: hidden;
  color: var(--ink-3);
  font-size: var(--fs-micro);
  text-overflow: ellipsis;
  white-space: nowrap;
}

.svc__metrics {
  margin-top: 3px;
  overflow: hidden;
  color: var(--ink-3);
  font-size: var(--fs-micro);
  font-variant-numeric: tabular-nums;
  text-overflow: ellipsis;
  white-space: nowrap;
}

/* 右侧一列：状态在上、动作入口在下，两端对齐 */
.svc__side {
  display: flex;
  flex: none;
  flex-direction: column;
  align-items: flex-end;
  gap: 2px;
}

.status {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  color: var(--ink-3);
  font-size: var(--fs-micro);
  white-space: nowrap;
}

.dot {
  flex: none;
  width: 5px;
  height: 5px;
  border-radius: 50%;
  background: var(--st-idle);
}

.status--run .dot { background: var(--st-ok); }
.status--busy { color: var(--st-run); }
.status--busy .dot { background: var(--st-run); }
.status--fail { color: var(--st-fail); }
.status--fail .dot { background: var(--st-fail); }
.status--idle .dot { background: var(--st-idle); }

/* 链接按钮收一档高度：两行服务之间不放分割线，靠这一列自己的上下沿对齐 */
.svc__act {
  height: 18px;
  padding: 0;
  font-size: var(--fs-micro);
}
</style>
