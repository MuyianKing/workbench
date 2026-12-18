<script setup lang="ts">
import type { EnvServiceId } from '@workbench/environment'
import type { EnvService } from '@/types'
import { Refresh, Setting, Star, StarFilled, SwitchButton, VideoPlay } from '@element-plus/icons-vue'
import { formatConnections, formatUptime } from '@workbench/environment'
import { computed } from 'vue'
import EnvGlyph from './EnvGlyph.vue'

/**
 * 本地服务卡片：MySQL / Redis 的状态与启停入口。
 *
 * 状态分两层：`service.state` 是探测结果（运行 / 停止 / 未找到 / 端口冲突 / 探测失败），
 * `action` 是正在进行中的动作（启动中 / 停止中）。动作期间按钮禁掉、状态换成琥珀色的
 * 「启动中…」；动作结束后以重扫回来的快照为准，不看退出了什么码。
 */
const props = defineProps<{
  service: EnvService
  action: 'starting' | 'stopping' | null
  /** 是否已固定到首页（首页那张卡片只画固定的服务） */
  home: boolean
}>()

const emit = defineEmits<{
  'start': []
  'stop': []
  'choose': []
  'refresh': []
  'toggle-home': []
}>()

const stateKey = computed(() => {
  if (props.action)
    return props.action
  return [
    'running',
    'stopped',
    'missing',
    'conflict',
    'unknown',
  ].includes(props.service.state)
    ? props.service.state
    : 'unknown'
})

const isRunning = computed(() => stateKey.value === 'running')
const isMissing = computed(() => stateKey.value === 'missing')
const isConflict = computed(() => stateKey.value === 'conflict')
const isUnknown = computed(() => stateKey.value === 'unknown')
const isBusy = computed(() => props.action !== null)

