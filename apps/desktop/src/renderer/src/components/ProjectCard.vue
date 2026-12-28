<script setup lang="ts">
import type { CardTone } from '@/status'
import type { Project, ProjectStatus } from '@/types'
import { Box, Download, MoreFilled, Refresh, Search, Share, VideoPause, VideoPlay } from '@element-plus/icons-vue'
import { commandLabel, devServerUrl, PROJECT_TYPE_LABELS, projectColorVar, projectTypeOf, sanitizeProjectColor } from '@workbench/core'
import { RUNNING_STATUS } from '@workbench/terminal'
import { computed, ref } from 'vue'
import BaseCard from '@/components/BaseCard.vue'
import { useWallClock } from '@/composables/use-wall-clock'
import { DRAG_MIME } from '@/drag-mime'
import { formatClock, formatDurationMs } from '@/format'
import { statusMeta } from '@/status'
import { useProjectsStore } from '@/stores/projects'
import { useTerminalStore } from '@/stores/terminal'

const props = defineProps<{
  project: Project
  /**
   * 简化模式（只在快捷面板的简化模式下传 true）：去掉类型标签、路径、元信息、重启、
   * 检测、安装与「⋯」菜单，只留项目名 / 状态 / 耗时与启动、打包两颗操作。
   */
  simplified?: boolean
}>()
const store = useProjectsStore()
const terminal = useTerminalStore()
const { clock } = useWallClock()

const runtime = computed(() => terminal.runtimeOf(props.project.id))
/** 启动 / 打包 / 安装各读自己那一份运行态：互不覆盖，各有各的停止入口 */
const startRuntime = computed(() => terminal.laneRuntimeOf(props.project.id, 'start'))
const buildRuntime = computed(() => terminal.laneRuntimeOf(props.project.id, 'build'))
const installRuntime = computed(() => terminal.laneRuntimeOf(props.project.id, 'install'))
const status = computed<ProjectStatus>(() => runtime.value?.status ?? 'idle')
const pathValid = computed(() => store.isPathValid(props.project.id))
/** 目录失效优先于运行态展示，避免对着一张点了必然失败的卡片操作 */
const meta = computed<{ label: string, tone: CardTone }>(() =>
  pathValid.value
    ? statusMeta(status.value, runtime.value?.kind)
    : { label: '路径无效', tone: 'fail' },
)
const pm = computed(() => store.resolvedPm(props.project))
/** 项目类型：老数据按 hasPackageJson 兜底（见 core 的 projectTypeOf） */
const projectType = computed(() => projectTypeOf(props.project))
const typeLabel = computed(() => PROJECT_TYPE_LABELS[projectType.value])
/** Java 后端没有 npm 那一套，元信息里改展示构建框架（Maven / Gradle / Spring Boot） */
const isJava = computed(() => projectType.value === 'java')
/** 打包下拉：自定义引用显示成「自定义：名称」，而不是 @custom:0 这种内部编码 */
const buildOptions = computed(() =>
  props.project.scripts.build.map(name => ({
    value: name,
    label: commandLabel(name, props.project.scripts.custom ?? []),
  })),
)
const startRunning = computed(() => startRuntime.value.status === 'running')
const building = computed(() => buildRuntime.value.status === 'building')
const installing = computed(() => installRuntime.value.status === 'installing')
/** 有任一类操作在跑（汇总状态只要有忙碌分项就会落在 running / building / installing） */
const anyActive = computed(() => RUNNING_STATUS.includes(status.value))
/** 构建 / 安装中整卡点开抽屉让位（沿用原来的忙碌态处理） */
const isBusy = computed(() => building.value || installing.value)
/** git pull 进行中：更多按钮转圈，菜单里那一项禁用，避免连点两次 pull */
const pulling = computed(() => store.isPulling(props.project.id))

/**
 * 项目标识色（在抽屉里选、新项目自动分配）。
 * 缺省时退回中性灰：老数据、手改坏的值都不该让卡片上出现一个空白的圆点。
 */
const colorVar = computed(() => {
  const color = sanitizeProjectColor(props.project.color)
  return color
    ? projectColorVar(color)
    : 'var(--border-strong)'
})

