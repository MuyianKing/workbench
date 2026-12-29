<script setup lang="ts">
import type { FileSearchConfig } from '@workbench/file-search'
/**
 * 独立文件搜索窗口：Everything 式输入即搜。
 *
 * 窗口的显隐 / 几何由 Rust 管（`file_search.rs`），这里只管交互与结果展示；
 * 读写全经 `window.workbench`（RPC 代理 → 主窗口唯一写者，不装 store / 不 initState）。
 */
import type { FileSearchHit, FileSearchStatus } from '@/types'
import { ArrowDown, Close, CopyDocument, FolderOpened, Refresh, Search, Star } from '@element-plus/icons-vue'
import { parseQuery, toggleFavorite, withHistory } from '@workbench/file-search'
import { computed, nextTick, onBeforeUnmount, onMounted, ref } from 'vue'

const query = ref('')
const inputRef = ref<HTMLInputElement | null>(null)
const listRef = ref<HTMLElement | null>(null)
const hits = ref<FileSearchHit[]>([])
const selected = ref(0)
const status = ref<FileSearchStatus | null>(null)
const settings = ref<FileSearchConfig>({
  excludes: [],
  includeHidden: false,
  history: [],
  favorites: [],
})
const regexMode = ref(false)
const searching = ref(false)
const error = ref('')
const showSuggest = ref(false)
let seq = 0
let debounce: ReturnType<typeof setTimeout> | null = null
const offs: Array<() => void> = []

async function refreshStatus(): Promise<void> {
  const result = await window.workbench.getSearchStatus()
  if (result.ok && result.data)
    status.value = result.data
}

const parsed = computed(() => parseQuery(query.value))
const isFavorite = computed(() =>
  settings.value.favorites.some(item => item.toLowerCase() === query.value.trim().toLowerCase()),
)
const statusText = computed(() => {
  const value = status.value
  if (!value)
    return '索引启动中…'
  if (value.phase === 'building')
    return `正在建立索引 · ${value.indexed.toLocaleString()} 项（已扫描 ${value.scanned.toLocaleString()}）`
  if (value.phase === 'error' || value.error)
    return `索引异常：${value.error}`
  return `已索引 ${value.indexed.toLocaleString()} 项`
})

/** 结果列表按固定行高做可视窗口切片，几千条也不卡 */
const ROW_HEIGHT = 30
const overscan = 6
const viewportHeight = ref(400)
const scrollTop = ref(0)
const visibleStart = computed(() => Math.max(0, Math.floor(scrollTop.value / ROW_HEIGHT) - overscan))
const visibleEnd = computed(() =>
  Math.min(hits.value.length, Math.ceil((scrollTop.value + viewportHeight.value) / ROW_HEIGHT) + overscan),
)
const visibleHits = computed(() => hits.value.slice(visibleStart.value, visibleEnd.value))
const totalHeight = computed(() => hits.value.length * ROW_HEIGHT)

async function refreshSettings(): Promise<void> {
  const result = await window.workbench.getSettings()
  if (result.ok && result.data)
    settings.value = result.data.fileSearch
}

function persistSettings(patch: Partial<FileSearchConfig>): void {
  void window.workbench.updateSettings({
    fileSearch: {
      ...settings.value,
      ...patch,
    },
  })
}

function recordHistory(raw: string): void {
  const next = withHistory(settings.value, raw)
  if (next !== settings.value) {
    settings.value = next
    persistSettings({ history: next.history })
  }
}

function toggleStar(): void {
  const next = toggleFavorite(settings.value, query.value)
  settings.value = next
  persistSettings({ favorites: next.favorites })
}

async function runSearch(): Promise<void> {
  const current = ++seq
  const spec = parsed.value
  if (!spec.terms.length && !spec.extensions.length && !spec.path && spec.onlyFiles === null) {
    hits.value = []
    error.value = ''
    searching.value = false
    return
  }
  searching.value = true
  error.value = ''
  const result = await window.workbench.fileSearchQuery({
    terms: spec.terms,
    extensions: spec.extensions,
    path: spec.path,
    onlyFiles: spec.onlyFiles,
    caseSensitive: spec.caseSensitive,
    regex: regexMode.value,
    limit: 500,
  })
  if (current !== seq)
    return
  searching.value = false
  if (!result.ok) {
    error.value = result.error ?? '操作失败'
    hits.value = []
    return
  }
  hits.value = result.data ?? []
  selected.value = 0
  scrollTop.value = 0
  if (listRef.value)
    listRef.value.scrollTop = 0
  recordHistory(query.value)
}

