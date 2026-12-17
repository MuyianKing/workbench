import { describe, expect, it } from 'vitest'
import { setVideoStageHost, useVideoStageHost } from './use-video-stage'

describe('use-video-stage', () => {
  it('注册的宿主元素从读取方原样拿到', () => {
    // 钉的是 identity 不被 reactive 代理：实现用 shallowRef 正是为了这条，
    // 若哪天换成 ref，这里会红——传送目标必须是同一个 DOM 元素，不能是代理。
    const el = {} as HTMLElement
    setVideoStageHost(el)
    expect(useVideoStageHost().value).toBe(el)
  })

  it('置 null 表示宿主还没就位（视频页没挂载过）', () => {
    setVideoStageHost(null)
    expect(useVideoStageHost().value).toBeNull()
  })
})
