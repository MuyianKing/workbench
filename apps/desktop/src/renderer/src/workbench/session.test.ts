import type { Project } from '@/types'
import { customRef } from '@workbench/core'
import { terminalKey } from '@workbench/terminal'
/**
 * 会话这一侧「停止到底停了哪一条」的判定。
 *
 * 一个项目可以同时挂着几条会话（dev server 在跑、又点了一次打包），卡片与抽屉上的启动 /
 * 打包 / 安装 / 自定义命令各自管自己的停止：给了 kind 就只停那一类，对不上宁可失败，
 * 也不能退回去把旁边还在跑的会话停掉。
 *
 * 跑在 node 环境里，没有 window，所以导入前先补一个最小的 Tauri 桥（写法同 state.test.ts）：
 * 这几条用例只需要 spawn_session 回一个 PID，其余通道一律 null。
 */
import { beforeAll, describe, expect, it } from 'vitest'

const calls: Array<{ command: string, args?: Record<string, unknown> }> = []

beforeAll(() => {
  ;(globalThis as { window?: unknown }).window = {
    __TAURI_INTERNALS__: {
      invoke: (command: string, args?: Record<string, unknown>): Promise<unknown> => {
        calls.push({ command, args })
        if (command === 'spawn_session')
          return Promise.resolve(4321)
        return Promise.resolve(null)
      },
    },
  }
})

// 桥必须在 import 之前就位，所以这里用动态导入
const session = await import('./session')

function makeProject(id: string): Project {
  return {
    id,
    name: 'blog',
    path: 'F:/projects/blog',
    packageManager: 'pnpm',
    detectedPackageManager: 'pnpm',
    framework: '',
    version: '',
    scripts: {
      serve: 'dev',
      build: ['build'],
      defaultBuild: 'build',
    },
    autoOpenExplorer: false,
    order: 0,
    createdAt: 0,
  }
}

/** 起一条 dev server 与一次打包，返回它们各自的终端键 */
async function runTwo(id: string): Promise<void> {
  const project = makeProject(id)
  expect((await session.startProject(project)).ok).toBe(true)
  expect((await session.buildProject(project, 'build')).ok).toBe(true)
}

describe('停止命中哪一条会话', () => {
  it('写着打包中就停打包：按 kind 命中打包那条', async () => {
    const id = 'p-build'
    await runTwo(id)
    calls.length = 0

    expect((await session.stopOwner(id, 'build')).ok).toBe(true)

    const stopped = calls.find(item => item.command === 'stop_session')
    expect(stopped?.args?.sessionId).toBe(terminalKey(id, 'build'))
  })

  it('写着运行中就停 dev server', async () => {
    const id = 'p-start'
    await runTwo(id)
    calls.length = 0

    expect((await session.stopOwner(id, 'start')).ok).toBe(true)

    const stopped = calls.find(item => item.command === 'stop_session')
    expect(stopped?.args?.sessionId).toBe(terminalKey(id, 'start'))
  })

  /** 每颗按钮只管自己那一类：kind 对不上时不误停别的会话 */
  it('kind 对不上时直接失败，不去停旁边在跑的会话', async () => {
    const id = 'p-fallback'
    await runTwo(id)
    calls.length = 0

    const result = await session.stopOwner(id, 'install')

    expect(result.ok).toBe(false)
    expect(calls.some(item => item.command === 'stop_session')).toBe(false)
  })

  it('没给 kind 时退回最先起的那条（兼容旧调用）', async () => {
    const id = 'p-nokind'
    await runTwo(id)
    calls.length = 0

    expect((await session.stopOwner(id)).ok).toBe(true)

    const stopped = calls.find(item => item.command === 'stop_session')
    expect(stopped?.args?.sessionId).toBe(terminalKey(id, 'start'))
  })

  it('一条都没跑时给的是那句提示，不去调后端', async () => {
    calls.length = 0

    const result = await session.stopOwner('p-none', 'build')

    expect(result.ok).toBe(false)
    expect(result.error).toBe('该项目当前没有在运行的命令')
    expect(calls.some(item => item.command === 'stop_session')).toBe(false)
  })
})

describe('自定义引用按原始命令行执行', () => {
  function customCommandProject(): Project {
    return {
      ...makeProject('p-raw'),
      nodeVersion: '20.0.0',
      scripts: {
        serve: customRef(0),
        build: [
          customRef(1),
        ],
        defaultBuild: customRef(1),
        custom: [
          { name: 'dev', command: 'cargo tauri dev' },
          { name: 'release', command: 'cargo build --release' },
        ],
      },
    }
  }

  it('启动：传原始命令行，不带 <pm> run，也不前置 nvm PATH', async () => {
    calls.length = 0
    expect((await session.startProject(customCommandProject())).ok).toBe(true)

    const spawn = calls.find(item => item.command === 'spawn_session')
    expect(spawn?.args?.line).toBe('cargo tauri dev')
    expect(spawn?.args?.pathPrepend).toBeNull()
  })

  it('打包：同样 raw line，脚本名分支仍拼 <pm> run', async () => {
    calls.length = 0
    expect((await session.buildProject(customCommandProject(), customRef(1))).ok).toBe(true)

    const spawn = calls.find(item => item.command === 'spawn_session')
    expect(spawn?.args?.line).toBe('cargo build --release')
    expect(spawn?.args?.pathPrepend).toBeNull()

    // 普通脚本名仍走原来的拼接，不被新逻辑影响
    calls.length = 0
    expect((await session.buildProject(makeProject('p-script'), 'build')).ok).toBe(true)
    expect(calls.find(item => item.command === 'spawn_session')?.args?.line).toBe('pnpm run build')
  })
})
