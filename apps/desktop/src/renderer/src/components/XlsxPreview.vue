<script setup lang="ts">
import type { CellRange, SheetCell } from './xlsx-sheet-plan'
/**
 * 表格预览：xlsx / xlsm / xls 在浏览器里读出来画成表格（SheetJS 动态引入，不用这个画法
 * 就不进首屏包）。base64 → 字节 → workbook → 每个 sheet 一张表，顶部 tab 切换。
 * 合并单元格按 worksheet 的 !merges 还原成 rowspan / colspan（裁掉越界部分）。
 *
 * 资源全出自文件本身、不出网：老 xls 的中文 codepage 表（cpexcel）随包带、动态引，
 * 不按 SheetJS 默认那样从 CDN 取。邮件附件与小慕预览栏共用这一份，两边都只把 base64
 * 递进来，读文件与授权归各自的调用方。
 */
import { base64ToBytes } from '@workbench/core'
import { onMounted, ref, watch } from 'vue'
import { planSheet } from './xlsx-sheet-plan'

const props = defineProps<{ binary: string }>()

interface Sheet {
  name: string
  rows: SheetCell[][]
  total: number
}

const error = ref('')
const sheets = ref<Sheet[]>([])
const active = ref(0)
/** 单个 sheet 的展示上限：几万行的表整棵画出来会把渲染卡死 */
const MAX_ROWS = 5000
/** 连点几个文件时只有最后一份有资格写回 */
let runId = 0

async function load(): Promise<void> {
  const id = ++runId
  if (!props.binary)
    return // 还没挂上 / 还没取回来：等下一次触发
  const bytes = base64ToBytes(props.binary)
  if (!bytes) {
    error.value = '文件内容解不出来'
    return
  }
  error.value = ''
  sheets.value = []
  active.value = 0
  try {
    const XLSX = await import('xlsx')
    // 老 xls 的中文（GBK / Big5 等）要靠这张表解码；不配上会整列乱码。
    // ESM 那份把 utils 与数字码表分开导出，set_cptable 要的是一个同时带 .utils 与
    // 各数字码表的对象（CJS dist/cpexcel.js 的形状），所以在这儿合成一份。
    // 包自带的 .d.ts 只声明了 default（运行时并不存在），按真实导出形状断言。
    const cpexcel = await import('xlsx/dist/cpexcel')
    const cp = cpexcel as unknown as {
      utils: Record<string, unknown>
      cptable: Record<number, unknown>
    }
    XLSX.set_cptable(Object.assign({ utils: cp.utils }, cp.cptable))
    if (id !== runId)
      return
    const book = XLSX.read(bytes, { type: 'array', cellDates: true })
    sheets.value = book.SheetNames.map((name) => {
      const worksheet = book.Sheets[name]
      const raw = XLSX.utils.sheet_to_json<string[]>(worksheet, {
        header: 1,
        raw: false,
        defval: '',
      })
      const total = raw.length
      const rows = planSheet(raw, (worksheet['!merges'] ?? []) as CellRange[], MAX_ROWS)
      return { name, rows, total }
    })
  }
  catch (err) {
    if (id === runId) {
      error.value = err instanceof Error
        ? err.message
        : '这个文件画不出来'
    }
  }
}

/** 挂载后先画一次（打开时内容往往已在挂载前取回），binary 再变跟着重画 */
onMounted(() => {
  void load()
})

watch(
  () => props.binary,
  () => {
    void load()
  },
)
</script>

<template>
  <div class="sheet">
    <p v-if="error" class="sheet__note is-fail">
      {{ error }}
    </p>
    <template v-else-if="sheets.length">
      <div v-if="sheets.length > 1" class="sheet__tabs">
        <button
          v-for="(sheet, index) in sheets"
          :key="sheet.name"
          type="button"
          class="sheet__tab"
          :class="{ 'is-active': index === active }"
          @click="active = index"
        >
          {{ sheet.name }}
        </button>
      </div>
      <div v-for="(sheet, index) in sheets" v-show="index === active" :key="sheet.name" class="sheet__page">
        <table class="sheet__table">
          <tbody>
            <tr v-for="(row, rowIndex) in sheet.rows" :key="rowIndex">
              <template v-for="(cell, cellIndex) in row" :key="cellIndex">
                <th
                  v-if="rowIndex === 0"
                  scope="col"
                  :colspan="cell.colspan"
                  :rowspan="cell.rowspan"
                >
                  {{ cell.text }}
                </th>
                <td
                  v-else
                  :colspan="cell.colspan"
                  :rowspan="cell.rowspan"
                >
                  {{ cell.text }}
                </td>
              </template>
            </tr>
          </tbody>
        </table>
        <p v-if="sheet.total > MAX_ROWS" class="sheet__note">
          仅显示前 {{ MAX_ROWS }} 行，共 {{ sheet.total }} 行
        </p>
      </div>
    </template>
    <p v-else class="sheet__note">
      正在打开…
    </p>
  </div>
</template>

<style scoped>
.sheet {
  min-height: 100%;
}

/* 表格是白底画面，容器在暗色下补白（与 docx / pptx 预览同一口径）。
   纸上的东西一律取纸面令牌（--paper-*），不跟主题翻：暗色下 --ink 近白、--border 近黑，
   跟着主题走就是白字白底、整张表看不见。 */
.sheet__page {
  padding: var(--sp-3);
  overflow: auto;
  background: var(--paper-bg);
  /* 与外层 .pane__page 同一条：滚动条不占布局，四边空隙才一致 */
  scrollbar-width: none;
}

.sheet__page::-webkit-scrollbar {
  display: none;
}

.sheet__tabs {
  display: flex;
  gap: var(--sp-1);
  padding: var(--sp-2) var(--sp-3) 0;
  overflow-x: auto;
  background: var(--paper-bg);
}

.sheet__tab {
  flex-shrink: 0;
  padding: var(--sp-1) var(--sp-2);
  border: 1px solid var(--paper-border);
  border-radius: var(--r-sm);
  background: var(--paper-bg-subtle);
  color: var(--paper-ink-2);
  font: inherit;
  font-size: var(--fs-meta);
  cursor: pointer;
}

.sheet__tab.is-active {
  border-color: var(--paper-border-strong);
  background: var(--paper-bg-inset);
  color: var(--paper-ink);
}

.sheet__table {
  border-collapse: collapse;
  color: var(--paper-ink);
  font-size: var(--fs-meta);
}

.sheet__table th,
.sheet__table td {
  padding: var(--sp-1) var(--sp-2);
  border: 1px solid var(--paper-border);
  white-space: nowrap;
}

.sheet__table th {
  background: var(--paper-bg-subtle);
  font-weight: 600;
}

/* 行数上限那句在纸面里，跟着纸走；读文件失败的提示落在纸外，仍按主题色 */
.sheet__page .sheet__note {
  color: var(--paper-ink-3);
}

.sheet__note {
  margin: 0;
  padding: var(--sp-2) var(--sp-3);
  color: var(--ink-3);
  font-size: var(--fs-micro);
  line-height: 1.7;
}

.sheet__note.is-fail {
  color: var(--st-fail);
}
</style>
