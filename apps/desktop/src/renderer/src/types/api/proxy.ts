/**
 * `window.workbench` 上的一组通道：通用网关（OpenAI 兼容上游反代）。
 * 实现见 `workbench/proxy.ts`；这里只有形状。
 */

import type { Result } from '@workbench/core'
import type { ProxyAccess, ProxyPreset, ProxyProvider, ProxyStatus } from '../index'

export interface ProxyChannel {
  proxyStatus: () => Promise<Result<ProxyStatus>>

  proxyStart: (port: number) => Promise<Result<number>>

  proxyStop: () => Promise<Result<null>>

  /** 「随程序启动」：只改配置，下次应用启动时生效 */
  proxyAutoStartSet: (enabled: boolean) => Promise<Result<null>>

  /** 接入信息：地址、网关密钥、可用模型 id（上游没有就空表） */
  proxyAccess: () => Promise<Result<ProxyAccess>>

  proxyRotateKey: () => Promise<Result<string>>

  proxyProviders: () => Promise<Result<ProxyProvider[]>>

  proxyProviderAdd: (name: string, label: string, baseUrl: string, apiFormat: string) => Promise<Result<ProxyProvider[]>>

  proxyProviderRemove: (name: string) => Promise<Result<ProxyProvider[]>>

  proxyProviderSetEnabled: (name: string, enabled: boolean) => Promise<Result<ProxyProvider[]>>

  /** 密钥只写凭据管理器，界面读不回明文 */
  proxyKeySet: (name: string, secret: string) => Promise<Result<null>>

  proxyKeyClear: (name: string) => Promise<Result<null>>

  /** 从 `{baseUrl}/models` 拉一次目录并落盘 */
  proxyModelsRefresh: (name: string) => Promise<Result<string[]>>

  /** 厂商预设（DeepSeek / OpenCode Zen），地址与形态都没争议 */
  proxyPresets: () => Promise<Result<ProxyPreset[]>>
}
