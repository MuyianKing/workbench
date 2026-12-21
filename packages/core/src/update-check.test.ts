import { describe, expect, it } from 'vitest'
import { shouldSilentUpdateCheck, UPDATE_CHECK_INTERVAL_MS, updatePercent } from './update-check'

describe('shouldSilentUpdateCheck', () => {
  const now = 1_800_000_000_000

  it('从没检查过（0）要检查', () => {
    expect(shouldSilentUpdateCheck(0, now)).toBe(true)
  })

  it('非法值与负数按没查过处理', () => {
    expect(shouldSilentUpdateCheck(Number.NaN, now)).toBe(true)
    expect(shouldSilentUpdateCheck(Number.POSITIVE_INFINITY, now)).toBe(true)
    expect(shouldSilentUpdateCheck(-1, now)).toBe(true)
  })

  it('一天内不重复检查，满一天再检查', () => {
    expect(shouldSilentUpdateCheck(now - 1000, now)).toBe(false)
    expect(shouldSilentUpdateCheck(now - UPDATE_CHECK_INTERVAL_MS + 1, now)).toBe(false)
    expect(shouldSilentUpdateCheck(now - UPDATE_CHECK_INTERVAL_MS, now)).toBe(true)
  })

  it('时钟往回拨时按未到间隔处理', () => {
    expect(shouldSilentUpdateCheck(now + 60_000, now)).toBe(false)
  })
})

describe('updatePercent', () => {
  it('总大小未知时回 null', () => {
    expect(updatePercent(100, null)).toBeNull()
    expect(updatePercent(100, 0)).toBeNull()
    expect(updatePercent(100, Number.NaN)).toBeNull()
  })

  it('正常换算并取整', () => {
    expect(updatePercent(0, 1000)).toBe(0)
    expect(updatePercent(1, 3)).toBe(33)
    expect(updatePercent(2, 3)).toBe(67)
    expect(updatePercent(1000, 1000)).toBe(100)
  })

  it('超出或非法的已下载字节数被收在 0~100', () => {
    expect(updatePercent(-10, 1000)).toBe(0)
    expect(updatePercent(Number.NaN, 1000)).toBe(0)
    expect(updatePercent(2000, 1000)).toBe(100)
  })
})
