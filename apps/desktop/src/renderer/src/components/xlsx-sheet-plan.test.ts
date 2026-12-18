import { describe, expect, it } from 'vitest'
import { planSheet } from './xlsx-sheet-plan'

function merge(r1: number, c1: number, r2: number, c2: number) {
  return {
    s: { r: r1, c: c1 },
    e: { r: r2, c: c2 },
  }
}

describe('planSheet', () => {
  it('没有合并区时逐格照原样输出，只有首行当表头', () => {
    const plan = planSheet([
      ['姓名', '工号'],
      ['甲', 'A1'],
    ])
    expect(plan).toEqual([
      [
        { text: '姓名' },
        { text: '工号' },
      ],
      [
        { text: '甲' },
        { text: 'A1' },
      ],
    ])
  })

  it('横向合并：左上角带 colspan，被覆盖的格子不再输出', () => {
    const plan = planSheet(
      [
        ['标题', '', '', '备注'],
        ['列一', '列二', '列三', '列四'],
      ],
      [
        merge(0, 0, 0, 2),
      ],
    )
    expect(plan[0]).toEqual([
      { text: '标题', colspan: 3 },
      { text: '备注' },
    ])
    expect(plan[1]).toHaveLength(4)
  })

  it('纵向合并：左上角带 rowspan，表头跨行也只画一次', () => {
    const plan = planSheet(
      [
        ['姓名', '工号', '数值'],
        ['', 'A1', '9'],
      ],
      [
        merge(0, 0, 1, 0),
      ],
    )
    expect(plan[0][0]).toEqual({ text: '姓名', rowspan: 2 })
    expect(plan[1]).toEqual([
      { text: 'A1' },
      { text: '9' },
    ])
  })

  it('矩形合并：同时带 colspan 与 rowspan，覆盖区内格子全部跳过', () => {
    const plan = planSheet(
      [
        ['组', '', '', '备注'],
        ['', '', '', '说明'],
        ['甲', '乙', '丙', '丁'],
      ],
      [
        merge(0, 0, 1, 2),
      ],
    )
    expect(plan[0][0]).toEqual({ text: '组', colspan: 3, rowspan: 2 })
    expect(plan[0]).toHaveLength(2)
    expect(plan[1]).toEqual([
      { text: '说明' },
    ])
    expect(plan[2]).toHaveLength(4)
  })

  it('合并区超出可见行时按 maxRows 裁剪，单格合并不带 span', () => {
    const plan = planSheet(
      [
        ['组', '列'],
        ['', '值'],
      ],
      [
        merge(0, 0, 9, 0),
        merge(1, 1, 1, 1),
      ],
      2,
    )
    expect(plan[0][0]).toEqual({ text: '组', rowspan: 2 })
    expect(plan[1]).toEqual([
      { text: '值' },
    ])
  })

  it('合并区比数据行宽时按合并区补齐列，右侧不丢格', () => {
    const plan = planSheet(
      [
        ['组'],
        ['甲', '乙', '丙'],
      ],
      [
        merge(0, 0, 0, 2),
      ],
    )
    expect(plan[0]).toEqual([
      { text: '组', colspan: 3 },
    ])
    expect(plan[1]).toHaveLength(3)
  })

  it('起点落在截断之外的合并区整块忽略', () => {
    const plan = planSheet([
      ['姓名', '工号'],
      ['甲', 'A1'],
    ], [
      merge(50, 0, 51, 0),
    ], 2)
    expect(plan[0]).toEqual([
      { text: '姓名' },
      { text: '工号' },
    ])
  })
})
