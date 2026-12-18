<script setup lang="ts">
import type { ProjectColor } from '@workbench/core'
import type { GitWorkLogDraft, GitWorkLogInput, ProjectGitBranchList, WorkLogDevice, WorkLogEntry } from '@workbench/work-log'
import { DocumentAdd } from '@element-plus/icons-vue'
import { addDays, dayKey, projectColorVar, sanitizeProjectColor } from '@workbench/core'
import { buildGitDrafts, dateOfDayKey, dayMeta, entriesOfDevice, projectsOfDevice, visibleProjectsOfDevice, workLogDeviceLabel } from '@workbench/work-log'
import { ElMessage } from 'element-plus'
/**
 * 从项目仓库的提交生成工作记录（预览后写入）。
 *
 * 读提交、分组、去重都在 `@workbench/work-log` 的 `git-import.ts` 里（纯逻辑，有单测）；
 * 这个弹窗负责三件事：选写到哪台设备 / 哪一天 / 哪些项目、把草稿摆出来让人改、确认后交给适配层写入。
 * 日期范围必选（默认今天，可快捷选今天 / 昨天 / 本周），项目多选（默认空 = 全部项目；没选项目就生成前先确认一次），
 * 设备默认取工作页当前正在看的那台 —— 去重与「追加到哪条」也只认这台设备的记录。
 *
 * 项目下拉只列「绑定到当前设备」+「没绑定任何设备」的（通用）项目 —— 绑定给别处的项目从下拉里隐藏，
 * 不去别人仓库读提交。当前设备绑定的项目自动预选，通用项目列着但不预选（想生成就手勾）；
 * 当前设备一个绑定项目都没有、又没手勾时，退回「全部可见项目 + 生成前确认」。
 *
 * 一个项目一天一条：同项目同一天已经有生成记录时标「追加」，新提交接在它后面；
 * 否则新建一条「已完成」。勾掉的行不写，正文被清空的行也跳过。
 *
 * 分支：默认只读 `dev` 分支（没有就退回当前签出分支），每条草稿行的项目名旁可以切换；
 * 切分支只是换 `git log` 的 revision，不动工作区 / HEAD。同一项目的多行共享同一分支选择。
 */
import { computed, onBeforeUnmount, ref, watch } from 'vue'
import AppDialog from '@/components/AppDialog.vue'
import EmptyState from '@/components/EmptyState.vue'
import PanelLoading from '@/components/PanelLoading.vue'
import ProjectTag from '@/components/ProjectTag.vue'
import { confirmAction } from '@/notify'

/** 预览里的一行：草稿 + 勾选状态（只有界面用，不落盘） */
interface DraftRow extends GitWorkLogDraft {
  checked: boolean
}

const props = defineProps<{
  /** 项目列表（取数用；颜色只用于预览里的标签，deviceIds 用于按设备预选） */
  projects: { id: string, name: string, path: string, color?: ProjectColor, deviceIds?: string[] }[]
  /** 整份工作日志：去重与「追加到哪条」都靠它，弹窗内部按选中的设备先筛一遍再用 */
  entries: readonly WorkLogEntry[]
  /** 设备清单（与工作页工具带同一份：本机恒在第一位） */
  devices: readonly WorkLogDevice[]
  /** 本机设备 id：认领没有 by 的老数据 */
  localDeviceId: string
  /** 打开弹窗时默认写到哪台设备（工作页当前正在看的那台） */
  defaultDeviceId: string
  /** 页面的「现在」：预览里的相对日期（今天 / 昨天 / 前天）按它算 */
  now: number
}>()

const emit = defineEmits<{
  /** 写入成功后把新建 / 改动过的记录，连同它们所属的设备交给页面并进内存列表 */
  imported: [entries: WorkLogEntry[], deviceId: string]
}>()

const open = defineModel<boolean>({ required: true })

