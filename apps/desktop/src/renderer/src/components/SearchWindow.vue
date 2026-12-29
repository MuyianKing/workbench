<script setup lang="ts">
import type { FileSearchConfig, FileSearchHistoryEntry } from '@workbench/file-search'
/**
 * 独立文件搜索窗口：Everything 式输入即搜。
 *
 * 窗口的显隐 / 几何由 Rust 管（`file_search.rs`），这里只管交互与结果展示；
 * 读写全经 `window.workbench`（RPC 代理 → 主窗口唯一写者，不装 store / 不 initState）。
 * 视觉与首页同一套：工作区壁纸 + 蒙版 + 卡片不透明度毛玻璃，主题色接管搜索图标 / 正则激活 / 选中标记。
 */
import type { AppSettings, FileSearchHit, FileSearchStatus } from '@/types'
import { Close, CopyDocument, FolderOpened, Refresh, Search, Star } from '@element-plus/icons-vue'
import { BACKGROUND_OPACITY_DEFAULT, backgroundVeilAlpha, CARD_OPACITY_DEFAULT, cardSurfaceAlpha } from '@workbench/appearance'
import { parseQuery, removeHistory, toggleFavorite, withHistory } from '@workbench/file-search'
import { ElMessage } from 'element-plus'
import { computed, nextTick, onBeforeUnmount, onMounted, ref } from 'vue'
import { writeAccentColor, writeGlassBorder, writeTheme } from '@/bootstrap'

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
const inputFocused = ref(false)
const suggestDismissed = ref(false)
const appearance = ref({
  workspaceBackground: '',
  workspaceBackgroundOpacity: BACKGROUND_OPACITY_DEFAULT,
  cardOpacity: CARD_OPACITY_DEFAULT,
})
const backgroundUrl = ref('')
let backgroundPath = ''
let backgroundRequest = 0
let seq = 0
let debounce: ReturnType<typeof setTimeout> | null = null
const offs: Array<() => void> = []

const rootStyle = computed(() => ({
  '--ws-image': backgroundUrl.value
    ? `url("${backgroundUrl.value}")`
    : 'none',
  '--ws-veil-alpha': String(backgroundVeilAlpha(appearance.value.workspaceBackgroundOpacity)),
  '--ws-veil': 'rgba(var(--ws-veil-rgb), var(--ws-veil-alpha))',
  '--card-alpha': String(cardSurfaceAlpha(appearance.value.cardOpacity)),
}))

const suggestVisible = computed(() =>
  inputFocused.value
  && !suggestDismissed.value
  && !query.value.trim()
  && (settings.value.history.length > 0 || settings.value.favorites.length > 0),
)

async function refreshStatus(): Promise<void> {
  const result = await window.workbench.getSearchStatus()
  if (result.ok && result.data)
    status.value = result.data
}

const statusTone = computed(() => {
  const value = status.value
  if (!value)
    return 'idle'
  if (value.phase === 'error' || value.error)
    return 'fail'
  if (value.phase === 'building')
    return 'run'
  return 'ok'
})

/** 与首页同一条规则：壁纸图在 / 蒙版浓淡 / 卡片不透明度；都是设置里那套外观 */
async function syncBackground(path: string): Promise<void> {
  if (path === backgroundPath)
    return
  backgroundPath = path
  const request = ++backgroundRequest
  if (!path) {
    backgroundUrl.value = ''
    return
  }
  const result = await window.workbench.loadBackground(path)
  if (request !== backgroundRequest)
    return
  if (result.ok && result.data) {
    backgroundUrl.value = result.data.url
  }
  else {
    backgroundUrl.value = ''
    backgroundPath = ''
  }
}

/** 明暗 / 主题色 / 毛玻璃描边与主窗口保持一致（主题色由 bootstrap 的同一套派生函数写到 :root） */
function applyAppearance(data: AppSettings): void {
  const theme = data.theme === 'system'
    ? (typeof window.matchMedia === 'function' && window.matchMedia('(prefers-color-scheme: dark)').matches
        ? 'dark'
        : 'light')
    : data.theme
  writeTheme(theme)
  writeAccentColor(data.accentColor, theme, data.accentInk)
  writeGlassBorder(data.glassBorder === true)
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
  if (result.ok && result.data) {
    const data = result.data
    settings.value = data.fileSearch
    appearance.value = {
      workspaceBackground: data.workspaceBackground,
      workspaceBackgroundOpacity: data.workspaceBackgroundOpacity,
      cardOpacity: data.cardOpacity,
    }
    applyAppearance(data)
    void syncBackground(data.workspaceBackground)
  }
}

function persistSettings(patch: Partial<FileSearchConfig>): void {
  void window.workbench.updateSettings({
    fileSearch: {
      ...settings.value,
      ...patch,
    },
  })
}

function recordHistory(raw: string, openedPath = ''): void {
  const next = withHistory(settings.value, raw, openedPath)
  if (next !== settings.value) {
    settings.value = next
    persistSettings({ history: next.history })
  }
}