function onInput(): void {
  showSuggest.value = false
  if (debounce)
    clearTimeout(debounce)
  debounce = setTimeout(() => {
    void runSearch()
  }, 90)
}

function pickSuggestion(text: string): void {
  query.value = text
  showSuggest.value = false
  void nextTick(() => inputRef.value?.focus())
  void runSearch()
}

function moveSelection(delta: number): void {
  if (!hits.value.length)
    return
  selected.value = Math.min(hits.value.length - 1, Math.max(0, selected.value + delta))
  const top = selected.value * ROW_HEIGHT
  const el = listRef.value
  if (el) {
    if (top < el.scrollTop)
      el.scrollTop = top
    else if (top + ROW_HEIGHT > el.scrollTop + el.clientHeight)
      el.scrollTop = top + ROW_HEIGHT - el.clientHeight
  }
}

function close(): void {
  void window.workbench.searchWindowHide()
}

async function rebuildIndex(): Promise<void> {
  const result = await window.workbench.searchRebuild()
  if (!result.ok)
    error.value = result.error ?? '重建索引失败'
}

async function openHit(hit: FileSearchHit): Promise<void> {
  const result = await window.workbench.fileSearchOpen(hit.path)
  if (!result.ok)
    error.value = result.error ?? '操作失败'
  else
    close()
}

async function revealHit(hit: FileSearchHit): Promise<void> {
  const result = await window.workbench.fileSearchReveal(hit.path)
  if (!result.ok)
    error.value = result.error ?? '操作失败'
  else
    close()
}

function onKeydown(event: KeyboardEvent): void {
  if (event.key === 'Escape') {
    event.preventDefault()
    if (showSuggest.value)
      showSuggest.value = false
    else
      close()
    return
  }
  if (event.key === 'ArrowDown') {
    event.preventDefault()
    moveSelection(1)
    return
  }
  if (event.key === 'ArrowUp') {
    event.preventDefault()
    moveSelection(-1)
    return
  }
  if (event.key === 'Enter' && hits.value.length) {
    event.preventDefault()
    const hit = hits.value[selected.value]
    if (hit) {
      void (event.shiftKey
        ? revealHit(hit)
        : openHit(hit))
    }
  }
}

function onScroll(event: Event): void {
  scrollTop.value = (event.target as HTMLElement).scrollTop
}

const offResize = typeof ResizeObserver !== 'undefined'
  ? new ResizeObserver(() => {
      if (listRef.value)
        viewportHeight.value = listRef.value.clientHeight
    })
  : null

onMounted(async () => {
  await refreshSettings()
  await refreshStatus()
  offs.push(window.workbench.onSearchStatus((payload) => {
    status.value = payload
  }))
  offs.push(window.workbench.onSettingsChanged(() => {
    void refreshSettings()
  }))
  offs.push(window.workbench.onSearchWindowShow(() => {
    query.value = ''
    hits.value = []
    error.value = ''
    showSuggest.value = false
    void refreshStatus()
    void nextTick(() => inputRef.value?.focus())
  }))
  await nextTick()
  viewportHeight.value = listRef.value?.clientHeight ?? 400
  if (listRef.value)
    offResize?.observe(listRef.value)
  inputRef.value?.focus()
})

onBeforeUnmount(() => {
  offResize?.disconnect()
  if (debounce)
    clearTimeout(debounce)
  for (const off of offs.splice(0))
    off()
})
</script>

