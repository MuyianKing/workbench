<script setup lang="ts">
import type { ScanResult } from '@/types'
import { FolderOpened, Plus } from '@element-plus/icons-vue'
import { samePath } from '@workbench/core'
import { ElMessageBox } from 'element-plus'
import { computed, onBeforeUnmount, reactive, ref, watch } from 'vue'
import AppDialog from '@/components/AppDialog.vue'
import { useProjectsStore } from '@/stores/projects'

const store = useProjectsStore()

const form = reactive({
  path: '',
  name: '',
  groupId: undefined as string | undefined,
  serve: undefined as string | undefined,
  build: [] as string[],
  /** 是否放到首页展示（见 Project.home）；默认不勾 —— 首页是挑出来的一份名单 */
  home: false,
})

const scan = ref<ScanResult | null>(null)
const scanError = ref('')
const scanning = ref(false)
/** 用户手动改过显示名后，不再被扫描结果覆盖 */
const nameTouched = ref(false)

const visible = computed({
  get: () => store.addDialogVisible,
  set: (v: boolean) => (v
    ? store.openAddDialog()
    : store.closeAddDialog()),
})

const allScripts = computed(() => scan.value?.allScripts ?? [])

/** 选中的目录已经在列表里了；重复添加没有意义，在选路径这一步就拦掉 */
const duplicate = computed(() => {
  const target = form.path.trim()
  if (!target)
    return null
  return store.projects.find(project => samePath(project.path, target)) ?? null
})

const canSubmit = computed(() => {
  if (scanning.value || !form.name.trim() || duplicate.value)
    return false
  // 扫描给出了名字就能加：有没有 package.json 只决定自动识别出多少命令，不决定能不能加
  return !!scan.value
})

/** 输入路径后延迟扫描：手动选目录与逐字输入共用一个入口，避免选一次目录扫两遍 */
const SCAN_DEBOUNCE_MS = 300

let scanTimer: ReturnType<typeof setTimeout> | null = null
/** 扫描序号：慢的那次结果回来时若已不是最新一次，就丢弃，避免旧结果覆盖新结果 */
let scanSeq = 0

function cancelScheduledScan(): void {
  if (scanTimer === null)
    return
  clearTimeout(scanTimer)
  scanTimer = null
}

function scheduleScan(dirPath: string): void {
  cancelScheduledScan()
  scanTimer = setTimeout(() => {
    scanTimer = null
    void runScan(dirPath)
  }, SCAN_DEBOUNCE_MS)
}

async function runScan(dirPath: string): Promise<void> {
  cancelScheduledScan()
  const seq = ++scanSeq

  const target = dirPath.trim()
  scan.value = null
  scanError.value = ''

  if (!target)
    return

  scanning.value = true
  const result = await window.workbench.scanProject(target)
  if (seq !== scanSeq)
    return // 已有更新的一次扫描，丢弃本次结果
  scanning.value = false

  if (!result.ok || !result.data) {
    scanError.value = result.error ?? '扫描失败'
    return
  }

  if (!result.data.ok) {
    // 没有 / 无法解析 package.json 是正常情况：没有可自动识别的 Node 命令，
    // 但仍可加入、在详情里配命令。不把它标红成错误。
    if (result.data.parseError || result.data.missingPackageJson) {
      scan.value = result.data
      if (!nameTouched.value)
        form.name = result.data.name
    }
    else {
      scanError.value = result.data.error ?? '该目录不是有效的项目目录'
    }
    return
  }

  scan.value = result.data
  if (!nameTouched.value)
    form.name = result.data.name
  form.serve = result.data.serve
  form.build = result.data.build.length
    ? [...result.data.build]
    : []
}

async function pickDirectory(): Promise<void> {
  const picked = await window.workbench.pickDirectory()
  if (!picked)
    return
  // 只赋值，扫描交给下面的 watch —— 以前这里再直接扫一次，选个目录会触发两趟 IPC
  form.path = picked
  nameTouched.value = false
}

/** 就地新建分组并自动选中，省去先去别处建好再回来挑的来回 */
async function newGroup(): Promise<void> {
  let name: string
  try {
    const { value } = await ElMessageBox.prompt('请输入分组名称', '新建分组', {
      confirmButtonText: '创建',
      cancelButtonText: '取消',
      inputPlaceholder: '如：工作中 / 客户项目',
      inputValidator: (value: string) => (value.trim()
        ? true
        : '分组名不能为空'),
    })
    name = value.trim()
  }
  catch {
    return // 用户取消
  }

  const group = await store.createGroup(name)
  if (group)
    form.groupId = group.id
}