/** 写到哪台设备：值是设备 id（本机那项也是真实 id）；打开弹窗时默认跟工作页当前看的那台一致 */
const deviceId = ref('')
/** 生成哪一段（必选、默认今天）：两端都是本地日期键，不跟工作页顶部的档位联动 */
const dateRange = ref<[string, string]>([
  dayKey(Date.now()),
  dayKey(Date.now()),
])
/** 选中的项目 id：空 = 全部可见项目（默认空，可以不选） */
const selectedIds = ref<string[]>([])
/** 每个项目当前选的分支（项目 id → 分支名）：默认 dev，没有就退回当前分支 */
const projectBranches = ref<Record<string, string>>({})
/** 每个项目的分支清单 + 当前签出分支（项目 id → 分支信息），给下拉用 */
const branchInfo = ref<Record<string, ProjectGitBranchList>>({})

/** 设备下拉的选项：本机恒在第一位，名字与工具带同一个口径 */
const deviceOptions = computed(() => props.devices.map(item => ({
  id: item.id,
  label: workLogDeviceLabel(item),
})))

/** 新建条目实际落到哪台设备：还没选时认默认那台 */
const targetDeviceId = computed(() => deviceId.value || props.defaultDeviceId)

/** 只认这台设备的记录：别把提交接进别的设备的记录里，也别拿别处的哈希来去重 */
const deviceEntries = computed(() =>
  entriesOfDevice(props.entries, targetDeviceId.value, props.localDeviceId),
)

/**
 * 日期快捷项：与工作页顶栏那几档同一口径 —— 本周从周一起算。
 * 返回 Date，选择器按 value-format 落成本地日期键。
 */
const dateShortcuts = [
  {
    text: '今天',
    value: () => [
      new Date(),
      new Date(),
    ],
  },
  {
    text: '昨天',
    value: () => {
      const day = addDays(new Date(), -1)
      return [day, day]
    },
  },
  {
    text: '本周',
    value: () => {
      const today = new Date()
      const monday = addDays(today, -((today.getDay() + 6) % 7))
      return [
        monday,
        addDays(monday, 6),
      ]
    },
  },
]

const rows = ref<DraftRow[]>([])
const loading = ref(false)
const saving = ref(false)
/** 读取失败的项目（部分失败不影响其余项目生成） */
const warnings = ref<string[]>([])

const checkedCount = computed(() => rows.value.filter(row => row.checked).length)
const commitCount = computed(() => rows.value.reduce((sum, row) => sum + row.commits.length, 0))
const submitLabel = computed(() => (checkedCount.value
  ? `生成 ${checkedCount.value} 条`
  : '生成'))

/** 空态标题里的日期范围：同一天说「今天 / 昨天 / 前天」，跨天报日期区间 */
const rangeTitle = computed(() => {
  const range = dateRange.value
  if (!range || !range[0] || !range[1])
    return ''

  const [from, to] = range
  if (from === to) {
    const meta = dayMeta(from, props.now)
    return meta.relative || meta.title || from
  }
  return `${dayMeta(from, props.now).title || from} – ${dayMeta(to, props.now).title || to}`
})
const emptyText = computed(() => `${rangeTitle.value}没有可导入的提交`)
/** 空态第二行：先说是哪个项目出了问题，再退回「为什么没有」的常规解释 */
const emptyHint = computed(() => {
  if (warnings.value.length)
    return warnings.value[0]
  if (!visibleProjects.value.length)
    return '当前设备没有可生成的项目。'
  if (!props.projects.length)
    return '项目列表是空的。'
  return '已导入过的提交不会重复出现。'
})

/**
 * 当前设备可见的项目：绑定到它的 + 没绑定任何设备的（通用）。
 * 绑定给别处的项目从下拉里隐藏，也不参与读取 —— 不去别人的仓库读提交。
 */
const visibleProjects = computed(() =>
  visibleProjectsOfDevice(props.projects, targetDeviceId.value),
)

/** 下拉里的项目（带上标识色，选的时候就能对上号） */
const projectOptions = computed(() => visibleProjects.value.map(project => ({
  id: project.id,
  name: project.name,
  color: sanitizeProjectColor(project.color),
})))

/** 项目色：预览里的标签与时间轴上那枚同一个来源 */
function colorOf(projectId: string): ProjectColor | undefined {
  return sanitizeProjectColor(props.projects.find(project => project.id === projectId)?.color)
}

