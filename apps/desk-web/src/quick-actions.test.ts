/**
 * `sendHostAction` 的序列与白名单：只发已认证会话的 `signal.data.kind = host-action`，
 * 不放行未知动作、也不在未激活时发消息。
 *
 * 用最小桩直接驱动 `RemoteSession.prototype.sendHostAction`，连 WebSocket 都不用起。
 */
import { describe, expect, it, vi } from 'vitest'
import { RemoteSession } from './session'

function sessionWithState(state: string): { raw: ReturnType<typeof vi.fn>, call: (action: string) => boolean } {
  const raw = vi.fn(() => true)
  const s = Object.create(RemoteSession.prototype) as Record<string, unknown>
  s.connId = 'conn-1'
  s.state = state
  s.sendRaw = raw
  return {
    raw,
    call: (action: string) => (s.sendHostAction as (a: string) => boolean)(action),
  }
}

describe('手机端快捷指令', () => {
  it('只放行白名单动作，按已认证会话的 signal 通道发出', () => {
    const { raw, call } = sessionWithState('active')
    expect(call('privacy')).toBe(true)
    expect(call('shutdown')).toBe(true)
    expect(raw).toHaveBeenCalledTimes(2)
    expect(raw).toHaveBeenNthCalledWith(1, {
      type: 'signal',
      connId: 'conn-1',
      data: { kind: 'host-action', action: 'privacy' },
    })
    expect(raw).toHaveBeenNthCalledWith(2, {
      type: 'signal',
      connId: 'conn-1',
      data: { kind: 'host-action', action: 'shutdown' },
    })
  })

  it('未知动作与未认证会话一律不发', () => {
    const active = sessionWithState('active')
    expect(active.call('reboot')).toBe(false)
    expect(active.call('')).toBe(false)
    expect(active.raw).not.toHaveBeenCalled()

    const connecting = sessionWithState('auth')
    expect(connecting.call('privacy')).toBe(false)
    expect(connecting.raw).not.toHaveBeenCalled()
  })
})
