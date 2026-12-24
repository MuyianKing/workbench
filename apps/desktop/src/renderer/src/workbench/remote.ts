import type { Result } from '@workbench/core'
import type { RemoteDevice, RemoteHostFileEvent, RemotePickedFile, RemoteState } from '@/types'
import { guard, invoke, listen } from './bridge'

/**
 * 远程协助的通道适配：Rust 侧是 `remote_*` 命令（会话状态机、信令、被控端管线都在
 * `apps/desktop/src-tauri/src/remote.rs` 与 `crates/ppdesk-*`）。
 */

export function getState(): Promise<Result<RemoteState>> {
  return guard(invoke<RemoteState>('remote_get_state'), '读取远程协助状态失败')
}

export function setAllow(allow: boolean): Promise<Result<null>> {
  return guard(invoke<void>('remote_set_allow_remote', { v: allow }).then(() => null), '设置允许远程协助失败')
}

export function setVerifyMode(mode: string): Promise<Result<null>> {
  return guard(invoke<void>('remote_set_verify_mode', { mode }).then(() => null), '设置验证方式失败')
}

export function refreshTempCode(): Promise<Result<null>> {
  return guard(invoke<void>('remote_refresh_temp_code').then(() => null), '刷新验证码失败')
}

export function setFixedPassword(pw: string): Promise<Result<null>> {
  return guard(invoke<void>('remote_set_fixed_password', { pw }).then(() => null), '设置固定密码失败')
}

export function setSettings(partial: Record<string, unknown>): Promise<Result<null>> {
  return guard(invoke<void>('remote_set_settings', { partial }).then(() => null), '保存远程协助设置失败')
}

export function connect(targetId: string): Promise<Result<null>> {
  return guard(invoke<void>('remote_connect', { target: targetId }).then(() => null), '发起远程连接失败')
}

export async function getDevices(): Promise<Result<RemoteDevice[]>> {
  return guard(invoke<RemoteDevice[]>('remote_get_devices'), '读取历史设备失败')
}

export function copyText(text: string): Promise<Result<null>> {
  return guard(invoke<void>('remote_copy_text', { text }).then(() => null), '复制失败')
}

export function onState(fn: (state: RemoteState) => void): () => void {
  return listen<RemoteState>('remote:state', fn)
}

export function onToast(fn: (payload: { text: string }) => void): () => void {
  return listen<{ text: string }>('remote:toast', fn)
}

export function onHostFiles(fn: (ev: RemoteHostFileEvent) => void): () => void {
  return listen<RemoteHostFileEvent>('remote:host-files', fn)
}

export function pickFilesForHost(connId: string): Promise<Result<RemotePickedFile[]>> {
  return guard(invoke<RemotePickedFile[]>('remote_host_pick_files', { connId }), '选择文件失败')
}

export function cancelHostFile(connId: string, id: string): Promise<Result<null>> {
  return guard(invoke<void>('remote_host_cancel_file', { connId, id }).then(() => null), '取消传输失败')
}

export const remoteApi = {
  getRemoteState: () => getState(),
  onRemoteState: (fn: (state: RemoteState) => void) => onState(fn),
  onRemoteToast: (fn: (payload: { text: string }) => void) => onToast(fn),
  onRemoteHostFiles: (fn: (ev: RemoteHostFileEvent) => void) => onHostFiles(fn),
  setRemoteAllow: (allow: boolean) => setAllow(allow),
  setRemoteVerifyMode: (mode: string) => setVerifyMode(mode),
  refreshRemoteTempCode: () => refreshTempCode(),
  setRemoteFixedPassword: (pw: string) => setFixedPassword(pw),
  setRemoteSettings: (partial: Record<string, unknown>) => setSettings(partial),
  connectRemote: (targetId: string) => connect(targetId),
  getRemoteDevices: () => getDevices(),
  copyRemoteText: (text: string) => copyText(text),
  pickFilesForRemoteHost: (connId: string) => pickFilesForHost(connId),
  cancelRemoteHostFile: (connId: string, id: string) => cancelHostFile(connId, id),
}