/**
 * 选中日期范围对应的粗筛区间（毫秒）。
 *
 * 两端各放一天：`--since` / `--until` 按提交时间算，而分组按作者时间，
 * 两者在 rebase / cherry-pick 之后会差开；多放一天只是让 git 多回几条，
 * 精确到天的过滤在 `buildGitDrafts` 里按作者时间做。
 */
function boundsOf(from: string, to: string): { since: number, until: number } | null {
  const start = dateOfDayKey(from).getTime()
  const end = dateOfDayKey(to).getTime()
  if (!Number.isFinite(start) || !Number.isFinite(end))
    return null
  return { since: start - 86_400_000, until: end + 2 * 86_400_000 }
}

/** 在途读取的代号：改日期 / 改项目 / 改分支后，早先那次读回来的结果直接丢掉 */
let loadToken = 0
let reloadTimer: number | null = null

/** 当前实际要读的项目：选了就只读这几个，不选 = 全部可见项目（绑定给别处的不读） */
const pickedProjects = computed(() =>
  selectedIds.value.length
    ? visibleProjects.value.filter(project => selectedIds.value.includes(project.id))
    : visibleProjects.value,
)

/**
 * 默认分支：有 dev 选 dev；没有就退回当前签出分支（detached 的 HEAD 不算）；
 * 再没有就取最近提交的第一条；都没有仍落 dev（按 dev 去读，读不到是空态）。
 */
function defaultBranchOf(info: ProjectGitBranchList): string {
  if (info.branches.includes('dev'))
    return 'dev'
  if (info.current && info.current !== 'HEAD' && info.branches.includes(info.current))
    return info.current
  return info.branches[0] ?? 'dev'
}

/** 已经初始化过分支选择的项目：默认只设一次，之后尊重用户手动切换 */
const initializedBranches = new Set<string>()

/** 给要读的项目补齐分支清单与默认选择；失败的项目按空清单 + dev 处理，不阻塞 */
async function ensureBranches(): Promise<void> {
  const pending = pickedProjects.value.filter(project =>
    project.path.trim() && !initializedBranches.has(project.id))
  if (!pending.length)
    return

  const reads = await Promise.all(pending.map(async project => ({
    project,
    result: await window.workbench.projectGitBranches(project.path),
  })))

  for (const { project, result } of reads) {
    // 并发里另一轮可能先初始化了同一项目，不覆盖
    if (initializedBranches.has(project.id))
      continue
    const info: ProjectGitBranchList = result.ok && result.data
      ? result.data
      : { branches: [], current: '' }
    branchInfo.value = { ...branchInfo.value, [project.id]: info }
    projectBranches.value = {
      ...projectBranches.value,
      [project.id]: defaultBranchOf(info),
    }
    initializedBranches.add(project.id)
  }
}

async function load(): Promise<void> {
  const token = ++loadToken
  loading.value = true
  rows.value = []
  warnings.value = []

  try {
    const range = dateRange.value
    if (!range || !range[0] || !range[1])
      return
    const [from, to] = range
    const bounds = boundsOf(from, to)
    if (!bounds)
      return

    await ensureBranches()
    if (token !== loadToken)
      return

    const reads = await Promise.all(pickedProjects.value.map(async (project) => {
      if (!project.path.trim())
        return { project, result: null }
      return {
        project,
        result: await window.workbench.projectGitLog(
          project.path,
          bounds.since,
          bounds.until,
          projectBranches.value[project.id],
        ),
      }
    }))
    if (token !== loadToken)
      return

    const inputs: GitWorkLogInput[] = []
    for (const { project, result } of reads) {
      if (!result)
        continue
      if (result.ok && result.data) {
        inputs.push({
          project: { id: project.id, name: project.name, path: project.path },
          log: result.data,
        })
      }
      else if (result.error) {
        warnings.value.push(`${project.name}：${result.error}`)
      }
    }

    rows.value = buildGitDrafts(inputs, from, to, deviceEntries.value)
      .map(draft => ({ ...draft, checked: true }))
  }
  finally {
    if (token === loadToken)
      loading.value = false
  }
}