/** 运行 / 打包中显示已运行时长，命令结束后显示本次耗时 */
const elapsed = computed(() => {
  const rt = runtime.value
  if (!rt)
    return ''
  if (status.value === 'running' && rt.startedAt) {
    return formatClock(clock.value - rt.startedAt)
  }
  if (status.value === 'building' && rt.startedAt) {
    return formatClock(clock.value - rt.startedAt)
  }
  if (status.value === 'success' && rt.durationMs) {
    return formatDurationMs(rt.durationMs)
  }
  return ''
})

/** 结束（正常退出）后给的才是本次总耗时，跑着的给的是还在走的那段 */
const elapsedLabel = computed(() => (status.value === 'success'
  ? '耗时'
  : '已运行'))

/**
 * 跑着的时候给一个「在浏览器中打开」的入口。
 *
 * 端口先取运行态里那个（卡片上显示的就是它，来自启动日志认出的实际监听端口），
 * 运行态没有时才退回上次运行记下的 —— 实际监听的那个更可信
 * （端口被占时 Vite 这类会自己往上找一个）。两个都没有就没什么可打开的，入口不画。
 * **只画给跑着的项目**：这是地址，不是「这个项目在哪」。
 */
const displayPort = computed(() => startRuntime.value.port ?? props.project.portOverride ?? props.project.port)

const devUrl = computed(() => {
  if (!startRunning.value)
    return ''
  const port = displayPort.value
  return port
    ? devServerUrl(port)
    : ''
})

function openInBrowser(): void {
  void store.openInBrowser(props.project.id)
}

function open(): void {
  store.openDrawer(props.project.id)
}

function onBuild(script?: unknown): void {
  void store.build(props.project.id, typeof script === 'string'
    ? script
    : undefined)
}

/** 安装按钮：平时安装依赖，安装中点一下变成停止安装 */
function onInstall(): void {
  if (installing.value)
    void store.stop(props.project.id, 'install')
  else
    void store.install(props.project.id)
}

/** 某条自定义命令自己有没有在跑（决定菜单项是「运行」还是「停止」） */
function customRunning(index: number): boolean {
  return RUNNING_STATUS.includes(terminal.laneRuntimeOf(props.project.id, `custom:${index}`).status)
}

function restart(): void {
  void store.restart(props.project.id)
}

/** 检测进行中：按钮转圈，避免连点重复探测 */
const detecting = ref(false)

/** 按监听端口判断项目是否已经跑着（可能是 Workbench 之外启动的） */
async function detect(): Promise<void> {
  detecting.value = true
  try {
    await store.detect(props.project.id)
  }
  finally {
    detecting.value = false
  }
}

/** 拖到筛选栏的分组标签上即可完成归类（场景 S7） */
function onDragStart(event: DragEvent): void {
  if (!event.dataTransfer)
    return
  event.dataTransfer.setData(DRAG_MIME.project, props.project.id)
  event.dataTransfer.setData('text/plain', props.project.id)
  event.dataTransfer.effectAllowed = 'move'
}

function onMore(command: string): void {
  const id = props.project.id

  if (command.startsWith('custom:')) {
    const index = Number(command.slice('custom:'.length))
    if (customRunning(index))
      void store.stop(id, `custom:${index}`)
    else
      void store.runCustom(id, index)
    return
  }

  if (command === 'reveal')
    void store.reveal(props.project.path)
  else if (command === 'vscode')
    void store.openInVSCode(props.project.path)
  // 用户显式点这一项才写项目仓库（git pull --ff-only，见 project_git.rs）
  else if (command === 'pull')
    void store.pullProject(id)
  else if (command === 'relocate')
    void store.relocate(id)
  else if (command === 'drawer')
    store.openDrawer(id)
  // 首页展示开关：在首页那张卡上关掉它，这张卡会立刻消失（store 里给了说明的那句提示）
  else if (command === 'home')
    store.setHome(id, !props.project.home)
  // 确认框在 store 里（项目卡与详情抽屉共用同一句）
  else if (command === 'remove')
    void store.removeProject(id)
}
</script>

