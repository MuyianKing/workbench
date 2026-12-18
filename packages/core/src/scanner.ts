import type { ProjectType } from './project-type'
import { TOOL_CONFIG_FILES } from './dev-port'
/**
 * 项目目录扫描：读 package.json / 锁文件 / 构建配置，得出添加项目预览所需的一切。
 *
 * 与 Electron 版的唯一区别是 **fs 访问被抽成参数**（`ScanFs`）。这么做的原因有两个：
 *  - Tauri 下文件读取在 Rust 侧，逻辑必须留在 TS 才不用重写一遍；
 *  - 测试可以直接注入一份 node:fs 实现，于是既有那批「真实临时目录」的用例
 *    能原样留在 vitest 里跑，不必为了换运行时把测试改成 Rust。
 */
import { resolveWithinProject } from './project-path'
import { scriptCommandFor } from './script-command'

export type PackageManager = 'npm' | 'yarn' | 'pnpm'

/** 扫描项目目录得到的结果，用于添加项目前的预览 */
export interface ScanResult {
  ok: boolean
  error?: string
  /** package.json 存在但内容损坏（没有可识别的 Node 脚本） */
  parseError?: boolean
  /** 目录里没有 package.json（如 Rust / Tauri / Java 后端项目） */
  missingPackageJson?: boolean
  /** node = package.json；java = Maven / Gradle 后端；other = 都没识别到 */
  projectType: ProjectType
  name: string
  version: string
  framework: string
  /** 后端项目清单里的描述（pom.xml / build.gradle），仅用于展示 */
  description?: string
  detectedPackageManager: PackageManager
  lockFile?: string
  serve?: string
  build: string[]
  allScripts: string[]
  /** 后端项目建议的启动命令（整行原文，加入后挂成自定义命令） */
  serveCommand?: string
  /** 后端项目建议的打包命令（整行原文） */
  buildCommand?: string
  /** 后端配置里声明的监听端口（Spring Boot 的 server.port），仅 Java */
  servePort?: number
  outputDir?: string
  /** package.json 的 engines.node，缺失时回退 .nvmrc */
  enginesNode?: string
  /** enginesNode 的来源，用于提示文案 */
  nodeRequirementFrom?: 'engines' | 'nvmrc'
}

/** 扫描需要的最小文件系统能力；由宿主提供（生产走 Rust 命令，测试走 node:fs） */
export interface ScanFs {
  /** 读文本文件；不存在或读不出来返回 null */
  readText: (path: string) => Promise<string | null>
  /** 路径存在且是目录 */
  isDirectory: (path: string) => Promise<boolean>
  /** 列目录下的条目名；目录不存在返回空数组 */
  listDir: (path: string) => Promise<string[]>
}

/**
 * 拼接路径。刻意只用正斜杠：Windows 的文件 API 都认它，
 * 于是不必区分宿主用的是哪种分隔符，测试里传进来的 node:path 结果也照样能用。
 */
export function joinPath(base: string, relative: string): string {
  return `${base.replace(/[\\/]+$/, '')}/${relative}`
}

/** 路径最后一段 */
export function baseName(target: string): string {
  const parts = target.split(/[\\/]/).filter(Boolean)
  return parts[parts.length - 1] ?? target
}

const LOCK_FILES: Array<[string, PackageManager]> = [
  ['pnpm-lock.yaml', 'pnpm'],
  ['yarn.lock', 'yarn'],
  ['package-lock.json', 'npm'],
]

/** 按顺序匹配，命中即返回 */
const FRAMEWORK_RULES: Array<[string, string]> = [
  ['@tarojs/taro', 'Taro'],
  ['vitepress', 'VitePress'],
  ['nuxt', 'Nuxt'],
  ['next', 'Next.js'],
  ['@vue/cli-service', 'Vue CLI'],
  ['react-scripts', 'Create React App'],
  ['@umijs/core', 'Umi'],
  ['umi', 'Umi'],
  ['vite', 'Vite'],
  ['rollup', 'Rollup'],
  ['webpack', 'Webpack'],
  ['esbuild', 'esbuild'],
  ['parcel', 'Parcel'],
]

