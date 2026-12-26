<script setup lang="ts">
import { Close, FolderOpened, Operation, Plus, VideoPause, VideoPlay } from '@element-plus/icons-vue'
import { commandLabel, customRef, scriptCommandFor, scriptPathFor } from '@workbench/core'
import { RUNNING_STATUS } from '@workbench/terminal'
import { ElMessage } from 'element-plus'
import { computed, ref, watch } from 'vue'
import { useProjectsStore } from '@/stores/projects'
import { useTerminalStore } from '@/stores/terminal'

/**
 * 项目详情抽屉的「命令配置」：启动 / 打包命令、监听端口（只读）、自定义命令。
 *
 * 从 `ProjectDrawer.vue` 拆出来的整块。启动 / 打包下拉的候选既有 package.json 的 scripts，
 * 也有项目里配的自定义命令（编码成 `@custom:<i>`，原始命令行执行，不以 node 为前提）；
 * 前者进抽屉时扫一次盘，后者直接读 store 里那个项目对象。
 */
const store = useProjectsStore()
const terminal = useTerminalStore()

const project = computed(() => store.drawerProject)
const runtime = computed(() => (project.value
  ? terminal.runtimeOf(project.value.id)
  : null))
const startRuntime = computed(() => (project.value
  ? terminal.laneRuntimeOf(project.value.id, 'start')
  : null))
const pathValid = computed(() => (project.value
  ? store.isPathValid(project.value.id)
  : true))
/** 任一类操作在跑（汇总状态只要有忙碌分项就会落在 running / building / installing） */
const anyActive = computed(() => RUNNING_STATUS.includes(runtime.value?.status ?? 'idle'))

/** 从磁盘重新读取 scripts 作为下拉候选，保证是项目真实存在的命令 */
const allScripts = ref<string[]>([])

watch(
  () => project.value?.id,
  async (id) => {
    const current = project.value
    if (!id || !current || !store.isPathValid(id)) {
      allScripts.value = []
      return
    }
    const result = await window.workbench.scanProject(current.path)
    const scan = result.ok ? result.data : undefined
    allScripts.value = scan?.ok
      ? scan.allScripts
      : []
    // 顺手升级存量项目：补类型 / 框架，Java 项目如果还没配任何命令，挂上识别到的启动 / 打包
    if (scan && project.value?.id === id)
      store.applyScan(id, scan)
  },
  { immediate: true },
)

/** 下拉候选：scripts 名用原名，自定义命令显示成「自定义：名称」，值是 @custom:<i> 引用 */
interface CommandOption { value: string, label: string }

const customs = computed(() => project.value?.scripts.custom ?? [])

function customOptions(): CommandOption[] {
  return customs.value.map((entry, index) => ({
    value: customRef(index),
    label: `自定义：${entry.name}`,
  }))
}

const serveOptions = computed<CommandOption[]>(() => {
  const set = new Map<string, string>()
  for (const s of allScripts.value) set.set(s, s)
  if (project.value?.scripts.serve)
    set.set(project.value.scripts.serve, commandLabel(project.value.scripts.serve, customs.value))
  for (const opt of customOptions()) set.set(opt.value, opt.label)
  return [...set].map(([value, label]) => ({ value, label }))
})

const buildOptions = computed<CommandOption[]>(() => {
  const set = new Map<string, string>()
  for (const name of allScripts.value) set.set(name, name)
  for (const name of project.value?.scripts.build ?? [])
    set.set(name, commandLabel(name, customs.value))
  for (const opt of customOptions()) set.set(opt.value, opt.label)
  return [...set].map(([value, label]) => ({ value, label }))
})

const defaultBuildOptions = computed<CommandOption[]>(() =>
  (project.value?.scripts.build ?? []).map(name => ({
    value: name,
    label: commandLabel(name, customs.value),
  })),
)

// ---------- 监听端口 ----------

/** 手动配置的端口：留空 = 自动识别。只收 1–65535 的数字，其余字符直接忽略。 */
const portInput = computed({
  get: () => {
    const value = project.value?.portOverride
    return value
      ? String(value)
      : ''
  },
  set: (raw: string) => {
    const current = project.value
    if (!current)
      return
    const digits = raw.replace(/\D/g, '')
    if (!digits) {
      current.portOverride = undefined
      return
    }
    const port = Number(digits)
    if (port >= 1 && port <= 65535)
      current.portOverride = port
  },
})