const status = computed(() => {
  switch (stateKey.value) {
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
})

const subtitle = computed(() => props.service.id === 'mysql'
  ? '关系型数据库 · 本地实例'
  : '键值缓存 · 本地实例')

const glyphKind = computed(() => props.service.id as EnvServiceId)

const uptimeLabel = computed(() => isRunning.value ? '已运行' : '运行时长')
const uptimeText = computed(() => isRunning.value
  ? formatUptime(props.service.uptimeSecs)
  : '—')
const connectionText = computed(() => isRunning.value
  ? formatConnections(props.service.connections)
  : '—')
const pidText = computed(() => isRunning.value && typeof props.service.pid === 'number'
  ? String(props.service.pid)
  : '—')

const noteText = computed(() => {
  if (isConflict.value || isUnknown.value)
    return props.service.note || ''
  return ''
})
</script>

<template>
  <article class="panel service-card">
    <header class="service-card__head">
      <span class="icon-tile">
        <EnvGlyph :kind="glyphKind" />
      </span>

      <div class="service-card__identity">
        <div class="service-card__name">
          {{ service.name }}
          <span v-if="service.version" class="tag">{{ service.version }}</span>
        </div>
        <div class="service-card__sub">
          {{ subtitle }}
        </div>
      </div>

      <span class="status" :class="`status--${status.tone}`">
        <i class="dot" />
        {{ status.text }}
      </span>
    </header>

    <p v-if="noteText" class="service-card__note">
      {{ noteText }}
    </p>

    <div class="service-card__stats">
      <div class="stat">
        <span class="stat__k">端口</span>
        <span class="stat__v mono num">{{ service.port }}</span>
      </div>
      <div class="stat">
        <span class="stat__k">进程</span>
        <span class="stat__v mono num" :class="{ 'is-empty': !isRunning }">{{ pidText }}</span>
      </div>
      <div class="stat">
        <span class="stat__k">{{ uptimeLabel }}</span>
        <span class="stat__v num" :class="{ 'is-empty': !isRunning }">{{ uptimeText }}</span>
      </div>
      <div class="stat">
        <span class="stat__k">连接</span>
        <span class="stat__v mono num" :class="{ 'is-empty': !isRunning }">{{ connectionText }}</span>
      </div>
    </div>

    <dl class="service-card__meta">
      <div class="meta-row">
        <dt>配置文件</dt>
        <dd :title="service.configPath || ''">
          {{ service.configPath || '—' }}
        </dd>
      </div>
      <div class="meta-row">
        <dt>数据目录</dt>
        <dd :title="service.dataDir || ''">
          {{ service.dataDir || '—' }}
        </dd>
      </div>
    </dl>

    <footer class="service-card__foot">
      <div class="service-card__exec" :title="service.executable || ''">
        <span class="exec-k">可执行文件</span>
        <span class="exec-v mono">{{ service.executable || '—' }}</span>
      </div>

      <div class="service-card__actions">
        <!-- 固定到首页：只影响首页那张卡片画不画这一行，与服务本身启不启无关 -->
        <el-tooltip :content="home ? '取消固定到首页' : '固定到首页'" placement="top">
          <el-button
            size="small"
            :icon="home ? StarFilled : Star"
            :class="{ 'is-pinned': home }"
            :disabled="isBusy"
            :aria-label="home ? '取消固定到首页' : '固定到首页'"
            @click="emit('toggle-home')"
          />
        </el-tooltip>

        <el-tooltip v-if="!isMissing" content="更换程序" placement="top">
          <el-button
            size="small"
            :icon="Setting"
            :disabled="isBusy"
            aria-label="更换程序"
            @click="emit('choose')"
          />
        </el-tooltip>

        <template v-if="isMissing">
          <el-button
            type="primary"
            size="small"
            :icon="Setting"
            :disabled="isBusy"
            @click="emit('choose')"
          >
            选择程序
          </el-button>
        </template>

        <template v-else-if="isConflict || isUnknown">
          <el-button size="small" :icon="Refresh" :disabled="isBusy" @click="emit('refresh')">
            重新检测
          </el-button>
        </template>

        <template v-else-if="isRunning">
          <el-button
            size="small"
            :icon="SwitchButton"
            :loading="action === 'stopping'"
            :disabled="isBusy && action !== 'stopping'"
            @click="emit('stop')"
          >
            停止
          </el-button>
        </template>

        <template v-else>
          <el-button
            type="primary"
            size="small"
            :icon="VideoPlay"
            :loading="action === 'starting'"
            :disabled="isBusy && action !== 'starting'"
            @click="emit('start')"
          >
            启动
          </el-button>
        </template>
      </div>
    </footer>
  </article>
</template>

<style scoped>
/* 与运行时卡同一套：只吃 .panel 的玻璃与描边，加一层极淡的左上角身份晕。
   动作放在身份行右端，卡片底部不再留一条只剩按钮的栏。 */
.service-card {
  display: flex;
  flex-direction: column;
  gap: 0;
  padding: 15px 16px 14px;
  background-image: radial-gradient(
    240px 96px at 0% 0%,
    color-mix(in srgb, var(--env-accent) 11%, transparent),
    transparent 72%
  );
  transition: border-color 0.15s ease, box-shadow 0.2s var(--ease-out);
}

.service-card:hover {
  border-color: var(--glass-border-color-hover);
  box-shadow: var(--shadow-hover);
}

.service-card__head {
  display: flex;
  align-items: flex-start;
  gap: 9px;
  min-width: 0;
}

.icon-tile {
  display: grid;
  flex: none;
  place-items: center;
  width: 32px;
  height: 32px;
  padding: 8px;
  border-radius: 9px;
  background: color-mix(in srgb, var(--env-accent) 14%, transparent);
  color: var(--env-accent);
  box-shadow: inset 0 0 0 1px color-mix(in srgb, var(--env-accent) 12%, transparent);
}

.service-card__identity {
  min-width: 0;
  padding-top: 1px;
}

.service-card__name {
  display: flex;
  align-items: baseline;
  gap: 7px;
  color: var(--ink);
  font-size: var(--fs-body);
  font-weight: 600;
}

.tag {
  flex: none;
  color: var(--ink-3);
  font-size: var(--fs-micro);
  font-weight: 600;
  letter-spacing: 0.04em;
  white-space: nowrap;
}

.service-card__sub {
  margin-top: 4px;
  color: var(--ink-3);
  font-size: var(--fs-micro);
}

.status {
  display: inline-flex;
  flex: none;
  align-items: center;
  gap: 5px;
  margin-left: auto;
  /* 身份行是 flex-start：往下一丁点，与名称那一行对齐（不是与副标题） */
  margin-top: 2px;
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

.service-card__actions {
  display: flex;
  align-items: center;
  gap: 6px;
}

.service-card__note {
  margin: 8px 0 0;
  color: var(--st-fail);
  font-size: var(--fs-micro);
  line-height: 1.6;
}

/* 端口 / 进程 / 运行时长 / 连接：四个并列的数据点，不垫底盘、不画格线 */
.service-card__stats {
  display: grid;
  grid-template-columns: repeat(4, minmax(0, 1fr));
  margin-top: 18px;
}

.stat { min-width: 0; }

.stat__k {
  display: block;
  margin-bottom: 5px;
  color: var(--ink-3);
  font-size: var(--fs-micro);
  letter-spacing: 0.04em;
}

.stat__v {
  display: block;
  overflow: hidden;
  color: var(--ink);
  font-size: var(--fs-body);
  font-weight: 600;
  font-variant-numeric: tabular-nums;
  letter-spacing: -0.01em;
  text-overflow: ellipsis;
  white-space: nowrap;
}

/* 等宽数字在同样字号下会显得更大，压一档与旁边的中文对齐 */
.stat__v.mono { font-size: var(--fs-meta); }

.stat__v.is-empty {
  color: var(--ink-3);
  font-weight: 500;
}

/* 配置文件 / 数据目录：主体里一行两格；可执行文件在底栏左侧 */
.service-card__meta {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: var(--sp-3);
  /* 与下面那条分割线之间留一段最小间距；卡片被拉高时多出的空间由 foot 的 auto 吃掉 */
  margin: 18px 0 var(--sp-5);
  padding: 0;
}

.meta-row {
  min-width: 0;
}

.meta-row dt {
  margin-bottom: 5px;
  color: var(--ink-3);
  font-size: var(--fs-micro);
  letter-spacing: 0.04em;
}

.meta-row dd {
  margin: 0;
  overflow: hidden;
  color: var(--ink-3);
  font-family: var(--font-mono);
  font-size: var(--fs-micro);
  text-overflow: ellipsis;
  white-space: nowrap;
}

/* 底栏：左侧可执行文件、右侧动作，上面一条分割线；同排卡片被拉高时整栏压到底 */
.service-card__foot {
  display: flex;
  align-items: center;
  gap: var(--sp-4);
  margin-top: auto;
  padding-top: 12px;
  border-top: 1px solid var(--border);
}

.service-card__exec {
  display: flex;
  align-items: baseline;
  gap: 8px;
  flex: 1;
  min-width: 0;
  color: var(--ink-3);
  font-size: var(--fs-micro);
  white-space: nowrap;
}

.exec-k {
  flex: none;
  letter-spacing: 0.04em;
}

.exec-v {
  min-width: 0;
  overflow: hidden;
  color: var(--ink-3);
  font-size: var(--fs-micro);
  text-overflow: ellipsis;
}

.service-card__actions {
  display: flex;
  flex: none;
  align-items: center;
  gap: 6px;
}

/* 已固定：图标用主题色，一眼看出这颗星是按下的（身份色不参与这个状态） */
.is-pinned {
  color: var(--el-color-primary);
}

@media (max-width: 900px) {
  .service-card__stats {
    grid-template-columns: repeat(2, minmax(0, 1fr));
    row-gap: var(--sp-4);
  }
}

@media (max-width: 760px) {
  .service-card__meta { grid-template-columns: minmax(0, 1fr); }
}
</style>
