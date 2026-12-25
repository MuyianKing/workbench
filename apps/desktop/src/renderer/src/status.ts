import type { ProjectStatus, TerminalKind } from '@/types'
import { creditExpiry, creditExpiryDate, soonestExpiry } from '@workbench/usage'
import { formatTimestamp } from '@/format'

/**
 * 卡片左侧状态竖线的档位：五档名字共享 `--st-*` 那四种颜色。
 *
 * `run`（运行中）与 `warn`（告警）都是琥珀色，区别只在前者有流动高光、后者静止；
 * app 没有独立的 warn 令牌，要第五种真颜色得先动 tokens.css 的全局设计系统。
 */
export type CardTone = 'idle' | 'run' | 'ok' | 'warn' | 'fail'

/**
 * 项目状态 → 文案与色带的唯一映射。
 *
 * 这份表原先在 ProjectCard / RecentPanel / ProjectDrawer / TerminalPanel 各抄了一遍，
 * 新增一个状态要改四处，漏一处就会出现「卡片说打包中、抽屉说空闲」这类不一致。
 * tone 对应全局样式里的 `--st-<tone>` 变量。
 *
 * `success` 的文案在这里是最中性的那份（命令跑完了），「打包成功」要由 statusLabel 按
 * 命令类型补上 —— 直接取这张表的 label 只会得到「已结束」，不会把启动说成打包。
 */
export const STATUS_META: Record<ProjectStatus, { label: string, tone: CardTone }> = {
  idle: { label: '空闲', tone: 'idle' },
  installing: { label: '安装中', tone: 'run' },
  running: { label: '运行中', tone: 'run' },
  building: { label: '打包中', tone: 'run' },
  success: { label: '已结束', tone: 'ok' },
  failed: { label: '执行失败', tone: 'fail' },
}

/**
 * 状态文案。
 *
 * 只有**打包**正常退出才叫「打包成功」。启动命令退出码 0 只说明那条命令自己跑完了 ——
 * 它可能是个起完服务就退出的包装脚本，所以启动场景会再按端口复核（见 stores/projects.ts
 * 的 verifyStartResult）：端口在监听就接管成「运行中」，一段时间内一直空闲才落成「启动失败」。
 * 没有端口线索时仍按中性的「已结束」走。`kind` 缺省时按中性文案走（老运行态、外部探测出来的
 * 运行态都没有它）。
 */
export function statusLabel(status: ProjectStatus, kind?: TerminalKind): string {
  if (status === 'success' && kind === 'build')
    return '打包成功'
  if (status === 'failed' && kind === 'start')
    return '启动失败'
  return STATUS_META[status].label
}

export function statusTone(status: ProjectStatus): CardTone {
  return STATUS_META[status].tone
}

/** 文案 + 色带。色带只看状态（绿=正常退出），文案还要看是哪类命令 */
export function statusMeta(status: ProjectStatus, kind?: TerminalKind): { label: string, tone: CardTone } {
  return {
    label: statusLabel(status, kind),
    tone: STATUS_META[status].tone,
  }
}

/** 忙碌（安装 / 打包）时卡片与抽屉都不允许再次触发命令 */
export function isBusyStatus(status: ProjectStatus): boolean {
  return status === 'installing' || status === 'building'
}

/**
 * 「命令」卡片的状态文案。
 *
 * 状态机与项目共用，但一条命令只有「在跑 / 没跑 / 退出了」这三种结果，
 * 用项目那套说法（空闲、打包成功）都不贴切，所以单独给一份文案；色带仍取 STATUS_META。
 */
export function commandStatusLabel(status: ProjectStatus): string {
  if (status === 'running')
    return '运行中'
  if (status === 'failed')
    return '已退出'
  return '未运行'
}

// ---------- 网关账号池 ----------
//
// 账号卡的状态机、余额条、临期提示收在这一份，供网关页统一取用；
// 账号自己的字段（组织名 / 套餐 / 备注）留在卡上，进来的只有状态机真正要读的那几样。

/** 网关账号共有的形状（`GatewayAccount` 满足） */
export interface PoolAccountShape {
  enabled: boolean
  ready: boolean
  authFailed: boolean
  quotaExhausted: boolean
  quotaResetsAt: number | null
  modelQuotas: { model: string, resetsAt: number }[]
}

/** 积分快照共有的形状（余额条只看这两个数） */
export interface PoolCreditsShape {
  remain: number
  size: number
}

/** 余额数字：整数直写，带零头给两位（统计卡 / 临期提示同一套） */
export function poolBalanceText(value: number): string {
  return Number.isInteger(value)
    ? String(value)
    : value.toFixed(2)
}

/** 余额条的宽度（0..100） */
export function poolRemainPercent(credits: PoolCreditsShape): number {
  if (credits.size <= 0)
    return 0
  return Math.min(100, Math.max(0, (credits.remain / credits.size) * 100))
}

