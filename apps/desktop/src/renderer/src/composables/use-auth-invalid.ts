/**
 * OAuth 凭据失效的检测与弹窗状态。
 *
 * 触发时机：启动后查一次，以及任意同步失败后再查一次（Rust 侧只在续期被平台明确拒绝时
 * 记失效标记，网络抖动不会误报）。弹过一次后同一组平台不再重复打扰；重新登录成功或退出登录后
 * 标记由 Rust 清掉，check() 看到空列表即收起弹窗。
 */
import type { AuthProvider } from '@/types'
import { AUTH_PROVIDER_LABELS, isAuthProvider } from '@workbench/auth'
import { ref } from 'vue'
import { useAuthStore } from '@/stores/auth'

const providers = ref<AuthProvider[]>([])
const open = ref(false)
const checking = ref(false)
const loggingIn = ref<AuthProvider | null>(null)
/** 已经弹过、且用户选择「稍后」的那一组，避免同一轮失效反复打扰 */
let dismissedKey = ''

function keyOf(list: AuthProvider[]): string {
  return [...list].sort().join(',')
}

export function useAuthInvalid() {
  /** 问一次 Rust：有没有被平台明确拒绝刷新的凭据 */
  async function check(): Promise<void> {
    if (checking.value)
      return
    checking.value = true
    try {
      const result = await window.workbench.authInvalidCredentials()
      const list = (result.ok && result.data?.providers
        ? result.data.providers
        : [])
        .filter(isAuthProvider)
      providers.value = list
      if (!list.length) {
        open.value = false
        dismissedKey = ''
        return
      }
      const key = keyOf(list)
      if (key !== dismissedKey && !loggingIn.value)
        open.value = true
    }
    finally {
      checking.value = false
    }
  }

  /** 用户点「去重新登录」：直接走账号登录流程，成功后清掉失效标记 */
  async function relogin(provider: AuthProvider): Promise<void> {
    if (loggingIn.value)
      return
    loggingIn.value = provider
    try {
      const auth = useAuthStore()
      await auth.login(provider)
      await check()
      // 登录成功（或用户取消）后这一轮先收起，避免立刻又弹一遍
      if (!providers.value.includes(provider)) {
        open.value = false
        dismissedKey = ''
      }
    }
    finally {
      loggingIn.value = null
    }
  }

  /** 「稍后」：收起但保留 dismissedKey，本轮不再弹 */
  function dismiss(): void {
    dismissedKey = keyOf(providers.value)
    open.value = false
  }

  return {
    providers,
    open,
    loggingIn,
    check,
    relogin,
    dismiss,
    label: (provider: AuthProvider) => AUTH_PROVIDER_LABELS[provider],
  }
}