<template>
  <BaseCard
    class="card"
    :class="{ 'is-busy': isBusy, 'is-simplified': simplified }"
    :tone="meta.tone"
    draggable="true"
    @click="open"
    @keydown.enter.prevent="open"
    @keydown.space.prevent="open"
    @dragstart="onDragStart"
  >
    <template #top>
      <div class="card__head">
        <!-- 标识色：项目之间一眼分得出来（左侧那条灯带留给运行状态，两者不能混） -->
        <i class="card__color" :style="{ background: colorVar }" aria-hidden="true" />
        <h3 class="card__name truncate" :title="project.name">
          {{ project.name }}
        </h3>
        <!-- 类型标签：只分 Node / Java / 其他，中性灰，不占运行状态与项目标识色 -->
        <span v-if="!simplified" class="card__type">{{ typeLabel }}</span>
        <span
          v-if="!simplified"
          class="state"
          :title="runtime?.external ? '由 Workbench 之外启动的服务' : undefined"
        >
          <i class="state__dot" />
          {{ meta.label }}
        </span>
        <!-- 项目跑着才画：把地址交给系统默认浏览器（不代开，点一下才开） -->
        <el-tooltip v-if="devUrl" :content="`在浏览器中打开 ${devUrl}`" placement="top" :show-after="400">
          <button
            class="card__open"
            type="button"
            :aria-label="`在浏览器中打开 ${devUrl}`"
            @click.stop="openInBrowser"
          >
            <el-icon><Share /></el-icon>
          </button>
        </el-tooltip>
      </div>
    </template>

    <template #middle>
      <!-- 简化模式：路径 / 元信息去掉，状态与耗时收成一行（不用状态胶囊） -->
      <div v-if="simplified" class="card__brief">
        <span
          class="card__state"
          :class="`card__state--${meta.tone}`"
          :title="runtime?.external ? '由 Workbench 之外启动的服务' : undefined"
        >
          <i class="card__state-dot" />
          {{ meta.label }}
        </span>
        <span v-if="elapsed" class="card__elapsed mono">
          {{ elapsedLabel }} <b>{{ elapsed }}</b>
        </span>
      </div>
      <template v-else>
        <div class="card__sub">
          <span class="card__path mono truncate" :title="project.path">{{ project.path }}</span>
          <span v-if="elapsed" class="card__elapsed mono">
            {{ elapsedLabel }} <b>{{ elapsed }}</b>
          </span>
        </div>

        <ul class="card__meta mono">
          <li v-if="isJava">
            {{ project.framework || 'Java' }}
          </li>
          <li v-else>
            {{ pm }}
          </li>
          <li v-if="!isJava && project.nodeVersion" class="card__node">
            node {{ project.nodeVersion }}
          </li>
          <li v-if="displayPort">
            :{{ displayPort }}
          </li>
        </ul>
      </template>
    </template>

    <template #bottom>
      <footer class="card__actions" @click.stop>
        <!-- 启动：自己的停止 / 重启只管 dev server，不和打包共用 -->
        <template v-if="startRunning">
          <el-button class="stop-btn" size="small" :icon="VideoPause" @click="store.stop(project.id, 'start')">
            停止
          </el-button>
          <el-tooltip v-if="!simplified" content="重启" placement="top" :show-after="400">
            <el-button
              class="icon-btn"
              size="small"
              :icon="Refresh"
              aria-label="重启"
              @click="restart"
            />
          </el-tooltip>
        </template>
        <el-tooltip
          v-else
          :content="project.scripts.serve ? '启动开发服务' : '未配置启动命令'"
          placement="top"
          :show-after="400"
        >
          <el-button
            type="primary"
            size="small"
            :icon="VideoPlay"
            :disabled="installing || !pathValid || !project.scripts.serve"
            @click="store.start(project.id)"
          >
            启动
          </el-button>
        </el-tooltip>

        <!-- 打包：打包中自己变成停止（只停打包），不占用启动那一颗；
             只有一条打包命令时下拉没有意义，直接一个按钮；多条才给 split-button 切换。
             两种形态共用同一个 .build-label，保证外观一致，也跟详情页的打包按钮对齐 -->
        <el-button
          v-if="building"
          class="build-btn"
          size="small"
          :icon="VideoPause"
          @click="store.stop(project.id, 'build')"
        >
          停止打包
        </el-button>
        <el-button
          v-else-if="project.scripts.build.length <= 1"
          class="build-btn"
          size="small"
          :disabled="installing || !pathValid || !project.scripts.build.length"
          @click="onBuild()"
        >
          <span class="build-label"><el-icon><Box /></el-icon>打包</span>
        </el-button>

        <el-dropdown
          v-else
          class="build-split"
          split-button
          size="small"
          :disabled="installing || !pathValid || !project.scripts.build.length"
          @click="onBuild()"
          @command="onBuild"
        >
          <span class="build-label"><el-icon><Box /></el-icon>打包</span>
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

        <el-tooltip
          v-if="!simplified"
          content="检测运行状态（按监听端口判断项目是否已启动）"
          placement="top"
          :show-after="400"
        >
          <el-button
            class="icon-btn"
            size="small"
            :icon="Search"
            :loading="detecting"
            aria-label="检测运行状态"
            @click="detect"
          />
        </el-tooltip>

        <el-tooltip v-if="!simplified" :content="installing ? '停止安装' : '安装依赖'" placement="top" :show-after="400">
          <el-button
            class="icon-btn"
            size="small"
            :icon="installing ? VideoPause : Download"
            :disabled="!installing && (anyActive || !pathValid || project.hasPackageJson === false)"
            :aria-label="installing ? '停止安装' : '安装依赖'"
            @click="onInstall"
          />
        </el-tooltip>

        <el-dropdown
          v-if="!simplified"
          trigger="click"
          placement="top-end"
          class="more"
          @command="onMore"
        >
          <el-button
            class="icon-btn icon-btn--end"
            size="small"
            :icon="MoreFilled"
            :loading="pulling"
            :disabled="pulling"
            aria-label="更多"
            @click.stop
          />
          <template #dropdown>
            <el-dropdown-menu>
              <el-dropdown-item command="drawer">
                查看详情
              </el-dropdown-item>
              <!-- 一行菜单项，标签跟着当前状态翻：在首页那张卡上点它就是把自己撤下来 -->
              <el-dropdown-item command="home">
                {{ project.home ? '从首页移除' : '在首页展示' }}
              </el-dropdown-item>
              <el-dropdown-item v-if="pathValid" command="vscode">
                VS Code 打开
              </el-dropdown-item>
              <el-dropdown-item v-if="pathValid" command="reveal">
                打开项目目录
              </el-dropdown-item>
              <el-dropdown-item v-if="pathValid" command="pull" :disabled="pulling">
                {{ pulling ? '正在拉取…' : 'git pull' }}
              </el-dropdown-item>
              <el-dropdown-item v-else command="relocate">
                重新定位…
              </el-dropdown-item>
              <template v-if="project.scripts.custom?.length">
                <el-dropdown-item
                  v-for="(item, index) in project.scripts.custom"
                  :key="`${item.name}-${index}`"
                  :command="`custom:${index}`"
                  :disabled="!customRunning(index) && (anyActive || !pathValid)"
                  divided
                >
                  {{ customRunning(index) ? `停止 ${item.name}` : `运行 ${item.name}` }}
                </el-dropdown-item>
              </template>
              <el-dropdown-item command="remove" divided>
                从列表中移除
              </el-dropdown-item>
            </el-dropdown-menu>
          </template>
        </el-dropdown>
      </footer>
    </template>
  </BaseCard>
