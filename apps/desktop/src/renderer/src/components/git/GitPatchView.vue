<script setup lang="ts">
import type { GitChangedFile, GitFileContent, GitPatch, ParsedPatch, PatchRow, SplitRow } from '@workbench/git'
import type { Highlighter } from '@/highlight'
import { ArrowDown, Close, Document, FullScreen, Warning } from '@element-plus/icons-vue'
import { buildSplitRows, languageOf, parsePatch, shortHash, splitHighlightedLines } from '@workbench/git'
import { computed, shallowRef, watch } from 'vue'
import EmptyState from '@/components/EmptyState.vue'
import { formatTimestamp } from '@/format'
import { loadHighlighter } from '@/highlight'
/**
 * 单文件补丁：把 `git diff -U3` 的原文拆成可读的差异表。
 *
 * 三种视图（右上角分段切换，默认并排）：
 *  - **并排**（split）：左旧右新，连续的删除块与新增块按顺序一一配对成「修改行」，
 *    多余的单边显示；口径在 `@workbench/git` 的 `buildSplitRows`（有单测）。
 *  - **统一**（unified）：Git 原生的一列排布，顺着看大段上下文更省横向空间。
 *  - **全文**（full）：显示所选提交（新版 / 对比目标）下这个文件的完整内容、带行号；
 *    内容由宿主 `repo_git_file` 按需读取，切到这一档时是瞬时的。按扩展名选语言后用
 *    随包 highlight.js 做语法高亮（整段高亮再拆回带行号的表，见 `@workbench/git` 的
 *    `languageOf` / `splitHighlightedLines`）；语言认不出、内容过大或加载失败回落纯文本。
 *
 * 全屏（补丁栏最右那颗开关）只是把意图报给宿主：状态与落点归 GitDiffPane（它负责把
 * 这块代码区 Teleport 出去铺满内容区），组件自己不知道 fixed 与坐标。
 *
 * 这里只管渲染与几种取不到的情况：
 *  - 二进制 → 明说「二进制文件」，不假装能逐行看；
 *  - 单侧超过 1 MB → 宿主没有取补丁，明说「文件太大」；
 *  - 只有模式 / 重命名的元信息 → 没有 hunk，明说没有行级差异；
 *  - 非 UTF-8 → 宿主按替换字符解了，补一条提示，别让人以为文件真的长这样。
 *
 * 滚动容器只有一个：横向与纵向都由它管，行号列不跟着横向滚（`position: sticky`）。
 */
type ViewMode = 'split' | 'unified' | 'full'

const props = defineProps<{
  /** 当前视图：由页面状态持有，切提交 / 换文件 / 换页都不重置 */
  view: ViewMode
  patch: GitPatch | null
  loading: boolean
  error: string
  /** 所选文件在新版（所选提交 / 对比目标）下的完整内容，「全文」视图用 */
  fileContent?: GitFileContent | null
  fileLoading?: boolean
  fileError?: string
  /** 当前文件：补丁栏首行显示路径与增删数；没有选中文件时为 null */
  file?: GitChangedFile | null
  /** 这次提交（或对比）的全部改动文件：全屏时左上角的路径是颗下拉，切文件用 */
  files?: GitChangedFile[]
  /** 代码区是否处于全屏（开关的图标跟它变，状态在宿主） */
  full?: boolean
  /** 左侧（旧版）是哪个提交：短号 + 作者时间（毫秒）；根提交没有父提交时为 null */
  oldVersion?: { hash: string, time: number } | null
  /** 右侧（新版）是哪个提交：短号 + 作者时间（毫秒） */
  newVersion?: { hash: string, time: number } | null
}>()

const emit = defineEmits<{
  'update:view': [value: ViewMode]
  'toggle-full': []
  /** 全屏下拉里选中了另一个文件，路径回宿主走 store.selectFile */
  'select': [path: string]
}>()

