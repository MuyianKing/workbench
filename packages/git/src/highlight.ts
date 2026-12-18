/**
 * Git 页「全文」视图的语法高亮辅助（纯逻辑，不碰 DOM、不引高亮库）。
 *
 * 高亮引擎是随包带的 highlight.js（Vditor 那份，渲染层按需加载），这里只放两件
 * 可以单测的事：
 *  - `languageOf`：按路径选语言 id。只认随包 highlight.js 里真有的那批常用语言，
 *    认不出返回 `null`（调用方回落成纯文本）。值取 canonical 名（`javascript` 而不是 `js`），
 *    别名解析留给 `hljs.getLanguage`。
 *  - `splitHighlightedLines`：把 highlight.js 的整体输出按行拆开。不能逐行高亮 ——
 *    块注释、模板字符串、多行标签逐行喂会把颜色拆错；先整段高亮，再按行拆回带行号的表格。
 *    highlight.js 的输出只有它自己发的 `<span class="…">` / `</span>` 和转义后的文本，
 *    拆行时维护未闭合的 span 栈：行尾补齐 `</span>`、下一行开头按栈重新打开，
 *    跨行的注释 / 字符串颜色因此能连上。
 */

/** 扩展名（不含点）→ highlight.js 的 canonical 语言 id */
const EXT_LANGUAGE: Record<string, string> = {
  js: 'javascript',
  mjs: 'javascript',
  cjs: 'javascript',
  jsx: 'javascript',
  ts: 'typescript',
  mts: 'typescript',
  cts: 'typescript',
  tsx: 'typescript',
  vue: 'xml',
  html: 'xml',
  htm: 'xml',
  xhtml: 'xml',
  xml: 'xml',
  svg: 'xml',
  plist: 'xml',
  css: 'css',
  scss: 'scss',
  sass: 'scss',
  less: 'less',
  json: 'json',
  jsonc: 'json',
  json5: 'json',
  java: 'java',
  kt: 'kotlin',
  kts: 'kotlin',
  groovy: 'groovy',
  gradle: 'gradle',
  md: 'markdown',
  markdown: 'markdown',
  mdx: 'markdown',
  sh: 'bash',
  bash: 'bash',
  zsh: 'bash',
  py: 'python',
  pyw: 'python',
  go: 'go',
  rs: 'rust',
  rb: 'ruby',
  php: 'php',
  c: 'c',
  h: 'c',
  cpp: 'cpp',
  cc: 'cpp',
  cxx: 'cpp',
  hpp: 'cpp',
  hh: 'cpp',
  hxx: 'cpp',
  cs: 'csharp',
  swift: 'swift',
  dart: 'dart',
  scala: 'scala',
  lua: 'lua',
  r: 'r',
  pl: 'perl',
  pm: 'perl',
  hs: 'haskell',
  ex: 'elixir',
  exs: 'elixir',
  erl: 'erlang',
  clj: 'clojure',
  cljs: 'clojure',
  cljc: 'clojure',
  m: 'objectivec',
  mm: 'objectivec',
  ps1: 'powershell',
  psm1: 'powershell',
  bat: 'dos',
  cmd: 'dos',
  sql: 'sql',
  yml: 'yaml',
  yaml: 'yaml',
  ini: 'ini',
  cfg: 'ini',
  conf: 'ini',
  toml: 'ini',
  properties: 'properties',
  diff: 'diff',
  patch: 'diff',
  proto: 'protobuf',
  graphql: 'graphql',
  gql: 'graphql',
  tex: 'latex',
  wasm: 'wasm',
}

/** 文件名（小写）→ 语言 id：没有扩展名或扩展名认不出的那几个常见文件 */
const NAME_LANGUAGE: Record<string, string> = {
  'dockerfile': 'dockerfile',
  'makefile': 'makefile',
  'gnumakefile': 'makefile',
  'cmakelists.txt': 'cmake',
  '.bashrc': 'bash',
  '.bash_profile': 'bash',
  '.zshrc': 'bash',
  '.profile': 'bash',
}

/** 按路径猜 highlight.js 语言 id；认不出返回 `null`（调用方回落纯文本） */
export function languageOf(path: string): string | null {
  const base = path.slice(path.lastIndexOf('/') + 1).toLowerCase()
  if (!base)
    return null

  const byName = NAME_LANGUAGE[base]
  if (byName)
    return byName
  // Dockerfile.dev 这类派生写法按 Dockerfile 认
  if (base.startsWith('dockerfile.'))
    return 'dockerfile'

  const dot = base.lastIndexOf('.')
  // 隐藏文件（.env、.gitignore）没有扩展名，别把整个名字当后缀
  if (dot <= 0)
    return null
  return EXT_LANGUAGE[base.slice(dot + 1)] ?? null
}

/**
 * 把 highlight.js 的整段 HTML 输出按行拆开，每行是一段自闭合的 HTML 片段。
 *
 * 跨行的 span 在行尾补 `</span>`、下一行开头按栈重新打开，所以多行注释 / 字符串
 * 在每一行都保留颜色；标签之外的文本（含 `&lt;` 这类实体）原样保留。
 * 换行只认 `\n`，与 `GitPatchView` 里的 `text.split('\n')` 同一口径（`\r` 留在行尾）。
 */
export function splitHighlightedLines(html: string): string[] {
  const lines: string[] = []
  /** 还没闭合的开标签原文（栈顶最后打开） */
  const open: string[] = []
  let current = ''
  let index = 0

  while (index < html.length) {
    const ch = html[index]
    if (ch === '<') {
      const end = html.indexOf('>', index)
      if (end === -1) {
        // 不像完整标签（不该出现）：当普通文本收下，不吞内容
        current += html.slice(index)
        break
      }
      const tag = html.slice(index, end + 1)
      if (tag.startsWith('</'))
        open.pop()
      else
        open.push(tag)
      current += tag
      index = end + 1
      continue
    }
    if (ch === '\n') {
      lines.push(current + '</span>'.repeat(open.length))
      current = open.join('')
      index += 1
      continue
    }
    current += ch
    index += 1
  }

  lines.push(current + '</span>'.repeat(open.length))
  return lines
}
