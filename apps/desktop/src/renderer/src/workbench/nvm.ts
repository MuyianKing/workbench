import type { NodeCheckResult, NvmStatus, Result } from '@/types'
/**
 * nvm 相关：探测本身是 fs 活（扫目录、读 settings.txt、解析软链），所以放在 Rust；
 * 但「项目要求的版本是否被满足」用的是 `@workbench/core.ts` 里的纯函数 —— 那部分有现成测试。
 */
import { fail, ok, satisfiesNodeVersion } from '@workbench/core'
import { errorText, invoke } from './bridge'
import * as state from './state'

export function status(): Promise<NvmStatus> {
  return invoke<NvmStatus>('nvm_status')
}

/**
 * 全局切到某个已安装的 Node 版本，成功后重新探测一次把新状态带回去。
 *
 * Rust 侧重建 NVM_SYMLINK 软链（需管理员），影响所有新开的终端；debug 态会拿到明确错误。
 * 与 nrm 的 useRegistry 同款：失败值可能是被 reject 的字符串，不假设是 Error。
 */
export async function use(version: string): Promise<Result<NvmStatus>> {
  try {
    await invoke<null>('nvm_use', { version })
  }
  catch (error) {
    // Rust 的 Err(String) 是被 Tauri 直接 reject 的字符串，不是 Error —— 用 errorText 取原文
    return fail(errorText(error, '切换 Node 版本失败'))
  }
  try {
    return ok(await status())
  }
  catch (error) {
    return fail(errorText(error, '切换后重新探测失败'))
  }
}

/** 项目指定的 nvm 版本对应的安装目录；没指定或没装返回 null */
export async function nodeDirFor(version: string | undefined): Promise<string | null> {
  if (!version?.trim())
    return null
  try {
    return await invoke<string | null>('nvm_node_dir', { version })
  }
  catch (error) {
    // 不能静默吞掉：失败与「这个版本没装」都会得到 null，而前者会让命令带着错误的
    // Node 版本跑起来（与 probeVersion 同一条口径：至少留一句能在控制台查到的记录）
    console.warn('[workbench] 解析 nvm 版本目录失败', error)
    return null
  }
}

/**
 * 项目级 Node 版本校验（只提示、不阻断）。
 * 项目选定的 nvm 版本优先，否则看 nvm 软链当前指向的那个；都没有就如实报空，
 * 由 `satisfiesNodeVersion` 决定是否提示。
 *
 * **签名说不会失败，就得真不失败**：探测本身在 IPC 层面出问题时返回「不提示」
 * （ok: true）—— 「拿不到版本」与「版本不满足」是两件事，不该把前者吓成一次警告。
 */
export async function checkNodeVersion(projectId: string): Promise<NodeCheckResult> {
  const project = state.projects().find(item => item.id === projectId)
  const required = project?.nodeRequirement

  const selected = project?.nodeVersion?.trim()
  if (selected) {
    return {
      required,
      actual: selected,
      source: 'project',
      ok: satisfiesNodeVersion(required, selected),
    }
  }

  let actual = ''
  try {
    actual = (await status()).current ?? ''
  }
  catch (error) {
    console.warn('[workbench] 探测 nvm 失败', error)
    return {
      required,
      actual: '',
      source: 'system',
      ok: true,
    }
  }
  return {
    required,
    actual,
    source: 'system',
    ok: satisfiesNodeVersion(required, actual),
  }
}
