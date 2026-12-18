/**
 * 笔记：**用户自己挑的那个文件夹**，以及它里面的 markdown 文件。
 *
 * 它不再是应用维护的一棵 JSON 树 —— 笔记就是磁盘上的 `.md` 文件，笔记本就是那个目录：
 * 换台机器拿 Typora / VSCode 接着写也成立，应用里看到的目录树就是文件夹本来的结构。
 * 因此这里**没有「数据版本」「落盘收敛」那一套**，只有三件事：
 *   1. 文件名 / 相对路径的规矩（收敛、去重、拼装）；
 *   2. 把后端扫出来的平铺清单组回一棵树（文件夹排在文件前面、同层按名字排）；
 *   3. 拖动能不能落在某个节点上这类判断。
 *
 * 全是纯函数：文件系统那一半在 `src-tauri/src/notes.rs`（它只认相对路径、并挡住越界），
 * 适配层把两端接起来（见 workbench/note.ts）。放这里是为了能被单测直接覆盖 ——
 * 「点开头的目录不理」「非 markdown 的文件不进树」这些口径改起来也不必重编 Rust。
 *
 * 另外，笔记树与视频树（@workbench/video）逐行同构，组树 / 排序 / 查找的公共骨架
 * （RelTreeNode / buildRelTree / sortRelNodes / findRelNode / relChain / countRelNodes）
 * 也只写这一份 —— video 按自己的名字留出口，逻辑不过两遍。
 *
 * **只在本机**：笔记本是用户自己的目录，应用既不复制它、也不把它写进任何数据文件；
 * 记下来的只有两样：当前打开的那个目录（设置里的 `noteDir`）与打开过的那几个
 * （`noteDirs`，笔记页左栏底部的「最近打开」）。两个都只对本机成立、不参与同步。
 *
 * 这里说的「同步」是把**那个文件夹本身当成一个 git 工作区**（提交 / 拉取 / 推送都在它里面跑，
 * 见 `src-tauri/src/sync.rs` 的 `sync_notes`）：所以在不在别的机器上，只取决于**那个文件夹自己
 * 有没有 git 仓库、有没有连远端** —— 应用不创建仓库、也不替用户接远端，没仓库的文件夹就是
 * 本机的笔记。地址不在设置里，`NoteRepoState` 就是这件事的形状。
 */

/** 算作笔记的后缀。编辑器写出来的是 `.md`，`.markdown` 是照顾别处写下的文件 */
const NOTE_EXTENSIONS = ['.md', '.markdown'] as const

export const NOTE_KINDS = ['folder', 'note'] as const
export type NoteKind = (typeof NOTE_KINDS)[number]

/** 名字最长多少个字；超了直接截断，免得一层目录被一个名字撑爆 */
export const NOTE_NAME_MAX = 60

/** 后端扫出来的一个条目（原始的平铺清单，树由 `buildNoteTree` 组） */
export interface NoteEntry {
  /** 相对笔记根的路径，用 `/` 分隔 */
  rel: string
  /** 条目自己的名字（含后缀） */
  name: string
  isDir: boolean
  /** 最后修改时间（毫秒）；问不到就是 0 */
  mtimeMs?: number
}

/** 树上的一个节点：文件夹或一篇笔记 */
export interface NoteNode {
  /** `el-tree` 的 node-key：就是 `rel`（同一个文件夹里不会有两条同路径的条目） */
  id: string
  /** 相对笔记根的路径 */
  rel: string
  /** 显示名。笔记不含 `.md` 后缀 —— 后缀是「它是什么」的表达，由图标与编辑器承担 */
  name: string
  kind: NoteKind
  /** 子项；只有文件夹有 */
  children?: NoteNode[]
  /** 最后修改时间（毫秒）；文件夹没有这一项 */
  mtimeMs?: number
}

/**
 * 结构变化后的返回：改动之后的整棵树 + 被改动节点的新路径。
 *
 * 只回树是不够的：改名与拖动会让**当前打开的那一篇**换一个路径，
 * 而上层只有拿到新路径才能把它接着认下去（删除时是空串）。
 * 一次调用把两件事都定下来，也就不会有「树更新了、打开的那一篇还指着老路径」的中间态。
 */
export interface NoteChange {
  nodes: NoteNode[]
  rel: string
}