const VIEW_OPTIONS: { label: string, value: ViewMode }[] = [
  { label: '并排', value: 'split' },
  { label: '统一', value: 'unified' },
  { label: '全文', value: 'full' },
]

/** 分段控件直接读写父组件那份状态（v-model:view），组件自己不另存一份 */
const view = computed<ViewMode>({
  get: () => props.view,
  set: value => emit('update:view', value),
})

const parsed = computed<ParsedPatch>(() => {
  const patch = props.patch
  if (!patch || patch.binary || patch.tooLarge || !patch.patch)
    return { rows: [] as PatchRow[], truncated: false }
  return parsePatch(patch.patch)
})

/** meta 行（diff --git / index / --- / +++）对单文件补丁没有信息量，不铺到表里 */
const rows = computed(() => parsed.value.rows.filter(row => row.type !== 'meta'))
const splitRows = computed<SplitRow[]>(() => buildSplitRows(rows.value))
const hasHunk = computed(() => rows.value.some(row => row.type === 'hunk'))

function splitClass(row: SplitRow): string {
  if (row.type === 'change')
    return 'is-change'
  if (row.type === 'del')
    return 'is-del'
  if (row.type === 'add')
    return 'is-add'
  return ''
}

function rowClass(row: PatchRow): string {
  if (row.type === 'add')
    return 'is-add'
  if (row.type === 'del')
    return 'is-del'
  if (row.type === 'note')
    return 'is-note'
  return ''
}

function markOf(row: PatchRow): string {
  if (row.type === 'add')
    return '+'
  if (row.type === 'del')
    return '-'
  return ''
}

/** 版本标签：短号 + 作者时间（毫秒），没有时间时只留短号 */
function versionLabel(version?: { hash: string, time: number } | null): string {
  if (!version)
    return ''
  const hash = shortHash(version.hash)
  return version.time > 0
    ? `${hash} · ${formatTimestamp(version.time)}`
    : hash
}

/** 全文超过这么多字符就不高亮（回落纯文本）：整段 highlight.js 在主线程同步跑，大文件会卡住界面 */
const HIGHLIGHT_MAX_CHARS = 300 * 1024

/** 随包 highlight.js：切到「全文」且有可显示的文本时才按需加载，失败保持 null（纯文本） */
const highlighter = shallowRef<Highlighter | null>(null)

watch(
  () => [props.view, props.fileContent] as const,
  ([view, content]) => {
    if (view !== 'full' || !content || content.binary || content.tooLarge || !content.text || highlighter.value)
      return
    void loadHighlighter().then((hljs) => {
      if (hljs)
        highlighter.value = hljs
    })
  },
  { immediate: true },
)

/** 全文按行拆开（保留末尾空行），每行带行号与高亮后的 HTML（语言认不出 / 失败为 null，模板回落纯文本）；只有全文视图渲染时用 */
const fullLines = computed<{ no: number, text: string, html: string | null }[]>(() => {
  const content = props.fileContent
  if (!content || content.binary || content.tooLarge || !content.text)
    return []
  const lines = content.text.split('\n')
  const hl = highlighter.value
  const language = hl && props.file && content.text.length <= HIGHLIGHT_MAX_CHARS
    ? languageOf(props.file.path)
    : null
  if (hl && language && hl.getLanguage(language)) {
    try {
      const highlighted = hl.highlight(content.text, { language, ignoreIllegals: true }).value
      const htmlLines = splitHighlightedLines(highlighted)
      // 行数对不上（理论上不会）就当没高亮，保住行号与内容对齐
      if (htmlLines.length === lines.length)
        return lines.map((text, index) => ({ no: index + 1, text, html: htmlLines[index] }))
    }
    catch {
      // 高亮失败不影响查看：回落纯文本
    }
  }
  return lines.map((text, index) => ({ no: index + 1, text, html: null }))
})
</script>