</template>

<style scoped>
/**
 * 外壳（毛玻璃 / 描边 / 圆角 / 投影 / 左侧状态灯带）已收进 BaseCard.vue，
 * 这里只留项目卡自己的布局覆盖。
 */
.card {
  /* 行间距 9px（不是 --sp-2 的 8）：与下面三处字号一起把卡片自然高度定在 155px，
     六块卡片同高、网格各行高度一致；改字号时记得同步看这里。
     min-height 与「添加项目」幽灵卡共用同一个令牌，两边不会各自漂移 */
  gap: 9px;
  min-height: var(--h-project-card);
}

/* 忙碌时整卡不可点：压掉 BaseCard 给可交互卡的手型 */
.card.is-busy.is-interactive {
  cursor: default;
}

/* ---------- 简化模式（快捷面板专用）：紧凑卡片，一行两张 ---------- */
.card.is-simplified {
  gap: var(--sp-2);
  min-height: 0;
  padding: var(--sp-2) var(--sp-2) var(--sp-2) calc(var(--sp-2) + var(--sp-1));
}

.card.is-simplified .card__head {
  gap: var(--sp-1);
}

.card.is-simplified .card__name {
  font-size: 14px;
}

/* ---------- 头部 ---------- */
.card__head {
  display: flex;
  align-items: center;
  gap: var(--sp-2);
}