watch(
  () => form.path,
  (path, previous) => {
    if (path === previous)
      return
    // 防抖：停止输入 300ms 后才读盘，而不是每敲一个字符就发一次扫描
    // （UNC 路径不以盘符开头，所以不再用「盘符正则」当门槛）
    scheduleScan(path)
  },
)

onBeforeUnmount(cancelScheduledScan)

function reset(): void {
  cancelScheduledScan()
  scanSeq += 1
  form.path = ''
  form.name = ''
  form.groupId = undefined
  form.serve = undefined
  form.build = []
  form.home = false
  scan.value = null
  scanError.value = ''
  scanning.value = false
  nameTouched.value = false
}

async function submit(): Promise<void> {
  if (!canSubmit.value)
    return

  const added = await store.addProject({
    path: form.path.trim(),
    name: form.name.trim(),
    groupId: form.groupId,
    serve: form.serve,
    build: form.build,
    defaultBuild: form.build[0],
    home: form.home,
  })

  if (added)
    visible.value = false
}
</script>

<template>
  <!-- penetrable：填目录 / 脚本时常常要回别处抄一眼（见 AppDialog.vue） -->
  <AppDialog
    v-model="visible"
    title="添加项目"
    width="560"
    align-center
    penetrable
    @closed="reset"
  >
    <el-form class="form" :model="form" label-position="top" @submit.prevent>
      <el-form-item label="项目目录">
        <div class="field__row">
          <el-input
            v-model="form.path"
            placeholder="选择项目根目录（支持前端 / Java 后端）"
            spellcheck="false"
            @keydown.enter="runScan(form.path)"
          />
          <el-button :icon="FolderOpened" @click="pickDirectory">
            浏览
          </el-button>
        </div>
      </el-form-item>

      <p v-if="duplicate" class="hint hint--error">
        该目录已经在项目列表里了（「{{ duplicate.name }}」），不能重复添加。
      </p>
      <p v-else-if="scanning" class="hint">
        正在读取项目目录…
      </p>
      <p v-else-if="scanError" class="hint hint--error">
        {{ scanError }}
      </p>

      <template v-if="scan && !duplicate">
        <el-form-item label="显示名">
          <el-input
            v-model="form.name"
            placeholder="列表中展示的名称"
            @input="nameTouched = true"
          />
        </el-form-item>

        <el-form-item label="分组">
          <div class="field__row">
            <el-select v-model="form.groupId" placeholder="未分组" clearable>
              <el-option
                v-for="g in store.sortedGroups"
                :key="g.id"
                :label="g.name"
                :value="g.id"
              />
            </el-select>
            <el-button :icon="Plus" @click="newGroup">
              新建分组
            </el-button>
          </div>
        </el-form-item>

        <!-- 首页那张项目卡只画勾了这一项的项目，所以这里默认不勾（见 Project.home） -->
        <el-checkbox v-model="form.home" class="option">
          在首页展示
        </el-checkbox>

        <div v-if="scan.ok" class="scan">
          <div class="scan__head">
            <span class="eyebrow">自动识别结果</span>
            <span class="scan__pm mono">
              {{ scan.detectedPackageManager }}
              <template v-if="scan.lockFile"> · 依据 {{ scan.lockFile }}</template>
              <template v-else> · 未检测到锁文件</template>
            </span>
          </div>

          <ul class="scan__facts mono">
            <li>{{ scan.framework }}</li>
            <li>v{{ scan.version }}</li>
            <li v-if="scan.outputDir">
              产物 {{ scan.outputDir }}
            </li>
            <li v-else>
              未探测到产物目录
            </li>
            <li v-if="scan.enginesNode">
              node {{ scan.enginesNode }}
              <template v-if="scan.nodeRequirementFrom === 'nvmrc'">
                （来自 .nvmrc）
              </template>
            </li>
          </ul>

          <el-form-item label="启动命令">
            <div class="field__stack">
              <el-select
                v-model="form.serve"
                placeholder="未识别到启动脚本"
                clearable
                style="width: 100%"
              >
                <el-option v-for="s in allScripts" :key="s" :label="s" :value="s" />
              </el-select>
              <p v-if="!scan.serve" class="field__hint">
                scripts 中没有 serve / dev / start，请手动指定。
              </p>
            </div>
          </el-form-item>

          <el-form-item label="打包命令">
            <div class="field__stack">
              <el-select
                v-model="form.build"
                multiple
                placeholder="未识别到打包脚本"
                style="width: 100%"
              >
                <el-option v-for="s in allScripts" :key="s" :label="s" :value="s" />
              </el-select>
              <p class="field__hint">
                可多选；列表中的第一条作为默认打包命令。
              </p>
            </div>
          </el-form-item>
        </div>

        <!-- Java 后端：识别到的是整行命令，加入后自动挂成自定义命令 -->
        <div v-else-if="scan.projectType === 'java'" class="scan">
          <div class="scan__head">
            <span class="eyebrow">后端项目</span>
            <span class="scan__pm mono">{{ scan.framework || 'Java' }}</span>
          </div>

          <ul class="scan__facts mono">
            <li>{{ scan.framework || 'Java' }}</li>
            <li>v{{ scan.version }}</li>
            <li v-if="scan.servePort">
              端口 {{ scan.servePort }}
            </li>
            <li v-if="scan.description">
              {{ scan.description }}
            </li>
            <li v-if="scan.outputDir">
              产物 {{ scan.outputDir }}
            </li>
            <li v-else>
              未探测到产物目录
            </li>
          </ul>

          <div class="backend-cmds">
            <p class="backend-cmds__row">
              <span class="backend-cmds__label">启动</span>
              <span class="backend-cmds__cmd mono">
                {{ scan.serveCommand || '未识别到启动命令' }}
              </span>
            </p>
            <p class="backend-cmds__row">
              <span class="backend-cmds__label">打包</span>
              <span class="backend-cmds__cmd mono">
                {{ scan.buildCommand || '未识别到打包命令' }}
              </span>
            </p>
          </div>

          <p class="field__hint">
            已自动识别为自定义命令，加入后可在详情抽屉「命令配置」里调整。
          </p>
        </div>
      </template>
    </el-form>

    <template #footer>
      <el-button @click="visible = false">
        取消
      </el-button>
      <el-button type="primary" :disabled="!canSubmit" @click="submit">
        添加项目
      </el-button>
    </template>
  </AppDialog>
