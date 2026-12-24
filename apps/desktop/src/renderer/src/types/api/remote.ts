/**
 * `window.workbench` 上的一组通道：远程协助（本机 ID / 验证码 / 连接他人）。
 * 实现见 `workbench/remote.ts`；控制端画面窗口走独立页面 `remote-viewer.html`，不经过这组通道。
 */

import type { Result } from '@workbench/core'
import type { RemoteDevice, RemoteState } from '../contract.generated'

export interface RemoteChannel {
  /** 当前远程协助状态（设备 ID / 在线 / 允许被控 / 验证码 / 活动会话） */
  getRemoteState: () => Promise<Result<RemoteState>>
  /** 后台状态变化推送（完整状态） */
  onRemoteState: (fn: (state: RemoteState) => void) => () => void
  /** 主界面提示（viewer 窗口结束后的提示等） */
  onRemoteToast: (fn: (payload: { text: string }) => void) => () => void
  /** 允许他人远程协助（关闭会立即断开所有被控会话） */
  setRemoteAllow: (allow: boolean) => Promise<Result<null>>
  /** 验证方式：temp / fixed / both */
  setRemoteVerifyMode: (mode: string) => Promise<Result<null>>
  refreshRemoteTempCode: () => Promise<Result<null>>
  setRemoteFixedPassword: (pw: string) => Promise<Result<null>>
  /** 改设置（deviceName / serverUrl / defaultQuality / requireConfirm / refreshAfterSession） */
  setRemoteSettings: (partial: Record<string, unknown>) => Promise<Result<null>>
  /** 发起连接（打开控制端窗口）；ID 须为 9 位数字 */
  connectRemote: (targetId: string) => Promise<Result<null>>
  /** 历史设备（含在线状态与是否保存了固定密码） */
  getRemoteDevices: () => Promise<Result<RemoteDevice[]>>
  /** 修改历史设备的备注名（空串清空，显示回退到设备自己的名字） */
  setRemoteDeviceRemark: (id: string, remark: string) => Promise<Result<null>>
  /** 从最近连接里删除一台历史设备 */
  removeRemoteDevice: (id: string) => Promise<Result<null>>
  /** 复制文本到系统剪贴板（复制分享文字 / 设备 ID） */
  copyRemoteText: (text: string) => Promise<Result<null>>
}
