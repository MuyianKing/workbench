/**
 * 悬浮球与宿主之间的线上格式（IPC 契约）。
 *
 * 这里只放「跨进程传的东西」，纯逻辑在 meter.ts。Rust 侧对应的定义在
 * `apps/desktop/src-tauri/src/net.rs`（NetCounters）与 `ball.rs`（BallSide / BallContext）。
 */

/** 球贴在屏幕哪一侧 */
export type BallSide = 'left' | 'right'

/** 卡片里球靠左还是靠右（另一边是程序排行） */
export type BallAnchor = 'left' | 'right'

/** 渲染层推给宿主的三种形态（`ball_present`） */
export type BallPresent = 'tucked' | 'open' | 'card'

/**
 * 球窗口问「我现在是什么状态」（`ball_context` / `ball_present` 的返回）。
 *
 * 画哪一副样子由窗口尺寸决定，而那件事由 Rust 设 —— 渲染层据此决定画哪一副。
 * `side` 为空就是**浮在桌面上**：那时球永远是整颗球，鼠标移开也不收起
 * （收起是「贴边」的形态，见 float-ball.md）。
 */
export interface BallContext {
  side: BallSide | null
  /** 窗口上沿的 y（物理像素） */
  y: number
  /** 整颗球（而不是贴边的竖条） */
  open: boolean
  /** 鼠标悬停展开的排行卡片（卡片态下 `open` 一定为真） */
  card: boolean
  /** 卡片里球贴着哪一侧：`left` 时球在左、排行在右，反之亦然 */
  anchor: BallAnchor
}

/**
 * 一次采样的原始计数（`net_counters` 的原样返回）。
 *
 * **速率不在这里**：Rust 只报累计字节，速率 / 单位 / 平滑全在 meter.ts 算
 * （后端只做「取原始数据」，业务语义留在适配层）。
 */
export interface NetCounters {
  /** 累计收到的字节数（所有计入的网卡之和） */
  inOctets: number
  /** 累计发出的字节数 */
  outOctets: number
  /** 接收链路速率合计（bit/s）。0 = 取不到，量程就不按链路封顶 */
  downLink: number
  /** 发送链路速率合计（bit/s）。0 = 取不到，同上 */
  upLink: number
  /** 计入了多少张网卡 */
  interfaces: number
}

/**
 * 一个进程自采样开始以来的累计字节数（`net_process_usage` 的原样返回）。
 *
 * 来源是 ETW 的内核网络事件（TCP + UDP，含 IPv6），**速率不在这里**：
 * 与 `NetCounters` 同一条口径，两次累计数相减在 process.ts 里算。
 */
export interface ProcessCounters {
  pid: number
  /** 映像文件名（不带目录）；取不到时是空串（进程已退出 / 问不到） */
  name: string
  /** 累计收到的字节数 */
  inOctets: number
  /** 累计发出的字节数 */
  outOctets: number
}

/**
 * 程序排行的可用状态。
 *
 * `need-privilege`：ETW 会话没开起来 —— `Microsoft-Windows-Kernel-Network` 只有管理员能开
 * （应用清单是 `requireAdministrator`；开发态 / 便携 exe 不带清单时可能走到这一档）。
 * 界面据此提示，而不是把「没有数据」画成「没有流量」。
 */
export type ProcessUsageState = 'ok' | 'starting' | 'need-privilege' | 'failed'

/** `net_process_usage` 的回答 */
export interface ProcessUsage {
  state: ProcessUsageState
  processes: ProcessCounters[]
}
