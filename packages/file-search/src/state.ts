/**
 * 文件搜索的本机配置收敛：索引排除目录、隐藏/系统文件开关、历史与收藏。
 *
 * 只对本机成立（排除目录是本机盘符、历史 / 收藏是本机文件），住数据文件，不进外观同步。
 * 排除目录按路径前缀匹配（统一用小写、去尾部分隔符）；空串与非法项直接丢掉。
 */

export const FILE_SEARCH_HISTORY_MAX = 50
export const FILE_SEARCH_FAVORITES_MAX = 100
export const FILE_SEARCH_EXCLUDES_MAX = 200
export const FILE_SEARCH_RESULTS_MAX = 500

export interface FileSearchConfig {
  /** 排除目录前缀（绝对路径，如 `C:\Windows`、`E:\project\node_modules`） */
  excludes: string[]
  /** 是否索引隐藏 / 系统文件（默认关） */
  includeHidden: boolean
  /** 查询历史（最新在前，最多 50 条） */
  history: string[]
  /** 收藏的查询（最新在前，最多 100 条） */
  favorites: string[]
}

/** 默认排除的系统目录（不太会去搜、条目又特别多的位置；盘符固定按 C 盘） */
export const DEFAULT_FILE_SEARCH_EXCLUDES: string[] = [
  'C:\\Windows',
  'C:\\Program Files',
  'C:\\Program Files (x86)',
  'C:\\ProgramData',
  'C:\\$Recycle.Bin',
  'C:\\System Volume Information',
  'C:\\Recovery',
]

export const DEFAULT_FILE_SEARCH_CONFIG: FileSearchConfig = {
  excludes: [...DEFAULT_FILE_SEARCH_EXCLUDES],
  includeHidden: false,
  history: [],
  favorites: [],
}

function normalizePath(raw: string): string {
  return raw.trim().replace(/[\\/]+$/, '').replace(/\//g, '\\')
}

/** 排除目录收敛：去空、去重、限长、统一分隔符 */
export function sanitizeExcludes(raw: unknown): string[] {
  if (!Array.isArray(raw))
    return []
  const out: string[] = []
  for (const item of raw) {
    if (typeof item !== 'string')
      continue
    const value = normalizePath(item)
    if (value.length < 2 || value.length > 512)
      continue
    const lower = value.toLowerCase()
    if (out.some(existing => existing.toLowerCase() === lower))
      continue
    out.push(value)
    if (out.length >= FILE_SEARCH_EXCLUDES_MAX)
      break
  }
  return out
}

/** 查询串收敛：去首尾空白、限长、去空 */
export function sanitizeQueryText(raw: unknown, max = 300): string {
  if (typeof raw !== 'string')
    return ''
  return raw.trim().slice(0, max)
}

export function sanitizeQueryList(raw: unknown, max: number): string[] {
  if (!Array.isArray(raw))
    return []
  const out: string[] = []
  for (const item of raw) {
    const value = sanitizeQueryText(item)
    if (!value)
      continue
    const lower = value.toLowerCase()
    if (out.some(existing => existing.toLowerCase() === lower))
      continue
    out.push(value)
    if (out.length >= max)
      break
  }
  return out
}

export function sanitizeFileSearchConfig(raw: unknown): FileSearchConfig {
  const input = (raw && typeof raw === 'object'
    ? raw
    : {}) as Partial<FileSearchConfig>
  return {
    // 缺字段（老数据 / 首次启动）用默认系统目录；显式存过数组（含空数组）按用户设置来
    excludes: Array.isArray(input.excludes)
      ? sanitizeExcludes(input.excludes)
      : sanitizeExcludes(DEFAULT_FILE_SEARCH_EXCLUDES),
    includeHidden: input.includeHidden === true,
    history: sanitizeQueryList(input.history, FILE_SEARCH_HISTORY_MAX),
    favorites: sanitizeQueryList(input.favorites, FILE_SEARCH_FAVORITES_MAX),
  }
}

/** 记一条查询历史：同串（忽略大小写）挪到最前，上限截断 */
export function withHistory(config: FileSearchConfig, raw: string): FileSearchConfig {
  const query = sanitizeQueryText(raw)
  if (!query)
    return config
  const deduped = config.history.filter(item => item.toLowerCase() !== query.toLowerCase())
  return {
    ...config,
    history: [query, ...deduped].slice(0, FILE_SEARCH_HISTORY_MAX),
  }
}

/** 收藏 / 取消收藏一条查询 */
export function toggleFavorite(config: FileSearchConfig, raw: string): FileSearchConfig {
  const query = sanitizeQueryText(raw)
  if (!query)
    return config
  const exists = config.favorites.some(item => item.toLowerCase() === query.toLowerCase())
  return {
    ...config,
    favorites: exists
      ? config.favorites.filter(item => item.toLowerCase() !== query.toLowerCase())
      : [query, ...config.favorites].slice(0, FILE_SEARCH_FAVORITES_MAX),
  }
}

/** 路径是否落在排除目录内（前缀按路径段对齐，避免 `C:\Foo` 误排 `C\Foobar`） */
export function isExcluded(path: string, excludes: string[]): boolean {
  const normalized = normalizePath(path).toLowerCase()
  if (!normalized)
    return false
  return excludes.some((raw) => {
    const prefix = normalizePath(raw).toLowerCase()
    if (prefix.length < 2)
      return false
    return normalized === prefix
      || normalized.startsWith(`${prefix}\\`)
      || (prefix.endsWith('\\') && normalized.startsWith(prefix))
  })
}