const OUTPUT_DIR_CANDIDATES = [
  'dist',
  'dist_electron',
  'build',
  'out',
  'docs/.vitepress/dist',
]

/**
 * 脚本名白名单。首字符限定为字母 / 数字 / 下划线，于是 `-rf`（会被包管理器当成选项）
 * 与 `..` 这类名字直接被挡在外面；名字最终拼成 `<包管理器> run <名>` 交给 `cmd /C`，
 * `&` `|` `;` 漏进去就是第二条命令。
 *
 * 比白名单更聪明的做法是转义，但脚本名来自 package.json，谁也无法穷举 cmd 的引用规则 ——
 * 只放行「长得像脚本名」的那些，剩下的让用户用自定义命令（整行原文）自己写。
 */
const SCRIPT_NAME_RE = /^\w[\w:.-]*$/

/** 脚本名必须由调用方校验后再拼进命令行，避免注入 */
export function isValidScriptName(name: string): boolean {
  return SCRIPT_NAME_RE.test(name)
}

/** 目录存在且有内容——产物目录探测要求「非空」，空目录不算命中 */
export async function isNonEmptyDir(scan: ScanFs, target: string): Promise<boolean> {
  const entries = await scan.listDir(target)
  return entries.length > 0
}

/** 启动脚本优先级：serve > dev > start > 含 dev 的变体 > 含 serve 的变体 */
export function pickServe(scripts: Record<string, string>): string | undefined {
  for (const name of ['serve', 'dev', 'start']) {
    if (scripts[name])
      return name
  }
  const keys = Object.keys(scripts)
  return (
    keys.find(k => /(^|[:.])dev([:.]|$)/.test(k))
    ?? keys.find(k => /(^|[:.])serve([:.]|$)/.test(k))
  )
}

/** build / build:prod / docs:build 都算打包命令 */
export function pickBuild(scripts: Record<string, string>): string[] {
  return Object.keys(scripts).filter(k => /(^|[:.])build([:.]|$)/.test(k))
}

export function detectFramework(deps: Record<string, string>): string {
  for (const [pkg, label] of FRAMEWORK_RULES) {
    if (deps[pkg])
      return label
  }
  return 'Node'
}

export async function detectPackageManager(
  scan: ScanFs,
  root: string,
): Promise<{ pm: PackageManager, lockFile?: string }> {
  for (const [file, pm] of LOCK_FILES) {
    const content = await scan.readText(joinPath(root, file))
    if (content !== null)
      return { pm, lockFile: file }
  }
  return { pm: 'npm' }
}

/**
 * 只读构建配置里声明的产物目录，不看磁盘现状。
 *
 * 配置文件候选直接复用 dev-port 的 TOOL_CONFIG_FILES：以前这里手抄了一份 vite 列表，
 * 漏掉了 .mts / .cts，导致 outDir 只写在 vite.config.mts 里的项目探测不到，
 * 而端口推断却能读到 —— 同一个「读 vite 配置」的动作走两套清单迟早会漂。
 */
