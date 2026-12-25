/**
 * 网页控制端的连接历史（入口页展示，点击直接连）。
 *
 * 只在 `localStorage` 里存设备 ID、对方主机名 / 平台与最后连接时间；连接成功（验证码通过）后由
 * viewer.js 调 `ED.rememberDevice` 写入，入口页按最后连接时间倒序展示。存储与解析都容错：
 * 隐私模式、禁用 localStorage 或旧数据损坏时退化成空列表，不影响手输设备 ID 连接。
 */

export interface ConnectionHistoryEntry {
  id: string
  name: string
  platform: string
  lastConnectedAt: number
}

export interface HistoryStorage {
  getItem: (key: string) => string | null
  setItem: (key: string, value: string) => void
  removeItem: (key: string) => void
}

export const HISTORY_STORAGE_KEY = 'desk-web.history'
const MAX_ENTRIES = 20

export function formatDeviceId(id: string): string {
  return id.replace(/\D/g, '').slice(0, 9).replace(/(\d{3})(?=\d)/g, '$1 ')
}

function storageOrNull(storage?: HistoryStorage): HistoryStorage | null {
  if (storage)
    return storage
  try {
    return globalThis.localStorage ?? null
  }
  catch {
    return null
  }
}

function readRaw(storage?: HistoryStorage): string {
  try {
    return storageOrNull(storage)?.getItem(HISTORY_STORAGE_KEY) ?? ''
  }
  catch {
    return ''
  }
}

function writeRaw(value: string, storage?: HistoryStorage): void {
  try {
    storageOrNull(storage)?.setItem(HISTORY_STORAGE_KEY, value)
  }
  catch {
    // 隐私模式或禁用 localStorage：忽略
  }
}

function validId(v: unknown): string {
  const digits = typeof v === 'string'
    ? v.replace(/\D/g, '')
    : ''
  return /^\d{9}$/.test(digits)
    ? digits
    : ''
}

function normalizeEntry(raw: unknown): ConnectionHistoryEntry | null {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw))
    return null
  const o = raw as Record<string, unknown>
  const id = validId(o.id)
  if (!id)
    return null
  const name = typeof o.name === 'string'
    ? o.name.trim().slice(0, 64)
    : ''
  const platform = typeof o.platform === 'string'
    ? o.platform.trim().slice(0, 16)
    : ''
  const ts = typeof o.lastConnectedAt === 'number' && Number.isFinite(o.lastConnectedAt) && o.lastConnectedAt > 0
    ? o.lastConnectedAt
    : 0
  return {
    id,
    name,
    platform,
    lastConnectedAt: ts,
  }
}

export function readConnectionHistory(storage?: HistoryStorage): ConnectionHistoryEntry[] {
  const raw = readRaw(storage)
  if (!raw)
    return []
  let parsed: unknown
  try {
    parsed = JSON.parse(raw)
  }
  catch {
    return []
  }
  if (!Array.isArray(parsed))
    return []
  const byId = new Map<string, ConnectionHistoryEntry>()
  for (const item of parsed) {
    const entry = normalizeEntry(item)
    if (!entry)
      continue
    const prev = byId.get(entry.id)
    if (!prev || entry.lastConnectedAt >= prev.lastConnectedAt)
      byId.set(entry.id, entry)
  }
  return Array.from(byId.values())
    .sort((a, b) => b.lastConnectedAt - a.lastConnectedAt)
    .slice(0, MAX_ENTRIES)
}

/** 写入一条连接成功的记录：按设备 ID 去重，最近连接的排最前，最多保留 MAX_ENTRIES 条 */
export function recordConnection(
  device: { id?: unknown, name?: unknown, platform?: unknown },
  now: number = Date.now(),
  storage?: HistoryStorage,
): ConnectionHistoryEntry[] {
  const id = validId(device.id)
  if (!id)
    return readConnectionHistory(storage)
  const list = readConnectionHistory(storage)
  const prev = list.find(e => e.id === id)
  const name = typeof device.name === 'string' && device.name.trim()
    ? device.name.trim().slice(0, 64)
    : (prev?.name ?? formatDeviceId(id))
  const platform = typeof device.platform === 'string' && device.platform.trim()
    ? device.platform.trim().slice(0, 16)
    : (prev?.platform ?? '')
  const next = [
    {
      id,
      name,
      platform,
      lastConnectedAt: now,
    },
    ...list.filter(e => e.id !== id),
  ].slice(0, MAX_ENTRIES)
  writeRaw(JSON.stringify(next), storage)
  return next
}

export function removeConnection(id: string, storage?: HistoryStorage): ConnectionHistoryEntry[] {
  const digits = validId(id)
  if (!digits)
    return readConnectionHistory(storage)
  const next = readConnectionHistory(storage).filter(e => e.id !== digits)
  writeRaw(JSON.stringify(next), storage)
  return next
}

export function clearConnectionHistory(storage?: HistoryStorage): void {
  try {
    storageOrNull(storage)?.removeItem(HISTORY_STORAGE_KEY)
  }
  catch {
    // ignore
  }
}
