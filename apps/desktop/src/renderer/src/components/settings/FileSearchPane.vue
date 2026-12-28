<script setup lang="ts">
/**
 * 设置 · 文件搜索：总开关、全局快捷键、排除目录、隐藏 / 系统文件开关与索引状态。
 *
 * 排除目录、历史与收藏住 `workbench-data.json` 的 `fileSearch`（只对本机成立，不进外观同步）；
 * 改完排除目录 / 隐藏开关调 `searchConfigure` 让后台重扫。
 */
import type { FileSearchStatus } from '@/types'
import { sanitizeExcludes } from '@workbench/file-search'
import { ElMessage } from 'element-plus'
import { ref } from 'vue'
import HotkeyField from '@/components/HotkeyField.vue'
import { useSettingsStore } from '@/stores/settings'

const settings = useSettingsStore()
const status = ref<FileSearchStatus | null>(null)
const excludeInput = ref('')

function save(patch: Parameters<typeof settings.updateSettings>[0]): void {
  void settings.updateSettings(patch)
}

async function saveHotkeys(patch: Parameters<typeof settings.updateSettings>[0]): Promise<void> {
  await settings.updateSettings(patch)
  const result = await window.workbench.applyHotkeys()
  if (!result.ok)
    ElMessage.warning(result.error)
}

async function loadStatus(): Promise<void> {
  const result = await window.workbench.getSearchStatus()
  if (result.ok && result.data)
    status.value = result.data
}

void loadStatus()
void window.workbench.onSearchStatus((payload) => {
  status.value = payload
})

function addExclude(): void {
  const added = sanitizeExcludes([excludeInput.value])
  if (!added.length) {
    ElMessage.warning('请输入完整的目录路径')
    return
  }
  const excludes = sanitizeExcludes([
    ...settings.settings.fileSearch.excludes,
    ...added,
  ])
  save({
    fileSearch: { ...settings.settings.fileSearch, excludes },
  })
  void window.workbench.searchConfigure(excludes, settings.settings.fileSearch.includeHidden)
  excludeInput.value = ''
}

function removeExclude(path: string): void {
  const excludes = settings.settings.fileSearch.excludes.filter(item => item !== path)
  save({
    fileSearch: { ...settings.settings.fileSearch, excludes },
  })
  void window.workbench.searchConfigure(excludes, settings.settings.fileSearch.includeHidden)
}

function setIncludeHidden(value: unknown): void {
  const includeHidden = Boolean(value)
  save({
    fileSearch: { ...settings.settings.fileSearch, includeHidden },
  })
  void window.workbench.searchConfigure(settings.settings.fileSearch.excludes, includeHidden)
}

async function rebuild(): Promise<void> {
  const result = await window.workbench.searchRebuild()
  if (result.ok)
    ElMessage.success('已开始重建索引')
  else
    ElMessage.warning(result.error)
}

const phaseLabel: Record<string, string> = {
  idle: '等待启动',
  building: '正在建库',
  ready: '已就绪',
  error: '异常',
}
</script>

<template>
  <section class="pane">
    <div class="block">
      <h3 class="block__title">
        文件搜索
      </h3>

      <div class="row">
        <div class="row__text">
          <span class="row__label">启用文件搜索</span>
          <span class="row__hint">基于本机 NTFS USN 日志建全盘文件名索引。</span>
        </div>
        <el-switch
          :model-value="settings.settings.fileSearchEnabled"
          size="small"
          @update:model-value="(value: unknown) => saveHotkeys({ fileSearchEnabled: Boolean(value) })"
        />
      </div>

      <div class="row row--stack">
        <div class="row__text">
          <span class="row__label">呼出快捷键</span>
          <span class="row__hint">随时呼出独立搜索窗；Esc 或失焦收起。</span>
        </div>
        <HotkeyField
          :model-value="settings.settings.fileSearchHotkey"
          :disabled="!settings.settings.fileSearchEnabled"
          allow-bare
          @update:model-value="(value: string) => saveHotkeys({ fileSearchHotkey: value })"
        />
      </div>

      <div class="row">
        <div class="row__text">
          <span class="row__label">索引隐藏 / 系统文件</span>
          <span class="row__hint">关闭时跳过带隐藏或系统属性的条目，改动会触发重扫。</span>
        </div>
        <el-switch
          :model-value="settings.settings.fileSearch.includeHidden"
          size="small"
          @update:model-value="setIncludeHidden"
        />
      </div>
    </div>

    <div class="block">
      <h3 class="block__title">
        排除目录
      </h3>
      <div class="exclude-add">
        <el-input
          v-model="excludeInput"
          size="small"
          placeholder="例如 C:\Windows 或 E:\node_modules"
          @keyup.enter="addExclude"
        />
        <el-button size="small" @click="addExclude">
          添加
        </el-button>
      </div>
      <div v-if="settings.settings.fileSearch.excludes.length" class="exclude-list">
        <div v-for="item in settings.settings.fileSearch.excludes" :key="item" class="exclude-item">
          <span class="exclude-item__path">{{ item }}</span>
          <el-button link size="small" type="danger" @click="removeExclude(item)">
            移除
          </el-button>
        </div>
      </div>
      <p v-else class="muted">
        未设置排除目录。
      </p>
    </div>

    <div class="block">
      <h3 class="block__title">
        索引状态
      </h3>
      <div class="status">
        <span>{{ status ? phaseLabel[status.phase] ?? status.phase : '读取中…' }}</span>
        <span v-if="status">已索引 {{ status.indexed.toLocaleString() }} 项</span>
        <el-button size="small" @click="rebuild">
          重建索引
        </el-button>
      </div>
      <p v-if="status?.error" class="error-text">
        {{ status.error }}
      </p>
      <div v-if="status?.volumes.length" class="volumes">
        <div v-for="vol in status.volumes" :key="vol.root" class="volume">
          <span>{{ vol.root }}</span>
          <span class="muted">{{ vol.status === 'ntfs' ? 'NTFS · USN' : vol.status === 'unsupported' ? '不支持 USN' : '错误' }}</span>
        </div>
      </div>
    </div>
  </section>
</template>

<style scoped>
.exclude-add {
  display: flex;
  align-items: center;
  gap: var(--sp-2);
}

.exclude-list {
  display: flex;
  flex-direction: column;
  gap: 4px;
  margin-top: var(--sp-2);
}

.exclude-item {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--sp-2);
  padding: 4px var(--sp-2);
  border-radius: var(--r-sm);
  background: var(--bg-subtle);
  font-size: var(--fs-meta);
}

.exclude-item__path {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.status {
  display: flex;
  align-items: center;
  gap: var(--sp-3);
  font-size: var(--fs-meta);
}

.status .el-button {
  margin-left: auto;
}

.volumes {
  display: flex;
  flex-direction: column;
  gap: 4px;
  margin-top: var(--sp-2);
}

.volume {
  display: flex;
  justify-content: space-between;
  font-size: var(--fs-micro);
}

.muted {
  color: var(--ink-3);
  font-size: var(--fs-meta);
}

.error-text {
  margin-top: var(--sp-2);
  color: var(--st-fail);
  font-size: var(--fs-meta);
}
</style>
