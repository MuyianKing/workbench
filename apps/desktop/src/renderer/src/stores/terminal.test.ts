import type { ProcessStatusEvent } from '@/types'
import { terminalKey } from '@workbench/terminal'
import { createPinia, setActivePinia } from 'pinia'
import { beforeEach, describe, expect, it, vi } from 'vitest'

/**
 * 分项运行态：一个项目的启动 / 打包 / 安装各记各的，互不覆盖。
 *
 * 卡片与抽屉上每颗按钮按自己那一类查询状态；汇总状态只负责状态胶囊与筛选。
 * 这里只走事件入口（window.workbench.onStatus），不碰 DOM。
 */
vi.mock('@/notify', () => ({
  confirmAction: vi.fn(async () => true),
  notifyError: vi.fn(),
  notifyInfo: vi.fn(),
  notifySuccess: vi.fn(),
  notifyWarning: vi.fn(),
}))

let statusHandler: ((event: ProcessStatusEvent) => void) | null = null

beforeEach(() => {
  statusHandler = null
  const workbench = new Proxy<Record<string, unknown>>({
    onStatus: (fn: (event: ProcessStatusEvent) => void) => {
      statusHandler = fn
      return () => {}
    },
  }, {
    get: (target, key) => {
      if (key in target)
        return target[key as string]
      if (typeof key === 'string' && key.startsWith('on'))
        return () => () => {}
      return () => Promise.resolve({ ok: true, data: null })
    },
  })
  ;(globalThis as { window?: unknown }).window = {
    matchMedia: () => ({
      matches: false,
      addEventListener: () => {},
    }),
    workbench,
    addEventListener: () => {},
    setInterval: () => 1,
    clearInterval: () => {},
    setTimeout: globalThis.setTimeout,
    clearTimeout: globalThis.clearTimeout,
  }
  ;(globalThis as { document?: unknown }).document = {
    documentElement: {
      dataset: {},
      classList: {
        toggle: () => {},
      },
      style: {
        setProperty: () => {},
        removeProperty: () => {},
      },
    },
  }

  setActivePinia(createPinia())
})

// 桩必须在 import 之前就位，所以这里用动态导入
const { useTerminalStore } = await import('./terminal')

function emitStatus(
  projectId: string,
  lane: string,
  status: ProcessStatusEvent['status'],
  extra: Partial<ProcessStatusEvent> = {},
): void {
  statusHandler?.({
    projectId,
    terminal: terminalKey(projectId, lane),
    status,
    ...extra,
  })
}

describe('分项运行态', () => {
  it('启动与打包各记各的：打包中不盖掉运行中的 dev server', () => {
    const terminal = useTerminalStore()
    terminal.installListeners()
    emitStatus('p1', 'start', 'running', { startedAt: 100, port: 5173 })
    emitStatus('p1', 'build', 'building', { startedAt: 200 })

    expect(terminal.laneRuntimeOf('p1', 'start').status).toBe('running')
    expect(terminal.laneRuntimeOf('p1', 'start').port).toBe(5173)
    expect(terminal.laneRuntimeOf('p1', 'build').status).toBe('building')
    expect(terminal.runtimeOf('p1').status).toBe('running')
    expect(terminal.runtimeOf('p1').kind).toBe('start')
    expect(terminal.runtimeOf('p1').port).toBe(5173)
  })

  it('打包成功退出后 dev server 仍是运行中，汇总不会被改成打包成功', () => {
    const terminal = useTerminalStore()
    terminal.installListeners()
    emitStatus('p2', 'start', 'running', { startedAt: 100, port: 5173 })
    emitStatus('p2', 'build', 'building', { startedAt: 200 })
    emitStatus('p2', 'build', 'success', { durationMs: 500 })

    expect(terminal.laneRuntimeOf('p2', 'start').status).toBe('running')
    expect(terminal.laneRuntimeOf('p2', 'build').status).toBe('success')
    expect(terminal.runtimeOf('p2').status).toBe('running')
    expect(terminal.runtimeOf('p2').kind).toBe('start')
  })

  it('各自结束后互不影响：停打包只清打包那项，dev server 继续跑', () => {
    const terminal = useTerminalStore()
    terminal.installListeners()
    emitStatus('p3', 'start', 'running', { startedAt: 100, port: 5173 })
    emitStatus('p3', 'build', 'building', { startedAt: 200 })
    emitStatus('p3', 'build', 'idle')

    expect(terminal.laneRuntimeOf('p3', 'start').status).toBe('running')
    expect(terminal.laneRuntimeOf('p3', 'build').status).toBe('idle')
    expect(terminal.runtimeOf('p3').status).toBe('running')

    emitStatus('p3', 'start', 'idle')
    expect(terminal.laneRuntimeOf('p3', 'start').port).toBeUndefined()
    expect(terminal.runtimeOf('p3').status).toBe('idle')
  })

  it('打包成功是最后变化的那一项时汇总成打包成功', () => {
    const terminal = useTerminalStore()
    terminal.installListeners()
    emitStatus('p4', 'build', 'building', { startedAt: 100 })
    emitStatus('p4', 'build', 'success', { durationMs: 300 })

    expect(terminal.runtimeOf('p4').status).toBe('success')
    expect(terminal.runtimeOf('p4').kind).toBe('build')
  })

  it('自定义命令单独占一项，汇总按运行中展示但不影响启动 / 打包分项', () => {
    const terminal = useTerminalStore()
    terminal.installListeners()
    emitStatus('p5', 'custom:0', 'running', { startedAt: 100 })

    expect(terminal.laneRuntimeOf('p5', 'custom:0').status).toBe('running')
    expect(terminal.laneRuntimeOf('p5', 'start').status).toBe('idle')
    expect(terminal.laneRuntimeOf('p5', 'build').status).toBe('idle')
    expect(terminal.runtimeOf('p5').status).toBe('running')
    expect(terminal.runtimeOf('p5').kind).toBe('custom')
  })
})
