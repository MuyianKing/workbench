import { describe, expect, it } from 'vitest'
import { resolveFillScreen } from './fill-screen'

describe('resolveFillScreen', () => {
  it('auto 只在横屏铺满，竖屏保持完整画面', () => {
    expect(resolveFillScreen('auto', true)).toBe(true)
    expect(resolveFillScreen('auto', false)).toBe(false)
  })

  it('显式 fill / fit 覆盖横竖屏判断', () => {
    expect(resolveFillScreen('fill', false)).toBe(true)
    expect(resolveFillScreen('fit', true)).toBe(false)
  })
})
