import { beforeEach, describe, expect, it, vi } from 'vitest'
import { useNotesStore } from '@/stores/notes'
import { useNotesSync } from './use-notes-sync'

vi.mock('@/stores/notes', () => ({
  useNotesStore: vi.fn(),
}))

/** 造一个假 store：方法都记调用顺序，needPush / canSync 可逐例设定 */
function fakeStore(overrides: Partial<Record<string, unknown>> = {}) {
  const order: string[] = []
  return {
    order,
    root: '/notes',
    syncing: false,
    canSync: true,
    needPush: true,
    probeRepo: vi.fn(async () => { order.push('probe') }),
    waitForWrites: vi.fn(async () => { order.push('wait') }),
    pullNotes: vi.fn(async () => { order.push('pull') }),
    syncNotes: vi.fn(async () => {
      order.push('sync')
      return {
        summary: { files: 1, received: 0 },
        activeChanged: false,
      }
    }),
    ...overrides,
  }
}

function editor() {
  const order: string[] = []
  return {
    order,
    flushAll: vi.fn(() => { order.push('flush') }),
    reloadFromProps: vi.fn(() => { order.push('reload') }),
  }
}

describe('useNotesSync', () => {
  beforeEach(() => {
    vi.useRealTimers()
  })

  it('推之前先 flush → wait，再判 needPush → sync，回来按 activeChanged 换正文', async () => {
    const store = fakeStore()
    const ed = editor()
    vi.mocked(useNotesStore).mockReturnValue(store as unknown as ReturnType<typeof useNotesStore>)

    const sync = useNotesSync(ed)
    const outcome = await sync.runPush()

    expect(outcome).not.toBeNull()
    expect(ed.order).toEqual(['flush'])
    expect(store.order).toEqual(['probe', 'wait', 'sync'])
  })

  it('needPush 为假时不推：仍然 flush → wait，但停在判定处', async () => {
    const store = fakeStore({ needPush: false })
    const ed = editor()
    vi.mocked(useNotesStore).mockReturnValue(store as unknown as ReturnType<typeof useNotesStore>)

    const sync = useNotesSync(ed)
    expect(await sync.runPush()).toBeNull()
    expect(store.order).toEqual(['probe', 'wait'])
    expect(store.syncNotes).not.toHaveBeenCalled()
  })

  it('force 时即使 needPush 为假也走完整闭环', async () => {
    const store = fakeStore({ needPush: false })
    vi.mocked(useNotesStore).mockReturnValue(store as unknown as ReturnType<typeof useNotesStore>)

    const sync = useNotesSync(editor())
    expect(await sync.runPush(true)).not.toBeNull()
    expect(store.syncNotes).toHaveBeenCalledOnce()
  })

  it('只拉：probe → pull，不 flush、不 sync', async () => {
    const store = fakeStore()
    const ed = editor()
    vi.mocked(useNotesStore).mockReturnValue(store as unknown as ReturnType<typeof useNotesStore>)

    const sync = useNotesSync(ed)
    await sync.runPull()

    expect(store.order).toEqual(['probe', 'pull'])
    expect(ed.order).toEqual([])
    expect(store.syncNotes).not.toHaveBeenCalled()
  })

  it('防重入：一轮在途时另一轮直接跳过', async () => {
    let release!: () => void
    const gate = new Promise<void>((resolve) => {
      release = resolve
    })
    const store = fakeStore()
    store.pullNotes = vi.fn(async () => {
      store.order.push('pull-start')
      await gate
      store.order.push('pull-end')
    })
    vi.mocked(useNotesStore).mockReturnValue(store as unknown as ReturnType<typeof useNotesStore>)

    const sync = useNotesSync(editor())
    const first = sync.runPull()
    const second = sync.runPull() // 第一轮还卡在 gate，这一轮应被 autoSyncing 挡掉
    release()
    await Promise.all([first, second])

    expect(store.order.filter(x => x === 'pull-start')).toHaveLength(1)
  })
})