/** 正在编辑的那一篇：路径 + 原文。编辑器只认它，不关心它从哪来 */
export interface NoteDocument {
  rel: string
  name: string
  content: string
  mtimeMs: number
}

/**
 * 读盘回来的一份正文 + 它当时的 mtime。
 *
 * mtime 是**写盘时的基准**：下一次保存把它原样交回 Rust，磁盘上的那一篇要是在这期间
 * 被别处改过（或被删掉），那一笔就拒绝写 —— 别处刚写下的内容不能被静默盖掉。
 */
export interface NoteRead {
  text: string
  mtimeMs: number
}

/** 新建一个节点的入参 */
export interface NoteCreateInput {
  /** 放进哪个文件夹（相对路径）；空串 / 不传表示根目录 */
  parentRel?: string
  kind: NoteKind
  name: string
}

/** 新建时的默认名字；重名时由 `uniqueNoteName` 往后编号 */
export const NOTE_DEFAULT_NAMES: Record<NoteKind, string> = {
  folder: '新建文件夹',
  note: '新建笔记',
}

// ---------- 路径 ----------

/**
 * 收敛一个相对路径：分隔符统一成 `/`、去掉空段与 `.` 段。
 *
 * 只做这些 —— `..` **不在这里拦**（那会让「路径不合法」变成一个静默的变形）。
 * 真正的边界判断在 Rust 侧：那边逐段只接受普通名字，越界一律报错。
 */
export function normalizeRel(raw: unknown): string {
  if (typeof raw !== 'string')
    return ''
  return raw
    .replace(/\\/g, '/')
    .split('/')
    .map(part => part.trim())
    .filter(part => part && part !== '.')
    .join('/')
}

/** 拼一个相对路径：`joinRel('工作', '周报.md')` → `工作/周报.md` */
export function joinRel(dir: string, name: string): string {
  const base = normalizeRel(dir)
  const leaf = normalizeRel(name)
  if (!base)
    return leaf
  return leaf
    ? `${base}/${leaf}`
    : base
}

/** 所在文件夹的相对路径；根下的条目是空串 */
export function parentRel(rel: string): string {
  const parts = normalizeRel(rel).split('/')
  parts.pop()
  return parts.join('/')
}

/** 路径的最后一段（文件名 / 文件夹名） */
export function relName(rel: string): string {
  const parts = normalizeRel(rel).split('/')
  return parts[parts.length - 1] ?? ''
}

/**
 * 收敛笔记文件夹：去掉首尾空白与末尾的分隔符。
 *
 * 盘根那个特例要留住：`C:\` 去掉分隔符就成了 `C:`，那在 Windows 上是「当前目录」，
 * 意思完全变了，所以只留一个盘符时补回分隔符。
 */
export function sanitizeNoteRoot(raw: unknown): string {
  if (typeof raw !== 'string')
    return ''
  const trimmed = raw.trim()
  if (!trimmed)
    return ''
  const cut = trimmed.replace(/[\\/]+$/, '')
  return /^[a-z]:$/i.test(cut)
    ? `${cut}\\`
    : cut
}

/** 笔记本在界面上显示的名字：路径的最后一段；问不出来就原样显示整条路径 */
export function noteRootName(root: string): string {
  const clean = sanitizeNoteRoot(root)
  const parts = clean.split(/[\\/]/).filter(Boolean)
  return parts.length
    ? parts[parts.length - 1]
    : clean
}

/**
 * 笔记的绝对路径：交给系统的那些能力（资源管理器里选中、默认程序打开、复制路径）只认这个。
 *
 * 反斜杠是为了给 Windows 用：相对路径进来时一律是 `/`（见 `normalizeRel`），这里换回去；
 * 根部也统一成 `\`。盘根那个特例照旧（`C:\` 不能变成 `C:`，见 `sanitizeNoteRoot`）——
 * 去掉末尾分隔符再拼，拼出来仍是 `C:\周报.md`。
 *
 * `rel` 为空串时回来的是笔记本自己。**这里不做越界判断**（`..` 原样留着）：
 * 真正的边界在 Rust 侧，而这条路径只由扫描出来的树喂进来。
 */
