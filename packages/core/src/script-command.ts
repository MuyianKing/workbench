/**
 * 把一个脚本文件翻译成能直接交给 shell 执行的整行命令。
 *
 * 两个地方共用这份判断：用户在「启动命令」里浏览选中一个文件时，以及扫描器识别根目录
 * 启动脚本时。按扩展名决定执行方式，而不是把文件名原样当命令 —— 双击能跑的脚本，
 * 在命令行里直接敲名字往往跑不起来（.ps1 要过 PowerShell、.jar 要过 java）。
 *
 * 只做「怎么执行」的判断，不读文件内容；脚本内部要不要键盘输入（如 `set /p` 菜单）
 * 这里看不出来，那种交互脚本本来也不适合一键启动。
 */

export type ScriptKind = 'bat' | 'cmd' | 'ps1' | 'sh' | 'jar' | 'exe' | 'other'

export interface ScriptCommand {
  kind: ScriptKind
  /** 建议的命令名（文件名去扩展名），用作自定义命令的名称 */
  name: string
  /** 整行命令；路径含空格时已加引号 */
  command: string
}

/** 路径最后一段 */
function fileNameOf(target: string): string {
  const parts = target.split(/[\\/]/).filter(Boolean)
  return parts[parts.length - 1] ?? target
}

function extOf(file: string): string {
  const matched = file.match(/\.([^.]+)$/)
  return matched
    ? matched[1].toLowerCase()
    : ''
}

/** 路径含空格就加引号，`cmd /C` 与 `-File` 都能正确吃下 */
function quote(path: string): string {
  return /\s/.test(path)
    ? `"${path}"`
    : path
}

export function scriptKindOf(file: string): ScriptKind {
  switch (extOf(file)) {
    case 'bat':
      return 'bat'
    case 'cmd':
      return 'cmd'
    case 'ps1':
      return 'ps1'
    case 'sh':
      return 'sh'
    case 'jar':
      return 'jar'
    case 'exe':
      return 'exe'
    default:
      return 'other'
  }
}

/** 按扩展名给出执行命令；`path` 可以是相对项目根或绝对路径 */
export function scriptCommandFor(path: string): ScriptCommand {
  const file = fileNameOf(path)
  const kind = scriptKindOf(file)
  const name = file.replace(/\.[^.]+$/, '') || file

  switch (kind) {
    case 'ps1':
      // 本地脚本默认执行策略可能拒绝运行，这里显式放行（只对这一条子进程生效，不改系统策略）
      return { kind, name, command: `powershell -NoProfile -ExecutionPolicy Bypass -File ${quote(path)}` }
    case 'jar':
      return { kind, name, command: `java -jar ${quote(path)}` }
    case 'sh':
      // Windows 上靠 Git 自带的 bash；没装时这条命令会报错，用户可在详情里改
      return { kind, name, command: `bash ${quote(path)}` }
    default:
      // bat / cmd / exe / 其他：直接执行，cmd /C 会按扩展名找解释器
      return {
        kind,
        name,
        command: quote(path),
      }
  }
}

/**
 * 选中的文件在项目里就记相对路径（项目挪位置也不失效），在项目外记绝对路径。
 *
 * 目录来自文件对话框，统一按 Windows 的反斜杠比较；比较不区分大小写。
 */
export function scriptPathFor(filePath: string, projectRoot: string): string {
  const file = filePath.replace(/\//g, '\\')
  const root = projectRoot.replace(/[\\/]+$/, '').replace(/\//g, '\\')
  const prefix = `${root}\\`
  if (file.toLowerCase().startsWith(prefix.toLowerCase()))
    return file.slice(prefix.length)
  return file
}
