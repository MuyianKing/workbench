/**
 * 环境页的纯逻辑：服务启动 / 停止命令怎么拼、运行时长怎么显示。
 *
 * **命令构造留在这里（渲染层），Rust 只负责起进程**：与终端、项目启动同一条规矩 ——
 * 「起什么」是业务决定，「怎么起」才是系统能力。服务探测回来的可执行文件、配置路径、
 * 数据目录都在这里拼成参数数组，Rust 的 `spawn_detached` 只认程序 + 参数 + 工作目录，
 * 因此路径里有空格、中文都不会再经过 shell 的引号解析。
 *
 * 只认识两种本机服务（MySQL / Redis），不把这里做成通用服务注册表：需求就是这两个，
 * 多出来的抽象只会让「启动哪条命令」散成一份配置。
 */

export const ENV_RUNTIME_IDS = ['node', 'java', 'python'] as const
export type EnvRuntimeId = (typeof ENV_RUNTIME_IDS)[number]

export const ENV_SERVICE_IDS = ['mysql', 'redis'] as const
export type EnvServiceId = (typeof ENV_SERVICE_IDS)[number]

/**
 * 「固定到首页」的服务清单（本机设置里那一项）。
 *
 * 只认这两个 id、去重、按 `ENV_SERVICE_IDS` 的声明顺序排：手改坏的数据或将来删掉的服务
 * 在这里被丢掉，渲染层不必再逐处判类型。空清单 = 一个都没固定，首页那张卡片给空态。
 */
export function sanitizeEnvHomeServices(value: unknown): EnvServiceId[] {
  const input = Array.isArray(value)
    ? value
    : []
  return ENV_SERVICE_IDS.filter(id => input.includes(id))
}

/**
 * 服务状态：`running` / `stopped` 是探测结果，`missing` = 没找到程序，`conflict` = 端口被
 * 别的进程占着，`unknown` = 探测本身失败。界面上的「启动中 / 停止中」是动作态，由 store 叠加，
 * 不来自快照。
 */
export type EnvServiceState = 'running' | 'stopped' | 'missing' | 'conflict' | 'unknown'

/** 服务卡与命令构造需要的那几个字段；Rust 契约里的 `EnvService` 结构上满足它 */
export interface EnvServiceLike {
  id: string
  port: number
  executable?: string | null
  configPath?: string | null
  dataDir?: string | null
  workDir?: string | null
}

export interface ServiceStartCommand {
  program: string
  args: string[]
  cwd: string | null
}

/** 路径的目录部分（Windows 盘符根要保留 `C:\` 这一层） */
export function dirOf(path: string): string {
  const trimmed = path.trim()
  const index = Math.max(trimmed.lastIndexOf('\\'), trimmed.lastIndexOf('/'))
  if (index <= 0)
    return ''
  const dir = trimmed.slice(0, index)
  return /^[A-Z]:$/i.test(dir)
    ? `${dir}\\`
    : dir
}

function joinPath(dir: string, name: string): string {
  if (!dir)
    return name
  return /[\\/]$/.test(dir)
    ? `${dir}${name}`
    : `${dir}\\${name}`
}

/** 交给 cmd 的路径一律加引号；Windows 文件名里不会有双引号，不必转义 */
function quote(value: string): string {
  return `"${value}"`
}

/**
 * 启动命令。
 *
 * - MySQL：有配置文件就用 `--defaults-file`（数据目录、端口、日志都从它来）；没有配置但
 *   有数据目录时退回 `--datadir` + `--port`；两样都没有就不启动 —— 空起的 mysqld 必然失败，
 *   不如直接把「缺配置文件」说清楚。
 * - Redis：有配置文件就让它读配置（`dir ./` 之类按工作目录解析，所以 cwd 必须是程序目录）；
 *   没有配置时按本机常见开发参数显式起：只监听 127.0.0.1，数据落在程序目录。
 */
export function serviceStartCommand(service: EnvServiceLike): ServiceStartCommand | null {
  const executable = service.executable?.trim()
  if (!executable)
    return null

  const cwd = service.workDir?.trim() || dirOf(executable) || null

  if (service.id === 'mysql') {
    const config = service.configPath?.trim()
    if (config) {
      return {
        program: executable,
        args: [`--defaults-file=${config}`],
        cwd,
      }
    }
    const dataDir = service.dataDir?.trim()
    if (dataDir) {
      return {
        program: executable,
        args: [`--datadir=${dataDir}`, `--port=${service.port}`],
        cwd,
      }
    }
    return null
  }

  if (service.id === 'redis') {
    const config = service.configPath?.trim()
    if (config) {
      return {
        program: executable,
        args: [config],
        cwd,
      }
    }
    const dataDir = service.dataDir?.trim() || cwd
    if (!dataDir)
      return null
    return {
      program: executable,
      args: [
        '--port',
        String(service.port),
        '--bind',
        '127.0.0.1',
        '--dir',
        dataDir,
        '--save',
        '900',
        '1',
        '--save',
        '300',
        '10',
      ],
      cwd,
    }
  }

  return null
}

/**
 * 优雅停止用的命令行（交给 `runDetached`）。
 *
 * 优先让服务自己的 CLI 收尾：Redis 走 `redis-cli shutdown`，MySQL 走 `mysqladmin shutdown`。
 * CLI 不存在 / 需要密码 / 配置禁用命令时会失败，调用方会退回「按端口结束进程树」。
 * 返回 null 表示连可执行文件都没有，只能走端口兜底。
 */
export function serviceStopCommand(service: EnvServiceLike): string | null {
  const executable = service.executable?.trim()
  if (!executable)
    return null
  const dir = dirOf(executable)
  if (!dir)
    return null

  if (service.id === 'mysql') {
    const cli = joinPath(dir, 'mysqladmin.exe')
    return `${quote(cli)} --protocol=tcp --connect-timeout=3 -h 127.0.0.1 -P ${service.port} shutdown`
  }

  if (service.id === 'redis') {
    const cli = joinPath(dir, 'redis-cli.exe')
    return `${quote(cli)} -h 127.0.0.1 -p ${service.port} shutdown`
  }

  return null
}

/** 运行时长：秒 → 「2 小时 18 分」；没有值就是一条横线 */
export function formatUptime(seconds: number | null | undefined): string {
  if (seconds === null || seconds === undefined || !Number.isFinite(seconds) || seconds < 0)
    return '—'

  const total = Math.floor(seconds)
  if (total < 60)
    return `${total} 秒`

  const minutes = Math.floor(total / 60)
  if (minutes < 60)
    return `${minutes} 分钟`

  const hours = Math.floor(minutes / 60)
  if (hours < 24) {
    const rest = minutes % 60
    return rest > 0
      ? `${hours} 小时 ${rest} 分`
      : `${hours} 小时`
  }

  const days = Math.floor(hours / 24)
  const restHours = hours % 24
  return restHours > 0
    ? `${days} 天 ${restHours} 小时`
    : `${days} 天`
}

/** 连接数：没有值就是横线；0 也要如实显示 */
export function formatConnections(count: number | null | undefined): string {
  return typeof count === 'number' && Number.isFinite(count) && count >= 0
    ? String(Math.floor(count))
    : '—'
}