/**
 * 项目标识色的小圆点。
 * 8px 与状态胶囊里那个点（5px）不是一个量级：那个说的是「现在在跑」，这个说的是「这是哪个项目」。
 */
.card__color {
  flex-shrink: 0;
  width: 8px;
  height: 8px;
  border-radius: 50%;
}

.card__name {
  flex: 1;
  /* 项目名比通用标题大 1px：卡片高度的定高组合之一（见 .card 的 gap 注释） */
  font-size: 16px;
  font-weight: 600;
  letter-spacing: -0.01em;
  color: var(--ink);
}

/* 类型标签：中性灰描边胶囊，与运行状态（彩色）和项目标识色区分开 */
.card__type {
  flex-shrink: 0;
  height: 18px;
  padding: 0 7px;
  border: 1px solid var(--border);
  border-radius: var(--r-pill);
  background: var(--bg-subtle);
  color: var(--ink-3);
  font-size: var(--fs-micro);
  font-weight: 500;
  line-height: 16px;
}

.state {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  flex-shrink: 0;
  height: 20px;
  padding: 0 8px;
  border-radius: var(--r-pill);
  font-size: var(--fs-micro);
  font-weight: 500;
  background: var(--st-idle-soft);
  color: var(--ink-3);
}

.state__dot {
  width: 5px;
  height: 5px;
  border-radius: 50%;
  background: currentcolor;
}

.tone-run .state {
  background: var(--st-run-soft);
  color: var(--st-run);
}

.tone-ok .state {
  background: var(--st-ok-soft);
  color: var(--st-ok);
}

.tone-fail .state {
  background: var(--st-fail-soft);
  color: var(--st-fail);
}

.tone-run .state__dot {
  animation: dot-pulse 1.4s ease-in-out infinite;
}

@keyframes dot-pulse {
  0%,
  100% {
    opacity: 1;
  }
  50% {
    opacity: 0.25;
  }
}

/*
 * 「在浏览器中打开」：卡片右上角那颗分享图标。
 * 与标题栏上那几颗外挂入口（系统状态的刷新、命令的加号）同一形态 —— 无底色、无描边，
 * 常态是 --ink-3，悬停才转深，免得跟状态胶囊抢视线。卡片本身可点（开抽屉），所以必须 stop。
 */
.card__open {
  display: grid;
  place-items: center;
  flex-shrink: 0;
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

.card__open:hover {
  color: var(--ink);
}

/* ---------- 路径与时长 ---------- */
.card__sub {
  display: flex;
  align-items: baseline;
  gap: var(--sp-2);
  min-width: 0;
}

/* 简化模式：状态胶囊与耗时同处一行（省掉路径与元信息两行） */
.card__brief {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--sp-2);
  min-width: 0;
  min-height: 16px;
}

/* 简化模式的状态：小圆点 + 文字，不套胶囊 */
.card__state {
  display: inline-flex;
  align-items: center;
  gap: var(--sp-1);
  min-width: 0;
  overflow: hidden;
  font-size: var(--fs-micro);
  font-weight: 500;
  line-height: 1;
  color: var(--ink-3);
  text-overflow: ellipsis;
  white-space: nowrap;
}

.card__state-dot {
  flex-shrink: 0;
  width: 5px;
  height: 5px;
  border-radius: 50%;
  background: currentcolor;
}

.card__state--run,
.card__state--warn {
  color: var(--st-run);
}

.card__state--ok {
  color: var(--st-ok);
}

.card__state--fail {
  color: var(--st-fail);
}

