/**
 * 查询语法：把用户输入拆成给 Rust 索引用的结构化条件，并做本地结果过滤。
 *
 * 支持的子集（Everything 常用写法）：
 * - 空格分词，多个词按「全部命中」与（AND）；
 * - 双引号包住含空格的短语；
 * - `ext:js,ts` / `ext:.md` 按扩展名（逗号分隔、可多个）；
 * - `path:src` 限定路径子串；
 * - `file:abc` 只匹配文件名、`dir:abc` 只匹配目录名；
 * - `case:` 强制区分大小写、`nocase:` 强制不区分（默认不区分）；
 * - 其余裸词按子串匹配（Rust 侧用 FTS5 trigram 索引加速，超短词退化为前缀扫描）。
 *
 * 结果过滤（排序之后再做，保证「路径 / 扩展名 / 目录」条件与命中顺序一致）：
 * 纯逻辑放这里，Rust 只负责把满足分词条件的候选按相关度排好回传。
 */

export interface ParsedQuery {
  /** 裸词 / 短语，空格分隔的每一段都必须出现在名字里（不区分大小写时已折成小写） */
  terms: string[]
  /** 扩展名白名单（不含前导点、已折小写）；空数组 = 不限 */
  extensions: string[]
  /** 路径子串条件（已折小写）；空串 = 不限 */
  path: string
  /** 只匹配文件（true）/ 只匹配目录（false）/ 不过滤（null） */
  onlyFiles: boolean | null
  /** 是否区分大小写 */
  caseSensitive: boolean
  /** 原样输入（给历史与收藏记账） */
  raw: string
}

/** 单个待匹配的结果项：字段与 Rust 的 `FileSearchHit` 对齐 */
export interface SearchableEntry {
  name: string
  path: string
  isDir: boolean
}

export function parseQuery(raw: string): ParsedQuery {
  const input = raw.trim()
  const tokens = tokenize(input)
  const terms: string[] = []
  const extensions: string[] = []
  const onlyRaw: string[] = []
  let path = ''
  let caseSensitive = false

  for (const token of tokens) {
    const lower = token.toLowerCase()
    if (lower === 'case:') {
      caseSensitive = true
      continue
    }
    if (lower === 'nocase:') {
      caseSensitive = false
      continue
    }
    if (lower.startsWith('case:')) {
      caseSensitive = true
      const rest = token.slice(5)
      if (rest)
        terms.push(rest)
      continue
    }
    if (lower.startsWith('nocase:')) {
      caseSensitive = false
      const rest = token.slice(7)
      if (rest)
        terms.push(rest)
      continue
    }
    if (lower.startsWith('ext:')) {
      for (const part of lower.slice(4).split(',')) {
        const ext = part.trim().replace(/^\.+/, '')
        if (ext && !extensions.includes(ext))
          extensions.push(ext)
      }
      continue
    }
    if (lower.startsWith('path:')) {
      path = lower.slice(5)
      continue
    }
    if (lower.startsWith('file:')) {
      onlyRaw.push('file')
      const rest = token.slice(5)
      if (rest)
        terms.push(rest)
      continue
    }
    if (lower.startsWith('dir:')) {
      onlyRaw.push('dir')
      const rest = token.slice(5)
      if (rest)
        terms.push(rest)
      continue
    }
    terms.push(token)
  }

  const wantsFile = onlyRaw.includes('file')
  const wantsDir = onlyRaw.includes('dir')
  const onlyFiles = wantsFile && !wantsDir
    ? true
    : wantsDir && !wantsFile
      ? false
      : null

  return {
    terms: caseSensitive
      ? terms
      : terms.map(t => t.toLowerCase()),
    extensions,
    path: caseSensitive
      ? tokens.find(t => t.toLowerCase().startsWith('path:'))?.slice(5) ?? ''
      : path,
    onlyFiles,
    caseSensitive,
    raw: input,
  }
}

/** 拆词：双引号内保留空格，双引号外的空白当分隔符 */
function tokenize(input: string): string[] {
  const out: string[] = []
  let current = ''
  let quoted = false
  for (let i = 0; i < input.length; i += 1) {
    const ch = input[i]
    if (ch === '"') {
      quoted = !quoted
      continue
    }
    if (!quoted && /\s/.test(ch)) {
      if (current)
        out.push(current)
      current = ''
      continue
    }
    current += ch
  }
  if (current)
    out.push(current)
  return out
}

/** 一项是否命中结构化条件（裸词由 Rust 侧已筛过，这里也一并复核，便于单测与本地子集匹配） */
export function matchesQuery(entry: SearchableEntry, query: ParsedQuery): boolean {
  if (query.onlyFiles === true && entry.isDir)
    return false
  if (query.onlyFiles === false && !entry.isDir)
    return false

  const name = query.caseSensitive
    ? entry.name
    : entry.name.toLowerCase()
  const path = query.caseSensitive
    ? entry.path
    : entry.path.toLowerCase()

  for (const term of query.terms) {
    if (!name.includes(term))
      return false
  }
  if (query.path && !path.includes(query.path))
    return false

  if (query.extensions.length) {
    const ext = extensionOf(entry.name).toLowerCase()
    if (!query.extensions.includes(ext))
      return false
  }
  return true
}

/** 取扩展名（不含点、已折小写）；无扩展名返回空串 */
export function extensionOf(name: string): string {
  const dot = name.lastIndexOf('.')
  if (dot <= 0 || dot === name.length - 1)
    return ''
  return name.slice(dot + 1).toLowerCase()
}

/** 去掉尾部分隔符，用来比较路径前缀 */
export function trimSep(path: string): string {
  return path.replace(/[\\/]+$/, '')
}
