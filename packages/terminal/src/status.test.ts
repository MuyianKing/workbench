import { describe, expect, it } from 'vitest'
import { describeHolder, RUNNING_STATUS } from './status'

describe('运行状态常量', () => {
  // 这是「哪些状态算在途」的口径，被渲染层用来决定终端按钮/项目卡是否显示停止、是否重连。
  // 精确钉住这三档：原先用 toContain/not.toContain，多塞一个在途状态也照样全绿。
  it('在途状态恰好是 running / installing / building 三档，不含终态', () => {
    expect([...RUNNING_STATUS]).toEqual(['running', 'installing', 'building'])
  })
})

describe('端口占用者的说明', () => {
  it('有进程名给「名字（PID n）」，没有就只给 PID', () => {
    expect(describeHolder({ pid: 4242, processName: 'node.exe' })).toBe('node.exe（PID 4242）')
    expect(describeHolder({ pid: 4242 })).toBe('PID 4242')
    expect(describeHolder({})).toBe('PID 未知')
  })
})
