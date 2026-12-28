import type { FileSearchHit, FileSearchQuerySpec, FileSearchStatus, Result } from '@/types'
import { guard, invoke } from './bridge'
import * as events from './events'
/**
 * 文件搜索的适配层：全部经 Rust 命令，不在此处读写索引库。
 *
 * 独立搜索窗与主窗口共用这同一份契约（`window.workbench`）：搜索窗不装 store、不 initState，
 * 打开 / 定位 / 复制路径 / 配置都走主窗口的 RPC 代理（见 quick-panel-client.ts 同一套模式），
 * 主窗口是唯一写者，不会两个 WebView 抢写同一份数据文件。
 */

export const fileSearchApi = {
  searchStart: (): Promise<Result<null>> =>
    guard(invoke<null>('search_start'), '启动文件索引失败'),

  getSearchStatus: (): Promise<Result<FileSearchStatus>> =>
    guard(invoke<FileSearchStatus>('get_search_status'), '读取索引状态失败'),

  onSearchStatus: (fn: (status: FileSearchStatus) => void): (() => void) =>
    events.subscribe('searchStatus', fn),

  searchRebuild: (): Promise<Result<null>> =>
    guard(invoke<null>('search_rebuild'), '重建索引失败'),

  searchConfigure: (excludes: string[], includeHidden: boolean): Promise<Result<null>> =>
    guard(invoke<null>('search_configure', { excludes, includeHidden }), '更新索引配置失败'),

  fileSearchQuery: (spec: FileSearchQuerySpec): Promise<Result<FileSearchHit[]>> =>
    guard(invoke<FileSearchHit[]>('file_search_query', { input: spec }), '搜索文件失败'),

  fileSearchOpen: (path: string): Promise<Result<null>> =>
    guard(invoke<null>('file_search_open', { path }), '打开文件失败'),

  fileSearchReveal: (path: string): Promise<Result<null>> =>
    guard(invoke<null>('file_search_reveal', { path }), '定位文件失败'),

  fileSearchCopyPath: (path: string): Promise<Result<null>> =>
    guard(invoke<null>('file_search_copy_path', { path }), '复制路径失败'),

  searchWindowShow: (): Promise<Result<null>> =>
    guard(invoke<null>('search_window_show'), '呼出搜索窗失败'),

  searchWindowHide: (): Promise<Result<null>> =>
    guard(invoke<null>('search_window_hide'), '收起搜索窗失败'),

  onSearchWindowShow: (fn: () => void): (() => void) =>
    events.subscribe('searchWindowShow', fn),
}