<template>
  <div class="patch page" :class="{ 'patch--full': full }">
    <!-- 文件名与视图切换常驻：切文件、读取中都不整条闪掉，只换下面的内容。
         全屏时左侧文件清单被盖住，路径就是颗下拉 —— 列出全部改动文件，选中即切 -->
    <div v-if="props.file" class="patch__bar">
      <el-dropdown
        v-if="props.full && props.files?.length"
        class="patch__file-switch"
        trigger="click"
        placement="bottom-start"
        popper-class="git-file-menu"
        @command="(path: string) => emit('select', path)"
      >
        <button type="button" class="patch__file patch__file--switch truncate" :title="props.file.path">
          <span class="patch__file-name mono truncate">{{ props.file.path }}</span>
          <el-icon class="patch__file-caret">
            <ArrowDown />
          </el-icon>
        </button>
        <template #dropdown>
          <el-dropdown-menu>
            <el-dropdown-item
              v-for="item in props.files"
              :key="item.path"
              :command="item.path"
              :class="{ 'is-current': item.path === props.file?.path }"
            >
              <span class="mono">{{ item.path }}</span>
            </el-dropdown-item>
          </el-dropdown-menu>
        </template>
      </el-dropdown>
      <span v-else class="patch__file mono truncate" :title="props.file.path">
        {{ props.file.path }}
      </span>
      <span v-if="props.file.binary" class="patch__stat">二进制</span>
      <span v-else class="patch__stat">
        <span class="is-add">+{{ props.file.added }}</span>
        <span class="is-del">-{{ props.file.deleted }}</span>
      </span>
      <el-segmented
        v-model="view"
        class="patch__toggle"
        :options="VIEW_OPTIONS"
        size="small"
        aria-label="差异视图"
      />
      <el-tooltip :content="props.full ? '退出全屏' : '全屏'" placement="bottom">
        <button
          type="button"
          class="patch__full"
          :aria-label="props.full ? '退出全屏' : '全屏'"
          @click="emit('toggle-full')"
        >
          <el-icon>
            <Close v-if="props.full" />
            <FullScreen v-else />
          </el-icon>
        </button>
      </el-tooltip>
    </div>

    <!-- 全文：所选提交（新版 / 对比目标）下这个文件的完整内容，带行号 -->
    <template v-if="view === 'full'">
      <p v-if="props.newVersion" class="patch__note">
        当前版本：{{ versionLabel(props.newVersion) }}
      </p>
      <div v-if="props.fileLoading" class="state">
        正在读取文件全文…
      </div>
      <div v-else-if="props.fileError" class="state state--error">
        {{ props.fileError }}
      </div>
      <EmptyState
        v-else-if="!props.fileContent"
        compact
        :icon="Document"
        text="没有文件内容"
        hint="选一个文件看它的完整代码"
      />
      <EmptyState
        v-else-if="props.fileContent.binary"
        compact
        :icon="Document"
        text="二进制文件"
        hint="不显示文本代码"
      />
      <EmptyState
        v-else-if="props.fileContent.tooLarge"
        compact
        :icon="Warning"
        text="文件太大，没有取内容"
        hint="单侧超过 1 MB"
      />
      <template v-else>
        <p v-if="props.fileContent.lossy" class="patch__note">
          文件内容不是 UTF-8，非 UTF-8 字节显示为替换字符
        </p>
        <p v-if="props.fileContent.truncated" class="patch__note">
          文件过长，只显示前一部分
        </p>
        <div v-if="!fullLines.length" class="state">
          空文件
        </div>
        <div v-else class="patch__scroll">
          <table class="patch__table patch__table--full">
            <colgroup>
              <col class="full__col-no">
              <col>
            </colgroup>
            <tbody>
              <tr v-for="line in fullLines" :key="line.no">
                <td class="full__no">
                  {{ line.no }}
                </td>
                <td class="full__code">
                  <!-- 高亮 HTML 由 highlight.js 输出（原文里的标签已被它转义），这里只负责挂上去 -->
                  <span v-if="line.html !== null" v-html="line.html" />
                  <template v-else>
                    {{ line.text }}
                  </template>
                </td>
              </tr>
            </tbody>
          </table>
        </div>
      </template>
    </template>

    <div v-else-if="props.loading" class="state">
      正在读取差异…
    </div>
    <div v-else-if="props.error" class="state state--error">
      {{ props.error }}
    </div>
    <EmptyState
      v-else-if="!props.patch"
      compact
      :icon="Document"
      text="还没有选中文件"
      hint="在左侧文件清单里点一个文件看差异"
    />
    <EmptyState
      v-else-if="props.patch.tooLarge"
      compact
      :icon="Warning"
      text="文件太大，没有取差异"
      hint="单侧超过 1 MB"
    />
    <EmptyState
      v-else-if="props.patch.binary"
      compact
      :icon="Document"
      text="二进制文件"
      hint="不显示行级差异"
    />
    <template v-else>
      <p v-if="props.patch.lossy" class="patch__note">
        文件内容不是 UTF-8，非 UTF-8 字节显示为 �
      </p>
      <p v-if="props.patch.truncated || parsed.truncated" class="patch__note">
        补丁过长，只显示前一部分
      </p>
      <div v-if="!hasHunk" class="state">
        {{ props.patch.patch ? '只有文件模式 / 重命名等元信息，没有行级差异' : '没有可显示的差异' }}
      </div>
      <div v-else class="patch__scroll">
        <table v-if="view === 'split'" class="patch__table patch__table--split">
          <colgroup>
            <col class="split__col-no">
            <col>
            <col class="split__col-no">
            <col>
          </colgroup>
          <thead v-if="props.oldVersion || props.newVersion">
            <tr class="split__versions">
              <td colspan="2" class="split__version split__version--old">
                <span class="split__version-tag">旧版</span>
                <span class="split__version-info mono truncate">{{ versionLabel(props.oldVersion) || '无父提交' }}</span>
              </td>
              <td colspan="2" class="split__version split__version--new">
                <span class="split__version-tag">新版</span>
                <span class="split__version-info mono truncate">{{ versionLabel(props.newVersion) }}</span>
              </td>
            </tr>
          </thead>
          <tbody>
            <template v-for="(row, index) in splitRows" :key="index">
              <tr v-if="row.type === 'hunk'" class="is-hunk">
                <td colspan="4">
                  {{ row.text }}
                </td>
              </tr>
              <tr v-else-if="row.type === 'note'" class="is-note">
                <td colspan="4">
                  {{ row.text }}
                </td>
              </tr>
              <tr v-else :class="splitClass(row)">
                <td class="split__no split__no--old" :class="{ split__void: !row.left }">
                  {{ row.left?.no ?? '' }}
                </td>
                <td class="split__text split__text--old" :class="{ split__void: !row.left }">
                  {{ row.left?.text ?? '' }}
                </td>
                <td class="split__no split__no--new" :class="{ split__void: !row.right }">
                  {{ row.right?.no ?? '' }}
                </td>
                <td class="split__text split__text--new" :class="{ split__void: !row.right }">
                  {{ row.right?.text ?? '' }}
                </td>
              </tr>
            </template>
          </tbody>
        </table>

        <table v-else class="patch__table">
          <colgroup>
            <col class="patch__col-no">
            <col class="patch__col-no">
            <col class="patch__col-mark">
            <col>
          </colgroup>
          <tbody>
            <template v-for="(row, index) in rows" :key="index">
              <tr v-if="row.type === 'hunk'" class="is-hunk">
                <td colspan="4">
                  {{ row.text }}
                </td>
              </tr>
              <tr v-else-if="row.type === 'note'" class="is-note">
                <td colspan="4">
                  {{ row.text }}
                </td>
              </tr>
              <tr v-else :class="rowClass(row)">
                <td class="patch__no">
                  {{ row.oldNo ?? '' }}
                </td>
                <td class="patch__no">
                  {{ row.newNo ?? '' }}
                </td>
                <td class="patch__mark">
                  {{ markOf(row) }}
                </td>
                <td class="patch__code">
                  {{ row.text }}
                </td>
              </tr>
            </template>
          </tbody>
        </table>
      </div>
    </template>
  </div>
