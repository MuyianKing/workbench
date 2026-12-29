import { describe, expect, it } from 'vitest'
import {
  DEFAULT_FILE_SEARCH_CONFIG,
  DEFAULT_FILE_SEARCH_EXCLUDES,
  FILE_SEARCH_HISTORY_MAX,
  isExcluded,
  sanitizeExcludes,
  sanitizeFileSearchConfig,
  toggleFavorite,
  withHistory,
} from './state'

describe('sanitizeExcludes', () => {
  it('去空、去重、统一反斜杠与去尾部分隔符', () => {
    expect(sanitizeExcludes([
      ' E:/Windows/ ',
      'C:\\Windows\\',
      'c:/windows',
      '',
      42,
    ]))
      .toEqual(['E:\\Windows', 'C:\\Windows'])
  })
})

describe('isExcluded', () => {
  it('按路径段前缀匹配，不误伤同名前缀目录', () => {
    const excludes = sanitizeExcludes(['C:\\Windows', 'E:/node_modules'])
    expect(isExcluded('C:\\Windows\\System32\\cmd.exe', excludes)).toBe(true)
    expect(isExcluded('C:\\WindowsApps\\a.exe', excludes)).toBe(false)
    expect(isExcluded('E:/project/node_modules/pkg/index.js', excludes)).toBe(false)
    expect(isExcluded('E:\\node_modules\\pkg\\index.js', excludes)).toBe(true)
  })
})

describe('历史与收藏', () => {
  it('同一查询挪到最前并限长', () => {
    let config = { ...DEFAULT_FILE_SEARCH_CONFIG }
    for (let i = 0; i < FILE_SEARCH_HISTORY_MAX + 5; i += 1)
      config = withHistory(config, `query-${i}`)
    config = withHistory(config, 'QUERY-0')
    expect(config.history.length).toBe(FILE_SEARCH_HISTORY_MAX)
    expect(config.history[0]).toBe('QUERY-0')
    expect(config.history.filter(item => item.toLowerCase() === 'query-0').length).toBe(1)
  })

  it('收藏切换与收敛', () => {
    let config = toggleFavorite(DEFAULT_FILE_SEARCH_CONFIG, ' ext:md ')
    expect(config.favorites).toEqual(['ext:md'])
    config = toggleFavorite(config, 'EXT:MD')
    expect(config.favorites).toEqual([])
  })

  it('老数据缺字段时补默认值（排除目录补默认系统目录）', () => {
    expect(sanitizeFileSearchConfig({
      includeHidden: 1,
      history: 'bad',
      favorites: [null, ' a '],
    }))
      .toEqual({
        excludes: DEFAULT_FILE_SEARCH_EXCLUDES,
        includeHidden: false,
        history: [],
        favorites: ['a'],
      })
  })

  it('显式保存的排除目录原样保留（空数组也不回填默认）', () => {
    expect(sanitizeFileSearchConfig({ excludes: [] }).excludes).toEqual([])
    expect(sanitizeFileSearchConfig({
      excludes: ['D:\\Build'],
    }).excludes).toEqual(['D:\\Build'])
  })
})
