/**
 * `window.workbench` 上的一组通道：Everything 式文件搜索（见 docs/modules/file-search.md）。
 * 实现见 `workbench/file-search.ts`；独立搜索窗 `search.html` 经 RPC 代理共用这一组。
 */

import type { Result } from '@workbench/core'
import type { FileSearchHit, FileSearchStatus } from '../contract.generated'

/** 渲染层解析好的查询条件（语法见 @workbench/file-search 的 query.ts） */
export interface FileSearchQuerySpec {
  terms: string[]
  extensions: string[]
  path: string
  onlyFiles: boolean | null
  caseSensitive: boolean
  regex: boolean
  limit?: number
}

export interface FileSearchChannel {
  /** 启动后台 USN 索引（主窗口 initState 后调一次） */
  searchStart: () => Promise<Result<null>>
  /** 当前索引状态（同步内存快照） */
  getSearchStatus: () => Promise<Result<FileSearchStatus>>
  /** 索引状态变化推送（主窗口转发给搜索窗 / 设置页） */
  onSearchStatus: (fn: (status: FileSearchStatus) => void) => () => void
  /** 手动重建全盘索引 */
  searchRebuild: () => Promise<Result<null>>
  /** 更新排除目录与隐藏 / 系统文件开关，并触发重扫 */
  searchConfigure: (excludes: string[], includeHidden: boolean) => Promise<Result<null>>
  /** 输入即搜：按结构化条件查索引 */
  fileSearchQuery: (spec: FileSearchQuerySpec) => Promise<Result<FileSearchHit[]>>
  /** 用系统默认程序打开命中的文件 */
  fileSearchOpen: (path: string) => Promise<Result<null>>
  /** 在资源管理器里选中 / 定位 */
  fileSearchReveal: (path: string) => Promise<Result<null>>
  /** 复制完整路径到剪贴板 */
  fileSearchCopyPath: (path: string) => Promise<Result<null>>
  /** 呼出 / 收起独立搜索窗 */
  searchWindowShow: () => Promise<Result<null>>
  searchWindowHide: () => Promise<Result<null>>
  /** 搜索窗被呼出时通知前端清空输入框并聚焦 */
  onSearchWindowShow: (fn: () => void) => () => void
}
