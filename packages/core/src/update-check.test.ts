import { describe, expect, it } from 'vitest'
import { compareVersions, isNewerVersion, updatePercent } from './update-check'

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

describe('compareVersions / isNewerVersion', () => {
  it('按主次修订比较大小，容忍 v 前缀与 +build', () => {
    expect(compareVersions('0.6.2', '0.6.1')).toBeGreaterThan(0)
    expect(compareVersions('v0.6.2+abc', '0.6.2')).toBe(0)
    expect(compareVersions('0.10.0', '0.9.9')).toBeGreaterThan(0)
    expect(compareVersions('1.0.0', '0.99.99')).toBeGreaterThan(0)
    expect(compareVersions('0.6.1', '0.6.2')).toBeLessThan(0)
  })

  it('预发布版本低于同号正式版', () => {
    expect(compareVersions('0.7.0-rc.1', '0.7.0')).toBeLessThan(0)
    expect(compareVersions('0.7.0-rc.2', '0.7.0-rc.1')).toBeGreaterThan(0)
    expect(compareVersions('0.7.0-1', '0.7.0-alpha')).toBeLessThan(0)
  })

  it('认不出的版本号回 null，isNewerVersion 按否处理', () => {
    expect(compareVersions('abc', '0.6.1')).toBeNull()
    expect(compareVersions('0.6', '0.6.1')).toBeNull()
    expect(isNewerVersion('abc', '0.6.1')).toBe(false)
    expect(isNewerVersion('0.6.2', '0.6.1')).toBe(true)
    expect(isNewerVersion('0.6.1', '0.6.1')).toBe(false)
  })
})