export function noteAbsPath(root: unknown, rel: unknown): string {
  const clean = sanitizeNoteRoot(root)
  if (!clean)
    return ''

  const inner = normalizeRel(rel).replace(/\//g, '\\')
  if (!inner)
    return clean.replace(/\//g, '\\')

  const base = clean.replace(/[\\/]+$/, '').replace(/\//g, '\\')
  return `${base}\\${inner}`
}

/**
 * 笔记文件夹的 git 状态：探测出来的、不落盘 —— 它随时可能被用户在终端里改掉，
 * 存进设置就又有了第二份真源（这一份取代的就是原来那个手填的仓库地址）。
 *
 * 「是仓库」的判据只有一条：**这个文件夹自己有 `.git`**（目录或文件都算）。
 * 不放宽成「它处在某个仓库里」：`commit_notes` 是 `git add -A` 且不带 pathspec，
 * 那在现代 git 里等于整棵工作树 —— 笔记本夹在别人的仓库子目录里时，一次同步就会把
 * 那个仓库里的东西一起提交并推走。
 */
export interface NoteRepoState {
  /** 这个文件夹自己有 git 仓库吗 */
  isRepo: boolean
  /** origin 的地址；没有远端（或根本没仓库）时是空串 */
  origin: string
  /**
   * 当前站在哪个分支上（git 的 `symbolic-ref --short HEAD` 读的）。
   * 不是仓库、分离头指针、或者读不出来时是空串 —— 少显示一截，不当成错误。
   * 笔记与知识库那两页不看它（它们只关心同步到哪儿）；**AI 助手页拿它说清在哪儿干活**。
   */
  branch: string
}

/** 同步一次要带的东西：要同步哪个文件夹。远端地址不在这里 —— 它就是那个文件夹的 `origin` */
export interface NoteSyncInput {
  /**
   * 要同步的笔记本：**就是磁盘上那个文件夹本身**，应用在它里面跑 git。
   * 空串 = 还没选文件夹；不是仓库 / 没连远端都按失败如实报回去。
   */
  dir: string
}

/** 一次同步的结果 */
export interface NoteSyncSummary {
  /** 同步用的分支 */
  branch: string
  /** 这次提交了几个文件（0 = 本机没有改动） */
  files: number
  /** 远端有没有带回来新东西 */
  received: boolean
  /** git 自己的输出，排查时看它 */
  log: string
}

// ---------- 名字 ----------

/** Windows 上文件名里不能出现的字符：名字最终就是一个文件名，这些必须拦住 */
const ILLEGAL_NAME_CHARS = /[<>:"/\\|?*]/
/** Windows 的保留设备名：叫这些名字的文件建不出来 */
const RESERVED_NAMES = /^(con|prn|aux|nul|com[1-9]|lpt[1-9])$/i

/**
 * 收敛一个名字：去掉首尾空白、压掉换行与其它控制字符、剔掉文件名里的非法字符，再按上限截断。
 *
 * 命令是可以被直接调的，所以这里收敛过的名字在 Rust 侧还会再判一遍
 * （见 notes.rs 的 `validate_name`）—— 落盘的名字不能只靠上游自觉。
 */
export function sanitizeNoteName(raw: unknown): string {
  if (typeof raw !== 'string')
    return ''
  return raw
    .replace(/[\u0000-\u001F\u007F]/g, ' ')
    .replace(/[<>:"/\\|?*]/g, '')
    .replace(/\s+/g, ' ')
    .trim()
    .replace(/[. ]+$/, '')
    .slice(0, NOTE_NAME_MAX)
}

/**
 * 这个名字有什么问题；没问题返回空串。
 *
 * 界面拿它写提示（不是「能不能保存」的开关）：名字最终落到文件名上，
 * 有一类名字（带 `/`、系统保留名）不是「换一个号码就能过」的，说清原因比只报「非法」有用。
 */
export function noteNameProblem(raw: unknown): string {
  if (typeof raw !== 'string' || !raw.trim())
    return '名字不能为空'
  const name = raw.trim()
  if (ILLEGAL_NAME_CHARS.test(name))
    return '名字里不能包含 \\ / : * ? " < > | 这些字符'
  if (name.startsWith('.'))
    return '名字不能以点开头'
  if (RESERVED_NAMES.test(name))
    return '这是系统的保留名字，换一个'
  if (!sanitizeNoteName(name))
    return '名字不能为空'
  return ''
}

export function isValidNoteName(raw: unknown): boolean {
  return noteNameProblem(raw) === ''
}

/** 显示名 → 文件名：笔记一律写成 `.md`（改名时后缀由 Rust 补，这里给新建用） */
export function noteFileName(name: string): string {
  return `${sanitizeNoteName(name)}.md`
}

/** 是不是一篇笔记（按后缀判） */
export function isNoteFile(name: string): boolean {
  const lower = name.trim().toLowerCase()
  return NOTE_EXTENSIONS.some(ext => lower.endsWith(ext))
}

/** 文件名 → 显示名（去掉后缀） */
export function noteDisplayName(fileName: string): string {
  return fileName.replace(/\.(md|markdown)$/i, '')
}

/**
 * 在**同一层**里取一个不撞的名字：`新建笔记` 被占了就是 `新建笔记 2`、`新建笔记 3`。
 *
 * 只比同层：不同文件夹里各有一个「周报」是很正常的事，跨层去重只会让名字莫名其妙地涨号。
 * 撞名的对象既包括笔记也包括文件夹 —— 两者在磁盘上是同级条目，同名是建不出来的。
 */
export function uniqueNoteName(siblings: readonly NoteNode[], base: string): string {
  const wanted = sanitizeNoteName(base) || NOTE_DEFAULT_NAMES.note
  const taken = new Set(siblings.map(node => node.name))
  if (!taken.has(wanted))
    return wanted

  for (let index = 2; index < 1000; index += 1) {
    const candidate = `${wanted} ${index}`
    if (!taken.has(candidate))
      return candidate
  }
  return wanted
}

// ---------- 组树 ----------

/**
 * 相对路径树的节点形状：笔记树与视频树（@workbench/video）逐行同构，组树 / 排序 /
 * 查找这一套就只写这一份。泛型参数指回节点自己（`children` 里装的是同一型），
 * NoteNode 与 VideoNode 都满足它。
 */
export interface RelTreeNode<Self extends RelTreeNode<Self>> {
  id: string
  rel: string
  name: string
  kind: string
  children?: Self[]
}

/**
 * 同层排序：**文件夹在前、文件在后**，各自按名字排。
 *
 * 用带 `numeric` 的排序规则：`笔记 10` 排在 `笔记 9` 后面，而不是按字符串逐位比。
 * 名字完全相同时按原始字符串兜底，保证同一份输入每次都得到同一个顺序。
 */
const collator = new Intl.Collator('zh-Hans-CN', { numeric: true, sensitivity: 'base' })

/** 同构树共用的逐层排序（文件夹在前；返回新对象，不改入参） */
export function sortRelNodes<Self extends RelTreeNode<Self>>(nodes: readonly Self[]): Self[] {
  return [...nodes]
    .sort((left, right) => {
      if (left.kind !== right.kind) {
        return left.kind === 'folder'
          ? -1
          : 1
      }
      return collator.compare(left.name, right.name) || collator.compare(left.rel, right.rel)
    })
    .map(node => (node.children
      ? {
          ...node,
          children: sortRelNodes(node.children),
        }
      : node))
}

/** 逐层排序（返回新对象，不改入参） */
export function sortNoteNodes(nodes: readonly NoteNode[]): NoteNode[] {
  return sortRelNodes(nodes)
}

/**
 * 平铺清单 → 树的公共骨架。文件夹节点两棵树长得一模一样（kind 都叫 'folder'），
 * 叶子怎么造（收哪些文件、显示名、带什么字段）由 `buildLeaf` 定 —— 返回 null 表示不进树。
 *
 * 父目录没出现在清单里时（扫描期间被删掉、或网络盘上那一段读不到），
 * 把节点挂到根上：树里位置不准，但总比整篇笔记看不见强。
 */
export function buildRelTree<
  Entry extends { rel: string, name: string, isDir: boolean },
  Self extends RelTreeNode<Self>,
>(
  entries: readonly Entry[],
  buildLeaf: (rel: string, fileName: string, entry: Entry) => Self | null,
): Self[] {
  const table = new Map<string, Self>()

  for (const entry of entries) {
    const rel = normalizeRel(entry.rel)
    if (!rel || table.has(rel))
      continue

    const fileName = entry.name
      ? normalizeRel(entry.name)
      : relName(rel)
    if (entry.isDir) {
      // 泛型 N 的字段它自己说了算，文件夹这块公共形状在这里只能断言收口
      const folder: RelTreeNode<Self> = {
        id: rel,
        rel,
        name: fileName,
        kind: 'folder',
        children: [],
      }
      table.set(rel, folder as Self)
      continue
    }
    const leaf = buildLeaf(rel, fileName, entry)
    if (leaf)
      table.set(rel, leaf)
  }

  const roots: Self[] = []
  for (const node of table.values()) {
    const parent = parentRel(node.rel)
    const owner = parent
      ? table.get(parent)
      : undefined
    if (owner)
      owner.children?.push(node)
    else roots.push(node)
  }

  return sortRelNodes(roots)
}

/** 笔记树的叶子：只收 markdown 文件（图片、附件这些不进树，它们在编辑器的链接里照样能用），显示名去掉后缀 */
function buildNoteLeaf(rel: string, fileName: string, entry: NoteEntry): NoteNode | null {
  if (!isNoteFile(fileName))
    return null
  return {
    id: rel,
    rel,
    name: noteDisplayName(fileName),
    kind: 'note',
    mtimeMs: entry.mtimeMs ?? 0,
  }
}

/**
 * 平铺清单 → 树。
 *
 * 点开头的条目、以及 `node_modules` / `dist` 那批依赖与构建产物的目录由后端扫的时候就
 * 跳过了（见 src-tauri/src/notes.rs 的 `IGNORED_DIRS`）。
 */
export function buildNoteTree(entries: readonly NoteEntry[]): NoteNode[] {
  return buildRelTree(entries, buildNoteLeaf)
}

// ---------- 打开过的笔记本 ----------

/**
 * 「最近打开」最多留几条。
 *
 * 再多也只是一份往回找的清单，界面上那一段放不下 —— 而且真正的目的只有一个：
 * 换回上次那个笔记本不用再翻一遍目录树。
 */
export const NOTE_HISTORY_MAX = 6

/**
 * 收敛一份「打开过的笔记本」清单。
 *
 * 逐条按目录的规矩收敛（去首尾空白与末尾分隔符），去掉空的与重复的 ——
 * 同一个目录在 Windows 上不分大小写，所以比对用小写；
 * 超过上限的部分整段丢掉，留下的是最近打开的那几个。
 */
export function sanitizeNoteHistory(raw: unknown): string[] {
  if (!Array.isArray(raw))
    return []

  const seen = new Set<string>()
  const list: string[] = []
  for (const item of raw) {
    const dir = sanitizeNoteRoot(item)
    if (!dir)
      continue

    const key = dir.toLowerCase()
    if (seen.has(key))
      continue
    seen.add(key)
    list.push(dir)
    if (list.length >= NOTE_HISTORY_MAX)
      break
  }
  return list
}

/** 打开（或换到）一个目录：它排到最前面，已在那儿的不会出现两次 */
export function pushNoteHistory(history: unknown, dir: unknown): string[] {
  const target = sanitizeNoteRoot(dir)
  if (!target)
    return sanitizeNoteHistory(history)
  return sanitizeNoteHistory([
    target,
    ...sanitizeNoteHistory(history),
  ])
}

/** 目录树展开清单的上限：足够摊开一整个笔记本的层级，再多只会让数据文件变胖 */
export const NOTE_TREE_EXPANDED_MAX = 64

/**
 * 收敛「目录树里摊开了哪几层」：相对笔记根的**文件夹**路径。
 *
 * 与「最近打开」同一套做法：分隔符统一、去重不看大小写（Windows 上 `工作` 与 `工作/`
 * 指的是同一个目录）、超上限的部分整段丢掉。多一道：含 `..` 的项直接丢掉 ——
 * 那个路径不属于这个笔记本，留着永远匹配不上任何一个节点。
 *
 * 相对路径只在**当前这个笔记本**里有意义，所以换笔记本时清空（见 stores/notes.ts）。
 */
export function sanitizeNoteTreeExpanded(raw: unknown): string[] {
  if (!Array.isArray(raw))
    return []

  const seen = new Set<string>()
  const list: string[] = []
  for (const item of raw) {
    const rel = normalizeRel(item)
    if (!rel || rel.split('/').includes('..'))
      continue

    const key = rel.toLowerCase()
    if (seen.has(key))
      continue
    seen.add(key)
    list.push(rel)
    if (list.length >= NOTE_TREE_EXPANDED_MAX)
      break
  }
  return list
}

/** 删掉清单里的一条（历史记录可以删）；本来就不在里面时原样返回 */
export function removeFromNoteHistory(history: unknown, dir: unknown): string[] {
  const target = sanitizeNoteRoot(dir).toLowerCase()
  return sanitizeNoteHistory(history).filter(item => item.toLowerCase() !== target)
}

// ---------- 读 ----------

/** 同构树共用的查找：深度优先找到某个路径上的节点；找不到返回 null */
export function findRelNode<Self extends RelTreeNode<Self>>(
  nodes: readonly Self[],
  rel: string,
): Self | null {
  const target = normalizeRel(rel)
  if (!target)
    return null

  for (const node of nodes) {
    if (node.rel === target)
      return node
    if (node.children) {
      const found = findRelNode(node.children, target)
      if (found)
        return found
    }
  }
  return null
}

/** 深度优先找到某个路径上的节点；找不到返回 null */
export function findNoteNode(nodes: readonly NoteNode[], rel: string): NoteNode | null {
  return findRelNode(nodes, rel)
}

/** 同构树共用的「链」：从最外层到该节点的完整链（含自身）；找不到返回空数组 */
export function relChain<Self extends RelTreeNode<Self>>(nodes: readonly Self[], rel: string): Self[] {
  const target = normalizeRel(rel)
  if (!target)
    return []

  for (const node of nodes) {
    if (node.rel === target)
      return [node]
    // 只往「可能是它祖先」的那一支里走：rel 是带层级的前缀路径
    if (node.children && target.startsWith(`${node.rel}/`)) {
      const deeper = relChain(node.children, target)
      if (deeper.length)
        return [node, ...deeper]
    }
  }
  return []
}

/**
 * 从最外层到该节点的完整链（含自身）；找不到返回空数组。
 * 界面用它写面包屑，也用它决定「要把哪几层展开」。
 */
export function noteChain(nodes: readonly NoteNode[], rel: string): NoteNode[] {
  return relChain(nodes, rel)
}

/** 同构树共用的计数：数某一类节点（文件夹不算） */
export function countRelNodes<Self extends RelTreeNode<Self>>(
  nodes: readonly Self[],
  kind: string,
): number {
  let total = 0
  for (const node of nodes) {
    if (node.kind === kind)
      total += 1
    if (node.children)
      total += countRelNodes(node.children, kind)
  }
  return total
}

/** 整棵树里的笔记篇数（文件夹不算） */
export function countNotes(nodes: readonly NoteNode[]): number {
  return countRelNodes(nodes, 'note')
}

/** 树里的节点总数（文件夹 + 笔记）；删文件夹前的确认框用它报个数 */
export function countNodes(nodes: readonly NoteNode[]): number {
  let total = 0
  for (const node of nodes) {
    total += 1
    if (node.children)
      total += countNodes(node.children)
  }
  return total
}

// ---------- 拖动 ----------

/**
 * 拖动能不能落在某个节点上。
 *
 * 三条口径：
 *   - **只有文件能拖**。文件夹也能拖的话，「把它拖进自己的下级」就是个能把整棵子树
 *     从树里搬掉的动作 —— 后端挡住了（见 notes.rs），但那已经不是界面该允许的交互；
 *   - **只能落在文件夹上**（`el-tree` 的 inner）。落在文件上意味着「插到它前面 / 后面」，
 *     而这里的顺序是按名字算出来的，插出来的位置下一秒就没了。树下面的**空白区**也是落点：
 *     拿 `{ rel: '', kind: 'folder' }` 问同一个函数，「移到最外层」与「拖进某个文件夹」
 *     于是共用一条口径（原来靠最上面那一行根目录行兜着，根行去掉之后由空白区接手）；
 *   - **拖回原处不算**：已经在那个文件夹里的文件拖上去，后端会返回一次空操作，
 *     但界面上给个「能放」的提示再什么都不发生，会让人以为拖动坏了。
 */
export function noteDropAllowed(
  drag: { rel: string, kind: NoteKind },
  target: { rel: string, kind: NoteKind },
): boolean {
  if (drag.kind !== 'note')
    return false
  if (target.kind !== 'folder')
    return false
  return parentRel(drag.rel) !== normalizeRel(target.rel)
}

// ---------- 正文里的链接 ----------

/** 带协议头的地址（`https:` / `mailto:` / `file:`…）：那些不是本笔记本里的路径 */
const LINK_SCHEME = /^[A-Z][A-Z0-9+.-]*:/i

/** 百分号编码解回原文；解不开（半截编码、名字里真的带 `%`）时按原样用 */
function decodeHref(path: string): string {
  try {
    return decodeURIComponent(path)
  }
  catch {
    return path
  }
}

/**
 * 正文里的一个链接指向本笔记本里的哪一篇笔记；不是笔记链接时返回空串。
 *
 * 认的是**相对这一篇所在文件夹**的写法：`[标题](./别的.md)`、`[标题](../别的.md)`、
 * `[标题](归档/别的.md)`、`[标题](别的.md)` 都算，从笔记本根写起的 `/别的.md` 也算。
 * `#小节` 与 `?x` 那两截先切掉，百分号编码按文件名解回来（从浏览器或别的编辑器里
 * 抄来的链接多半是编码过的，`%E5%91%A8%E6%8A%A5.md` 就是 `周报.md`）。
 *
 * 三条边界：
 *   - 带协议头的（`https:` / `mailto:`…）与 `#` 开头的锚点不算：前者交给系统浏览器，
 *     后者指的是这一篇自己；
 *   - `..` 可以往上走，但越过笔记本根就不是这个笔记本里的东西了，返回空串；
 *   - 目标必须是 `.md` / `.markdown`（文件夹、图片、别的附件都跳不过去）。
 *
 * 只算路径，**不问那一篇在不在**：在不在得拿树去查，而树在调用方手上。
 */
export function resolveNoteLink(href: unknown, fromRel: string): string {
  if (typeof href !== 'string')
    return ''

  const raw = href.trim()
  if (!raw || raw.startsWith('#') || LINK_SCHEME.test(raw))
    return ''

  const path = decodeHref(raw.split('#')[0].split('?')[0]).replace(/\\/g, '/')
  // 从笔记本根写起的（`/别的.md`）：基准是笔记本本身，不是这一篇所在的文件夹 ——
  // 按当前文件夹解析会在「两边都有同名的一篇」时悄悄跳到不对的那一篇上去
  const base = path.startsWith('/')
    ? ''
    : parentRel(fromRel)
  const parts = base
    ? base.split('/')
    : []

  for (const part of normalizeRel(path).split('/')) {
    if (!part)
      continue
    if (part !== '..') {
      parts.push(part)
      continue
    }
    if (!parts.length)
      return ''
    parts.pop()
  }

  const rel = parts.join('/')
  return isNoteFile(rel)
    ? rel
    : ''
}

/**
 * 两段正文算不算同一份。
 *
 * 空文档在 Vditor 里是 `'\n'`、磁盘上的空文件是 `''`：两者都不是「用户改了什么」，
 * 照实区分只会让每次打开空笔记都冒出一次改动。编辑器与 store 判定"有没有变"统一走这条口径。
 */
export function sameNoteText(left: string, right: string): boolean {
  return left === right || (left.trim() === '' && right.trim() === '')
}

/**
 * 自动对齐磁盘（窗口聚焦 / 进页面 / 拉取之后）时，要不要先问一句"按磁盘重读"。
 *
 * 判据只有一条：**编辑器里的内容和磁盘上的内容是否相同**。相同就没事，不同就必须问——
 * 绝不能因为"编辑器 == store 基线"就当没改动、静默把编辑器换成磁盘那版：
 * 基线本身可能是过期的（刚被别处改过、或从远端拉过又没落盘），照它判断会把用户手上的内容丢掉。
 * `undefined` 表示编辑器还没初始化（Vditor 异步建 DOM），这时没内容可丢，交由调用方只同步基准。
 */
export function shouldAskBeforeDiskReload(editorText: string | undefined, diskText: string): boolean {
  if (editorText === undefined)
    return false
  return !sameNoteText(editorText, diskText)
}