function deleteHistoryItem(item: FileSearchHistoryEntry): void {
  const next = removeHistory(settings.value, item.query)
  if (next !== settings.value) {
    settings.value = next
    persistSettings({ history: next.history })
  }
}

function toggleStar(): void {
  const wasFavorite = isFavorite.value
  const next = toggleFavorite(settings.value, query.value)
  settings.value = next
  persistSettings({ favorites: next.favorites })
  if (!wasFavorite)
    ElMessage.success('已收藏')
}

function removeFavorite(item: string): void {
  const next = toggleFavorite(settings.value, item)
  settings.value = next
  persistSettings({ favorites: next.favorites })
}

function onFavoriteTagClick(event: MouseEvent, item: string): void {
  if ((event.target as HTMLElement | null)?.closest('.el-tag__close'))
    return
  pickSuggestion(item)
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
  suggestDismissed.value = false
  if (debounce)
    clearTimeout(debounce)
  debounce = setTimeout(() => {
    void runSearch()
  }, 90)
}

function pickSuggestion(text: string): void {
  query.value = text
  suggestDismissed.value = true
  void nextTick(() => inputRef.value?.focus())
  void runSearch()
}

function onFocus(): void {
  inputFocused.value = true
  suggestDismissed.value = false
}

function onBlur(): void {
  inputFocused.value = false
  suggestDismissed.value = false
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
  if (result.ok)
    recordHistory(query.value, hit.path)
  close()
}

async function revealHit(hit: FileSearchHit): Promise<void> {
  const result = await window.workbench.fileSearchReveal(hit.path)
  if (result.ok)
    recordHistory(query.value, hit.path)
  close()
}

function onKeydown(event: KeyboardEvent): void {
  if (event.key === 'Escape') {
    event.preventDefault()
    if (suggestVisible.value)
      suggestDismissed.value = true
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
    suggestDismissed.value = false
    inputFocused.value = true
    void refreshSettings()
    void refreshStatus()
    void nextTick(() => inputRef.value?.focus())
  }))
  await nextTick()
  viewportHeight.value = listRef.value?.clientHeight ?? 400
  if (listRef.value)
    offResize?.observe(listRef.value)
  inputRef.value?.focus()
  inputFocused.value = true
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
  <div class="search-root" :style="rootStyle" @keydown="onKeydown">
    <div class="search-surface">
      <div class="search-bar" data-tauri-drag-region>
        <el-icon class="search-bar__icon">
          <Search />
        </el-icon>
        <input
          ref="inputRef"
          v-model="query"
          class="search-bar__input"
          type="text"
          placeholder="搜索文件名"
          autocomplete="off"
          spellcheck="false"
          @input="onInput"
          @focus="onFocus"
          @blur="onBlur"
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
        <span class="search-meta__status">
          <span class="status-dot" :class="`status-dot--${statusTone}`" />
          {{ statusText }}
        </span>
        <span class="search-meta__actions">
          <span v-if="searching">搜索中…</span>
          <span v-else-if="hits.length">{{ hits.length }} 条结果</span>
          <button class="meta-btn" type="button" title="重建全盘索引" @click="rebuildIndex">
            <el-icon><Refresh /></el-icon>
            重建索引
          </button>
        </span>
      </div>

      <p v-if="error" class="search-error">
        {{ error }}
      </p>

      <div v-if="suggestVisible" class="suggest">
        <div v-if="settings.favorites.length" class="suggest__group">
          <span class="suggest__label">收藏</span>
          <div class="suggest__tags">
            <el-tag
              v-for="item in settings.favorites"
              :key="`f-${item}`"
              class="suggest__tag"
              type="info"
              effect="plain"
              size="small"
              closable
              :title="item"
              @mousedown.prevent
              @click="onFavoriteTagClick($event, item)"
              @close="removeFavorite(item)"
            >
              {{ item }}
            </el-tag>
          </div>
        </div>
        <div v-if="settings.history.length" class="suggest__group">
          <span class="suggest__label">历史</span>
          <div
            v-for="item in settings.history"
            :key="`h-${item.query}`"
            class="suggest__row"
          >
            <button
              class="suggest__item suggest__item--history"
              type="button"
              :title="item.path || item.query"
              @mousedown.prevent
              @click="pickSuggestion(item.query)"
            >
              <span class="suggest__query">{{ item.query }}</span>
              <template v-if="item.path">
                <span class="suggest__sep">|</span>
                <span class="suggest__path">{{ item.path }}</span>
              </template>
            </button>
            <button
              class="suggest__remove"
              type="button"
              title="删除这条历史"
              @mousedown.prevent
              @click.stop="deleteHistoryItem(item)"
            >
              <el-icon><Close /></el-icon>
            </button>
          </div>
        </div>
      </div>

      <div ref="listRef" class="results" @scroll="onScroll" @click="inputFocused = false">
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
  </div>