/**
 * 合并同一轮里的连续变化再读：打开弹窗会同时复位日期与项目，
 * 多选时也可能连点几个项目 —— 每次点击都起一轮 git 没必要。
 */
function requestLoad(): void {
  if (reloadTimer)
    window.clearTimeout(reloadTimer)
  reloadTimer = window.setTimeout(() => {
    reloadTimer = null
    void load()
  }, 120)
}

/**
 * 按设备预选项目：所选设备绑定的项目自动勾上（它必在可见集合内）。
 * 通用项目与绑定给别处的项目都不预选；当前设备没绑定任何项目时返回空 ——
 * 退回「全部可见项目 + 生成前确认」的既有口径。
 */
function preselectProjects(): void {
  selectedIds.value = projectsOfDevice(visibleProjects.value, targetDeviceId.value).map(project => project.id)
}

watch(open, (value) => {
  if (!value)
    return
  // 每次打开都回到默认：当前看的那台设备 + 今天 + 该设备绑定的项目
  const today = dayKey(Date.now())
  deviceId.value = props.defaultDeviceId
  dateRange.value = [today, today]
  initializedBranches.clear()
  projectBranches.value = {}
  branchInfo.value = {}
  preselectProjects()
  requestLoad()
})

/** 换设备等于换了去重与追加的依据，也换了预选的项目，预览要重读 */
watch([dateRange, selectedIds, deviceId], () => {
  if (open.value)
    requestLoad()
}, { deep: true })

/** 设备一变就重算预选；分支默认也跟着新设备可见的项目重算 */
watch(deviceId, () => {
  if (open.value) {
    initializedBranches.clear()
    projectBranches.value = {}
    branchInfo.value = {}
    preselectProjects()
  }
})

onBeforeUnmount(() => {
  if (reloadTimer)
    window.clearTimeout(reloadTimer)
})

function reset(): void {
  if (reloadTimer) {
    window.clearTimeout(reloadTimer)
    reloadTimer = null
  }
  // 丢掉在途结果：关掉弹窗之后回来的那批不该再摆回界面上
  loadToken += 1
  loading.value = false
  rows.value = []
  warnings.value = []
}

/**
 * 写入勾选的草稿。
 *
 * `closeAfter` 为 false 时（「添加并继续」）不关弹窗：已经写进去的行从预览里摘掉，
 * 剩下没勾选的行（连同正文的改动）留在原地，换个日期或项目可以接着加。
 */
async function commit(closeAfter: boolean): Promise<void> {
  if (saving.value || loading.value)
    return
  if (!dateRange.value?.[0] || !dateRange.value?.[1]) {
    ElMessage.warning('请先选择日期范围')
    return
  }

  const selectedRows = rows.value.filter(row => row.checked && row.content.trim())
  const picked = selectedRows.map(({ checked: _checked, ...draft }) => draft)
  if (!picked.length) {
    ElMessage.warning('没有勾选可生成的内容')
    return
  }

  // 项目不选 = 全部可见项目：写入前问一句，免得把没打算生成的项目一起写进去
  if (!selectedIds.value.length) {
    const agreed = await confirmAction(
      `没有选择项目，将从全部可见项目生成 ${picked.length} 条记录，是否继续？`,
      '从提交生成',
    )
    if (!agreed)
      return
  }

  saving.value = true
  try {
    const result = await window.workbench.importGitDrafts(picked, targetDeviceId.value)
    if (!result.ok || !result.data) {
      ElMessage.error(result.error ?? '生成工作记录失败')
      return
    }

    emit('imported', result.data, targetDeviceId.value)
    if (closeAfter) {
      ElMessage.success(`已生成 ${result.data.length} 条工作记录`)
      open.value = false
    }
    else {
      // 写进去的行已经成了正式记录，从预览里摘掉；剩下的行继续留着
      const done = new Set(selectedRows)
      rows.value = rows.value.filter(row => !done.has(row))
      ElMessage.success(`已添加 ${result.data.length} 条工作记录`)
    }
  }
  finally {
    saving.value = false
  }
}
</script>

