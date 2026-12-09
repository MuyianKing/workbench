/**
 * 通用网关（DeepSeek / OpenCode Zen 等 OpenAI 兼容上游）的通道载荷类型。
 *
 * 密钥只在凭据管理器里，这里只有「配没配」的布尔值，不回明文。
 * 与类型契约里的 TBuddy 网关（gateway.ts）分开，两者端口、密钥、数据文件都独立。
 */

import type { PresetView } from './contract.generated'

/** 厂商预设：Rust 侧带 `// @contract` 生成（PresetView），这里取一个域内名字 */
export type ProxyPreset = PresetView

export interface ProxyStatus {
  running: boolean
  port: number
  /** 未监听时为 null */
  baseUrl: string | null
  providers: number
  enabled: number
  autoStart: boolean
}

export interface ProxyProvider {
  name: string
  label: string
  baseUrl: string
  apiFormat: string
  enabled: boolean
  keySet: boolean
  models: string[]
}

export interface ProxyAccess {
  baseUrl: string
  apiKey: string
  models: string[]
}