.card__path {
  flex: 1;
  /* 路径用正文字号（--fs-body 13px）：定高组合之一（见 .card 的 gap 注释） */
  font-size: var(--fs-body);
  color: var(--ink-3);
}

.card__elapsed {
  flex-shrink: 0;
  font-size: var(--fs-micro);
  color: var(--ink-3);
}

.card__elapsed b {
  font-weight: 600;
  color: var(--ink-2);
}

.tone-run .card__elapsed b {
  color: var(--st-run);
}

/* ---------- 元信息 ---------- */
.card__meta {
  display: flex;
  align-items: center;
  /* 宽卡片一行放得下，窄卡片（首页「我的项目」里那些）就整项换行，别把字挤没 */
  flex-wrap: wrap;
  gap: var(--sp-2);
  /* 介于正文与 micro 之间：比路径小半档，又比原来的 10.5px 易读（定高组合之一） */
  font-size: 11.5px;
  color: var(--ink-3);
  padding-top: var(--sp-1);
}

.card__meta li + li::before {
  content: '·';
  margin-right: var(--sp-2);
  color: var(--border-strong);
}

/* 项目级 Node 版本：非默认行为，值得比其它元信息重一点 */
.card__node {
  color: var(--ink-2);
  font-weight: 600;
}

/* ---------- 操作区 ---------- */
.card__actions {
  display: flex;
  align-items: center;
  /**
   * 一行放不下就整颗控件换行，绝不被压窄（压窄的后果见下面 .card__actions > *）。
   * 项目页的卡片永远够宽（网格下限 302px），这条是给嵌在别处的窄卡片兜底的 ——
   * 首页「我的项目」面板里那些只有两百多像素，栏宽再拖窄一点就放不下了。
   */
  flex-wrap: wrap;
  /* 比 --sp-1 再省 1px：运行态这排有 6 个控件，要放进最窄（302px）的卡片 */
  gap: 3px;
  margin-top: var(--sp-2);
  padding-top: var(--sp-3);
  border-top: 1px solid var(--border);
}

/*
 * 运行态这排有 6 个控件，放到最窄的卡片（网格下限 302px）刚好占满。
 * 不许挤：拆分按钮被压窄后，Element Plus 的按钮组会换行，把「打包」叠成上下两块。
 */
.card__actions > * {
  flex-shrink: 0;
}

/**
 * 打包按钮保持中性（Element Plus 默认样式），和详情页的打包按钮一致。
 * 界面是灰度的，彩色只表达运行状态；绿色是「打包成功」的状态色，不能同时当常驻的操作按钮用，
 * 否则同一块绿在不同位置有两种含义，也抢掉实心黑「启动」的主操作位置。
 *
 * 单条命令时是普通按钮（.build-btn），多条时是 split-button（.build-split），
 * 两种形态要长得一样，所以选择器写在一起。
 */

/*
 * split-button 内部的 .el-button-group 由 Element Plus 自己渲染（display:inline-block + float:left），
 * 在窄卡片的操作行里会被压到只剩一颗箭头宽，把「打包」和下拉箭头叠成上下两块。
 * 改成不收缩的 inline-flex、两颗按钮取消 float，整颗拆分按钮跟随 flex-wrap 整块换行。
 */
.build-split :deep(.el-button-group) {
  display: inline-flex;
  flex-shrink: 0;
}

.build-split :deep(.el-button-group > .el-button) {
  float: none;
  flex-shrink: 0;
}

/* Element Plus 把箭头按钮写死成 32px 宽，收到和其它图标按钮一样的 24px */
.build-split :deep(.el-dropdown__caret-button) {
  width: 24px;
  padding-left: 0;
  padding-right: 0;
}

/* 点过下拉后焦点留在箭头按钮上，EP 的 2px 焦点环会一直挂在按钮周围；
   与 global.css 里输入类控件的口径一致，去掉这圈 outline，保留 1px 细边框 */
.build-split :deep(.el-dropdown__caret-button:focus-visible) {
  outline: none;
}

/*
 * split-button 是两颗独立 .el-button 拼成的，EP 的 :hover 逐颗生效，鼠标放主按钮上
 * 只有「打包」亮、放到箭头上只有箭头亮，中间还夹着 caret 的 1px 分隔线，看着像两块。
 * 把 hover 挂到按钮组上让整颗一起响应，并去掉那条分隔线。
 */