<template>
  <AppDialog
    v-model="open"
    title="从提交生成工作记录"
    width="720"
    align-center
    @closed="reset"
  >
    <div class="git">
      <!-- 生成范围：写到哪台设备（默认当前看的那台）、日期范围必选、项目多选（默认空 = 全部可见项目） -->
      <el-form class="form" label-position="top" @submit.prevent>
        <div class="filters">
          <el-form-item v-if="deviceOptions.length > 1" label="设备" class="filters__device">
            <el-select v-model="deviceId" class="select" placeholder="选择设备">
              <el-option
                v-for="item in deviceOptions"
                :key="item.id"
                :label="item.label"
                :value="item.id"
              />
            </el-select>
          </el-form-item>

          <el-form-item label="日期范围" class="filters__date">
            <el-date-picker
              v-model="dateRange"
              type="daterange"
              value-format="YYYY-MM-DD"
              format="YYYY-MM-DD"
              range-separator="至"
              start-placeholder="开始日期"
              end-placeholder="结束日期"
              :clearable="false"
              :shortcuts="dateShortcuts"
            />
          </el-form-item>

          <el-form-item label="项目" class="filters__project">
            <el-select
              v-model="selectedIds"
              class="select"
              multiple
              collapse-tags
              collapse-tags-tooltip
              clearable
              filterable
              placeholder="全部可见项目"
            >
              <el-option
                v-for="project in projectOptions"
                :key="project.id"
                :label="project.name"
                :value="project.id"
              >
                <span class="project-option">
                  <i
                    v-if="project.color"
                    class="project-option__dot"
                    :style="{ background: projectColorVar(project.color) }"
                  />
                  {{ project.name }}
                </span>
              </el-option>
            </el-select>
          </el-form-item>
        </div>
      </el-form>

      <PanelLoading v-if="loading" text="正在读取项目提交记录…" />

      <template v-else-if="!rows.length">
        <EmptyState
          compact
          :icon="DocumentAdd"
          :text="emptyText"
          :hint="emptyHint"
        />
        <!-- 空态也要能切分支：dev 没内容时换到有提交的分支，不然没法从空态里走出来 -->
        <div v-if="pickedProjects.length" class="branch-bar">
          <label class="branch-bar__label">分支</label>
          <div v-for="project in pickedProjects" :key="project.id" class="branch-bar__item">
            <span class="branch-bar__name">{{ project.name }}</span>
            <el-select
              v-model="projectBranches[project.id]"
              class="branch-bar__select"
              size="small"
              filterable
              placeholder="分支"
              @change="requestLoad"
            >
              <el-option
                v-for="name in branchInfo[project.id]?.branches ?? []"
                :key="name"
                :label="name"
                :value="name"
              />
            </el-select>
          </div>
        </div>
      </template>

      <template v-else>
        <p class="git__summary">
          {{ rows.length }} 条记录 · {{ commitCount }} 条提交
        </p>

        <p v-if="warnings.length" class="git__warn">
          {{ warnings.length }} 个项目读取失败：{{ warnings[0] }}
        </p>

        <ul class="git__list">
          <li v-for="row in rows" :key="`${row.projectId}-${row.date}`" class="draft">
            <div class="draft__head">
              <el-checkbox v-model="row.checked" />
              <span class="draft__project">
                <ProjectTag :name="row.projectName" :color="colorOf(row.projectId)" />
              </span>
              <!-- 分支切换：只换读取的 ref，不动工作区；同一项目的多行共享同一分支 -->
              <el-select
                v-model="projectBranches[row.projectId]"
                class="draft__branch"
                size="small"
                filterable
                placeholder="分支"
                @change="requestLoad"
              >
                <el-option
                  v-for="name in branchInfo[row.projectId]?.branches ?? []"
                  :key="name"
                  :label="name"
                  :value="name"
                />
              </el-select>
              <span class="draft__date">{{ dayMeta(row.date, now).title }}</span>
              <span class="draft__count mono">{{ row.commits.length }} 条提交</span>
              <el-tag v-if="row.appendTo" class="draft__append" size="small" type="info" effect="plain">
                追加
              </el-tag>
            </div>

            <el-input
              v-model="row.content"
              type="textarea"
              :autosize="{ minRows: 2, maxRows: 8 }"
              resize="none"
            />
          </li>
        </ul>
      </template>
    </div>

    <template #footer>
      <el-button @click="open = false">
        取消
      </el-button>
      <el-button :disabled="!checkedCount || saving || loading" @click="commit(false)">
        添加并继续
      </el-button>
      <el-button type="primary" :disabled="!checkedCount || saving || loading" @click="commit(true)">
        {{ submitLabel }}
      </el-button>
    </template>
  </AppDialog>