</template>

<style scoped>
.patch {
  gap: var(--sp-2);
}

/* 全屏：一块同底色的圆角卡片 —— 补丁栏与代码共用 --bg-inset，顶部没有那条更深的色带。
   圆角必须靠 overflow 裁：里面的代码盒是透明的方角，不裁的话行底色会把卡片的圆角盖掉
   （看起来就像没加）。补丁栏自己留出与窗口边的呼吸，右上角的开关在条内垂直居中；
   卡片与窗口边之间的留白归槽层（见 GitDiffPane 的 slot padding），这层不管 */
.patch--full {
  overflow: hidden;
  background: var(--bg-inset);
  border-radius: var(--r-lg);
}

.patch--full .patch__bar {
  padding: var(--sp-2) var(--sp-3);
}

.patch--full .patch__scroll {
  border: 0;
  border-radius: 0;
  background: transparent;
}

.state {
  padding: var(--sp-5) var(--sp-3);
  color: var(--ink-3);
  font-size: var(--fs-meta);
  text-align: center;
}

.state--error {
  color: var(--st-fail);
}

/* 补丁栏首行：左边是被查看的文件与增删数，右边是视图切换 */
.patch__bar {
  display: flex;
  flex-shrink: 0;
  align-items: center;
  gap: var(--sp-2);
  min-height: 28px;
}