<template>
  <div class="search-root" @keydown="onKeydown">
    <div class="search-bar" data-tauri-drag-region>
      <el-icon class="search-bar__icon">
        <Search />
      </el-icon>
      <input
        ref="inputRef"
        v-model="query"
        class="search-bar__input"
        type="text"
        placeholder="搜索文件名…  ext:md  path:src  file:"
        autocomplete="off"
        spellcheck="false"
        @input="onInput"
        @focus="showSuggest = true"
      >
      <button
        class="icon-btn"
        :class="{ 'is-active': isFavorite }"
        type="button"
        title="收藏当前查询"
        :disabled="!query.trim()"
        @click="toggleStar"
      >
        <el-icon><Star /></el-icon>
      </button>
      <button
        class="icon-btn"
        :class="{ 'is-active': regexMode }"
        type="button"
        title="切换正则匹配"
        @click="regexMode = !regexMode; void runSearch()"
      >
        <span class="regex-label">.*</span>
      </button>
      <button class="icon-btn" type="button" title="关闭" @click="close">
        <el-icon><Close /></el-icon>
      </button>
    </div>

    <div class="search-meta">
      <span>{{ statusText }}</span>
      <span v-if="searching">搜索中…</span>
      <span v-else-if="hits.length">{{ hits.length }} 条结果</span>
      <button class="meta-btn" type="button" title="重建全盘索引" @click="rebuildIndex">
        <el-icon><Refresh /></el-icon>
        重建索引
      </button>
    </div>

    <p v-if="error" class="search-error">
      {{ error }}
    </p>

    <div v-if="showSuggest && !query.trim() && (settings.history.length || settings.favorites.length)" class="suggest">
      <div v-if="settings.favorites.length" class="suggest__group">
        <span class="suggest__label">收藏</span>
        <button
          v-for="item in settings.favorites"
          :key="`f-${item}`"
          class="suggest__item"
          type="button"
          @click="pickSuggestion(item)"
        >
          <el-icon><Star /></el-icon>{{ item }}
        </button>
      </div>
      <div v-if="settings.history.length" class="suggest__group">
        <span class="suggest__label">历史</span>
        <button
          v-for="item in settings.history"
          :key="`h-${item}`"
          class="suggest__item"
          type="button"
          @click="pickSuggestion(item)"
        >
          <el-icon><ArrowDown /></el-icon>{{ item }}
        </button>
      </div>
    </div>

    <div ref="listRef" class="results" @scroll="onScroll" @click="showSuggest = false">
      <div class="results__spacer" :style="{ height: `${totalHeight}px` }">
        <div
          v-for="(hit, index) in visibleHits"
          :key="hit.path"
          class="result-row"
          :class="{ 'is-selected': visibleStart + index === selected }"
          :style="{ transform: `translateY(${(visibleStart + index) * ROW_HEIGHT}px)` }"
          @click="selected = visibleStart + index; void openHit(hit)"
          @dblclick="void revealHit(hit)"
          @contextmenu.prevent="selected = visibleStart + index; void revealHit(hit)"
        >
          <el-icon class="result-row__icon">
            <FolderOpened v-if="hit.isDir" /><CopyDocument v-else />
          </el-icon>
          <span class="result-row__name">{{ hit.name }}</span>
          <span class="result-row__path">{{ hit.path }}</span>
        </div>
      </div>
      <div v-if="!searching && !hits.length && query.trim()" class="results__empty">
        没有匹配的文件
      </div>
    </div>

    <div class="search-foot">
      <span>Enter 打开 · Shift+Enter / 右键 定位 · Esc 收起</span>
    </div>
  </div>
</template>

<style scoped>
.search-root {
  display: flex;
  flex-direction: column;
  height: 100%;
  min-width: 0;
  border-radius: var(--r-lg);
  background: rgba(var(--bg-surface-rgb), 0.94);
  backdrop-filter: var(--glass-filter);
  border: 1px solid var(--glass-border-color);
  box-shadow: var(--shadow-pop);
  overflow: hidden;
}

.search-bar {
  display: flex;
  align-items: center;
  gap: var(--sp-2);
  height: 46px;
  padding: 0 var(--sp-3);
  border-bottom: 1px solid var(--border);
  flex-shrink: 0;
}

.search-bar__icon {
  color: var(--ink-3);
  flex-shrink: 0;
}