</template>

<style scoped>
/* 字段排版（标签 / 说明小字）由 global.css 的「弹窗表单」一节统一给 */

.field__row {
  display: flex;
  gap: var(--sp-2);
}

.field__row :deep(.el-input) {
  flex: 1;
}

.field__row :deep(.el-select) {
  flex: 1;
  min-width: 0;
}

.hint {
  font-size: var(--fs-meta);
  color: var(--ink-3);
}

.hint--error {
  color: var(--st-fail);
}

/** 勾选项（在首页展示）：只占自己那点宽度，别被 .form 拉成整行 */
.option {
  align-self: flex-start;
}

.option :deep(.el-checkbox__label) {
  font-size: var(--fs-body);
}

.scan {
  padding: var(--sp-3);
  border: 1px solid var(--border);
  border-radius: var(--r-md);
  background: var(--bg-subtle);
  display: flex;
  flex-direction: column;
  gap: var(--sp-3);
}

.scan__head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--sp-3);
}

.scan__pm {
  font-size: var(--fs-micro);
  color: var(--ink-2);
  background: var(--bg-surface);
  border: 1px solid var(--border);
  border-radius: var(--r-pill);
  padding: 2px 9px;
}

.scan__facts {
  display: flex;
  flex-wrap: wrap;
  gap: var(--sp-2);
  font-size: var(--fs-micro);
  color: var(--ink-3);
}

.scan__facts li + li::before {
  content: '·';
  margin-right: var(--sp-2);
  color: var(--border-strong);
}

/* 后端识别到的命令：两行「标签 + 整行命令」，命令可能很长，允许换行 */
.backend-cmds {
  display: flex;
  flex-direction: column;
  gap: var(--sp-2);
}

.backend-cmds__row {
  display: flex;
  gap: var(--sp-2);
  margin: 0;
  align-items: baseline;
}

.backend-cmds__label {
  flex-shrink: 0;
  width: 2.5em;
  font-size: var(--fs-micro);
  color: var(--ink-3);
}

.backend-cmds__cmd {
  font-size: var(--fs-micro);
  color: var(--ink-2);
  word-break: break-all;
}
</style>