.build-split :deep(.el-dropdown__caret-button::before) {
  display: none;
}

.build-split :deep(.el-button-group:hover > .el-button) {
  color: var(--el-button-hover-text-color);
  border-color: var(--el-button-hover-border-color);
  background-color: var(--el-button-hover-bg-color);
}

/* 图标和文字用 flex 排，间距跟详情页的打包按钮一致（5px） */
.build-label {
  display: inline-flex;
  align-items: center;
  gap: 5px;
}

.icon-btn {
  width: 24px;
  padding: 0;
}

.more {
  margin-left: auto;
}

/* 简化模式的操作区：无分隔线，启动 / 停止与打包两钮等宽撑满 */
.card.is-simplified .card__actions {
  gap: var(--sp-1);
  margin-top: auto;
  padding-top: 0;
  border-top: 0;
}

.card.is-simplified .card__actions > :deep(.el-button),
.card.is-simplified .card__actions > :deep(.el-dropdown) {
  flex: 1 1 0;
  min-width: 0;
}

.card.is-simplified .card__actions > :deep(.el-button) {
  padding-right: var(--sp-2);
  padding-left: var(--sp-2);
}

.card.is-simplified .card__actions > :deep(.el-dropdown) .el-button {
  padding-right: var(--sp-2);
  padding-left: var(--sp-2);
}

/*
 * 简化模式里上面那条 width: 100% 会把 split-button 的主按钮撑满整颗下拉，
 * 把下拉箭头挤出卡片外（卡片裁切后看起来就像箭头没了）。
 * 主按钮让出宽度给箭头，箭头固定 24px 不参与拉伸。
 */
.card.is-simplified .card__actions > :deep(.el-dropdown) .el-button-group {
  display: inline-flex;
  width: 100%;
  min-width: 0;
}

.card.is-simplified .card__actions > :deep(.el-dropdown) .el-button-group > .el-button:first-child {
  flex: 1 1 0;
  width: auto;
  min-width: 0;
}

.card.is-simplified .card__actions > :deep(.el-dropdown) .el-dropdown__caret-button {
  width: 24px;
  flex-shrink: 0;
  padding-right: 0;
  padding-left: 0;
}

.card.is-simplified .card__actions > :deep(.el-dropdown) .el-dropdown__caret-button:focus-visible {
  outline: none;
}

/*
 * 简化模式的按钮轻量处理：去边框，默认透明；启动用主题色淡底，
 * 停止用极浅墨色底，打包纯文字。悬停才略微加深。
 */
.card.is-simplified .card__actions :deep(.el-button) {
  border-color: transparent;
  background: transparent;
  box-shadow: none;
  color: var(--ink-3);
}

.card.is-simplified .card__actions :deep(.el-button--primary) {
  background: color-mix(in srgb, var(--el-color-primary) 14%, transparent);
  color: var(--el-color-primary);
}

.card.is-simplified .card__actions :deep(.el-button--primary:hover),
.card.is-simplified .card__actions :deep(.el-button--primary:focus-visible) {
  background: color-mix(in srgb, var(--el-color-primary) 20%, transparent);
  color: var(--el-color-primary);
}

.card.is-simplified .card__actions .stop-btn {
  background: color-mix(in srgb, var(--ink) 6%, transparent);
  color: var(--ink-2);
}

.card.is-simplified .card__actions .stop-btn:hover {
  background: color-mix(in srgb, var(--ink) 10%, transparent);
  color: var(--ink-2);
}

.card.is-simplified .card__actions :deep(.el-button:not(.el-button--primary):not(.stop-btn):hover) {
  background: var(--bg-subtle);
  color: var(--ink-2);
}

/* 简化模式下整颗 split-button 一起响应 hover，不分成「打包」与箭头两半 */
.card.is-simplified .card__actions > :deep(.el-dropdown:hover) .el-button {
  background: var(--bg-subtle);
  color: var(--ink-2);
}

.card.is-simplified .card__actions :deep(.el-button.is-disabled) {
  opacity: 0.45;
}
</style>
