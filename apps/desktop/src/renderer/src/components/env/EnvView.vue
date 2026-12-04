<script setup lang="ts">
import { Cpu, Refresh } from '@element-plus/icons-vue'
import { computed, onActivated, onMounted } from 'vue'
import EmptyState from '@/components/EmptyState.vue'
import PanelLoading from '@/components/PanelLoading.vue'
import { useEnvironmentStore } from '@/stores/environment'
import EnvRuntimeCard from './EnvRuntimeCard.vue'
import EnvServiceCard from './EnvServiceCard.vue'

/**
 * 环境配置页：本机运行时（只展示）+ 本地服务（可启停）。
 *
 * 进页面扫一次；30 秒内来回切页不重扫（store 里拦）。首屏没有快照时给加载态，
 * 首次探测失败时给空态 —— 不把「还没问到」画成「没有装」。
 *
 * 身份色只在卡片根节点上声明（`.env-node` 等），子组件的 scoped 样式消费
 * `--env-accent*`；运行 / 停止 / 启动中仍走 `--st-*` 那套状态色，两套不混。
 */
const environment = useEnvironmentStore()

const runtimes = computed(() => environment.envSnapshot?.runtimes ?? [])
const services = computed(() => environment.envSnapshot?.services ?? [])

const detectedRuntimes = computed(() =>
  runtimes.value.filter(runtime => Boolean(runtime.executable)).length,
)
const runningServices = computed(() =>
  services.value.filter(service => service.state === 'running').length,
)

const lastScanText = computed(() => {
  const scannedAt = environment.envSnapshot?.scannedAt
  if (!scannedAt)
    return '—'
  const date = new Date(scannedAt)
  const pad = (value: number): string => String(value).padStart(2, '0')
  return `${pad(date.getHours())}:${pad(date.getMinutes())}:${pad(date.getSeconds())}`
})

const firstLoading = computed(() => environment.envScanning && !environment.envSnapshot)
const firstError = computed(() => !environment.envSnapshot && environment.envError)

/** mounted 与 activated 挨着各来一次，用闸只放一个（与网关 / ETF 同一模式） */
let entering = false

