import { describe, expect, it } from 'vitest'
import { PROJECT_TYPE_LABELS, projectTypeOf, sanitizeProjectType } from './project-type'

describe('sanitizeProjectType', () => {
  it('放行已知类型', () => {
    expect(sanitizeProjectType('node')).toBe('node')
    expect(sanitizeProjectType('java')).toBe('java')
    expect(sanitizeProjectType('other')).toBe('other')
  })

  it('认不出来的一律当没有', () => {
    expect(sanitizeProjectType('python')).toBeUndefined()
    expect(sanitizeProjectType(undefined)).toBeUndefined()
    expect(sanitizeProjectType(null)).toBeUndefined()
  })
})

describe('projectTypeOf', () => {
  it('有明确类型时原样返回', () => {
    expect(projectTypeOf({ projectType: 'java' })).toBe('java')
  })

  it('老数据没有类型：没有 package.json 的归到其他，其余当 Node', () => {
    expect(projectTypeOf({ hasPackageJson: false })).toBe('other')
    expect(projectTypeOf({ hasPackageJson: true })).toBe('node')
    expect(projectTypeOf({})).toBe('node')
  })

  it('非法类型按老数据兜底', () => {
    expect(projectTypeOf({ projectType: 'python' as never, hasPackageJson: false })).toBe('other')
  })
})

describe('pROJECT_TYPE_LABELS', () => {
  it('三种类型都有中文/英文标签', () => {
    expect(PROJECT_TYPE_LABELS.node).toBe('Node')
    expect(PROJECT_TYPE_LABELS.java).toBe('Java')
    expect(PROJECT_TYPE_LABELS.other).toBe('其他')
  })
})
