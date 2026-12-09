import type { Result } from '@workbench/core'

import type { ProxyAccess, ProxyPreset, ProxyProvider, ProxyStatus } from '@/types'
import { fail, ok } from '@workbench/core'
import { errorText, invoke } from './bridge'

export type { ProxyAccess, ProxyPreset, ProxyProvider, ProxyStatus } from '@/types'

/**
 * 通用网关（OpenAI 兼容上游反代）的适配层。
 *
 * 只做命令名对齐与失败收敛：业务规则全在 Rust 侧。密钥只写凭据管理器，
 * 这一层不回读，也不在渲染层里存明文。
 */

async function call<T>(command: string, args: Record<string, unknown>, fallback: string): Promise<Result<T>> {
  try {
    return ok(await invoke<T>(command, args))
  }
  catch (error) {
    return fail(errorText(error, fallback))
  }
}

export function proxyStatus(): Promise<Result<ProxyStatus>> {
  return call('wb_proxy_status', {}, '读取通用网关状态失败')
}

export function proxyStart(port: number): Promise<Result<number>> {
  return call('wb_proxy_start', { port }, '启动通用网关失败')
}

export function proxyStop(): Promise<Result<null>> {
  return call('wb_proxy_stop', {}, '停止通用网关失败')
}

export function proxyAutoStartSet(enabled: boolean): Promise<Result<null>> {
  return call('wb_proxy_auto_start_set', { enabled }, '保存随程序启动失败')
}

export function proxyAccess(): Promise<Result<ProxyAccess>> {
  return call('wb_proxy_access', {}, '读取接入信息失败')
}

export function proxyRotateKey(): Promise<Result<string>> {
  return call('wb_proxy_rotate_key', {}, '更换密钥失败')
}

export function proxyProviders(): Promise<Result<ProxyProvider[]>> {
  return call('wb_proxy_providers', {}, '读取服务列表失败')
}

export function proxyProviderAdd(name: string, label: string, baseUrl: string, apiFormat: string): Promise<Result<ProxyProvider[]>> {
  return call('wb_proxy_provider_add', { name, label, baseUrl, apiFormat }, '添加服务失败')
}

export function proxyProviderRemove(name: string): Promise<Result<ProxyProvider[]>> {
  return call('wb_proxy_provider_remove', { name }, '删除服务失败')
}

export function proxyProviderSetEnabled(name: string, enabled: boolean): Promise<Result<ProxyProvider[]>> {
  return call('wb_proxy_provider_set_enabled', { name, enabled }, '修改服务失败')
}

export function proxyKeySet(name: string, secret: string): Promise<Result<null>> {
  return call('wb_proxy_key_set', { name, secret }, '保存 API Key 失败')
}

export function proxyKeyClear(name: string): Promise<Result<null>> {
  return call('wb_proxy_key_clear', { name }, '清除 API Key 失败')
}

export function proxyModelsRefresh(name: string): Promise<Result<string[]>> {
  return call('wb_proxy_models_refresh', { name }, '获取模型列表失败')
}

export function proxyPresets(): Promise<Result<ProxyPreset[]>> {
  return call('wb_proxy_presets', {}, '读取预设失败')
}

export const proxyApi = {
  proxyStatus,
  proxyStart,
  proxyStop,
  proxyAutoStartSet,
  proxyAccess,
  proxyRotateKey,
  proxyProviders,
  proxyProviderAdd,
  proxyProviderRemove,
  proxyProviderSetEnabled,
  proxyKeySet,
  proxyKeyClear,
  proxyModelsRefresh,
  proxyPresets,
}
