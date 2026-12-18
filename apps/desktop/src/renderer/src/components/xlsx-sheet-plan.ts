/**
 * 工作表渲染计划：把 sheet_to_json 拍出来的二维数组与 !merges 合成一张「哪些格子要画、跨几行几列」的表。
 * 单独成文件是为了纯逻辑能过单测 —— XlsxPreview.vue 只管读工作簿与画表格。
 */

/** SheetJS 的合并区域（Range：s = 左上，e = 右下，0 基） */
export interface CellRange {
  s: { r: number, c: number }
  e: { r: number, c: number }
}

/** 一个要渲染的格子：合并区左上角带 colspan / rowspan，被覆盖的格子不进计划 */
export interface SheetCell {
  text: string
  colspan?: number
  rowspan?: number
}

/**
 * @param rows sheet_to_json 出来的二维数组
 * @param merges worksheet['!merges']，没有传空数组
 * @param maxRows 展示上限：合并区按这个行数裁掉越界的部分
 */
export function planSheet(rows: string[][], merges: CellRange[] = [], maxRows = Infinity): SheetCell[][] {
  const visible = rows.slice(0, maxRows)
  // 合并区可能比 sheet_to_json 出的行还宽（右侧整列为空时那一行会被截短），补到足够宽。
  // 只算落在可见范围内的合并区，免得被截掉的那部分把可见行也撑宽。
  const width = Math.max(
    ...visible.map(row => row.length),
    ...merges.filter(merge => merge.s.r < maxRows).map(merge => merge.e.c + 1),
    0,
  )
  const filled: string[][] = visible.map(row => [
    ...row,
    ...Array.from<string>({
      length: Math.max(0, width - row.length),
    }).fill(''),
  ])
  const covered = new Set<string>()
  const spans = new Map<string, { colspan?: number, rowspan?: number }>()

  for (const merge of merges) {
    const top = Math.max(0, merge.s.r)
    const bottom = Math.min(filled.length - 1, merge.e.r)
    const left = Math.max(0, merge.s.c)
    const right = Math.min(width - 1, merge.e.c)
    if (top > bottom || left > right)
      continue // 整块都在截断之外 / 列无效
    if (top === bottom && left === right)
      continue // 单格合并区：没有跨度，别把它当覆盖格把自己的格子抹掉

    spans.set(`${top}:${left}`, {
      colspan: right - left + 1 > 1
        ? right - left + 1
        : undefined,
      rowspan: bottom - top + 1 > 1
        ? bottom - top + 1
        : undefined,
    })
    for (let r = top; r <= bottom; r++) {
      for (let c = left; c <= right; c++) {
        if (r !== top || c !== left)
          covered.add(`${r}:${c}`)
      }
    }
  }

  return filled.map((row, r) => {
    const cells: SheetCell[] = []
    row.forEach((text, c) => {
      if (covered.has(`${r}:${c}`))
        return
      const span = spans.get(`${r}:${c}`)
      cells.push(span
        ? { text, ...span }
        : { text })
    })
    return cells
  })
}