.patch__file {
  min-width: 0;
  color: var(--ink-2);
  font-size: var(--fs-micro);
}

/* 全屏时的文件切换：长得与纯文本路径同款（悬停亮一档 + 尾巴一个下箭头），
   长路径照样省略 —— 槽是 flex 项，要给 min-width: 0 才缩得下去 */
.patch__file-switch {
  min-width: 0;
  overflow: hidden;
}

.patch__file--switch {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  max-width: 100%;
  padding: 0;
  border: 0;
  background: transparent;
  font-family: inherit;
  cursor: pointer;
}

.patch__file--switch:hover {
  color: var(--ink);
}

.patch__file-name {
  min-width: 0;
}

.patch__file-caret {
  flex-shrink: 0;
  font-size: var(--fs-micro);
}

.patch__stat {
  display: inline-flex;
  flex-shrink: 0;
  gap: 4px;
  color: var(--ink-3);
  font-size: var(--fs-micro);
  font-variant-numeric: tabular-nums;
}

.patch__toggle {
  flex-shrink: 0;
  margin-left: auto;
}

/* 全屏开关：与视图切换同排最右，ghost 面孔（悬停才上底色） */
.patch__full {
  display: inline-flex;
  flex-shrink: 0;
  align-items: center;
  justify-content: center;
  width: 24px;
  height: 24px;
  padding: 0;
  border: 0;
  border-radius: var(--r-sm);
  background: transparent;
  color: var(--ink-3);
  cursor: pointer;
}

.patch__full:hover {
  color: var(--ink);
  background: var(--bg-subtle);
}

.is-add {
  color: var(--st-ok);
}

.is-del {
  color: var(--st-fail);
}

.patch__note {
  flex-shrink: 0;
  margin: 0;
  padding: 4px var(--sp-2);
  border-radius: var(--r-sm);
  background: var(--bg-subtle);
  color: var(--ink-3);
  font-size: var(--fs-micro);
}

.patch__scroll {
  flex: 1;
  min-height: 0;
  overflow: auto;
  border: 1px solid var(--border);
  border-radius: var(--r-md);
  background: var(--bg-inset);
}