</template>

<style scoped>
.search-root {
  position: relative;
  height: 100%;
  min-width: 0;
  border-radius: var(--r-lg);
  overflow: hidden;
  /* 与首页 .app / 快捷面板同一层：壁纸 + 画布色蒙版 */
  background-color: var(--bg-canvas);
  background-image:
    linear-gradient(var(--ws-veil, transparent), var(--ws-veil, transparent)),
    var(--ws-image, none);
  background-size: auto, cover;
  background-position: center;
  background-repeat: no-repeat;
}

.search-surface {
  position: relative;
  display: flex;
  flex-direction: column;
  height: 100%;
  min-width: 0;
  border-radius: var(--r-lg);
  background: rgba(var(--bg-surface-rgb), var(--card-alpha, 1));
  backdrop-filter: var(--glass-filter);
  border: 1px solid var(--glass-border-color);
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
  color: var(--el-color-primary);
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
  caret-color: var(--el-color-primary);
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
  color: var(--el-color-primary);
  background: color-mix(in srgb, var(--el-color-primary) 20%, transparent);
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

.search-meta__status {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  min-width: 0;
}

.search-meta__actions {
  display: inline-flex;
  align-items: center;
  gap: var(--sp-3);
  margin-left: auto;
  flex-shrink: 0;
}

.status-dot {
  width: 6px;
  height: 6px;
  flex-shrink: 0;
  border-radius: 50%;
  background: var(--st-idle);
}

.status-dot--ok {
  background: var(--st-ok);
  box-shadow: 0 0 0 3px var(--st-ok-soft);
}

.status-dot--run {
  background: var(--st-run);
  box-shadow: 0 0 0 3px var(--st-run-soft);
}

.status-dot--fail {
  background: var(--st-fail);
  box-shadow: 0 0 0 3px var(--st-fail-soft);
}

.meta-btn {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  padding: 3px 8px;
  border: 1px solid var(--border);
  border-radius: var(--r-sm);
  background: transparent;
  color: var(--ink-2);
  font: inherit;
  font-size: var(--fs-micro);
  cursor: pointer;
}

.meta-btn:hover {
  background: var(--bg-inset);
  border-color: var(--border-strong);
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
  background: var(--glass-fill);
  backdrop-filter: var(--glass-filter);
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

.suggest__tags {
  display: flex;
  flex-wrap: wrap;
  gap: var(--sp-1);
  padding: 0 var(--sp-2) var(--sp-1);
}

.suggest__tag {
  --el-tag-text-color: var(--ink);
  --el-tag-border-color: var(--border);
  --el-tag-bg-color: var(--bg-inset);
  --el-tag-hover-color: var(--bg-selected);
  display: inline-flex;
  align-items: center;
  max-width: 100%;
  line-height: 1;
  cursor: pointer;
}

.suggest__tag :deep(.el-tag__content) {
  display: inline-flex;
  align-items: center;
  line-height: 1;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.suggest__tag :deep(.el-tag__close) {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  align-self: center;
  line-height: 1;
}

.suggest__tag :deep(.el-tag__close .el-icon) {
  display: flex;
  align-items: center;
  justify-content: center;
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

.suggest__row {
  display: flex;
  align-items: center;
  border-radius: var(--r-sm);
}

.suggest__row:hover {
  background: var(--bg-inset);
}

.suggest__row .suggest__item {
  flex: 1;
  min-width: 0;
}

.suggest__item--history {
  min-width: 0;
}

.suggest__item--history:hover {
  background: transparent;
}

.suggest__remove {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 22px;
  height: 22px;
  margin-right: var(--sp-1);
  flex-shrink: 0;
  border: 0;
  border-radius: var(--r-sm);
  background: transparent;
  color: var(--ink-3);
  cursor: pointer;
  opacity: 0;
  pointer-events: none;
  transition: opacity 0.12s ease, background 0.15s ease, color 0.15s ease;
}

.suggest__row:hover .suggest__remove,
.suggest__row:focus-within .suggest__remove {
  opacity: 1;
  pointer-events: auto;
}

.suggest__remove:hover {
  background: var(--bg-surface);
  color: var(--ink);
}

.suggest__query {
  flex-shrink: 0;
  max-width: 50%;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.suggest__sep {
  color: var(--ink-3);
  flex-shrink: 0;
}

.suggest__path {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  color: var(--ink-3);
  font-size: var(--fs-micro);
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

.result-row:hover {
  background: color-mix(in srgb, var(--ink) 5%, transparent);
}

.result-row.is-selected {
  background: var(--bg-selected);
  box-shadow: inset 2px 0 0 var(--el-color-primary);
}

.result-row__icon {
  color: var(--ink-3);
  flex-shrink: 0;
}

.result-row.is-selected .result-row__icon,
.result-row.is-selected .result-row__path {
  color: var(--ink-accent);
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