/** 端口提示：运行态识别到的优先展示，其次自动记录 / 手动配置 */
const portHint = computed(() => {
  const current = project.value
  if (!current)
    return ''
  const live = startRuntime.value?.port
  const override = current.portOverride
  if (live) {
    return override && override !== live
      ? `当前运行 :${live}（配置为 :${override}）`
      : `当前运行 :${live}`
  }
  if (override)
    return `将按 :${override} 打开浏览器 / 检测运行状态 / 启动前查占用`
  if (current.port)
    return `上次运行识别到 :${current.port}`
  return '留空则从启动日志自动识别'
})

// ---------- 自定义命令（F-2.6） ----------

const customDraft = ref({ name: '', command: '' })

function addCustom(): void {
  const current = project.value
  if (!current)
    return

  const name = customDraft.value.name.trim()
  const command = customDraft.value.command.trim()
  if (!name || !command) {
    ElMessage.warning('命令名称与命令行都要填写')
    return
  }
  if (customs.value.some(item => item.name === name)) {
    ElMessage.warning(`已存在同名命令「${name}」`)
    return
  }

  // 整个数组替换：scripts 是嵌套对象，直接 push 也能被 watch 捕获，但显式赋值更直观
  current.scripts.custom = [
    ...customs.value,
    { name, command },
  ]
  customDraft.value = { name: '', command: '' }
}

function removeCustom(index: number): void {
  const current = project.value
  if (!current)
    return
  current.scripts.custom = customs.value.filter((_: unknown, i: number) => i !== index)
}

function runCustom(index: number): void {
  const current = project.value
  if (current)
    void store.runCustom(current.id, index)
}

/** 某条自定义命令自己有没有在跑（决定按钮是运行还是停止，各自管各自的） */
function customRunning(index: number): boolean {
  const current = project.value
  return current
    ? RUNNING_STATUS.includes(terminal.laneRuntimeOf(current.id, `custom:${index}`).status)
    : false
}

function onCustom(index: number): void {
  const current = project.value
  if (!current)
    return
  if (customRunning(index))
    void store.stop(current.id, `custom:${index}`)
  else
    runCustom(index)
}

/**
 * 「启动命令」的浏览：选一个脚本文件，按扩展名自动包成可执行命令，挂成自定义命令并选中。
 *
 * `.bat` / `.cmd` 直接跑，`.ps1` 过 PowerShell，`.jar` 过 java，`.sh` 过 bash，`.exe` 直接跑
 * （见 `@workbench/core` 的 scriptCommandFor）。项目内的文件记相对路径，项目外的记绝对路径。
 */
async function browseServe(): Promise<void> {
  const current = project.value
  if (!current)
    return

  const picked = await window.workbench.pickCommandFile(current.path)
  if (!picked)
    return

  const path = scriptPathFor(picked, current.path)
  const { name, command } = scriptCommandFor(path)
  const list = [
    ...(current.scripts.custom ?? []),
  ]

  // 同一条命令已经在列表里就复用，避免重复点「浏览」堆出一串一样的条目
  let index = list.findIndex(item => item.command === command)
  if (index === -1) {
    let unique = name
    let suffix = 2
    while (list.some(item => item.name === unique))
      unique = `${name} (${suffix++})`
    index = list.length
    list.push({ name: unique, command })
    current.scripts.custom = list
  }

  current.scripts.serve = customRef(index)
  ElMessage.success(`已设为启动命令：${command}`)
}
</script>