.patch__table {
  width: 100%;
  border-collapse: collapse;
  table-layout: fixed;
  font-family: var(--font-mono);
  font-size: var(--fs-meta);
  line-height: 1.6;
}

.patch__table td {
  padding: 0 var(--sp-2);
  vertical-align: top;
}

/* ---------- 全文视图：行号 + 整行代码，不带增删着色 ---------- */

.full__col-no {
  width: 3.2em;
}

.full__no {
  background: var(--bg-inset);
  color: var(--ink-3);
  text-align: right;
  user-select: none;
  border-right: 1px solid var(--border);
  font-variant-numeric: tabular-nums;
}

.full__code {
  overflow-wrap: anywhere;
  white-space: pre-wrap;
  color: var(--ink);
}

/* 全文语法高亮：highlight.js 输出的是 `.hljs-*` token span（v-html 内容拿不到 scoped 属性，走 :deep）；
   配色取 tokens.css 的 --code-*，与笔记页代码块同一套 GitHub 亮 / 暗口径 */
.full__code :deep(.hljs-doctag),
.full__code :deep(.hljs-keyword),
.full__code :deep(.hljs-meta .hljs-keyword),
.full__code :deep(.hljs-template-tag),
.full__code :deep(.hljs-template-variable),
.full__code :deep(.hljs-type),
.full__code :deep(.hljs-variable.language_) {
  color: var(--code-keyword);
}

.full__code :deep(.hljs-title),
.full__code :deep(.hljs-title.class_),
.full__code :deep(.hljs-title.class_.inherited__),
.full__code :deep(.hljs-title.function_) {
  color: var(--code-title);
}

.full__code :deep(.hljs-attr),
.full__code :deep(.hljs-attribute),
.full__code :deep(.hljs-literal),
.full__code :deep(.hljs-meta),
.full__code :deep(.hljs-number),
.full__code :deep(.hljs-operator),
.full__code :deep(.hljs-selector-attr),
.full__code :deep(.hljs-selector-class),
.full__code :deep(.hljs-selector-id),
.full__code :deep(.hljs-variable) {
  color: var(--code-number);
}

.full__code :deep(.hljs-meta .hljs-string),
.full__code :deep(.hljs-regexp),
.full__code :deep(.hljs-string) {
  color: var(--code-string);
}

.full__code :deep(.hljs-built_in),
.full__code :deep(.hljs-symbol) {
  color: var(--code-builtin);
}

.full__code :deep(.hljs-code),
.full__code :deep(.hljs-comment),
.full__code :deep(.hljs-formula) {
  color: var(--code-comment);
}

.full__code :deep(.hljs-name),
.full__code :deep(.hljs-quote),
.full__code :deep(.hljs-selector-pseudo),
.full__code :deep(.hljs-selector-tag) {
  color: var(--code-tag);
}

.full__code :deep(.hljs-section) {
  color: var(--code-number);
  font-weight: 600;
}

.full__code :deep(.hljs-bullet) {
  color: var(--code-bullet);
}

.full__code :deep(.hljs-emphasis) {
  font-style: italic;
}

.full__code :deep(.hljs-strong) {
  font-weight: 600;
}

/* ---------- 统一视图：旧行号 / 新行号 / 标记 / 内容 ---------- */

/* 列宽写在 colgroup 上：表首行是 colspan=4 的 hunk 头，靠 td 定宽会被均分 */
.patch__col-no {
  width: 3.2em;
}

.patch__col-mark {
  width: 1.6em;
}

/* 两列行号：定宽、右对齐。代码列会换行，不需要横向滚动，所以不做粘性列 */
.patch__no {
  background: var(--bg-inset);
  color: var(--ink-3);
  text-align: right;
  user-select: none;
  border-right: 1px solid var(--border);
}

/* 增删标记：与行底色同一语义，窄窄一列 */
.patch__mark {
  color: var(--ink-3);
  text-align: center;
  user-select: none;
}