export async function detectConfiguredOutputDir(
  scan: ScanFs,
  root: string,
): Promise<string | undefined> {
  for (const name of TOOL_CONFIG_FILES.vite) {
    const text = await scan.readText(joinPath(root, name))
    const matched = text?.match(/outDir\s*:\s*['"`]([^'"`]+)['"`]/)
    if (matched)
      return matched[1].replace(/\\/g, '/')
  }

  for (const name of TOOL_CONFIG_FILES['vue-cli']) {
    const text = await scan.readText(joinPath(root, name))
    const matched = text?.match(/outputDir\s*:\s*['"`]([^'"`]+)['"`]/)
    if (matched)
      return matched[1].replace(/\\/g, '/')
  }

  return undefined
}

/**
 * 配置优先，其次猜常见目录名（要求已存在且非空）。
 * 打包完成后「去哪个目录找产物」也走这里，避免再维护一份候选清单。
 */
export async function detectOutputDir(scan: ScanFs, root: string): Promise<string | undefined> {
  const configured = await detectConfiguredOutputDir(scan, root)
  if (configured)
    return configured

  for (const candidate of OUTPUT_DIR_CANDIDATES) {
    if (await isNonEmptyDir(scan, joinPath(root, candidate)))
      return candidate
  }
  return undefined
}

/**
 * 打包成功后该打开哪个目录：手动配置 > 构建配置声明的 outDir > 常见目录名，都没有就回退项目根。
 *
 * 手动配置与探测结果都要求「存在且非空」——产物目录是给用户看结果的，
 * 打开一个空目录（首次打包失败时就是这样）不如让他对着项目根自己找。
 * `detected: false` 表示上面两档都没命中，调用方据此提示用户。
 */
export async function resolveOutputDir(
  scan: ScanFs,
  root: string,
  configured = '',
): Promise<{ dir: string, detected: boolean }> {
  const manual = resolveWithinProject(root, configured)
  if (manual && (await isNonEmptyDir(scan, manual)))
    return { dir: manual, detected: true }

  const found = await detectOutputDir(scan, root)
  if (found) {
    return {
      dir: resolveWithinProject(root, found),
      detected: true,
    }
  }

  return { dir: root, detected: false }
}

/** Node 版本要求：package.json 的 engines.node 优先，其次 .nvmrc */
async function detectNodeRequirement(
  scan: ScanFs,
  root: string,
  enginesNode?: string,
): Promise<{ value?: string, from?: 'engines' | 'nvmrc' }> {
  const declared = enginesNode?.trim()
  if (declared)
    return { value: declared, from: 'engines' }

  const nvmrc = (await scan.readText(joinPath(root, '.nvmrc')))?.trim()
  if (nvmrc)
    return { value: nvmrc, from: 'nvmrc' }

  return {}
}

// ---------- 后端项目（Java Maven / Gradle） ----------

/** 根目录里能当作「启动脚本」的文件：start / run / boot / serve / dev 开头 */
const START_SCRIPT_RE = /^(start|run|boot|serve|dev)([-_.]|$)/i

/** 这些是构建包装器，不是项目自己的启动脚本 */
const WRAPPER_FILES = new Set([
  'mvnw',
  'mvnw.cmd',
  'gradlew',
  'gradlew.bat',
])

interface MavenMeta {
  name?: string
  version?: string
  description?: string
  modules: string[]
  springBoot: boolean
}

interface GradleMeta {
  name?: string
  version?: string
  description?: string
  springBoot: boolean
}

/**
 * 去掉 pom.xml 里可能抢先命中标签的嵌套块。
 *
 * `<parent>` 自带 version、`<dependencies>` 里每个依赖都有版本，不剥掉的话
 * 顶层 `<version>` 会读到父 POM 或某个依赖的版本。只用「非贪婪 + 成对标签」这一条规则，
 * 足够覆盖常见 pom；真遇到注释里写了 `</parent>` 这类极端写法，读到的元信息最多不准，不影响能不能加入。
 */
function stripXmlBlocks(xml: string): string {
  return xml
    .replace(/<!--[\s\S]*?-->/g, '')
    .replace(/<parent>[\s\S]*?<\/parent>/gi, '')
    .replace(/<dependencies>[\s\S]*?<\/dependencies>/gi, '')
    .replace(/<dependencyManagement>[\s\S]*?<\/dependencyManagement>/gi, '')
    .replace(/<build>[\s\S]*?<\/build>/gi, '')
    .replace(/<profiles>[\s\S]*?<\/profiles>/gi, '')
    .replace(/<reporting>[\s\S]*?<\/reporting>/gi, '')
}

/** 读第一个同名标签的文本；空文本当没有 */
function firstTag(xml: string, tag: string): string | undefined {
  const matched = xml.match(new RegExp(`<${tag}>\\s*([\\s\\S]*?)\\s*</${tag}>`, 'i'))
  return matched?.[1]?.trim() || undefined
}

function parseMaven(xml: string): MavenMeta {
  const cleaned = stripXmlBlocks(xml)
  const modulesBlock = xml.match(/<modules>([\s\S]*?)<\/modules>/i)?.[1] ?? ''
  const modules = [
    ...modulesBlock.matchAll(/<module>\s*([^<]+?)\s*<\/module>/gi),
  ].map(m => m[1])
  return {
    name: firstTag(cleaned, 'name') ?? firstTag(cleaned, 'artifactId'),
    version: firstTag(cleaned, 'version'),
    description: firstTag(cleaned, 'description'),
    modules,
    springBoot: /spring-boot/i.test(xml),
  }
}

function parseGradle(settings: string | null, build: string): GradleMeta {
  const name = settings?.match(/rootProject\.name\s*=\s*['"]([^'"]+)['"]/)?.[1]
    ?? build.match(/rootProject\.name\s*=\s*['"]([^'"]+)['"]/)?.[1]
  const version = build.match(/^\s*version\s*=\s*['"]([^'"]+)['"]/m)?.[1]
  const description = build.match(/^\s*description\s*=\s*['"]([^'"]+)['"]/m)?.[1]
  return {
    name,
    version,
    description,
    springBoot: /org\.springframework\.boot|spring-boot/i.test(build),
  }
}

/**
 * 根目录里认一个启动脚本：start* 最优先，其次 run / boot / serve / dev。
 *
 * 按扩展名交给 `scriptCommandFor` 决定执行方式（bat/cmd 直接跑、ps1 过 PowerShell、
 * jar 过 java、sh 过 bash、exe 直接跑），返回的是可直接执行的整行命令。
 */
async function detectStartCommand(scan: ScanFs, root: string): Promise<string | undefined> {
  const candidates = (await scan.listDir(root))
    .filter(name => /\.(bat|cmd|ps1|sh|jar|exe)$/i.test(name))
    .filter(name => !WRAPPER_FILES.has(name.toLowerCase()))
    .filter(name => START_SCRIPT_RE.test(name))
  if (!candidates.length)
    return undefined

  const priority = ['start', 'run', 'boot', 'serve', 'dev']
  const rank = (name: string): number => {
    const index = priority.findIndex(key => name.toLowerCase().startsWith(key))
    return index === -1
      ? priority.length
      : index
  }
  candidates.sort((a, b) => rank(a) - rank(b) || a.localeCompare(b))
  return scriptCommandFor(candidates[0]).command
}

async function detectMavenOutputDir(
  scan: ScanFs,
  root: string,
  modules: string[],
): Promise<string | undefined> {
  if (await isNonEmptyDir(scan, joinPath(root, 'target')))
    return 'target'
  for (const module of modules) {
    const dir = `${module}/target`
    if (await isNonEmptyDir(scan, joinPath(root, dir)))
      return dir
  }
  return undefined
}

async function detectGradleOutputDir(scan: ScanFs, root: string): Promise<string | undefined> {
  if (await isNonEmptyDir(scan, joinPath(root, 'build/libs')))
    return 'build/libs'
  if (await isNonEmptyDir(scan, joinPath(root, 'build')))
    return 'build'
  return undefined
}

/** 有 Windows 包装器就用项目自带的，缺了才退回系统命令（需在 PATH） */
async function buildWrapper(scan: ScanFs, root: string, wrapper: string, fallback: string): Promise<string> {
  const names = await scan.listDir(root)
  return names.some(name => name.toLowerCase() === wrapper)
    ? wrapper
    : fallback
}

/** Spring Boot 的配置文件在模块的 src/main/resources 下 */
const SPRING_RESOURCE_DIR = 'src/main/resources'
const SPRING_CONFIG_FILES = ['application.yml', 'application.yaml', 'application.properties']

function toPort(raw: string): number | undefined {
  const port = Number(raw)
  return Number.isInteger(port) && port >= 1 && port <= 65535
    ? port
    : undefined
}

/**
 * 从 application.yml 里读 server.port。
 *
 * 只认顶层 `server:` 块下的 `port:`；遇到下一个顶层键（缩进回到 0）就停。
 * 不引 YAML 解析器 —— 这里只需要一个数字，注释、空行按行剥掉即可。
 */
function parseYamlServerPort(text: string): number | undefined {
  let inServer = false
  for (const raw of text.split(/\r?\n/)) {
    const line = raw.replace(/#.*$/, '')
    if (!line.trim())
      continue
    const indent = line.length - line.trimStart().length
    if (!inServer) {
      if (/^server:\s*$/.test(line))
        inServer = true
      continue
    }
    if (indent === 0)
      break
    const matched = line.match(/^\s+port:\s*['"]?(\d{1,5})['"]?\s*$/)
    if (matched)
      return toPort(matched[1])
  }
  return undefined
}

function parsePropertiesServerPort(text: string): number | undefined {
  const matched = text.match(/^\s*server\.port\s*=\s*(\d{1,5})\s*$/m)
  return matched
    ? toPort(matched[1])
    : undefined
}

/**
 * 读 Java 后端配置里声明的监听端口：先根目录，再各模块的 src/main/resources。
 *
 * 这是「日志还没出来之前」的期望端口；运行时从日志认出的实际端口仍然优先（见 dev-port.ts）。
 * 读不到就返回 undefined，由用户手填或日志识别兜底。
 */
async function detectJavaServePort(
  scan: ScanFs,
  root: string,
  modules: string[],
): Promise<number | undefined> {
  const bases = [
    root,
    ...modules.map(module => joinPath(root, module)),
  ]
  for (const base of bases) {
    for (const file of SPRING_CONFIG_FILES) {
      const text = await scan.readText(joinPath(joinPath(base, SPRING_RESOURCE_DIR), file))
      if (text === null)
        continue
      const port = file.endsWith('.properties')
        ? parsePropertiesServerPort(text)
        : parseYamlServerPort(text)
      if (port)
        return port
    }
  }
  return undefined
}

async function scanMaven(scan: ScanFs, root: string, xml: string): Promise<ScanResult> {
  const meta = parseMaven(xml)
  const mvn = await buildWrapper(scan, root, 'mvnw.cmd', 'mvn')
  const startCommand = await detectStartCommand(scan, root)
  const multiModule = meta.modules.length > 0

  // 多模块的启动入口不唯一，不猜 spring-boot:run；根目录有启动脚本（如 start-ruoyi.bat）就用它
  let serveCommand: string | undefined
  if (startCommand)
    serveCommand = startCommand
  else if (meta.springBoot && !multiModule)
    serveCommand = `${mvn} spring-boot:run`

  return {
    ok: false,
    missingPackageJson: true,
    projectType: 'java',
    name: meta.name || baseName(root),
    version: meta.version || '0.0.0',
    framework: meta.springBoot ? 'Spring Boot' : 'Maven',
    description: meta.description,
    detectedPackageManager: 'npm',
    build: [],
    allScripts: [],
    serveCommand,
    buildCommand: `${mvn} clean package -DskipTests`,
    servePort: await detectJavaServePort(scan, root, meta.modules),
    outputDir: await detectMavenOutputDir(scan, root, meta.modules),
  }
}

async function scanGradle(
  scan: ScanFs,
  root: string,
  build: string,
  settings: string | null,
): Promise<ScanResult> {
  const meta = parseGradle(settings, build)
  const gradle = await buildWrapper(scan, root, 'gradlew.bat', 'gradle')
  const startCommand = await detectStartCommand(scan, root)
  // settings.gradle 里有 include 就是多工程，同样不猜 bootRun
  const multiModule = /(^|\n)\s*include\b/.test(settings ?? '')

  let serveCommand: string | undefined
  if (startCommand)
    serveCommand = startCommand
  else if (meta.springBoot && !multiModule)
    serveCommand = `${gradle} bootRun`

  return {
    ok: false,
    missingPackageJson: true,
    projectType: 'java',
    name: meta.name || baseName(root),
    version: meta.version || '0.0.0',
    framework: meta.springBoot ? 'Spring Boot' : 'Gradle',
    description: meta.description,
    detectedPackageManager: 'npm',
    build: [],
    allScripts: [],
    serveCommand,
    buildCommand: `${gradle} build -x test`,
    servePort: await detectJavaServePort(scan, root, []),
    outputDir: await detectGradleOutputDir(scan, root),
  }
}

/**
 * 没有 package.json 时，看看是不是 Java 后端。
 *
 * 只认根目录的清单：Maven 的 pom.xml、Gradle 的 build.gradle(.kts) / settings.gradle(.kts)。
 * 命中就返回带类型与建议命令的结果；都不是则返回 null，由调用方走原来的 missingPackageJson 兜底。
 */
async function detectBackend(scan: ScanFs, root: string): Promise<ScanResult | null> {
  const pom = await scan.readText(joinPath(root, 'pom.xml'))
  if (pom !== null)
    return scanMaven(scan, root, pom)

  const gradleBuild
    = (await scan.readText(joinPath(root, 'build.gradle')))
      ?? (await scan.readText(joinPath(root, 'build.gradle.kts')))
  if (gradleBuild !== null) {
    const settings
      = (await scan.readText(joinPath(root, 'settings.gradle')))
        ?? (await scan.readText(joinPath(root, 'settings.gradle.kts')))
    return scanGradle(scan, root, gradleBuild, settings)
  }

  return null
}

/** 读取并分析一个项目目录，得到可用于添加项目预览的结果 */
export async function scanProject(scan: ScanFs, dirPath: string): Promise<ScanResult> {
  const empty: ScanResult = {
    ok: false,
    projectType: 'other',
    name: '',
    version: '',
    framework: '',
    detectedPackageManager: 'npm',
    build: [],
    allScripts: [],
  }

  if (!(await scan.isDirectory(dirPath))) {
    return { ...empty, error: '目录不存在或不是文件夹' }
  }

  const raw = await scan.readText(joinPath(dirPath, 'package.json'))
  if (raw === null) {
    // 没有 package.json 时先看是不是 Java 后端（pom.xml / build.gradle），
    // 命中就带回类型与建议命令；都不是再走「没有可自动识别的命令」的兜底，
    // 由用户在详情抽屉里挂自定义命令（cargo tauri dev / cargo build）。
    const backend = await detectBackend(scan, dirPath)
    if (backend)
      return backend
    return {
      ...empty,
      missingPackageJson: true,
      name: baseName(dirPath),
      error: '该目录下没有 package.json，可在详情里配置命令后启动打包',
    }
  }

  let pkg: {
    name?: string
    version?: string
    scripts?: Record<string, string>
    dependencies?: Record<string, string>
    devDependencies?: Record<string, string>
    engines?: { node?: string }
  }
  try {
    pkg = JSON.parse(raw)
  }
  catch {
    // 解析失败不直接拒绝：没有可识别的脚本，但仍可加入后再配命令
    return {
      ...empty,
      projectType: 'node',
      parseError: true,
      name: baseName(dirPath),
      error: 'package.json 解析失败，文件格式可能已损坏',
    }
  }

  const scripts = pkg.scripts ?? {}
  const deps = {
    ...(pkg.dependencies ?? {}),
    ...(pkg.devDependencies ?? {}),
  }
  const { pm, lockFile } = await detectPackageManager(scan, dirPath)
  const outputDir = await detectOutputDir(scan, dirPath)
  // 名字不合规的脚本一律不进候选：这个目录可能是别人给的仓库，package.json 不由我们写
  const serve = pickServe(scripts)
  const serveScript = serve && isValidScriptName(serve)
    ? serve
    : undefined
  const nodeRequirement = await detectNodeRequirement(scan, dirPath, pkg.engines?.node)

  return {
    ok: true,
    projectType: 'node',
    name: pkg.name || baseName(dirPath),
    version: pkg.version || '0.0.0',
    framework: detectFramework(deps),
    detectedPackageManager: pm,
    lockFile,
    serve: serveScript,
    build: pickBuild(scripts).filter(isValidScriptName),
    allScripts: Object.keys(scripts),
    outputDir,
    enginesNode: nodeRequirement.value,
    nodeRequirementFrom: nodeRequirement.from,
  }
}
