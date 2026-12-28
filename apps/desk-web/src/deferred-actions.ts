/**
 * 工具栏动作事件的动态绑定：收起态按钮没有事件；展开后也要等下一次 pointerdown 才绑上，
 * 这样展开把手那一下触摸随后合成的 click 落到首按钮上时，它还没有任何处理器。
 */

export interface DeferredActions {
  /** 展开后调用：下一次 pointerdown 时才绑定动作事件 */
  arm: () => void
  /** 收起 / 离开流式时调用：解绑并撤销待绑定 */
  disarm: () => void
}

export function createDeferredActions(bind: () => void, unbind: () => void): DeferredActions {
  let bound = false
  let pending = false
  const attach = (): void => {
    pending = false
    if (bound)
      return
    bound = true
    bind()
  }
  const onNextPointerDown = (): void => {
    window.removeEventListener('pointerdown', onNextPointerDown, true)
    attach()
  }
  return {
    arm() {
      if (bound || pending)
        return
      pending = true
      window.addEventListener('pointerdown', onNextPointerDown, true)
    },
    disarm() {
      window.removeEventListener('pointerdown', onNextPointerDown, true)
      pending = false
      if (bound) {
        bound = false
        unbind()
      }
    },
  }
}
