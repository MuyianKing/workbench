<script setup lang="ts">
import { Box, Close, Download, FolderOpened, Refresh, VideoPause, VideoPlay } from '@element-plus/icons-vue'
import { commandLabel } from '@workbench/core'
import { RUNNING_STATUS } from '@workbench/terminal'
import { computed } from 'vue'
import { STATUS_META, statusLabel } from '@/status'
import { useProjectsStore } from '@/stores/projects'
import { useTerminalStore } from '@/stores/terminal'

/**
 * 项目详情抽屉的头部：项目身份、状态灯、主操作（启动 / 打包 / 安装依赖）。
 *
 * 从 `ProjectDrawer.vue` 拆出来的整块。它只认 store 里那个「正在看的项目」，
 * 不持有抽屉的开关状态（`close` 交回父组件）。
 */
const emit = defineEmits<{
  close: []
}>()

const store = useProjectsStore()
const terminal = useTerminalStore()

const project = computed(() => store.drawerProject)
const runtime = computed(() => (project.value
  ? terminal.runtimeOf(project.value.id)
  : null))
const startRuntime = computed(() => (project.value
  ? terminal.laneRuntimeOf(project.value.id, 'start')
  : null))
const buildRuntime = computed(() => (project.value
  ? terminal.laneRuntimeOf(project.value.id, 'build')
  : null))
const installRuntime = computed(() => (project.value
  ? terminal.laneRuntimeOf(project.value.id, 'install')
  : null))
const status = computed(() => runtime.value?.status ?? 'idle')
const startRunning = computed(() => startRuntime.value?.status === 'running')
const building = computed(() => buildRuntime.value?.status === 'building')
const installing = computed(() => installRuntime.value?.status === 'installing')
const anyActive = computed(() => RUNNING_STATUS.includes(status.value))
const pathValid = computed(() => (project.value
  ? store.isPathValid(project.value.id)
  : true))
const tone = computed(() => (pathValid.value ? STATUS_META[status.value].tone : 'fail'))

function restart(): void {
  const current = project.value
  if (current)
    void store.restart(current.id)
}

function stopStart(): void {
  const current = project.value
  if (current)
    void store.stop(current.id, 'start')
}

function stopBuild(): void {
  const current = project.value
  if (current)
    void store.stop(current.id, 'build')
}

/** 安装按钮：平时安装依赖，安装中点一下变成停止安装 */
function toggleInstall(): void {
  const current = project.value
  if (!current)
    return
  if (installing.value)
    void store.stop(current.id, 'install')
  else
    void store.install(current.id)
}

function onBuild(script?: unknown): void {
  const current = project.value
  if (current) {
    void store.build(current.id, typeof script === 'string'
      ? script
      : undefined)
  }
}

/** 打包下拉：自定义引用显示成「自定义：名称」 */
const buildOptions = computed(() =>
  (project.value?.scripts.build ?? []).map(name => ({
    value: name,
    label: commandLabel(name, project.value?.scripts.custom ?? []),
  })),
)
</script>

<template>
  <template v-if="project">
    <header class="drawer__head">
      <div class="drawer__identity">
        <h2 class="drawer__name truncate">
          {{ project.name }}
        </h2>
        <span class="drawer__path mono truncate" :title="project.path">{{ project.path }}</span>
      </div>
      <el-button class="icon-btn" :icon="Close" text aria-label="关闭" @click="emit('close')" />
    </header>

    <div class="drawer__status">
      <span class="pill" :class="`tone-${tone}`">
        <i class="pill__dot" />
        {{ pathValid ? statusLabel(status, runtime?.kind) : '路径无效' }}
      </span>
      <span v-if="runtime?.pid" class="mono drawer__pid">PID {{ runtime.pid }}</span>
      <el-button
        class="drawer__reveal"
        size="small"
        :icon="FolderOpened"
        text
        :disabled="!pathValid"
        @click="store.reveal(project.path)"
      >
        打开目录
      </el-button>
    </div>

    <!-- 主操作：启动 / 打包 / 安装各管各自那一类，谁在跑谁自己变成停止 -->
    <div class="drawer__actions">
      <template v-if="startRunning">
        <el-button size="small" :icon="VideoPause" @click="stopStart">
          停止
        </el-button>
        <el-button size="small" :icon="Refresh" @click="restart">
          重启
        </el-button>
      </template>
      <el-button
        v-else
        size="small"
        type="primary"
        :icon="VideoPlay"
        :disabled="installing || !pathValid || !project.scripts.serve"
        @click="store.start(project.id)"
      >
        启动
      </el-button>

      <el-button
        v-if="building"
        size="small"
        :icon="VideoPause"
        @click="stopBuild"
      >
        停止打包
      </el-button>
      <el-dropdown
        v-else
        split-button
        size="small"
        :disabled="installing || !pathValid || !project.scripts.build.length"
        @click="onBuild()"
        @command="onBuild"
      >
        <span class="drawer__build"><el-icon><Box /></el-icon>打包</span>
        <template #dropdown>
          <el-dropdown-menu>
            <el-dropdown-item
              v-for="opt in buildOptions"
              :key="opt.value"
              :command="opt.value"
              :class="{ 'is-current': opt.value === project.scripts.defaultBuild }"
            >
              {{ opt.label }}
            </el-dropdown-item>
          </el-dropdown-menu>
        </template>
      </el-dropdown>

      <el-button
        size="small"
        :icon="installing ? VideoPause : Download"
        :disabled="!installing && (anyActive || !pathValid || project.hasPackageJson === false)"
        @click="toggleInstall"
      >
        {{ installing ? '停止安装' : '安装依赖' }}
      </el-button>
    </div>
  </template>
</template>

<style scoped>
/* ---------- 头部 ---------- */
.drawer__head {
  display: flex;
  align-items: flex-start;
  gap: var(--sp-3);
  padding: var(--sp-4) var(--sp-4) var(--sp-3);
}

.drawer__identity {
  min-width: 0;
  flex: 1;
}

.drawer__name {
  font-size: 17px;
  font-weight: 600;
  letter-spacing: -0.01em;
}

.drawer__path {
  display: block;
  margin-top: 2px;
  font-size: var(--fs-meta);
  color: var(--ink-3);
}

.drawer__status {
  display: flex;
  align-items: center;
  gap: var(--sp-2);
  padding: 0 var(--sp-4) var(--sp-3);
}

.pill {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  height: 22px;
  padding: 0 9px;
  border-radius: var(--r-pill);
  font-size: var(--fs-meta);
  font-weight: 500;
  background: var(--st-idle-soft);
  color: var(--ink-3);
}

.pill__dot {
  width: 5px;
  height: 5px;
  border-radius: 50%;
  background: currentcolor;
}

.pill.tone-run {
  background: var(--st-run-soft);
  color: var(--st-run);
}

.pill.tone-ok {
  background: var(--st-ok-soft);
  color: var(--st-ok);
}

.pill.tone-fail {
  background: var(--st-fail-soft);
  color: var(--st-fail);
}

.drawer__pid {
  font-size: var(--fs-meta);
  color: var(--ink-2);
}

.drawer__reveal {
  margin-left: auto;
}

.drawer__actions {
  display: flex;
  gap: var(--sp-2);
  padding: 0 var(--sp-4) var(--sp-4);
  border-bottom: 1px solid var(--border);
}

.drawer__build {
  display: inline-flex;
  align-items: center;
  gap: 5px;
}

.icon-btn {
  width: 28px;
  padding: 0;
  flex-shrink: 0;
}
</style>
