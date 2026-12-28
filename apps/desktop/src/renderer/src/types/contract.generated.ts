// 由 apps/desktop/scripts/gen-rust-contract.mjs 从 Rust 的 `// @contract` 结构生成。
// 不要手改：改 Rust 那边的结构，然后跑 `pnpm run contract:gen`。

export interface AiRuntimeStatus {
  source: string
  cli: string
  pi: string
  node: string
  detail: string
  skillRoot: string
}

export interface AsrConfigState {
  ready: boolean
  error: string | null
}

export interface AuthInvalidWire {
  providers: string[]
}

export interface AuthStatusWire {
  configured: boolean
  redirectUri: string
  providers: string[]
  configError: string
}

export interface DeviceClaimState {
  id: string
  fresh: boolean
}

export interface DeviceShardsDeleted {
  deleted: number
  changed: boolean
  log: string
  paths: string[]
}

export interface EnvRuntime {
  id: string
  name: string
  version?: string | null
  executable?: string | null
  source?: string | null
  tool?: string | null
  toolLabel?: string | null
  tag?: string | null
  arch: string
  note?: string | null
}

export interface EnvService {
  id: string
  name: string
  port: number
  state: string
  pid?: number | null
  version?: string | null
  executable?: string | null
  configPath?: string | null
  dataDir?: string | null
  workDir?: string | null
  uptimeSecs?: number | null
  connections?: number | null
  note?: string | null
}

export interface EnvSnapshot {
  runtimes: EnvRuntime[]
  services: EnvService[]
  scannedAt: number
}

export interface FileSearchHit {
  name: string
  path: string
  isDir: boolean
}

export interface FileSearchStatus {
  phase: string
  indexed: number
  startedAt: number
  scanned: number
  currentVolume: string
  error: string
  volumes: FileSearchVolume[]
  excludes: string[]
  includeHidden: boolean
}

export interface FileSearchVolume {
  root: string
  status: string
  error: string
  nextUsn: number
}

export interface ImageMigrationResult {
  moved: number
  rewritten: number
  failed: number
  branch: string
  log: string
}

export interface NativeEvents {
  events: unknown[]
}

export interface NativeLatency {
  samples: unknown[]
}

export interface NativeStats {
  items: unknown[]
}

export interface NoteRepoStateWire {
  isRepo: boolean
  origin: string
  branch: string
}

export interface NrmRegistry {
  name: string
  url: string
  current: boolean
}

export interface NrmStatus {
  available: boolean
  version?: string | null
  current?: string | null
  registries: NrmRegistry[]
  error?: string | null
}

export interface NvmStatus {
  available: boolean
  root?: string | null
  symlink?: string | null
  current?: string | null
  versions: string[]
  error?: string | null
}

export interface PortCheckResult {
  port: number
  inUse: boolean
  pid?: number | null
  processName?: string | null
}

export interface ProjectGitBranches {
  branches: string[]
  current: string
}

export interface ProjectGitPull {
  branch: string
  received: boolean
}

export interface RemoteClipItem {
  name: string
  size: number
}

export interface RemoteClipPrepare {
  bid: string
  kind: string
  items: RemoteClipItem[]
  skipped?: number | null
}

export interface RemoteClipProbe {
  seq: number
  kind: string
}

export interface RemoteDevice {
  id: string
  name: string
  platform: string
  remark: string
  favorite: boolean
  lastConnectedAt: number
  savedPassword: boolean
  online: boolean | null
}

export interface RemoteDropResult {
  files: RemotePickedFile[]
  dirs: number
}

export interface RemotePickedFile {
  id: string
  name: string
  size: number
}

export interface RemoteSessionInfo {
  connId: string
  role: string
  peerId: string
  peerName: string
  startedAt: number
}

export interface RemoteState {
  deviceId: string | null
  deviceName: string
  online: boolean
  serverUrl: string
  serverInsecure: boolean
  serverSecure: boolean
  serverError: string | null
  allowRemote: boolean
  verifyMode: string
  tempCode: string
  hasFixedPassword: boolean
  refreshAfterSession: boolean
  requireConfirm: boolean
  defaultQuality: string
  activeSessions: RemoteSessionInfo[]
  hostLockedUntil: number
  version: string
}

export interface RemoteViewerSession {
  connId: string
  peerId: string
  peerName: string
  peerRemark: string
  peerPlatform: string
  iceServers: unknown[]
  relayFull: boolean
  defaultQuality: string
}

export interface RepoGitFile {
  text: string
  binary: boolean
  tooLarge: boolean
  lossy: boolean
  truncated: boolean
}

export interface TokenDevice {
  id: string
  name: string
}

export interface UpdateProgress {
  downloaded: number
  total: number | null
}

export interface UpdateRelease {
  version: string
  currentVersion: string
  body: string | null
}