.patch__code {
  overflow-wrap: anywhere;
  white-space: pre-wrap;
  color: var(--ink);
}

tr.is-add .patch__code,
tr.is-add .patch__mark {
  background: color-mix(in srgb, var(--st-ok) 13%, transparent);
}

tr.is-add .patch__no {
  background: color-mix(in srgb, var(--st-ok) 13%, var(--bg-inset));
}

tr.is-del .patch__code,
tr.is-del .patch__mark {
  background: color-mix(in srgb, var(--st-fail) 13%, transparent);
}

tr.is-del .patch__no {
  background: color-mix(in srgb, var(--st-fail) 13%, var(--bg-inset));
}

/* 版本头：并排视图左右各标一个版本 —— 旧版红、新版绿，与时间一起把「谁新」说清 */
.split__versions td {
  padding: 4px var(--sp-2);
  border-bottom: 1px solid var(--border);
  font-family: var(--font-ui);
  font-size: var(--fs-micro);
  cursor: default;
}

/* 版本头 td 不写 width：表格是 table-layout: fixed，第一行里带宽度的跨列单元格会被均分到
   它跨的每一列（50% ÷ 2 = 每列 25%），把 colgroup 里 3.2em 的行号列宽盖掉，行号列就和代码列
   一样宽了；宽留给 colspan=2 与 colgroup 自己决定（两列代码平分剩余空间，两半自然相等） */
.split__version {
  white-space: nowrap;
}

.split__version--old {
  background: color-mix(in srgb, var(--st-fail) 13%, var(--bg-inset));
  color: var(--st-fail);
  border-right: 1px solid var(--border);
}

.split__version--new {
  background: color-mix(in srgb, var(--st-ok) 13%, var(--bg-inset));
  color: var(--st-ok);
}

.split__version-tag {
  display: inline-block;
  margin-right: var(--sp-2);
  padding: 0 6px;
  border-radius: var(--r-pill);
  font-weight: 600;
}

.split__version--old .split__version-tag {
  background: color-mix(in srgb, var(--st-fail) 20%, transparent);
}

.split__version--new .split__version-tag {
  background: color-mix(in srgb, var(--st-ok) 20%, transparent);
}

.split__version-info {
  font-variant-numeric: tabular-nums;
}

/* ---------- 并排视图：左旧右新，空着的一侧用浅底 ---------- */

.split__col-no {
  width: 3.2em;
}

.split__no {
  background: var(--bg-inset);
  color: var(--ink-3);
  text-align: right;
  user-select: none;
  border-right: 1px solid var(--border);
}

.split__text {
  overflow-wrap: anywhere;
  white-space: pre-wrap;
  color: var(--ink);
}

/* 两半之间的分隔线：画在左侧内容列的右沿，右边内容列不再重复 */
.split__text--old {
  border-right: 1px solid var(--border);
}

.split__void {
  background: var(--bg-subtle);
}

tr.is-change .split__no--old,
tr.is-del .split__no--old {
  background: color-mix(in srgb, var(--st-fail) 13%, var(--bg-inset));
}

tr.is-change .split__no--new,
tr.is-add .split__no--new {
  background: color-mix(in srgb, var(--st-ok) 13%, var(--bg-inset));
}

tr.is-change .split__text--old,
tr.is-del .split__text--old {
  background: color-mix(in srgb, var(--st-fail) 13%, transparent);
}

tr.is-change .split__text--new,
tr.is-add .split__text--new {
  background: color-mix(in srgb, var(--st-ok) 13%, transparent);
}

/* hunk 头与「没有换行」说明：整行一条，浅底、等宽 */
tr.is-hunk td,
tr.is-note td {
  padding: 2px var(--sp-2);
  background: var(--bg-subtle);
  color: var(--ink-3);
  white-space: pre-wrap;
  overflow-wrap: anywhere;
}

tr.is-note td {
  font-style: italic;
}
</style>
