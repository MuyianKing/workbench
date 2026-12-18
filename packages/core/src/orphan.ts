/**
 * 残留进程清理：应用被强杀（或更新安装时被杀）后，下次启动靠落盘记录找出上次留下的子进程。
 *
 * 开发服务（`start` 类；没有类别字段的老记录也算）不一律收掉：进程还活着、项目记着的端口还在听，
 * 就说明它仍在服务，保留进程并丢掉记录，交给界面的端口探测认成「外部运行中」—— 更新重启后项目不至于被停掉。
 * 其余类别（打包 / 安装 / 自定义命令 / 命令卡片）以及端口已经空了的开发服务照旧清掉。
 *
 * 这里的逻辑是纯的 + IO 注入（`ReapDeps`），与 [scanner.ts](scanner.ts) 同一套路：
 * 生产注入走 Rust 命令的实现，测试注入假实现，于是判断规则能被直接测到
 * ——「PID 被复用」这类安全性判断恰恰是最该有测试的地方。
 */
/**
 * 正在运行的子进程记录（落盘）。
 * 应用被强杀后，下次启动靠它找出残留的子进程，按 [reapOrphanSessions] 的规则清理或接管。
 */
export interface ActiveSession {
  projectId: string
  pid: number
  command: string
  cwd: string
  startedAt: number
  /**
   * 会话类别（与渲染层的 `TerminalKind` 同源）。只有 `start`（开发服务）交给端口探测接管；
   * 老数据文件里没有这个字段，按「可能是开发服务」处理（见 `adoptable`）。
   */
  kind?: string
  /** 派生它的应用进程 PID；这个进程还活着就说明会话有主，不能当残留处理 */
  ownerPid: number
  /**
   * 宿主应用进程的创建时间（毫秒，Unix 纪元）。
   * 光有 ownerPid 不够：PID 会被复用，一个复用了旧 PID 的新进程会让这条记录
   * 被误判成「有主」而被永远保留，残留进程也就永远清不掉。缺失时按「认不出宿主」处理。
   */
  ownerCreatedAt?: number
  /**
   * 子进程的创建时间（毫秒，Unix 纪元）。
   * 残留清理靠它确认「这个 PID 还是不是当初那个进程」—— PID 会被系统复用，
   * 只按 PID 杀有可能杀到一个毫不相干的新进程。老数据文件里没有这个字段，
   * 缺失时一律跳过（宁可漏清，不可杀错）。
   */
  processCreatedAt?: number
}

/**
 * 记一条会话记录：**同一个 PID 只保留最新一条**。
 *
 * PID 会被系统复用，同一条记录重复堆叠会让「上次残留」被处理多次；
 * 抽成纯函数是为了这条规则能被直接测到。
 * 传 undefined（老数据文件没有这个字段）也当空列表处理。
 */
export function withSessionRecorded(
  sessions: ActiveSession[] | undefined,
  entry: ActiveSession,
): ActiveSession[] {
  const rest = (sessions ?? []).filter(item => item.pid !== entry.pid)
  return [...rest, entry]
}

/** 摘掉某个 PID 的记录（进程正常结束时调用） */
export function withoutSession(
  sessions: ActiveSession[] | undefined,
  pid: number,
): ActiveSession[] {
  return (sessions ?? []).filter(item => item.pid !== pid)
}

export interface ReapDeps {
  /** 进程创建时间（毫秒，Unix 纪元）；进程已退出或打不开时返回 null */
  createdAt: (pid: number) => Promise<number | null>
  /** 按进程树结束 */
  killTree: (pid: number) => Promise<void>
  /** 会话所属项目当前记着的监听端口（没有记录时返回 undefined） */
  projectPort: (projectId: string) => number | undefined
  /** 端口上还有没有人在听 */
  portInUse: (port: number) => Promise<boolean>
}

export interface ReapResult {
  killed: number
  /** 判定为「有主」而被保留的会话，调用方要写回去，别把它们丢了 */
  kept: ActiveSession[]
  /** 保留下来、交给端口探测接管的开发服务数（记录已丢弃，进程仍在跑） */
  adopted: number
  notes: string[]
}

/**
 * 能交给端口探测接管的类别：开发服务。
 * 老记录没有类别字段时也按可接管处理 —— 接管只是「不动进程」，弄错也只是留下一个残留
 * （下次启动按端口仍然可见、可停止），比升级后的第一次启动把它误杀更符合预期。
 */