.search-bar__input {
  flex: 1;
  min-width: 0;
  height: 100%;
  border: 0;
  outline: none;
  background: transparent;
  color: var(--ink);
  font: inherit;
  font-size: var(--fs-title);
}

.search-bar__input::placeholder {
  color: var(--ink-3);
}

.icon-btn {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 28px;
  height: 28px;
  border: 0;
  border-radius: var(--r-sm);
  background: transparent;
  color: var(--ink-2);
  cursor: pointer;
  transition: background 0.15s ease, color 0.15s ease;
}

.icon-btn:hover:not(:disabled) {
  background: var(--bg-inset);
  color: var(--ink);
}

.icon-btn.is-active {
  color: var(--ink);
  background: var(--bg-selected);
}

.icon-btn:disabled {
  opacity: 0.45;
  cursor: default;
}

.regex-label {
  font-size: var(--fs-meta);
  font-weight: 600;
}

.search-meta {
  display: flex;
  align-items: center;
  gap: var(--sp-3);
  padding: var(--sp-1) var(--sp-3);
  color: var(--ink-3);
  font-size: var(--fs-micro);
  flex-shrink: 0;
}

.meta-btn {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  margin-left: auto;
  padding: 2px 6px;
  border: 0;
  border-radius: var(--r-sm);
  background: transparent;
  color: var(--ink-2);
  font: inherit;
  font-size: var(--fs-micro);
  cursor: pointer;
}

.meta-btn:hover {
  background: var(--bg-inset);
  color: var(--ink);
}

.search-error {
  padding: var(--sp-1) var(--sp-3);
  color: var(--st-fail);
  font-size: var(--fs-meta);
  flex-shrink: 0;
}

.suggest {
  position: absolute;
  top: 46px;
  left: var(--sp-3);
  right: var(--sp-3);
  z-index: 10;
  padding: var(--sp-2);
  background: var(--bg-surface);
  border: 1px solid var(--border);
  border-radius: var(--r-md);
  box-shadow: var(--shadow-hover);
  max-height: 220px;
  overflow-y: auto;
}

.suggest__group + .suggest__group {
  margin-top: var(--sp-2);
  padding-top: var(--sp-2);
  border-top: 1px solid var(--border);
}

.suggest__label {
  display: block;
  padding: 0 var(--sp-2) var(--sp-1);
  color: var(--ink-3);
  font-size: var(--fs-micro);
}

.suggest__item {
  display: flex;
  align-items: center;
  gap: var(--sp-2);
  width: 100%;
  padding: 5px var(--sp-2);
  border: 0;
  border-radius: var(--r-sm);
  background: transparent;
  color: var(--ink);
  font: inherit;
  font-size: var(--fs-meta);
  text-align: left;
  cursor: pointer;
}

.suggest__item:hover {
  background: var(--bg-inset);
}

.results {
  position: relative;
  flex: 1;
  min-height: 0;
  overflow-y: auto;
  scrollbar-width: thin;
}

.results__spacer {
  position: relative;
  width: 100%;
}

.result-row {
  position: absolute;
  top: 0;
  left: 0;
  right: 0;
  display: flex;
  align-items: center;
  gap: var(--sp-2);
  height: 30px;
  padding: 0 var(--sp-3);
  font-size: var(--fs-body);
  cursor: pointer;
  white-space: nowrap;
}

.result-row:hover,
.result-row.is-selected {
  background: var(--bg-selected);
}

.result-row__icon {
  color: var(--ink-3);
  flex-shrink: 0;
}

.result-row__name {
  color: var(--ink);
  flex-shrink: 0;
  max-width: 42%;
  overflow: hidden;
  text-overflow: ellipsis;
}

.result-row__path {
  color: var(--ink-3);
  font-size: var(--fs-meta);
  overflow: hidden;
  text-overflow: ellipsis;
}

.results__empty {
  position: absolute;
  top: 40%;
  left: 0;
  right: 0;
  text-align: center;
  color: var(--ink-3);
  font-size: var(--fs-body);
}

.search-foot {
  padding: var(--sp-1) var(--sp-3);
  border-top: 1px solid var(--border);
  color: var(--ink-3);
  font-size: var(--fs-micro);
  flex-shrink: 0;
}
</style>