</template>

<style scoped>
.git {
  display: flex;
  flex-direction: column;
  gap: var(--sp-3);
  min-height: 220px;
}

/* 设备 + 日期 + 项目：设备与日期给固定宽度，项目吃掉剩下的地方 */
.filters {
  display: flex;
  gap: var(--sp-4);
}

.filters__device {
  flex: 0 0 160px;
}

.filters__date {
  flex: 0 0 300px;
}

.filters__project {
  flex: 1 1 auto;
  min-width: 0;
}

.filters__date :deep(.el-date-editor) {
  width: 100%;
}

/* el-select 的默认宽度是固定值，这一行里要它跟着格子走 */
.select {
  width: 100%;
}

/* 下拉选项里的项目：色点 + 名字，与项目卡上的圆点同色 */
.project-option {
  display: inline-flex;
  align-items: center;
  gap: var(--sp-2);
}

.project-option__dot {
  width: 9px;
  height: 9px;
  border-radius: 50%;
  flex-shrink: 0;
}

.git__summary {
  margin: 0;
  font-size: var(--fs-meta);
  color: var(--ink-3);
}

.git__warn {
  margin: 0;
  font-size: var(--fs-micro);
  color: var(--st-fail);
}

/* 草稿列表自己滚：多个项目一起生成时也不让弹窗长到屏幕外面 */
.git__list {
  display: flex;
  flex-direction: column;
  gap: var(--sp-3);
  max-height: 52vh;
  margin: 0;
  padding: 0;
  overflow-y: auto;
  list-style: none;
}

.draft {
  display: flex;
  flex-direction: column;
  gap: var(--sp-2);
  padding: var(--sp-3);
  border: 1px solid var(--border);
  border-radius: var(--r-sm);
  background: var(--bg-subtle);
}

.draft__head {
  display: flex;
  align-items: center;
  gap: var(--sp-2);
  min-width: 0;
}

.draft__date {
  font-size: var(--fs-meta);
  color: var(--ink-2);
}

/* 分支下拉：项目名旁边那颗，窄一点；同一项目多行共享一个值 */
.draft__branch {
  width: 110px;
  flex-shrink: 0;
}

/* 空态里的分支条：dev 没内容时还能切到别的分支 */
.branch-bar {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: var(--sp-2) var(--sp-4);
  padding: var(--sp-3);
  border: 1px solid var(--border);
  border-radius: var(--r-sm);
  background: var(--bg-subtle);
}

.branch-bar__label {
  font-size: var(--fs-meta);
  color: var(--ink-3);
}

.branch-bar__item {
  display: inline-flex;
  align-items: center;
  gap: var(--sp-2);
}

.branch-bar__name {
  font-size: var(--fs-meta);
  color: var(--ink-2);
}

.branch-bar__select {
  width: 120px;
}

.draft__count {
  color: var(--ink-3);
  font-size: var(--fs-micro);
}

/* 项目名可能很长：限宽后只截断标签内容，日期与条数始终看得见 */
.draft__project {
  display: inline-flex;
  min-width: 0;
  max-width: 220px;
}

.draft__project :deep(.el-tag) {
  max-width: 100%;
}

.draft__project :deep(.el-tag__content) {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

/* 「追加」这枚靠右：它说的是这条草稿的去向，不参与左侧的事实排列 */
.draft__append {
  margin-left: auto;
  flex-shrink: 0;
}
</style>