/** 余额条的底色：≥50% 绿、20–50% 琥珀、<20% 红；总量未知时不上色 */
export function poolMeterTone(credits: PoolCreditsShape): string {
  if (credits.size <= 0)
    return ''
  const percent = credits.remain / credits.size * 100
  if (percent < 20)
    return 'is-fail'
  if (percent < 50)
    return 'is-warn'
  return 'is-ok'
}

/** 整号的额度标记（余额 / 积分用完）：这个号暂时整个不可用 */
export function poolQuotaActive(account: PoolAccountShape): boolean {
  return account.enabled && account.ready && account.quotaExhausted
}

/**
 * 按模型的额度标记（上游按模型限流）：只挡这几个模型，号本身还能用别的模型。
 * 与整号标记分开 —— 拿它去算「可用 / 额度用完」会让一个还能用的号被算成下线。
 */
export function poolModelQuotaActive(account: PoolAccountShape): boolean {
  return account.enabled && account.ready && account.modelQuotas.length > 0
}

/** 状态标签：停用 → 鉴权失败 / 待续期 / 待登录 → 额度用完 → 部分模型用完 → 可用 */
export function poolStatusText(account: PoolAccountShape, options: { readyLabel: string }): string {
  if (!account.enabled)
    return '已停用'
  if (account.authFailed)
    return '鉴权失败'
  if (!account.ready)
    return options.readyLabel
  if (poolQuotaActive(account))
    return '额度用完'
  return poolModelQuotaActive(account)
    ? '部分模型用完'
    : '可用'
}

/** 卡面状态色：只表达状态，不做装饰 */
export function poolStatusTone(account: PoolAccountShape): string {
  if (!account.enabled || account.authFailed)
    return 'is-fail'
  if (!account.ready)
    return 'is-muted'
  return poolQuotaActive(account) || poolModelQuotaActive(account)
    ? 'is-warn'
    : 'is-ok'
}

/** 额度恢复提示：`text` 是卡面那行小字，`lines` 是悬停展开的全部恢复模型（每行一个） */
export interface PoolQuotaHint {
  text: string
  lines: string[]
}

/** 额度用完时状态下面那行小字：整号只写恢复时间，按模型的写「模型 + 时间」，还有别的模型就用个数收尾；悬停时列出所有模型 */
export function poolQuotaHint(account: PoolAccountShape): PoolQuotaHint {
  if (!account.enabled || !account.ready)
    return { text: '', lines: [] }
  if (account.authFailed) {
    const text = '点「查余额」或「刷新积分」续期后恢复'
    return {
      text,
      lines: [text],
    }
  }
  if (poolQuotaActive(account)) {
    const text = account.quotaResetsAt
      ? `${formatTimestamp(account.quotaResetsAt * 1000)} 恢复`
      : ''
    return {
      text,
      lines: text
        ? [text]
        : [],
    }
  }
  if (!account.modelQuotas.length)
    return { text: '', lines: [] }
  const lines = account.modelQuotas.map(item => `${item.model} ${formatTimestamp(item.resetsAt * 1000)} 恢复`)
  const [head, ...rest] = lines
  return {
    text: rest.length
      ? `${head}（共 ${lines.length} 个模型）`
      : head,
    lines,
  }
}

/** 临期提示读的快照形状 */
export interface PoolExpirySnapshot {
  packages: { name: string, remain: number, expiresAt: number | null, noExpiry?: boolean, available?: boolean }[]
  /** TBuddy 的企业额度标记（到期文案变成「周期结束回满」） */
  enterprise?: boolean
}

/**
 * 账号卡行尾那枚临期天数：取还花得出去、到期最近的那个包。
 *
 * 卡上只答一个问题 —— 这个号该先花哪一批；逐包的到期在弹层里。
 * 无期限 / 到期未知 / 已过期 / 已花光都不占位（与弹层那些灰档同一口径：不催动作）。
 * 天数按 UTC+8 自然日（`creditExpiry`），所以和弹层里同一个包的标签一致。
 * 每次都按当前时刻重算，不读快照里的 `earliestExpiring` —— 后者是查询那一刻算的。
 */
export function poolExpiryHint(
  snapshot: PoolExpirySnapshot | undefined,
): { text: string, title: string } | null {
  if (!snapshot)
    return null
  const now = Math.floor(Date.now() / 1000)
  const packs = snapshot.packages
    .map(item => ({ ...item, noExpiry: item.expiresAt === null }))
  const pack = soonestExpiry(packs, now)
  if (!pack || pack.expiresAt === null)
    return null
  const verdict = creditExpiry(pack, now, {
    enterprise: Boolean(snapshot.enterprise),
  })
  const days = verdict.days ?? 0
  return {
    text: verdict.tier === 'today'
      ? '今日到期'
      : `${days} 天后到期`,
    title: `最早到期：${pack.name} 还剩 ${poolBalanceText(pack.remain)}，${creditExpiryDate(pack.expiresAt)} 作废`,
  }
}
