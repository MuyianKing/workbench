import type { EnvService, EnvSnapshot, PortCheckResult, Result } from '@/types'
import { fail } from '@workbench/core'
import { serviceStartCommand, serviceStopCommand } from '@workbench/environment'
import { guard, invoke } from './bridge'
import { abortDetached, runDetached } from './session'

/**
 * 环境页的适配层：扫描、启动、停止三个动作的编排。
 *
 * 命令怎么拼在 `@workbench/environment`（纯逻辑），这一层只负责：起进程、等端口、
 * 停不下来时按端口结束进程树、最后重扫一遍。**状态机留在这里**：端口没通就不算启动成功，
 * 子进程退出码为 0 也不代表服务起来了（MySQL 也可能起来就退）。
 */

const START_TIMEOUT_MS = 20_000
const STOP_GRACE_MS = 8_000
const PORT_FREE_TIMEOUT_MS = 10_000
const POLL_INTERVAL_MS = 300

/** 等端口进 / 出监听；探测本身失败不算「到了」，继续等下一次 */
async function waitForPort(port: number, inUse: boolean, timeoutMs: number): Promise<boolean> {
  const deadline = Date.now() + timeoutMs
  while (Date.now() < deadline) {
    try {
      const check = await invoke<PortCheckResult>('check_port', { port })
      if (check.inUse === inUse)
        return true
    }
    catch {
      // 端口探测失败：可能是一次短暂的权限 / 地址错误，下一轮再问
    }
    await new Promise(resolve => setTimeout(resolve, POLL_INTERVAL_MS))
  }
  return false
}

export function scanEnvironment(): Promise<Result<EnvSnapshot>> {
  return guard(invoke<EnvSnapshot>('env_scan'), '检测本机环境失败')
}

export function setEnvironmentServiceExecutable(
  id: string,
  path: string,
): Promise<Result<EnvSnapshot>> {
  return guard(
    invoke<EnvSnapshot>('env_set_service_executable', { id, path }),
    '设置服务程序失败',
  )
}

/**
 * 启动一个本地服务：先起脱离应用的进程，再等端口真的通了才回成功。
 *
 * `spawnDetached` 的返回值是子进程 pid —— 但 MySQL / Redis 都可能自己再拉子进程，
 * 所以判断依据只有端口，不是 pid。超时也把进程留着（可能只是冷启动慢），
 * 用户能再点一次停止，或者看卡片上的最终状态。
 */
export async function startEnvironmentService(service: EnvService): Promise<Result<EnvSnapshot>> {
  if (service.state === 'running')
    return scanEnvironment()

  // 卡片状态可能已经过时（服务被别的入口启动 / 停止）：起进程之前先问一次端口，
  // 端口已经有主就不再拉第二个实例，直接重扫把真实状态带回去。
  try {
    const current = await invoke<PortCheckResult>('check_port', { port: service.port })
    if (current.inUse)
      return scanEnvironment()
  }
  catch {
    // 探测失败不是「端口空着」的证明，但也不该拦住用户主动启动；交给后面的端口等待兜底
  }

  const command = serviceStartCommand(service)
  if (!command) {
    if (!service.executable)
      return fail(`没有找到 ${service.name} 的程序`)
    if (service.id === 'mysql' && !service.configPath && !service.dataDir)
      return fail('没有找到 MySQL 的 my.ini 或数据目录')
    return fail(`没有足够的配置启动 ${service.name}`)
  }

  try {
    await invoke<number>('env_spawn_detached', {
      program: command.program,
      args: command.args,
      cwd: command.cwd,
    })
  }
  catch (error) {
    return fail(error instanceof Error
      ? error.message
      : String(error))
  }

  const started = await waitForPort(service.port, true, START_TIMEOUT_MS)
  if (!started)
    return fail(`${service.name} 启动超时，请查看日志或手动启动`)

  return scanEnvironment()
}

/**
 * 停止一个本地服务：先让服务自己的 CLI 收尾（Redis 的 shutdown / MySQL 的 mysqladmin），
 * 失败或超时才按端口结束整棵进程树。停完必须等端口真的空出来，不能只信命令退出码。
 */
export async function stopEnvironmentService(service: EnvService): Promise<Result<EnvSnapshot>> {
  if (service.state !== 'running' && typeof service.pid !== 'number')
    return scanEnvironment()

  const command = serviceStopCommand(service)
  if (command) {
    const sessionId = `env-stop:${service.id}:${Date.now()}`
    const timeout = new Promise<never>((_, reject) => {
      setTimeout(() => reject(new Error('停止超时')), STOP_GRACE_MS)
    })
    try {
      await Promise.race([
        runDetached(sessionId, command),
        timeout,
      ])
    }
    catch {
      void abortDetached(sessionId)
    }
  }

  if (await waitForPort(service.port, false, 3_000))
    return scanEnvironment()

  try {
    await invoke('kill_port_process', { port: service.port })
  }
  catch (error) {
    // 端口可能刚好自己空了：先看端口，再看这条错误
    if (await waitForPort(service.port, false, 1_000))
      return scanEnvironment()
    return fail(error instanceof Error
      ? error.message
      : String(error))
  }

  if (!(await waitForPort(service.port, false, PORT_FREE_TIMEOUT_MS)))
    return fail(`${service.name} 已发出停止命令，但端口 ${service.port} 仍被占用`)

  return scanEnvironment()
}

/** 暴露给 `window.workbench` 的两条只读 / 设置通道；启停是 store 直接调上面的函数 */
export const environmentApi = {
  scanEnvironment,
  setEnvironmentServiceExecutable,
}