function adoptable(kind: string | undefined): boolean {
  return kind === undefined || kind === 'start'
}

/**
 * 判断这个 PID 还是不是记录里的那个子进程。
 *
 * 用创建时间而不是命令行：PID 被系统复用后创建时间必然不同，而命令行有可能碰巧相似。
 * 记录里没有这个字段（老数据文件）或进程已经问不到，一律当作「认不出来」——
 * 清理残留宁可漏掉几个，也不能杀错进程。
 */
export function isSameProcess(
  session: Pick<ActiveSession, 'processCreatedAt'>,
  actualCreatedAt: number | null,
): boolean {
  if (actualCreatedAt === null)
    return false
  if (typeof session.processCreatedAt !== 'number')
    return false
  return session.processCreatedAt === actualCreatedAt
}

/**
 * 宿主应用进程是不是还是当初那个。
 *
 * 必须连创建时间一起比：只判 PID 存不存在的话，一个复用了旧 PID 的新进程
 * 会让这条记录被当成「有主」而永远保留 —— 残留进程也就永远清不掉（踩过）。
 * 老数据文件没有这个字段时按「认不出宿主」处理：接着去核子进程的创建时间，
 * 那个也认不出就跳过，不会误杀。
 */
export function isSameOwner(
  session: Pick<ActiveSession, 'ownerCreatedAt'>,
  actualCreatedAt: number | null,
): boolean {
  if (actualCreatedAt === null)
    return false
  if (typeof session.ownerCreatedAt !== 'number')
    return false
  return session.ownerCreatedAt === actualCreatedAt
}

/** 启动时调用：处理上次残留的子进程，返回仍有效的会话记录与处理说明 */
export async function reapOrphanSessions(
  sessions: ActiveSession[] | undefined,
  deps: ReapDeps,
): Promise<ReapResult> {
  const notes: string[] = []
  const kept: ActiveSession[] = []
  let adopted = 0

  const list = Array.isArray(sessions)
    ? sessions.filter(Boolean)
    : []
  if (list.length === 0) {
    return {
      killed: 0,
      kept: [],
      adopted: 0,
      notes,
    }
  }

  let killed = 0
  for (const session of list) {
    // 记录它的应用进程还在跑：这不是残留，别碰，也别把记录丢掉。
    // 这里要连身份一起核（见 isSameOwner），否则 PID 被复用时会把它误判成有主。
    if (session.ownerPid > 0) {
      const ownerCreated = await deps.createdAt(session.ownerPid)
      if (isSameOwner(session, ownerCreated)) {
        kept.push(session)
        continue
      }
    }

    const created = await deps.createdAt(session.pid)
    // 进程早没了，记录一并丢弃
    if (created === null)
      continue

    if (!isSameProcess(session, created)) {
      notes.push(`PID ${session.pid} 的创建时间与记录不符，已跳过（可能被系统复用）`)
      continue
    }

    // 开发服务的进程活过了这次退出（更新安装只杀应用本身，子进程会留下来）：
    // 项目记着的端口还在听，说明它仍在服务。保留进程、丢掉记录，界面按端口探测
    // 把它认成「外部运行中」——停止仍可按端口结束。端口已经空了就照常清掉。
    // 记着的端口 / 类别 / 当时的监听结果一起写进 note：真出现「在跑的项目被关」时，
    // 能看出当时是没端口、端口探测没听，还是类别不可接管，才好接着查端口记录为什么丢了。
    const port = adoptable(session.kind)
      ? deps.projectPort(session.projectId)
      : undefined
    const listening = port === undefined
      ? false
      : await deps.portInUse(port)
    if (listening) {
      adopted += 1
      notes.push(
        `上次的进程 PID ${session.pid} 仍在监听端口 ${port}，已保留并交给端口探测接管（${session.command}）`,
      )
      continue
    }

    try {
      await deps.killTree(session.pid)
      killed += 1
      notes.push(
        `已结束上次残留的进程 PID ${session.pid}（${session.command}；类别 ${session.kind ?? '老记录无'}，端口 ${port ?? '未记录'}${port === undefined
          ? ''
          : ' 未在听'}）`,
      )
    }
    catch (error) {
      notes.push(
        `结束残留进程 PID ${session.pid} 失败：${error instanceof Error
          ? error.message
          : String(error)}`,
      )
    }
  }

  return { killed, kept, adopted, notes }
}
