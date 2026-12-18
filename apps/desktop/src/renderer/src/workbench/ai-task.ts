/**
 * 一次性 AI 任务的窄接口：给知识库清洗这类「跑一轮、收进程」的调用方用。
 *
 * 为什么单独一层：`stores/kb.ts` 以前自己拼 `piLaunch` 的 program/args、拿
 * `aiSessionProcessId` 换算进程 id、再逐个调 `aiRun` / `aiSend` / `aiAbort` / `aiStop`。
 * 这些是 AI runtime 的内部形态（会话前缀、启动参数、RPC 确认帧），清洗不该知道 ——
 * AI 那边一改（比如进程 id 规则），KB 就跟着坏。这一层把这些细节收在一处，
 * 只对外露「按一段提示词跑一轮、拒绝确认、停掉、收进程」四个动作。
 *
 * 这层只做形状收敛与转发：编排顺序（清洗的上传硬前置、重建索引、回推）仍归 store，
 * 会话复用与日志路由仍归 AI 适配层（见 workbench/ai.ts）。不引入通用任务框架。
 */
import type { AiConfirm, AiLogLine, AiSkillRef } from '@workbench/ai'
import type { AiRunInput, Result } from '@/types'
import { confirmFrame, piLaunch } from '@workbench/ai'
import { aiAbort, aiRun, aiSend, aiSessionProcessId, aiStop } from './ai'

/** 一轮任务的回调：与 AI 适配层的 RunHandlers 对齐，但去掉 KB 用不到的 delta/usage */
export interface AiTaskHandlers {
  onLine: (line: AiLogLine) => void
  onConfirm: (confirm: AiConfirm) => void
  onExit: (code: number | null) => void
}

/** 跑一轮任务所需的配置：调用方只描述「怎么选模型」，不碰 program/args */
export interface AiTaskConfig {
  /** 工作目录（子进程 cwd） */
  dir: string
  /** 会话 id：独立 uuid，不进 AI 助手页的会话树 */
  sessionId: string
  /** 提示词全文（应用拼好） */
  prompt: string
  /** 内置 Pi 的入口（空串走全局退路） */
  cliPath: string | null
  /** 提供方名 / 模型 / 思考档位 */
  provider: string
  model: string
  thinking: string
  /** 这一轮启用的全局技能 */
  skills: AiSkillRef[]
}

/**
 * 跑一轮。内部把 sessionId 换成进程会话 id、把选择换成 program/args，再交给 `aiRun`。
 * 返回的 Result 与 AI 适配层一致（`ok` 里是进程 id，调用方不用读）。
 */
export function runAiTask(config: AiTaskConfig, handlers: AiTaskHandlers): Promise<Result<number>> {
  const launch = piLaunch(
    config.cliPath,
    { provider: config.provider, model: config.model, thinking: config.thinking },
    config.sessionId,
  )
  const input: AiRunInput = {
    sessionId: aiSessionProcessId(config.sessionId),
    dir: config.dir,
    prompt: config.prompt,
    images: [],
    program: launch.program,
    args: launch.args,
    provider: config.provider,
    // 一次性任务固定「完全访问」：探索目录要用只读命令，改动由提示词约束
    permission: 'full',
    skills: config.skills,
  }
  return aiRun(input, {
    onLine: handlers.onLine,
    onConfirm: handlers.onConfirm,
    onExit: handlers.onExit,
    // 一次性任务没有输入框，也没有用量收据：增量与消耗都不进界面
    onDelta: () => {},
    onUsage: () => {},
  })
}

/** 拒绝一条确认帧（一次性任务没人答问，不能让询问把流程吊死） */
export function rejectConfirm(sessionId: string, confirmId: string): Promise<Result<null>> {
  return aiSend(aiSessionProcessId(sessionId), confirmFrame(confirmId, false))
}

/** 停掉这一轮（Pi 自己的 abort，进程留着） */
export function abortTask(sessionId: string): Promise<Result<unknown>> {
  return aiAbort(aiSessionProcessId(sessionId))
}

/** 收掉会话的进程（按进程树杀） */
export function stopTask(sessionId: string): Promise<Result<null>> {
  return aiStop(aiSessionProcessId(sessionId))
}
