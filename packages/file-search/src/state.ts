/**
 * 文件搜索的本机配置收敛：索引排除目录、隐藏/系统文件开关、历史与收藏。
 *
 * 只对本机成立（排除目录是本机盘符、历史 / 收藏是本机文件），住数据文件，不进外观同步。
 * 排除目录按路径前缀匹配（统一用小写、去尾部分隔符）；空串与非法项直接丢掉。
 */

export const FILE_SEARCH_HISTORY_MAX = 10
export const FILE_SEARCH_FAVORITES_MAX = 100
export const FILE_SEARCH_EXCLUDES_MAX = 200
export const FILE_SEARCH_RESULTS_MAX = 500
export const FILE_SEARCH_HISTORY_PATH_MAX = 1024

export interface FileSearchHistoryEntry {
  /** 查询串（与 `sanitizeQueryList` 同口径：去首尾空白、忽略大小写去重） */
  query: string
  /** 在这条查询下最后一次打开 / 定位过的结果文件路径；没打开过为空串 */
  path: string
}

export interface FileSearchConfig {
  /** 排除目录前缀（绝对路径，如 `C:\Windows`、`E:\project\node_modules`） */
  excludes: string[]
  /** 是否索引隐藏 / 系统文件（默认关） */
  includeHidden: boolean
  /** 查询历史（最新在前，最多 10 条；老数据里的纯字符串迁移成无路径条目） */
  history: FileSearchHistoryEntry[]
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

/** 历史条目收敛：兼容老的纯字符串条目（只记查询、无路径），按查询忽略大小写去重 */
export function sanitizeHistoryList(raw: unknown, max: number): FileSearchHistoryEntry[] {
  if (!Array.isArray(raw))
    return []
  const out: FileSearchHistoryEntry[] = []
  for (const item of raw) {
    const record = (item && typeof item === 'object'
      ? item
      : null) as
      { query?: unknown, path?: unknown } | null
    const query = sanitizeQueryText(record ? record.query : item)
    if (!query)
      continue
    const lower = query.toLowerCase()
    if (out.some(existing => existing.query.toLowerCase() === lower))
      continue
    const path = sanitizeQueryText(record?.path, FILE_SEARCH_HISTORY_PATH_MAX)
    out.push({ query, path })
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
    history: sanitizeHistoryList(input.history, FILE_SEARCH_HISTORY_MAX),
    favorites: sanitizeQueryList(input.favorites, FILE_SEARCH_FAVORITES_MAX),
  }
}

/** 记一条查询历史：同串（忽略大小写）挪到最前并替换打开路径，上限截断；不传路径时保留已有路径 */
export function withHistory(config: FileSearchConfig, raw: string, openedPath = ''): FileSearchConfig {
  const query = sanitizeQueryText(raw)
  if (!query)
    return config
  const lower = query.toLowerCase()
  const existing = config.history.find(item => item.query.toLowerCase() === lower)
  const path = openedPath.trim()
    ? sanitizeQueryText(openedPath, FILE_SEARCH_HISTORY_PATH_MAX)
    : (existing?.path ?? '')
  const deduped = config.history.filter(item => item.query.toLowerCase() !== lower)
  return {
    ...config,
    history: [
      { query, path },
      ...deduped,
    ].slice(0, FILE_SEARCH_HISTORY_MAX),
  }
}

/** 删掉一条历史（按查询串忽略大小写匹配） */
export function removeHistory(config: FileSearchConfig, raw: string): FileSearchConfig {
  const query = sanitizeQueryText(raw)
  if (!query)
    return config
  const lower = query.toLowerCase()
  const history = config.history.filter(item => item.query.toLowerCase() !== lower)
  if (history.length === config.history.length)
    return config
  return { ...config, history }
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