async function enter(): Promise<void> {
  if (entering)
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

function refresh(): void {
  void environment.scanEnv(true)
}

function actionOf(id: string): 'starting' | 'stopping' | null {
  return environment.envAction?.id === id ? environment.envAction.kind : null
}
</script>

<template>
  <main class="env-view page">
    <header class="page-head">
      <div class="page-head__title">
        <div class="eyebrow">
          本机环境
        </div>
        <h1>环境配置</h1>
        <p class="page-sub">
          本机运行时与本地服务 · 上次检测 {{ lastScanText }}
        </p>
      </div>

      <div class="page-head__side">
        <span class="summary">
          <span><b>{{ detectedRuntimes }}</b> 个运行时</span>
          <span class="summary__sep" />
          <span><b>{{ runningServices }}</b> 个服务运行中</span>
        </span>
        <el-button
          size="small"
          :icon="Refresh"
          :loading="environment.envScanning"
          @click="refresh"
        >
          重新检测
        </el-button>
      </div>
    </header>

    <PanelLoading v-if="firstLoading" text="正在检测本机环境…" />

    <EmptyState
      v-else-if="firstError"
      :icon="Cpu"
      text="本机环境检测失败"
      :hint="environment.envError"
      tone="error"
    >
      <template #actions>
        <el-button type="primary" :icon="Refresh" @click="refresh">
          重新检测
        </el-button>
      </template>
    </EmptyState>

    <template v-else>
      <p v-if="environment.envError" class="env-note">
        上次检测失败：{{ environment.envError }}，下面是上一次的结果。
      </p>

      <section class="section">
        <header class="section__head">
          <h2>运行时</h2>
          <span class="section__count">{{ runtimes.length }} 个已检测</span>
          <span class="section__note">仅展示</span>
        </header>
        <div class="runtime-grid">
          <EnvRuntimeCard
            v-for="runtime in runtimes"
            :key="runtime.id"
            :runtime="runtime"
            :class="`env-${runtime.id}`"
          />
        </div>
      </section>

      <section class="section">
        <header class="section__head">
          <h2>本地服务</h2>
          <span class="section__count">{{ runningServices }} / {{ services.length }} 运行中</span>
        </header>
        <div class="service-grid">
          <EnvServiceCard
            v-for="service in services"
            :key="service.id"
            :service="service"
            :action="actionOf(service.id)"
            :class="`env-${service.id}`"
            @start="environment.startService(service.id)"
            @stop="environment.stopService(service.id)"
            @choose="environment.chooseServiceExecutable(service.id)"
            @refresh="refresh"
          />
        </div>
      </section>

      <footer class="page-foot">
        <i class="dot" />
        <span>仅读取本机环境，不修改系统环境变量</span>
        <span class="page-foot__time">状态由端口与进程判定 · 上次检测 {{ lastScanText }}</span>
      </footer>
    </template>
  </main>
</template>

<style scoped>
/* ---------- 页壳 ---------- */
.env-view {
  gap: 22px;
  padding: 14px 8px 16px;
  overflow: auto;
}

.env-view::-webkit-scrollbar { width: 10px; height: 10px; }

/* ---------- 页头 ---------- */
.page-head {
  display: flex;
  align-items: flex-end;
  justify-content: space-between;
  gap: 24px;
  padding: 2px 2px 0;
}

.page-head__title { min-width: 0; }

.eyebrow {
  margin-bottom: 8px;
  color: var(--ink-3);
  font-family: var(--font-mono);
  font-size: 10px;
  font-weight: 500;
  letter-spacing: 0.16em;
  text-transform: uppercase;
}

.page-head h1 {
  margin: 0;
  color: var(--ink);
  font-size: 21px;
  font-weight: 650;
  letter-spacing: -0.015em;
  line-height: 1.2;
}

.page-sub {
  margin: 6px 0 0;
  color: var(--ink-3);
  font-size: 12px;
}

.page-head__side {
  display: flex;
  align-items: center;
  gap: 12px;
  padding-bottom: 2px;
}

.summary {
  display: flex;
  align-items: center;
  gap: 9px;
  color: var(--ink-3);
  font-size: 11px;
  white-space: nowrap;
}

.summary b { color: var(--ink-2); font-weight: 600; }
.summary__sep { width: 1px; height: 11px; background: var(--border-strong); opacity: 0.55; }

.env-note {
  margin: -8px 2px 0;
  color: var(--st-run);
  font-size: 11px;
  line-height: 1.6;
}

/* ---------- 分组 ---------- */
.section {
  display: flex;
  flex-direction: column;
  gap: 10px;
}

.section__head {
  display: flex;
  align-items: baseline;
  gap: 8px;
  padding: 0 2px;
}

.section__head h2 {
  margin: 0;
  color: var(--ink);
  font-size: 13px;
  font-weight: 600;
  letter-spacing: 0.01em;
}

.section__count { color: var(--ink-3); font-size: 10.5px; }
.section__note { margin-left: auto; color: var(--ink-3); font-size: 10.5px; }

/* 运行时与服务同一套三列网格：卡片同宽，页面上两段的行节奏一致 */
.runtime-grid,
.service-grid {
  display: grid;
  grid-template-columns: repeat(3, minmax(0, 1fr));
  gap: 12px;
}

/* ---------- 页脚 ---------- */
.page-foot {
  display: flex;
  align-items: center;
  gap: 8px;
  margin-top: auto;
  padding: 12px 2px 0;
  border-top: 1px solid var(--border);
  color: var(--ink-3);
  font-size: 10.5px;
}

.page-foot .dot {
  flex: none;
  width: 5px;
  height: 5px;
  border-radius: 50%;
  background: var(--st-ok);
}

.page-foot__time { margin-left: auto; font-variant-numeric: tabular-nums; }

/* ---------- 环境身份色 ----------
 * 只落在图标、版本标签、卡片上沿与左上角色晕上；状态色不参与。
 * 暗色各提亮一档，避免在深底上发闷。 */
.env-node { --env-accent: #3f8c2f; --env-accent-soft: rgba(63, 140, 47, 0.1); --env-accent-line: rgba(63, 140, 47, 0.55); }
.env-java { --env-accent: #b8482a; --env-accent-soft: rgba(184, 72, 42, 0.1); --env-accent-line: rgba(184, 72, 42, 0.55); }
.env-python { --env-accent: #1f7a66; --env-accent-soft: rgba(31, 122, 102, 0.1); --env-accent-line: rgba(31, 122, 102, 0.55); }
.env-mysql { --env-accent: #286b90; --env-accent-soft: rgba(40, 107, 144, 0.1); --env-accent-line: rgba(40, 107, 144, 0.55); }
.env-redis { --env-accent: #a8323f; --env-accent-soft: rgba(168, 50, 63, 0.1); --env-accent-line: rgba(168, 50, 63, 0.55); }

:root[data-theme='dark'] .env-node { --env-accent: #8bd47a; --env-accent-soft: rgba(139, 212, 122, 0.13); --env-accent-line: rgba(139, 212, 122, 0.55); }
:root[data-theme='dark'] .env-java { --env-accent: #f08a68; --env-accent-soft: rgba(240, 138, 104, 0.13); --env-accent-line: rgba(240, 138, 104, 0.55); }
:root[data-theme='dark'] .env-python { --env-accent: #5fc7a0; --env-accent-soft: rgba(95, 199, 160, 0.13); --env-accent-line: rgba(95, 199, 160, 0.55); }
:root[data-theme='dark'] .env-mysql { --env-accent: #6cb3d9; --env-accent-soft: rgba(108, 179, 217, 0.13); --env-accent-line: rgba(108, 179, 217, 0.55); }
:root[data-theme='dark'] .env-redis { --env-accent: #ef8390; --env-accent-soft: rgba(239, 131, 144, 0.13); --env-accent-line: rgba(239, 131, 144, 0.55); }

@media (max-width: 1120px) {
  .runtime-grid,
  .service-grid { grid-template-columns: repeat(2, minmax(0, 1fr)); }
}

@media (max-width: 760px) {
  .runtime-grid,
  .service-grid { grid-template-columns: minmax(0, 1fr); }
  .page-head { flex-direction: column; align-items: flex-start; gap: 12px; }
  .page-head__side { flex-wrap: wrap; }
}
</style>
