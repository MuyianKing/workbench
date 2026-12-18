import type { NoteSyncOutcome } from '@/stores/notes'
import { useNotesStore } from '@/stores/notes'

/**
 * 笔记页的**同步生命周期**：只拉 / 推的时机、停笔计时器、以及跨触发点的防重入。
 *
 * 为什么从 NotesView 抽出来：这些逻辑与画法无关，却被四个触发点共用（进页面、切走页面、
 * 窗口聚焦、停笔 30 秒），散在组件里很容易各写一套、漏掉防重入或计时器清理。它只管
 * 「什么时候跑、跑之前先把编辑器手上那份交出去」，业务语义（合并 / 提交 / 推送）仍在
 * notes store 与 Rust。
 *
 * 两条硬次序（改之前先读 docs/modules/notes.md 的「笔记同步」与「自动同步」）：
 *  - 推之前 `flushAll()` + `waitForWrites()`，且 `needPush` 在等落盘**之后**才判；
 *  - 拉取**不**在这里静默换正文 —— 远端改过的打开篇由上层 `pullActiveFromDisk` 统一按
 *    「编辑器 vs 磁盘」判定，避免把正在写的内容直接冲掉。
 *
 * 编辑器由上层持有（只有组件拿得到 `editorRef`），所以 flush / reload 以回调注入，
 * 这一层不碰组件、不弹窗。上层的 onActivated / onWindowFocus 负责把 runPull 与
 * pullActiveFromDisk 串起来（两者都会动编辑器与 store.active，不能并发）。
 */
export interface NotesSyncEditor {
  /** 把防抖里未交出去的正文交出去 */
  flushAll: () => void
  /** 同步回来后把新正文塞回编辑器 */
  reloadFromProps: () => void
}

export function useNotesSync(editor: NotesSyncEditor) {
  const store = useNotesStore()

  /** 停笔多久推一次：正文写盘 600ms 防抖之上、拉取时机之外 */
  const AUTO_PUSH_IDLE_MS = 30_000
  let idleTimer: number | null = null
  /** 同步在途：进页面 / 切页 / 聚焦 / 停笔之间防重入（与 store.syncing 叠一层） */
  let autoSyncing = false

  /** 只有本地有未推改动才跑完整闭环；手动按钮传 force。失败原因在 store.syncError */
  async function runPush(force = false): Promise<NoteSyncOutcome | null> {
    if (autoSyncing || store.syncing || !store.root)
      return null
    autoSyncing = true
    try {
      await store.probeRepo()
      if (!store.canSync)
        return null
      editor.flushAll()
      await store.waitForWrites()
      // 等落盘之后再判：flushAll 交出去的那份此时已把 needPush 置位
      if (!force && !store.needPush)
        return null
      const outcome = await store.syncNotes()
      if (outcome?.activeChanged)
        editor.reloadFromProps()
      return outcome
    }
    finally {
      autoSyncing = false
    }
  }

  /** 只拉（进页面 / 聚焦）：note_pull 不提交、不推本机改动 */
  async function runPull(): Promise<void> {
    if (autoSyncing || store.syncing || !store.root)
      return
    autoSyncing = true
    try {
      await store.probeRepo()
      if (!store.canSync)
        return
      await store.pullNotes()
    }
    finally {
      autoSyncing = false
    }
  }

  /** 写盘落地 / 结构改动后调：最后一次之后再过 30 秒推一次 */
  function scheduleAutoSync(): void {
    if (idleTimer !== null)
      window.clearTimeout(idleTimer)
    idleTimer = window.setTimeout(() => {
      idleTimer = null
      void runPush()
    }, AUTO_PUSH_IDLE_MS)
  }

  /** 切页 / 卸载：清掉挂着的计时器（那一次同步由切页钩子立即补上） */
  function cancelAutoSync(): void {
    if (idleTimer !== null) {
      window.clearTimeout(idleTimer)
      idleTimer = null
    }
  }

  /**
   * 素材迁移这类也要占用同一把锁的活：检查在途标志、上锁、跑完释放。
   * 返回 null 表示当时有别的同步在跑，调用方应当整个跳过。
   */
  async function runExclusive<T>(task: () => Promise<T>): Promise<T | null> {
    if (autoSyncing || store.syncing)
      return null
    autoSyncing = true
    try {
      return await task()
    }
    finally {
      autoSyncing = false
    }
  }

  return {
    runPull,
    runPush,
    scheduleAutoSync,
    cancelAutoSync,
    runExclusive,
  }
}
