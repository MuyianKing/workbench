import { describe, expect, it } from 'vitest'
import { extensionOf, matchesQuery, parseQuery } from './query'

describe('parseQuery', () => {
  it('拆出多个裸词并按 AND 匹配', () => {
    const q = parseQuery('  report 2026 ')
    expect(q.terms).toEqual(['report', '2026'])
    expect(q.extensions).toEqual([])
    expect(q.caseSensitive).toBe(false)
  })

  it('支持引号短语与扩展名、路径、类型过滤', () => {
    const q = parseQuery('"my project" ext:.md,ts path:src file:')
    expect(q.terms).toEqual(['my project'])
    expect(q.extensions).toEqual(['md', 'ts'])
    expect(q.path).toBe('src')
    expect(q.onlyFiles).toBe(true)
  })

  it('case / nocase 以最后一个为准，大小写保留在词里', () => {
    expect(parseQuery('case: nocase: Abc').terms).toEqual(['abc'])
    expect(parseQuery('nocase: case: Abc').terms).toEqual(['Abc'])
    expect(parseQuery('nocase: case: Abc').caseSensitive).toBe(true)
  })

  it('dir 与 file 互斥时退回不过滤', () => {
    expect(parseQuery('file: dir:').onlyFiles).toBeNull()
    expect(parseQuery('dir:').onlyFiles).toBe(false)
  })
})

describe('matchesQuery', () => {
  const files = [
    { name: 'Report-2026.md', path: 'C:\\Work\\src\\Report-2026.md', isDir: false },
    { name: 'src', path: 'C:\\Work\\src', isDir: true },
    { name: 'notes.txt', path: 'C:\\Work\\docs\\notes.txt', isDir: false },
  ]

  it('按名字子串与扩展名过滤', () => {
    const q = parseQuery('report ext:md')
    expect(matchesQuery(files[0], q)).toBe(true)
    expect(matchesQuery(files[1], q)).toBe(false)
  })

  it('path 与类型条件生效', () => {
    expect(matchesQuery(files[0], parseQuery('path:src file:'))).toBe(true)
    expect(matchesQuery(files[1], parseQuery('path:src file:'))).toBe(false)
    expect(matchesQuery(files[1], parseQuery('src dir:'))).toBe(true)
  })

  it('大小写开关生效', () => {
    expect(matchesQuery(files[0], parseQuery('case:report'))).toBe(false)
    expect(matchesQuery(files[0], parseQuery('case:Report'))).toBe(true)
  })
})

describe('extensionOf', () => {
  it('只认最后一个点', () => {
    expect(extensionOf('a.b.TXT')).toBe('txt')
    expect(extensionOf('.gitignore')).toBe('')
    expect(extensionOf('README')).toBe('')
  })
})
