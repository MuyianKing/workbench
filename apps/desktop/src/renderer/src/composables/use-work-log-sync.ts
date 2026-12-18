import type { WorkLogSyncOutcome } from '@workbench/work-log'
import type { Result } from '@/types'
import { computed, ref } from 'vue'
import { useAuthStore } from '@/stores/auth'
import { useSettingsStore } from '@/stores/settings'
import { useWorkLogStore } from '@/stores/work-log'

/**
 * 工作页的多机同步节奏：就绪判定 + 排队合流 + 状态行文案。
 *
 * 为什么抽出来：同步不只挂在挂载 / 切页，增删改那几处也会各触发一轮，
 * 「跑着时再改就排队、这轮完了补一趟」这套排队逻辑散在组件里容易漏。它只管
 * 什么时候跑、跑完给界面留什么字；合并语义（后写胜出 / 墓碑）仍在 store 与
 * packages/work-log。
 *
 * 同步成功可能带回别人的分片、界面要跟着重算时间窗，所以 `onSynced` 回调
 * 由上层传入（组件拿 `now.value = Date.now()`），这一层不碰视图状态。
 */
export function useWorkLogSync(onSynced: () => void) {
  const auth = useAuthStore()
  const settings = useSettingsStore()
  const workLog = useWorkLogStore()

  /** 没登录 / 没填同步仓库时不跑：这一页不摆一颗按下去只会报错的按钮 */
  const syncReady = computed(() =>
    Boolean(auth.status?.account) && Boolean(settings.settings.tokenSyncRepo.trim()),
  )
  const syncing = ref(false)
  const syncFailed = ref(false)
  const syncNote = ref('')
  let queued = false

  async function syncNow(): Promise<void> {
    if (!syncReady.value)
      return
    if (syncing.value) {
      queued = true
      return
    }
    syncing.value = true
    try {
      do {
        queued = false
        const res: Result<WorkLogSyncOutcome> = await workLog.sync()
        if (!res.ok || !res.data) {
          syncFailed.value = true
          syncNote.value = res.error ?? '同步失败'
          break
        }
        const data = res.data
        if (!data.enabled)
          break
        // 远端条目并进来了：store 已换成合并后的那份，界面据此重算时间窗
        if (data.changed)
          onSynced()
        syncFailed.value = false
        syncNote.value = ''
      } while (queued)
    }
    catch (error) {
      syncFailed.value = true
      syncNote.value = error instanceof Error
        ? error.message
        : '同步失败'
    }
    finally {
      syncing.value = false
    }
  }

  return {
    syncReady,
    syncing,
    syncFailed,
    syncNote,
    syncNow,
  }
}
