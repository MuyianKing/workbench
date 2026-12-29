import { describe, expect, it } from 'vitest'
import {
  DEFAULT_FILE_SEARCH_CONFIG,
  DEFAULT_FILE_SEARCH_EXCLUDES,
  FILE_SEARCH_HISTORY_MAX,
  isExcluded,
  removeHistory,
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
    expect(config.history[0].query).toBe('QUERY-0')
    expect(config.history.filter(item => item.query.toLowerCase() === 'query-0').length).toBe(1)
  })

  it('记录打开的文件路径，再次搜索同串时保留已有路径', () => {
    let config = withHistory(DEFAULT_FILE_SEARCH_CONFIG, ' ext:md ')
    expect(config.history).toEqual([
      { query: 'ext:md', path: '' },
    ])
    config = withHistory(config, 'ext:md', ' C:\\a\\b.md ')
    expect(config.history).toEqual([
      { query: 'ext:md', path: 'C:\\a\\b.md' },
    ])
    config = withHistory(config, 'EXT:MD')
    expect(config.history).toEqual([
      { query: 'EXT:MD', path: 'C:\\a\\b.md' },
    ])
    config = withHistory(config, 'ext:md', 'C:\\c\\d.md')
    expect(config.history).toEqual([
      { query: 'ext:md', path: 'C:\\c\\d.md' },
    ])
  })

  it('可删除单条历史（忽略大小写）', () => {
    let config = { ...DEFAULT_FILE_SEARCH_CONFIG }
    config = withHistory(config, 'agent')
    config = withHistory(config, 'ext:md', 'C:\\a.md')
    const next = removeHistory(config, 'AGENT')
    expect(next.history).toEqual([
      { query: 'ext:md', path: 'C:\\a.md' },
    ])
    expect(removeHistory(next, 'missing')).toBe(next)
  })

  it('历史兼容老的纯字符串条目并带路径收敛', () => {
    expect(sanitizeFileSearchConfig({
      history: [
        'old',
        { query: 'new', path: ' C:\\x.md ' },
        { query: 'new', path: 'C:\\y.md' },
        { path: 'C:\\no-query.md' },
      ],
    }).history).toEqual([
      { query: 'old', path: '' },
      { query: 'new', path: 'C:\\x.md' },
    ])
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