<template>
  <section v-if="project" class="block">
    <h3 class="section-title">
      命令配置
    </h3>

    <div class="field">
      <label class="field__label">启动命令</label>
      <div class="field__row">
        <el-select
          v-model="project.scripts.serve"
          size="small"
          placeholder="未配置"
          clearable
        >
          <el-option v-for="opt in serveOptions" :key="opt.value" :label="opt.label" :value="opt.value" />
        </el-select>
        <el-button size="small" :icon="FolderOpened" @click="browseServe">
          浏览
        </el-button>
      </div>
      <p class="field__hint">
        来自 package.json 的 scripts、下方自定义命令，或点「浏览」选一个脚本（按扩展名自动选执行方式）；
        Java 后端的 Maven / Gradle / 启动脚本也走这里。
      </p>
    </div>

    <div class="field">
      <label class="field__label">监听端口</label>
      <el-input
        v-model="portInput"
        class="port-input"
        size="small"
        inputmode="numeric"
        maxlength="5"
        placeholder="自动识别，可手填"
      />
      <p class="field__hint">
        {{ portHint }}
      </p>
    </div>

    <div class="field">
      <label class="field__label">打包命令</label>
      <el-select
        v-model="project.scripts.build"
        size="small"
        multiple
        collapse-tags
        placeholder="未配置"
        style="width: 100%"
      >
        <el-option v-for="opt in buildOptions" :key="opt.value" :label="opt.label" :value="opt.value" />
      </el-select>
      <p class="field__hint">
        勾选多条后，卡片上的「打包」可通过下拉切换；自定义命令按原始命令行执行。
      </p>
    </div>

    <div class="field">
      <label class="field__label">默认打包命令</label>
      <el-select
        v-model="project.scripts.defaultBuild"
        size="small"
        placeholder="未配置"
        clearable
        style="width: 100%"
      >
        <el-option v-for="opt in defaultBuildOptions" :key="opt.value" :label="opt.label" :value="opt.value" />
      </el-select>
    </div>

    <div class="field">
      <label class="field__label">自定义命令</label>

      <ul v-if="customs.length" class="customs">
        <li
          v-for="(item, index) in customs"
          :key="`${item.name}-${index}`"
          class="customs__row"
        >
          <div class="customs__text">
            <span class="customs__name truncate">{{ item.name }}</span>
            <span class="customs__cmd mono truncate" :title="item.command">
              {{ item.command }}
            </span>
          </div>
          <el-button
            class="icon-btn"
            size="small"
            :icon="customRunning(index) ? VideoPause : VideoPlay"
            text
            :disabled="!customRunning(index) && (anyActive || !pathValid)"
            :aria-label="customRunning(index) ? '停止该命令' : '运行该命令'"
            @click="onCustom(index)"
          />
          <el-button
            class="icon-btn"
            size="small"
            :icon="Close"
            text
            aria-label="删除该命令"
            @click="removeCustom(index)"
          />
        </li>
      </ul>
      <div v-else class="empty customs__empty">
        <el-icon class="empty__icon">
          <Operation />
        </el-icon>
        <p>还没有自定义命令。常用的检查 / 发布命令挂到这里后，卡片「⋯」菜单里可以一键运行。</p>
      </div>

      <div class="customs__form">
        <el-input
          v-model="customDraft.name"
          class="customs__input-name"
          size="small"
          placeholder="名称"
          spellcheck="false"
        />
        <el-input
          v-model="customDraft.command"
          size="small"
          placeholder="命令行，如 npm run type-check"
          spellcheck="false"
        />
        <el-button size="small" :icon="Plus" @click="addCustom">
          添加
        </el-button>
      </div>
    </div>
  </section>
</template>

<style scoped>
/* 下拉吃剩余宽度，「浏览」按钮按自身宽度站右边 */
.field__row {
  display: flex;
  gap: var(--sp-2);
}

.field__row :deep(.el-select) {
  flex: 1;
  min-width: 0;
}

/* 监听端口：输入框占满整行，自动识别 / 上次运行的信息放在下方提示里 */
.port-input {
  width: 100%;
}

/* ---------- 自定义命令 ---------- */
.customs__row {
  display: flex;
  align-items: center;
  gap: var(--sp-1);
  padding: 7px 0;
  border-bottom: 1px solid var(--border);
}

.customs__text {
  flex: 1;
  min-width: 0;
  display: flex;
  flex-direction: column;
  gap: 1px;
}

.customs__name {
  font-size: var(--fs-body);
  color: var(--ink);
}

.customs__cmd {
  font-size: var(--fs-micro);
  color: var(--ink-3);
}

.customs__form {
  display: flex;
  gap: var(--sp-2);
  margin-top: var(--sp-3);
}

.customs__form :deep(.el-input) {
  flex: 1;
  min-width: 0;
}

/* 名称是个短词，固定 110px；省下来的宽度全给命令行（flex-basis 会盖掉 width，所以要一起改） */
.customs__form :deep(.el-input.customs__input-name) {
  flex: 0 0 110px;
  width: 110px;
}

/* 自定义命令的空栏：表单格里塞不下整页那档的图，收成面板那一档 */
.customs__empty {
  flex: none;
  gap: var(--sp-1);
  padding: var(--sp-2) 0;
}

.customs__empty .empty__icon {
  font-size: 26px;
}

.customs__empty p {
  margin: 0;
  font-size: var(--fs-meta);
  color: var(--ink-3);
  line-height: 1.7;
}

.icon-btn {
  width: 28px;
  padding: 0;
  flex-shrink: 0;
}
</style>
