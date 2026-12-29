//! 文件搜索（Everything 式全盘文件名索引）：NTFS USN 日志 + SQLite FTS5。
//!
//! ## 为什么这样做
//!
//! - 不依赖外部 Everything / es.exe（AGENTS.md 第 1 节：唯一预装外部程序是 git）；
//! - 不新增 crate：`windows-sys` 已含 Win32 USN API，`rusqlite`（bundled SQLite 3.55 带 FTS5）
//!   与 `regex` 已在编译图里；
//! - 首次建库用 `FSCTL_ENUM_USN_DATA` 一次遍历每个 NTFS 卷的 MFT 记录（毫秒~秒级），
//!   之后后台线程每 2 秒 `FSCTL_READ_USN_JOURNAL` 增量消费变更（新建 / 重命名 / 删除），
//!   查询走 SQLite FTS5 trigram 索引，输入即出结果；
//! - 索引只有文件名与路径，不读文件内容；全在本机、不联网。
//!
//! ## 数据边界
//!
//! - 索引库落在数据目录 `file-search.sqlite`（`paths::data_dir()`，安装版 / 开发版各一份）；
//! - 配置（排除目录、隐藏/系统文件开关、历史、收藏）落 `workbench-data.json` 的 `fileSearch`
//!   字段，由渲染层收敛，Rust 只透传 `Value`；
//! - 独立搜索窗 `search` 是独立 WebView 上下文，只装适配层、不装 store，数据读写全部经
//!   `window.workbench` / 主窗口 RPC，主窗口仍是唯一写者。
//!
//! ## 约束
//!
//! - USN 仅覆盖 NTFS 卷；非 NTFS（exFAT / FAT32 / 网络盘）会记在卷状态里如实告知，
//!   不谎称「全盘已索引」；
//! - 发布态应用以管理员运行，USN 查询可正常打开卷；普通权限下 `FSCTL_QUERY_USN_JOURNAL`
//!   失败时也如实上报错误，不静默当成空盘；
//! - 建库与增量同步都在后台线程，任何 IPC 命令都不阻塞主线程（挂起看门狗 5s 红线）。

use regex::Regex;
use rusqlite::functions::FunctionFlags;
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::ffi::{c_void, OsString};
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager, WebviewUrl};
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, GENERIC_READ, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, GetDriveTypeW, GetLogicalDriveStringsW, FILE_ATTRIBUTE_DIRECTORY,
    FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_SYSTEM, FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_DELETE,
    FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Ioctl::{
    FSCTL_ENUM_USN_DATA, FSCTL_QUERY_USN_JOURNAL, FSCTL_READ_USN_JOURNAL,
    MFT_ENUM_DATA_V0, READ_USN_JOURNAL_DATA_V0, USN_JOURNAL_DATA_V0,
    USN_REASON_FILE_DELETE, USN_REASON_RENAME_NEW_NAME,
};
use windows_sys::Win32::System::WindowsProgramming::DRIVE_FIXED;

/// 独立搜索窗的 label（capabilities/search.json 按它放行）
pub const LABEL: &str = "search";
const PAGE: &str = "search.html";

/// 索引状态变化推送给主窗口 / 搜索窗的事件名
pub const EVENT_STATUS: &str = "file-search:status";

/// 增量同步轮询间隔。
const TICK_MS: u64 = 2000;
/// 单次增量读取的缓冲区大小（1MB）；FTS5 写入按批提交。
const READ_BUFFER: usize = 1024 * 1024;
const ENUM_BUFFER: usize = 1024 * 1024;
const BATCH_LIMIT: usize = 5000;
/// 一次查询最多返回多少条。
const RESULT_LIMIT: usize = 500;
/// FTS5 的 trigram 只索引长度 >= 3 个字符的词；更短的裸词走 LIKE 前缀扫描。
const TRIGRAM_MIN: usize = 3;
/// 索引库结构版本：版本 < 3 时重建表（旧版 FTS 含整条 path，体积与写入都贵数倍）。
const SCHEMA_VERSION: i64 = 3;
/// 文件引用号（FRN）高 16 位是序列号，低 48 位才是 MFT 记录号；索引键统一取低 48 位。
const FRN_RECORD_MASK: u64 = 0x0000_FFFF_FFFF_FFFF;

/// 一条索引命中（与 contract.generated.ts 的 `FileSearchHit` 同形）
// @contract
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileSearchHit {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
}

/// 单个卷的索引状态（给设置页 / 搜索窗展示）
// @contract
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileSearchVolume {
    /// 盘符根，如 `C:\`
    pub root: String,
    /// `ntfs` / `unsupported`（非 NTFS）/ `error`
    pub status: String,
    /// 失败原因（正常时为空）
    pub error: String,
    /// 上一次成功读到的 USN 位置
    pub next_usn: i64,
}

/// 索引总体状态（事件与 `get_search_status` 共用）
// @contract
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileSearchStatus {
    /// `idle` / `building` / `ready` / `error`
    pub phase: String,
    /// 已索引条目数
    pub indexed: i64,
    /// 建库 / 增量同步开始时刻（Unix 毫秒），0 = 没跑过
    pub started_at: i64,
    /// 首次全盘建库进度（已处理 MFT 记录数），建库完成后为 0
    pub scanned: i64,
    /// 当前正在处理的卷（建库时展示）
    pub current_volume: String,
    /// 最近一次错误（正常时为空）
    pub error: String,
    /// 各卷状态
    pub volumes: Vec<FileSearchVolume>,
    /// 当前生效的排除目录（给设置页回显）
    pub excludes: Vec<String>,
    /// 是否索引隐藏 / 系统文件
    pub include_hidden: bool,
}

impl Default for FileSearchStatus {
    fn default() -> Self {
        Self {
            phase: "idle".into(),
            indexed: 0,
            started_at: 0,
            scanned: 0,
            current_volume: String::new(),
            error: String::new(),
            volumes: Vec::new(),
            excludes: Vec::new(),
            include_hidden: false,
        }
    }
}

/// 后台索引器的共享状态
struct IndexState {
    status: FileSearchStatus,
    /// 当前是否正在建库 / 增量同步（后台线程持锁，命令侧只读快照）
    running: bool,
    /// 要求后台线程重扫全盘（配置变了 / 用户点了重建）
    rebuild: bool,
    /// 后台线程是否已完成启动初始化（用来区分「启动前的默认配置」与「运行期改配置」）
    started: bool,
    /// 每个卷的 USN 日志 id 与上次读到的位置（落盘到 meta 表，重启后可直接续跑增量）
    cursors: HashMap<String, (u64, i64)>,
    /// 排除目录（小写、去尾分隔符）
    excludes: Vec<String>,
    include_hidden: bool,
    /// 窗口是否开着（开着才广播状态事件，省掉后台空转消息）
    window_open: AtomicBool,
    /// 索引条数缓存（避免每次状态查询都 COUNT）
    count: Arc<AtomicU64>,
}

impl Default for IndexState {
    fn default() -> Self {
        Self {
            status: FileSearchStatus::default(),
            running: false,
            rebuild: false,
            started: false,
            cursors: HashMap::new(),
            excludes: Vec::new(),
            include_hidden: false,
            window_open: AtomicBool::new(false),
            count: Arc::new(AtomicU64::new(0)),
        }
    }
}

static INDEX: OnceLock<Arc<Mutex<IndexState>>> = OnceLock::new();

fn index_state() -> Arc<Mutex<IndexState>> {
    INDEX
        .get_or_init(|| Arc::new(Mutex::new(IndexState::default())))
        .clone()
}

fn db_path() -> PathBuf {
    crate::paths::data_dir().join("file-search.sqlite")
}

fn open_db() -> Result<Connection, String> {
    let path = db_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|err| format!("创建数据目录失败：{err}"))?;
    }
    let conn = Connection::open(&path).map_err(|err| format!("打开索引库失败：{err}"))?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA temp_store = MEMORY;",
    )
    .map_err(|err| format!("初始化索引库失败：{err}"))?;
    init_schema(&conn)?;
    Ok(conn)
}

/// 建表 + 触发器。FTS 只索引文件名（不索引整条路径：路径前缀会在 trigram 里重复 N 份，
/// 体积和写入都贵数倍；路径过滤走 `path:` 的 LIKE）。触发器用 `rowid`，并看 `meta.fts_sync`：
/// 全量建库期间先关掉，插完再一次性 rebuild 索引。`user_version` 低于 `SCHEMA_VERSION` 时整库重建。
fn init_schema(conn: &Connection) -> Result<(), String> {
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(|err| format!("读取索引库版本失败：{err}"))?;
    if version < SCHEMA_VERSION {
        conn.execute_batch(
            "DROP TRIGGER IF EXISTS files_ai;
             DROP TRIGGER IF EXISTS files_ad;
             DROP TRIGGER IF EXISTS files_au;
             DROP TABLE IF EXISTS pending;
             DROP TABLE IF EXISTS files_fts;
             DROP TABLE IF EXISTS files;
             DROP TABLE IF EXISTS meta;
             PRAGMA user_version = 3;",
        )
        .map_err(|err| format!("升级索引结构失败：{err}"))?;
    }
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS files (
             root TEXT NOT NULL,
             record_key TEXT NOT NULL,
             parent_key TEXT NOT NULL,
             name TEXT NOT NULL,
             path TEXT NOT NULL UNIQUE,
             is_dir INTEGER NOT NULL,
             PRIMARY KEY (root, record_key)
         );
         CREATE INDEX IF NOT EXISTS files_parent ON files(root, parent_key);
         CREATE VIRTUAL TABLE IF NOT EXISTS files_fts USING fts5(
             name, content='files', content_rowid='rowid', tokenize='trigram'
         );
         CREATE TRIGGER IF NOT EXISTS files_ai AFTER INSERT ON files
         WHEN COALESCE((SELECT value FROM meta WHERE key = 'fts_sync'), '1') = '1' BEGIN
             INSERT INTO files_fts(rowid, name) VALUES (new.rowid, new.name);
         END;
         CREATE TRIGGER IF NOT EXISTS files_ad AFTER DELETE ON files
         WHEN COALESCE((SELECT value FROM meta WHERE key = 'fts_sync'), '1') = '1' BEGIN
             INSERT INTO files_fts(files_fts, rowid, name) VALUES ('delete', old.rowid, old.name);
         END;
         CREATE TRIGGER IF NOT EXISTS files_au AFTER UPDATE ON files
         WHEN COALESCE((SELECT value FROM meta WHERE key = 'fts_sync'), '1') = '1' BEGIN
             INSERT INTO files_fts(files_fts, rowid, name) VALUES ('delete', old.rowid, old.name);
             INSERT INTO files_fts(rowid, name) VALUES (new.rowid, new.name);
         END;",
    )
    .map_err(|err| format!("初始化索引表失败：{err}"))?;
    Ok(())
}

fn meta_get(conn: &Connection, key: &str) -> Option<String> {
    conn.query_row("SELECT value FROM meta WHERE key = ?1", params![key], |row| row.get(0))
        .optional()
        .ok()
        .flatten()
}

fn meta_set(conn: &Connection, key: &str, value: &str) -> Result<(), String> {
    conn.execute(
        "INSERT INTO meta (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )
    .map_err(|err| err.to_string())?;
    Ok(())
}

fn meta_remove(conn: &Connection, key: &str) -> Result<(), String> {
    conn.execute("DELETE FROM meta WHERE key = ?1", params![key])
        .map_err(|err| err.to_string())?;
    Ok(())
}

/// 落盘到 meta.config 的配置快照：重启后与当前配置比对，不同才全量重建。
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
struct SavedConfig {
    #[serde(default)]
    excludes: Vec<String>,
    #[serde(default, rename = "includeHidden")]
    include_hidden: bool,
}

/// 枚举本机固定盘（`GetLogicalDriveStringsW` + `GetDriveTypeW`），只索引本地 NTFS。
fn fixed_drives() -> Vec<String> {
    let mut buf = vec![0u16; 512];
    let len = unsafe { GetLogicalDriveStringsW(buf.len() as u32, buf.as_mut_ptr()) };
    if len == 0 || len as usize > buf.len() {
        return Vec::new();
    }
    buf.truncate(len as usize);
    let mut drives = Vec::new();
    for chunk in buf.split(|c| *c == 0) {
        if chunk.is_empty() {
            continue;
        }
        let root = OsString::from_wide(chunk).to_string_lossy().into_owned();
        let wide: Vec<u16> = root.encode_utf16().chain(std::iter::once(0)).collect();
        if unsafe { GetDriveTypeW(wide.as_ptr()) } == DRIVE_FIXED {
            drives.push(root);
        }
    }
    drives
}

/// 打开卷句柄（备份语义 + 共享读写删，不打扰其它进程）
/// FSCTL_* 只能发到卷设备 `\\.\C:`，不能直接发到目录路径 `C:\`（在目录句柄上会失败）。
fn volume_device_path(root: &str) -> String {
    format!("\\\\.\\{}", root.trim_end_matches(['\\', '/']))
}

fn open_volume(root: &str) -> Result<usize, String> {
    let device = volume_device_path(root);
    let wide: Vec<u16> = device.encode_utf16().chain(std::iter::once(0)).collect();
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            GENERIC_READ,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(format!("无法打开卷 {root}（错误码 {}）", unsafe { GetLastError() }));
    }
    Ok(handle as usize)
}

/// 查询卷的 USN 日志：返回 `(journal_id, next_usn)`；卷上没有 USN 日志时返回 `Err`。
fn query_journal(handle: usize) -> Result<(u64, i64), String> {
    let mut data = USN_JOURNAL_DATA_V0::default();
    let mut bytes = 0u32;
    let ok = unsafe {
        DeviceIoControl(
            handle as _,
            FSCTL_QUERY_USN_JOURNAL,
            null(),
            0,
            &mut data as *mut _ as *mut c_void,
            std::mem::size_of::<USN_JOURNAL_DATA_V0>() as u32,
            &mut bytes,
            null_mut(),
        )
    };
    if ok == 0 {
        return Err(format!("卷未启用 USN 日志（错误码 {}）", unsafe { GetLastError() }));
    }
    Ok((data.UsnJournalID, data.NextUsn))
}

/// USN_RECORD_V2 固定头长度（到 FileNameOffset 结束，不含文件名）
const USN_V2_HEADER: usize = 60;
/// USN_RECORD_V3 固定头长度（16 字节文件引用号 × 2）
const USN_V3_HEADER: usize = 76;

fn read_u16(buf: &[u8], off: usize) -> u16 {
    buf.get(off..off + 2)
        .and_then(|b| b.try_into().ok())
        .map(u16::from_le_bytes)
        .unwrap_or(0)
}

fn read_u32(buf: &[u8], off: usize) -> u32 {
    buf.get(off..off + 4)
        .and_then(|b| b.try_into().ok())
        .map(u32::from_le_bytes)
        .unwrap_or(0)
}

fn read_u64(buf: &[u8], off: usize) -> u64 {
    buf.get(off..off + 8)
        .and_then(|b| b.try_into().ok())
        .map(u64::from_le_bytes)
        .unwrap_or(0)
}

fn read_i64(buf: &[u8], off: usize) -> i64 {
    read_u64(buf, off) as i64
}

/// 把原始 USN 记录缓冲区解析成一组变更事件。
///
/// 支持 V2（64 位文件引用号，绝大多数 NTFS 卷）与 V3（128 位文件引用号，大卷）。
/// V4 不含文件名，直接跳过（它只表示 extent 变更，不改名）。
/// 按真实固定头长度判长度（不能拿带对齐填充的 `size_of`：1 个字的文件名记录只有 62 字节，
/// 会被误判成残缺记录把后面整批截掉）；记录字段按固定偏移读，不读对齐后的整个结构体。
/// 返回 `(绝对 USN, Vec<UsnChange>)`；解析遇到半截记录时停在此处，留给下一轮。
fn parse_usn_records(buf: &[u8]) -> (i64, Vec<UsnChange>) {
    if buf.len() < 8 {
        return (0, Vec::new());
    }
    let next_usn = i64::from_le_bytes(buf[..8].try_into().unwrap_or([0; 8]));
    let mut pos = 8usize;
    let mut changes = Vec::new();
    while pos + 8 <= buf.len() {
        let len = read_u32(buf, pos) as usize;
        if len < 16 || pos + len > buf.len() {
            break;
        }
        let slice = &buf[pos..pos + len];
        let major = read_u16(slice, 4);
        let (record_key, parent_key, usn, reason, attrs, name_off, name_len) = match major {
            2 => {
                if len < USN_V2_HEADER {
                    pos += len;
                    continue;
                }
                // 字段偏移：FRN 8、父 FRN 16、USN 24、Reason 40、Attributes 52、
                // FileNameLength 56、FileNameOffset 58
                (
                    record_key_of(read_u64(slice, 8)),
                    record_key_of(read_u64(slice, 16)),
                    read_i64(slice, 24),
                    read_u32(slice, 40),
                    read_u32(slice, 52),
                    read_u16(slice, 58) as usize,
                    read_u16(slice, 56) as usize,
                )
            }
            3 => {
                if len < USN_V3_HEADER {
                    pos += len;
                    continue;
                }
                // 字段偏移：FRN 8（16 字节，前 8 字节是低 64 位）、父 FRN 24、USN 40、
                // Reason 56、Attributes 68、FileNameLength 72、FileNameOffset 74
                (
                    record_key_of(read_u64(slice, 8)),
                    record_key_of(read_u64(slice, 24)),
                    read_i64(slice, 40),
                    read_u32(slice, 56),
                    read_u32(slice, 68),
                    read_u16(slice, 74) as usize,
                    read_u16(slice, 72) as usize,
                )
            }
            _ => {
                pos += len;
                continue;
            }
        };
        let name_end = name_off.saturating_add(name_len);
        if name_end > len || name_len % 2 != 0 {
            pos += len;
            continue;
        }
        let units: Vec<u16> = slice[name_off..name_end]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes(*pair))
            .collect();
        let file_name = OsString::from_wide(&units).to_string_lossy().into_owned();
        if file_name.is_empty() {
            pos += len;
            continue;
        }
        changes.push(UsnChange {
            record_key,
            parent_key,
            usn,
            reason,
            attrs,
            name: file_name,
        });
        pos += len;
    }
    (next_usn, changes)
}

/// 建库暂存表：全量枚举先按卷 + 记录号落这里，再由 `resolve_paths` 拼出绝对路径后清空
const PENDING_SCHEMA: &str = "CREATE TABLE IF NOT EXISTS pending (
            root TEXT NOT NULL, record_key TEXT NOT NULL, parent_key TEXT NOT NULL,
            name TEXT NOT NULL, is_dir INTEGER NOT NULL, PRIMARY KEY (root, record_key)
        );";

/// 文件引用号高 16 位是序列号，父引用号与自身记录里的序列号并不总一致（根目录实测带 5），
/// 统一取低 48 位 MFT 记录号，`5` 就是卷根目录。
fn record_key_of(frn: u64) -> String {
    (frn & FRN_RECORD_MASK).to_string()
}

/// 一条 USN 变更（路径由父引用号在索引库里回填）
#[derive(Debug, Clone)]
struct UsnChange {
    record_key: String,
    parent_key: String,
    usn: i64,
    reason: u32,
    attrs: u32,
    name: String,
}

/// 由 MFT 枚举 / USN 变更构造的索引行
#[derive(Debug, Clone)]
struct Entry {
    key: String,
    parent_key: String,
    name: String,
    path: String,
    is_dir: bool,
}

/// 路径是否命中排除目录（小写、按路径段对齐）
fn excluded(path: &str, excludes: &[String]) -> bool {
    let lower = path.to_lowercase();
    let normalized = lower.trim_end_matches(['\\', '/']);
    for prefix in excludes {
        if prefix.len() < 2 {
            continue;
        }
        if normalized == prefix
            || normalized.starts_with(&format!("{prefix}\\"))
            || (prefix.ends_with('\\') && normalized.starts_with(prefix))
        {
            return true;
        }
    }
    false
}

/// 隐藏 / 系统文件是否要跳过
fn skip_attrs(attrs: u32, include_hidden: bool) -> bool {
    !include_hidden
        && (attrs & (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM)) != 0
}

/// 用 SQLite 事务批量写入 / 更新 / 删除索引条目
/// 单条 UPSERT 语句最多塞多少行（6 个参数 × 4000 = 24000 < SQLite 32766 变量上限）；
/// 一次 execute 批量写多行，避免逐行 execute 在 debug 下每个批次上万次跨 FFI/准备开销
const UPSERT_CHUNK: usize = 4000;

fn apply_entries(conn: &mut Connection, root: &str, upserts: &[Entry], deletes: &[String]) -> Result<(), String> {
    let tx = conn.transaction().map_err(|err| err.to_string())?;
    for path in deletes {
        tx.execute("DELETE FROM files WHERE path = ?1", params![path])
            .map_err(|err| err.to_string())?;
    }
    // 先把整批 upserts 按顺序归一化成互不冲突的最终集合：同路径后到者顶掉先到者的身份，
    // 同记录键后到者替换先到者的路径。否则一条多行 UPSERT 里「既撞 (root, record_key)
    // 又要把 path 改到另一行占着的位置」时，SQLite 的 DO UPDATE 会直接报 UNIQUE 失败
    // （改名交换 / 覆盖已有文件都会出现这种瞬态冲突）。
    let mut by_key: HashMap<&str, &Entry> = HashMap::with_capacity(upserts.len());
    let mut path_owner: HashMap<&str, &str> = HashMap::with_capacity(upserts.len());
    for entry in upserts {
        if let Some(owner) = path_owner.get(entry.path.as_str()).copied() {
            if owner != entry.key.as_str() {
                if let Some(old) = by_key.remove(owner) {
                    path_owner.remove(old.path.as_str());
                }
            }
        }
        if let Some(old) = by_key.insert(entry.key.as_str(), entry) {
            if old.path != entry.path {
                path_owner.remove(old.path.as_str());
            }
        }
        path_owner.insert(entry.path.as_str(), entry.key.as_str());
    }
    let final_entries: Vec<&Entry> = by_key.into_values().collect();
    // 落库前清掉库里将被这批判覆盖的元素（同路径的旧行、同记录键的旧行），
    // 这样下面就是纯 INSERT，不会触发跨唯一约束的 DO UPDATE 失败。
    for chunk in final_entries.chunks(UPSERT_CHUNK) {
        let placeholders = vec!["?"; chunk.len()].join(",");
        let sql = format!("DELETE FROM files WHERE path IN ({placeholders})");
        tx.execute(
            &sql,
            rusqlite::params_from_iter(chunk.iter().map(|entry| entry.path.as_str())),
        )
        .map_err(|err| err.to_string())?;
        let sql = format!("DELETE FROM files WHERE root = ? AND record_key IN ({placeholders})");
        tx.execute(
            &sql,
            rusqlite::params_from_iter(
                std::iter::once(root).chain(chunk.iter().map(|entry| entry.key.as_str())),
            ),
        )
        .map_err(|err| err.to_string())?;
    }
    for chunk in final_entries.chunks(UPSERT_CHUNK) {
        let mut sql = String::from("INSERT INTO files (root, record_key, parent_key, name, path, is_dir) VALUES ");
        for idx in 0..chunk.len() {
            if idx > 0 {
                sql.push(',');
            }
            sql.push_str("(?,?,?,?,?,?)");
        }
        let mut stmt = tx.prepare(&sql).map_err(|err| err.to_string())?;
        for (idx, entry) in chunk.iter().enumerate() {
            let base = idx * 6;
            stmt.raw_bind_parameter(base + 1, root).map_err(|err| err.to_string())?;
            stmt.raw_bind_parameter(base + 2, entry.key.as_str()).map_err(|err| err.to_string())?;
            stmt.raw_bind_parameter(base + 3, entry.parent_key.as_str()).map_err(|err| err.to_string())?;
            stmt.raw_bind_parameter(base + 4, entry.name.as_str()).map_err(|err| err.to_string())?;
            stmt.raw_bind_parameter(base + 5, entry.path.as_str()).map_err(|err| err.to_string())?;
            stmt.raw_bind_parameter(base + 6, entry.is_dir as i32).map_err(|err| err.to_string())?;
        }
        stmt.raw_execute().map_err(|err| err.to_string())?;
    }
    tx.commit().map_err(|err| err.to_string())?;
    Ok(())
}

/// 首次全盘建库：遍历该卷 MFT，按当前排除目录与隐藏开关过滤后写入。
/// `on_progress` 每批回调一次，供状态事件上报进度。
fn build_volume(
    conn: &mut Connection,
    handle: usize,
    root: &str,
    excludes: &[String],
    include_hidden: bool,
    on_progress: impl Fn(i64),
    on_inserted: impl Fn(i64),
) -> Result<(u64, i64), String> {
    // 清掉该卷旧数据，避免上次残留的已删文件
    conn.execute(
        "DELETE FROM files WHERE path LIKE ?1",
        params![format!("{root}%")],
    )
    .map_err(|err| err.to_string())?;

    let mut start_ref = 0u64;
    let mut buffer = vec![0u8; ENUM_BUFFER];
    let mut upserts: Vec<Entry> = Vec::with_capacity(BATCH_LIMIT);
    let mut scanned = 0i64;
    let mut next_usn = 0i64;

    loop {
        let mut input = MFT_ENUM_DATA_V0 {
            StartFileReferenceNumber: start_ref,
            LowUsn: 0,
            HighUsn: i64::MAX,
        };
        let mut bytes = 0u32;
        let ok = unsafe {
            DeviceIoControl(
                handle as _,
                FSCTL_ENUM_USN_DATA,
                &mut input as *mut _ as *mut c_void,
                std::mem::size_of::<MFT_ENUM_DATA_V0>() as u32,
                buffer.as_mut_ptr() as *mut c_void,
                buffer.len() as u32,
                &mut bytes,
                null_mut(),
            )
        };
        if ok == 0 {
            let err = unsafe { GetLastError() };
            // ERROR_HANDLE_EOF = 38：枚举完成
            if err == 38 {
                break;
            }
            return Err(format!("枚举 MFT 失败（错误码 {err}）"));
        }
        if bytes < 8 {
            break;
        }
        let next_ref = u64::from_le_bytes(buffer[..8].try_into().unwrap_or([0; 8]));
        if next_ref == start_ref {
            break;
        }
        start_ref = next_ref;
        // 枚举结果的第一条记录就是刚读到的 USN 位置
        let (_, changes) = parse_usn_records(&buffer[..bytes as usize]);
        for c in changes {
            scanned += 1;
            if skip_attrs(c.attrs, include_hidden) {
                continue;
            }
            // 枚举阶段没有父目录路径可用，先存 pending；父目录行稍后到达时统一回填（见 resolve_paths）
            upserts.push(Entry {
                key: c.record_key,
                parent_key: c.parent_key,
                name: c.name,
                path: String::new(),
                is_dir: (c.attrs & FILE_ATTRIBUTE_DIRECTORY) != 0,
            });
            if c.usn > next_usn {
                next_usn = c.usn;
            }
        }
        if upserts.len() >= BATCH_LIMIT {
            stage_pending(conn, root, &upserts)?;
            upserts.clear();
            on_progress(scanned);
        }
    }
    if !upserts.is_empty() {
        stage_pending(conn, root, &upserts)?;
        on_progress(scanned);
    }
    resolve_paths(conn, root, excludes, on_inserted)?;
    let (id, current) = query_journal(handle)?;
    Ok((id, current))
}

/// 把每批 USN / MFT 变更暂存，供父路径回溯与批量落库（按卷隔离，避免跨卷文件引用号撞车）
fn stage_pending(conn: &mut Connection, root: &str, entries: &[Entry]) -> Result<(), String> {
    let tx = conn.transaction().map_err(|err| err.to_string())?;
    let mut stmt = tx
        .prepare("INSERT OR REPLACE INTO pending (root, record_key, parent_key, name, is_dir) VALUES (?1, ?2, ?3, ?4, ?5)")
        .map_err(|err| err.to_string())?;
    for e in entries {
        stmt.execute(params![root, e.key, e.parent_key, e.name, e.is_dir as i32])
            .map_err(|err| err.to_string())?;
    }
    drop(stmt);
    tx.commit().map_err(|err| err.to_string())?;
    Ok(())
}

/// 目录 key -> 绝对路径（带 memo）；记录号 5 是卷根。
/// 每个目录只沿父链回溯一次，文件查父目录直接命中 memo（否则几十万文件重复走链很慢）。
fn resolve_dir_path(
    key: &str,
    dirs: &HashMap<String, (String, String)>,
    memo: &mut HashMap<String, Option<String>>,
    root: &str,
    root_base: &str,
) -> Option<String> {
    if key == "5" || key.is_empty() {
        return Some(root.to_string());
    }
    if let Some(hit) = memo.get(key) {
        return hit.clone();
    }
    let mut parts: Vec<&str> = Vec::new();
    let mut current = key;
    let mut result = None;
    for _ in 0..64 {
        if let Some(hit) = memo.get(current) {
            result = hit.as_ref().map(|base| {
                let mut path = base.clone();
                for part in parts.iter().rev() {
                    if !path.ends_with(['\\', '/']) {
                        path.push('\\');
                    }
                    path.push_str(part);
                }
                path
            });
            break;
        }
        let Some((parent, name)) = dirs.get(current) else { break };
        parts.push(name.as_str());
        if parent == "5" || parent.is_empty() {
            parts.reverse();
            let mut path = root_base.to_string();
            for part in parts {
                path.push('\\');
                path.push_str(part);
            }
            result = Some(path);
            break;
        }
        current = parent.as_str();
    }
    memo.insert(key.to_string(), result.clone());
    result
}

/// 把 pending 表里的记录按父引用号拼出绝对路径，落进 files 表。
/// 每个条目（文件或目录）都从自己的名字起、沿父目录链回溯；最多回溯 64 层防止环状引用。
/// 排除目录在这里生效（全量建库与增量同步共用同一套过滤）。
/// 按 rowid 分页读 pending、每批 5000 条提交一次，避免上百万条一次塞进内存与单个事务。
fn resolve_paths(
    conn: &mut Connection,
    root: &str,
    excludes: &[String],
    on_inserted: impl Fn(i64),
) -> Result<(), String> {
    let mut dirs: HashMap<String, (String, String)> = HashMap::new();
    {
        let mut stmt = conn
            .prepare("SELECT record_key, parent_key, name FROM pending WHERE root = ?1 AND is_dir = 1")
            .map_err(|err| err.to_string())?;
        let rows = stmt
            .query_map(params![root], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?))
            })
            .map_err(|err| err.to_string())?;
        for row in rows {
            let (key, parent, name) = row.map_err(|err| err.to_string())?;
            dirs.insert(key, (parent, name));
        }
    }
    let root_base = root.trim_end_matches(['\\', '/']);
    let join = |parent: &str, name: &str| -> String {
        if parent.ends_with(['\\', '/']) {
            format!("{parent}{name}")
        }
        else {
            format!("{parent}\\{name}")
        }
    };
    let mut memo: HashMap<String, Option<String>> = HashMap::new();
    let mut last_rowid = 0i64;
    let mut inserted = 0i64;
    loop {
        let mut batch: Vec<Entry> = Vec::with_capacity(BATCH_LIMIT);
        let mut fetched = 0usize;
        {
            let mut stmt = conn
                .prepare(
                    "SELECT rowid, record_key, parent_key, name, is_dir FROM pending
                     WHERE root = ?1 AND rowid > ?2 ORDER BY rowid LIMIT ?3",
                )
                .map_err(|err| err.to_string())?;
            let rows = stmt
                .query_map(params![root, last_rowid, BATCH_LIMIT as i64], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, i32>(4)? != 0,
                    ))
                })
                .map_err(|err| err.to_string())?;
            for row in rows {
                let (rowid, key, parent_key, name, is_dir) = row.map_err(|err| err.to_string())?;
                last_rowid = rowid;
                fetched += 1;
                let path = if is_dir {
                    resolve_dir_path(&key, &dirs, &mut memo, root, root_base)
                }
                else {
                    resolve_dir_path(&parent_key, &dirs, &mut memo, root, root_base)
                        .map(|parent| join(&parent, &name))
                };
                let Some(path) = path else { continue };
                if excluded(&path, excludes) {
                    continue;
                }
                batch.push(Entry {
                    key,
                    parent_key,
                    name,
                    path,
                    is_dir,
                });
            }
        }
        if !batch.is_empty() {
            apply_entries(conn, root, &batch, &[])?;
            inserted += batch.len() as i64;
            on_inserted(inserted);
        }
        if fetched < BATCH_LIMIT {
            break;
        }
    }
    conn.execute("DELETE FROM pending WHERE root = ?1", params![root])
        .map_err(|err| err.to_string())?;
    Ok(())
}

/// 增量读取 USN 日志：把新建 / 改名 / 删除落到 files 表。
/// 返回 `(下一次起始 USN, 本轮处理条数)`。
fn incremental_volume(
    conn: &mut Connection,
    handle: usize,
    root: &str,
    journal_id: u64,
    start_usn: i64,
    excludes: &[String],
    include_hidden: bool,
) -> Result<(i64, usize), String> {
    let mut input = READ_USN_JOURNAL_DATA_V0 {
        StartUsn: start_usn,
        ReasonMask: u32::MAX,
        ReturnOnlyOnClose: 0,
        Timeout: 0,
        BytesToWaitFor: 0,
        UsnJournalID: journal_id,
    };
    let mut buffer = vec![0u8; READ_BUFFER];
    let mut bytes = 0u32;
    let ok = unsafe {
        DeviceIoControl(
            handle as _,
            FSCTL_READ_USN_JOURNAL,
            &mut input as *mut _ as *mut c_void,
            std::mem::size_of::<READ_USN_JOURNAL_DATA_V0>() as u32,
            buffer.as_mut_ptr() as *mut c_void,
            buffer.len() as u32,
            &mut bytes,
            null_mut(),
        )
    };
    if ok == 0 {
        return Err(format!("读取 USN 日志失败（错误码 {}）", unsafe { GetLastError() }));
    }
    let (next_usn, changes) = parse_usn_records(&buffer[..bytes as usize]);
    let mut upserts: Vec<Entry> = Vec::new();
    let mut deletes: Vec<String> = Vec::new();
    // 按 (卷, 记录键) 去重：同一文件在一批里的多次变更只按最后一条处理
    let mut latest: HashMap<(String, String), &UsnChange> = HashMap::new();
    for c in &changes {
        if c.usn < start_usn {
            continue;
        }
        latest.insert((root.to_string(), c.record_key.clone()), c);
    }
    for c in latest.values() {
        let old_path = path_of_key(conn, root, &c.record_key);
        let deleted = (c.reason & USN_REASON_FILE_DELETE) != 0;
        if deleted {
            if let Some(old) = old_path {
                deletes.push(old);
            }
            continue;
        }
        if skip_attrs(c.attrs, include_hidden) {
            if let Some(old) = old_path {
                deletes.push(old);
            }
            continue;
        }
        let Some(parent_path) = parent_path_of_key(conn, root, &c.parent_key) else { continue };
        let path = if parent_path == root {
            format!("{root}{}", c.name)
        }
        else {
            format!("{parent_path}\\{}", c.name)
        };
        if excluded(&path, excludes) {
            if let Some(old) = old_path {
                deletes.push(old);
            }
            continue;
        }
        let is_dir = (c.attrs & FILE_ATTRIBUTE_DIRECTORY) != 0;
        // 目录改名时，整棵子树在索引库里的路径前缀都要跟着改
        if is_dir && (c.reason & USN_REASON_RENAME_NEW_NAME) != 0 {
            if let Some(old) = old_path {
                rename_subtree(conn, root, &old, &path);
            }
        }
        upserts.push(Entry {
            key: c.record_key.clone(),
            parent_key: c.parent_key.clone(),
            name: c.name.clone(),
            path,
            is_dir,
        });
    }
    apply_entries(conn, root, &upserts, &deletes)?;
    Ok((next_usn.max(start_usn), changes.len()))
}

/// 用 (root, record_key) 在 files 表里查旧路径：删除 / 改名 / 排除时用得上
fn path_of_key(conn: &Connection, root: &str, key: &str) -> Option<String> {
    conn.query_row(
        "SELECT path FROM files WHERE root = ?1 AND record_key = ?2",
        params![root, key],
        |row| row.get(0),
    )
    .optional()
    .ok()
    .flatten()
}

/// 沿 parent_key 在 files 表里回溯出父目录绝对路径（根引用号 5 → `root`）
fn parent_path_of_key(conn: &Connection, root: &str, parent_key: &str) -> Option<String> {
    if parent_key == "5" || parent_key.is_empty() {
        return Some(root.to_string());
    }
    let mut parts = Vec::new();
    let mut current = parent_key.to_string();
    for _ in 0..16 {
        let (parent, name): (String, String) = conn
            .query_row(
                "SELECT parent_key, name FROM files WHERE root = ?1 AND record_key = ?2",
                params![root, current],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .ok()
            .flatten()?;
        parts.push(name);
        if parent == "5" || parent.is_empty() {
            parts.reverse();
            return Some(format!("{root}{}", parts.join("\\")));
        }
        current = parent;
    }
    None
}

/// 目录改名后同步整棵子树路径（SQLite 单条 UPDATE 搞定）
fn rename_subtree(conn: &Connection, root: &str, old: &str, new: &str) {
    let prefix = format!("{old}\\");
    let _ = conn.execute(
        "UPDATE files SET path = ?1 || substr(path, ?2) WHERE root = ?3 AND path LIKE ?4",
        params![format!("{new}\\"), prefix.len() as i32 + 1, root, format!("{prefix}%")],
    );
}

/// 后台线程：首次建库（或按落盘游标续跑增量）+ 每 2 秒增量同步；异常都落 error.log 并如实写进状态。
fn run_loop(app: AppHandle, state: Arc<Mutex<IndexState>>) {
    let mut conn = match open_db() {
        Ok(c) => c,
        Err(err) => {
            set_error(&state, &app, err.clone());
            return;
        }
    };
    conn.create_scalar_function(
        "regexp",
        2,
        FunctionFlags::SQLITE_UTF8,
        |ctx| {
            let pattern: String = ctx.get(0)?;
            let text: String = ctx.get(1)?;
            let re = Regex::new(&pattern)
                .map_err(|err| rusqlite::Error::UserFunctionError(Box::new(err)))?;
            Ok(re.is_match(&text))
        },
    )
    .map_err(|err| format!("注册 REGEXP 函数失败：{err}"))
    .unwrap_or_else(|err| crate::error_log::error("文件搜索", err));
    // 建库前先建 pending 临时表（按卷 + 记录号隔离，用完清空，不参与查询）
    if let Err(err) = conn.execute_batch(PENDING_SCHEMA) {
        set_error(&state, &app, err.to_string());
        return;
    }

    // 重启恢复：上次正常结束（没有 building 标记）且配置未变时直接用落盘游标做增量，
    // 不再每次启动都重扫全盘；否则走全量重建。
    let stored_config: Option<SavedConfig> = meta_get(&conn, "config")
        .and_then(|raw| serde_json::from_str(&raw).ok());
    let stored_cursors: HashMap<String, (u64, i64)> = meta_get(&conn, "cursors")
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default();
    let interrupted = meta_get(&conn, "building").is_some();
    let (cur_excludes, cur_hidden, explicit_rebuild) = {
        let guard = state.lock().expect("锁中毒");
        (guard.excludes.clone(), guard.include_hidden, guard.rebuild)
    };
    let same_config = stored_config
        .map(|cfg| cfg.excludes == cur_excludes && cfg.include_hidden == cur_hidden)
        .unwrap_or(false);
    let resume = !explicit_rebuild && !interrupted && same_config && !stored_cursors.is_empty();
    if resume {
        let mut guard = state.lock().expect("锁中毒");
        guard.started = true;
        guard.cursors = stored_cursors;
        guard.rebuild = false;
        guard.running = true;
        guard.status.phase = "ready".into();
        guard.status.error.clear();
        guard.status.volumes = guard
            .cursors
            .iter()
            .map(|(root, (_, usn))| FileSearchVolume {
                root: root.clone(),
                status: "ntfs".into(),
                error: String::new(),
                next_usn: *usn,
            })
            .collect();
        refresh_count_locked(&conn, &mut guard);
        publish(&guard, &app);
    }
    else {
        let mut guard = state.lock().expect("锁中毒");
        guard.started = true;
        guard.rebuild = true;
    }

    loop {
        let (rebuild, excludes, include_hidden) = {
            let guard = state.lock().expect("锁中毒");
            (guard.rebuild, guard.excludes.clone(), guard.include_hidden)
        };
        if rebuild {
            if let Err(err) = conn.execute("DELETE FROM files", []) {
                set_error(&state, &app, format!("清空索引失败：{err}"));
                return;
            }
            let _ = conn.execute("DELETE FROM pending", []);
            // 全量重建关闭 FTS 触发器（批量插完一次 rebuild）；留下 building 标记防中途崩溃
            if let Err(err) = meta_set(&conn, "fts_sync", "0")
                .and_then(|_| meta_set(&conn, "building", "1"))
                .and_then(|_| meta_remove(&conn, "cursors"))
            {
                set_error(&state, &app, format!("写索引元数据失败：{err}"));
                return;
            }
            {
                let mut guard = state.lock().expect("锁中毒");
                guard.cursors.clear();
                guard.rebuild = false;
                guard.status.indexed = 0;
                guard.status.scanned = 0;
                guard.status.started_at = now_ms();
                guard.status.phase = "building".into();
                guard.status.error.clear();
                guard.status.volumes.clear();
                guard.count.store(0, Ordering::Relaxed);
                publish(&guard, &app);
            }

            let drives = fixed_drives();
        let mut volumes = Vec::new();
        let mut first_error = String::new();
        for root in drives {
            let handle = match open_volume(&root) {
                Ok(h) => h,
                Err(err) => {
                    crate::error_log::warn("文件搜索", format!("卷 {root}：{err}"));
                    volumes.push(FileSearchVolume {
                        root: root.clone(),
                        status: "error".into(),
                        error: err.clone(),
                        next_usn: 0,
                    });
                    if first_error.is_empty() {
                        first_error = err;
                    }
                    continue;
                }
            };
            // 只探测该卷有没有 USN 日志；真正的起点在建库完成后从 query_journal 再取一次
            if let Err(err) = query_journal(handle) {
                unsafe { CloseHandle(handle as _) };
                crate::error_log::warn("文件搜索", format!("卷 {root}：{err}"));
                volumes.push(FileSearchVolume {
                    root: root.clone(),
                    status: "unsupported".into(),
                    error: err.clone(),
                    next_usn: 0,
                });
                continue;
            }
            {
                let mut guard = state.lock().expect("锁中毒");
                guard.status.current_volume = root.clone();
                publish(&guard, &app);
            }
            let base_indexed = {
                let guard = state.lock().expect("锁中毒");
                guard.status.indexed
            };
            let last = match build_volume(
                &mut conn,
                handle,
                &root,
                &excludes,
                include_hidden,
                |scanned| {
                    let mut guard = state.lock().expect("锁中毒");
                    guard.status.scanned = scanned;
                    publish(&guard, &app);
                },
                |indexed| {
                    let mut guard = state.lock().expect("锁中毒");
                    guard.status.indexed = base_indexed + indexed;
                    publish(&guard, &app);
                },
            ) {
                Ok(pair) => pair,
                Err(err) => {
                    unsafe { CloseHandle(handle as _) };
                    crate::error_log::warn("文件搜索", format!("卷 {root} 建库失败：{err}"));
                    volumes.push(FileSearchVolume {
                        root: root.clone(),
                        status: "error".into(),
                        error: err.clone(),
                        next_usn: 0,
                    });
                    if first_error.is_empty() {
                        first_error = err;
                    }
                    continue;
                }
            };
            unsafe { CloseHandle(handle as _) };
            {
                let mut guard = state.lock().expect("锁中毒");
                guard.cursors.insert(root.clone(), last);
            }
            volumes.push(FileSearchVolume {
                root: root.clone(),
                status: "ntfs".into(),
                error: String::new(),
                next_usn: last.1,
            });
            // 每次建完一个卷就刷新总数，界面能看到条目往上走
            refresh_count(&conn, &state);
        }
            // 批量写完再一次性重建 FTS 索引（建库期间触发器是关的）
            if let Err(err) = conn.execute("INSERT INTO files_fts(files_fts) VALUES('rebuild')", []) {
                set_error(&state, &app, format!("重建搜索索引失败：{err}"));
                return;
            }
            let saved = (|| -> Result<(), String> {
                meta_remove(&conn, "fts_sync")?;
                meta_remove(&conn, "building")?;
                let cfg = SavedConfig { excludes: excludes.clone(), include_hidden };
                meta_set(&conn, "config", &serde_json::to_string(&cfg).unwrap_or_default())?;
                let cursors = state.lock().expect("锁中毒").cursors.clone();
                meta_set(&conn, "cursors", &serde_json::to_string(&cursors).unwrap_or_default())?;
                Ok(())
            })();
            if let Err(err) = saved {
                set_error(&state, &app, format!("写索引元数据失败：{err}"));
                return;
            }
        {
            let mut guard = state.lock().expect("锁中毒");
            guard.status.volumes = volumes;
            guard.status.scanned = 0;
            guard.status.current_volume.clear();
            guard.status.error = first_error;
            guard.status.phase = "ready".into();
            guard.running = true;
            refresh_count_locked(&conn, &mut guard);
            publish(&guard, &app);
        }

        // 增量同步：每 2 秒消费一次 USN 日志，直到用户改配置 / 点重建触发重建
        loop {
            std::thread::sleep(Duration::from_millis(TICK_MS));
            let (rebuild_now, excludes_now, hidden_now) = {
                let guard = state.lock().expect("锁中毒");
                (guard.rebuild, guard.excludes.clone(), guard.include_hidden)
            };
            if rebuild_now || excludes_now != excludes || hidden_now != include_hidden {
                if !rebuild_now {
                    state.lock().expect("锁中毒").rebuild = true;
                }
                break;
            }
            let roots: Vec<(String, u64, i64)> = {
                let guard = state.lock().expect("锁中毒");
                guard.cursors.iter().map(|(r, (id, usn))| (r.clone(), *id, *usn)).collect()
            };
            let mut changed = false;
            let mut failed: Option<String> = None;
            for (root, journal_id, start_usn) in roots {
                let handle = match open_volume(&root) {
                    Ok(h) => h,
                    Err(_) => continue,
                };
                match incremental_volume(
                    &mut conn,
                    handle,
                    &root,
                    journal_id,
                    start_usn,
                    &excludes_now,
                    hidden_now,
                ) {
                    Ok((next_usn, count)) => {
                        unsafe { CloseHandle(handle as _) };
                        if count > 0 {
                            changed = true;
                            let mut guard = state.lock().expect("锁中毒");
                            if let Some(cursor) = guard.cursors.get_mut(&root) {
                                cursor.1 = next_usn;
                            }
                            if let Some(vol) = guard.status.volumes.iter_mut().find(|v| v.root == root) {
                                vol.next_usn = next_usn;
                            }
                        }
                    }
                    Err(err) => {
                        unsafe { CloseHandle(handle as _) };
                        crate::error_log::warn("文件搜索", format!("{root} 增量同步：{err}"));
                        // USN 日志被截断 / journal id 变了：回到外层重建整库（线程不退出）
                        failed = Some(format!("{root} 增量同步失败：{err}"));
                        break;
                    }
                }
            }
            if let Some(message) = failed {
                let mut guard = state.lock().expect("锁中毒");
                guard.rebuild = true;
                guard.status.phase = "error".into();
                guard.status.error = message;
                publish(&guard, &app);
                break;
            }
            if changed {
                let cursors = {
                    let guard = state.lock().expect("锁中毒");
                    guard.cursors.clone()
                };
                if let Err(err) = meta_set(&conn, "cursors", &serde_json::to_string(&cursors).unwrap_or_default()) {
                    crate::error_log::warn("文件搜索", format!("保存索引游标失败：{err}"));
                }
                let mut guard = state.lock().expect("锁中毒");
                refresh_count_locked(&conn, &mut guard);
                publish(&guard, &app);
            }
        }
    }
}
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn refresh_count(conn: &Connection, state: &Arc<Mutex<IndexState>>) {    let mut guard = state.lock().expect("锁中毒");
    refresh_count_locked(conn, &mut guard);
}

fn refresh_count_locked(conn: &Connection, guard: &mut IndexState) {
    let count: i64 = conn
        .query_row("SELECT COUNT(*) FROM files", [], |row| row.get(0))
        .unwrap_or(0);
    guard.status.indexed = count;
    guard.count.store(count as u64, Ordering::Relaxed);
}

fn set_error(state: &Arc<Mutex<IndexState>>, app: &AppHandle, message: String) {
    crate::error_log::error("文件搜索", &message);    let mut guard = state.lock().expect("锁中毒");
    guard.status.phase = "error".into();
    guard.status.error = message;
    guard.running = false;
    publish(&guard, app);
}

fn publish(guard: &IndexState, app: &AppHandle) {
    // 主窗口（设置页）一直要收；搜索窗只有开着时才推，省掉后台空转消息
    let _ = app.emit_to("main", EVENT_STATUS, &guard.status);
    if guard.window_open.load(Ordering::Relaxed) {
        let _ = app.emit_to(LABEL, EVENT_STATUS, &guard.status);
    }
}

/// 读取查询条件（由渲染层解析后传进来，命令只认结构化字段）
#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueryInput {
    #[serde(default)]
    pub terms: Vec<String>,
    #[serde(default)]
    pub extensions: Vec<String>,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub only_files: Option<bool>,
    #[serde(default)]
    pub case_sensitive: bool,
    #[serde(default)]
    pub regex: bool,
    #[serde(default = "default_limit")]
    pub limit: usize,
}

fn default_limit() -> usize {
    RESULT_LIMIT
}

/// 执行查询：优先 FTS5 trigram（文件名，长度 >= 3 个 Unicode 字符），短词与 case: 退化为 LIKE；
/// 多个词交叉取交集；结构体过滤在 SQL 里完成，最后按「文件名更短 / 层级更浅」排序。
fn query_db(conn: &Connection, input: &QueryInput) -> Result<Vec<FileSearchHit>, String> {
        let mut sql = String::from("SELECT name, path, is_dir FROM files WHERE 1 = 1");
    let mut params: Vec<String> = Vec::new();

    for term in &input.terms {
        // trigram 只索引长度 >= 3 个 Unicode 字符（中文一个字占 3 字节，不能按字节数判），
        // 且 tokenizer 默认大小写不敏感，区分大小写的查询与短词一起退化为 LIKE
        if term.chars().count() >= TRIGRAM_MIN && !input.regex && !input.case_sensitive {
            let escaped = term.replace('"', "\"\"");
            sql.push_str(" AND rowid IN (SELECT rowid FROM files_fts WHERE files_fts MATCH ?)");
            // trigram 查询用双引号包成短语，避免被当 FTS5 语法解析
            params.push(format!("\"{escaped}\""));
        }
        else if input.regex {
            // 正则在 Rust 侧编译校验一次后，交给 SQLite 的 REGEXP（rusqlite 标准注册）
            let _ = Regex::new(term).map_err(|err| format!("正则表达式不合法：{err}"))?;
            sql.push_str(" AND name REGEXP ?");
            params.push(term.clone());
        }
        else {
            let pattern = escape_like(term);
            if input.case_sensitive {
                sql.push_str(" AND name LIKE ? ESCAPE '\\'");
            }
            else {
                sql.push_str(" AND lower(name) LIKE ? ESCAPE '\\'");
            }
            params.push(format!("%{pattern}%"));
        }
    }
    if !input.extensions.is_empty() {
        let clauses: Vec<String> = input
            .extensions
            .iter()
            .map(|_| "lower(name) LIKE ? ESCAPE '\\'".to_string())
            .collect();
        sql.push_str(&format!(" AND ({})", clauses.join(" OR ")));
        for ext in &input.extensions {
            params.push(format!("%.{}", escape_like(&ext.to_lowercase())));
        }
    }
    if !input.path.is_empty() {
        let needle = if input.case_sensitive {
            input.path.clone()
        }
        else {
            input.path.to_lowercase()
        };
        sql.push_str(" AND lower(path) LIKE ? ESCAPE '\\'");
        params.push(format!("%{}%", escape_like(&needle)));
    }
    if let Some(only_files) = input.only_files {
        sql.push_str(&format!(" AND is_dir = {}", if only_files { 0 } else { 1 }));
    }
    sql.push_str(" ORDER BY length(name) ASC, length(path) ASC, name ASC LIMIT ?");
    let limit = input.limit.clamp(1, RESULT_LIMIT) as i64;

    let mut stmt = conn.prepare(&sql).map_err(|err| format!("查询索引失败：{err}"))?;
    let params_refs: Vec<&dyn rusqlite::ToSql> = params
        .iter()
        .map(|s| s as &dyn rusqlite::ToSql)
        .chain(std::iter::once(&limit as &dyn rusqlite::ToSql))
        .collect();
    let rows = stmt
        .query_map(params_refs.as_slice(), |row| {
            Ok(FileSearchHit {
                name: row.get(0)?,
                path: row.get(1)?,
                is_dir: row.get::<_, i32>(2)? != 0,
            })
        })
        .map_err(|err| format!("执行查询失败：{err}"))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(|err| err.to_string())?);
    }
    Ok(out)
}

fn escape_like(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

// ---------- 独立搜索窗 ----------

/// 启动时预建隐藏窗（主线程 setup 里调，第一次呼出不用现等 WebView2）
pub fn create_window(app: &AppHandle) -> Result<(), String> {
    if app.get_webview_window(LABEL).is_some() {
        return Ok(());
    }
    let window = crate::new_app_window(app, LABEL, WebviewUrl::App(PAGE.into()))
        .title("文件搜索")
        .decorations(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .shadow(false)
        .resizable(true)
        .transparent(true)
        .visible(false)
        .focused(false)
        .initialization_script(crate::bootstrap_script())
        .initialization_script(crate::no_context_menu_script())
        .on_navigation(crate::handle_navigation)
        .build()
        .map_err(|err| format!("创建文件搜索窗口失败：{err}"))?;
    crate::capture::disable_transitions(&window);
    let handle = app.clone();
    window.on_window_event(move |event| {
        if let tauri::WindowEvent::CloseRequested { api, .. } = event {
            api.prevent_close();
            hide_window(&handle);
        }
        else if let tauri::WindowEvent::Focused(false) = event {
            // 失焦自动收起，和 Everything 一样：呼出即搜，用完直接回原来的窗口
            hide_window(&handle);
        }
    });
    Ok(())
}

/// 呼出搜索窗：居中在光标所在屏、清空旧查询并聚焦输入框。
#[tauri::command(async)]
pub fn search_window_show(app: AppHandle) -> Result<(), String> {
    let Some(window) = app.get_webview_window(LABEL) else {
        return Err("搜索窗口未初始化".into());
    };
    index_state().lock().expect("锁中毒").window_open.store(true, Ordering::Relaxed);
    place_window(&window);
    let _ = window.show();
    let _ = window.set_focus();
    let _ = app.emit("file-search:show", json!({}));
    Ok(())
}

/// 收起搜索窗（隐藏复用，不销毁 WebView2）
#[tauri::command]
pub fn search_window_hide(app: AppHandle) {
    hide_window(&app);
}

fn hide_window(app: &AppHandle) {
    index_state().lock().expect("锁中毒").window_open.store(false, Ordering::Relaxed);
    if let Some(window) = app.get_webview_window(LABEL) {
        let _ = window.hide();
    }
}

fn place_window(window: &tauri::WebviewWindow) {
    let app = window.app_handle();
    let monitor = crate::screen::cursor_point()
        .and_then(|(x, y)| {
            app.available_monitors().ok()?.into_iter().find(|m| {
                let pos = m.position();
                let size = m.size();
                x >= pos.x && x < pos.x + size.width as i32
                    && y >= pos.y && y < pos.y + size.height as i32
            })
        })
        .or_else(|| app.primary_monitor().ok().flatten());
    let Some(monitor) = monitor else { return };
    let scale = monitor.scale_factor();
    let (w, h) = (760.0_f64.min(monitor.work_area().size.width as f64 / scale - 48.0), 520.0_f64);
    let area = monitor.work_area();
    let x = area.position.x + ((area.size.width as f64 - w * scale) / 2.0) as i32;
    let y = area.position.y + ((area.size.height as f64 - h * scale) / 2.0) as i32;
    let _ = window.set_size(tauri::LogicalSize::new(w.max(360.0), h));
    let _ = window.set_position(tauri::PhysicalPosition::new(x, y));
}

// ---------- Tauri 命令 ----------

/// 打上重建标记；后台线程已经退出（上次异常终止）时顺带重新拉起。
/// 确保后台索引线程活着（已活着时什么都不做；不强制重建，由线程自己按落盘状态决定是否重建）
fn ensure_worker(app: &AppHandle, state: &Arc<Mutex<IndexState>>) {
    let mut guard = state.lock().expect("锁中毒");
    if guard.running {
        return;
    }
    guard.running = true;
    drop(guard);
    let worker = state.clone();
    let handle = app.clone();
    if std::thread::Builder::new()
        .name("file-search-index".into())
        .spawn(move || run_loop(handle, worker))
        .is_err()
    {
        let mut guard = state.lock().expect("锁中毒");
        guard.running = false;
        guard.status.phase = "error".into();
        guard.status.error = "启动索引线程失败".into();
    }
}

/// 打上重建标记并确保线程在跑（用户点「重建索引」/ 运行期改配置用）
fn request_rebuild(app: &AppHandle, state: &Arc<Mutex<IndexState>>) {
    state.lock().expect("锁中毒").rebuild = true;
    ensure_worker(app, state);
}

/// 启动后台索引（应用启动时由主窗口渲染层调一次）
#[tauri::command(async)]
pub fn search_start(app: AppHandle) {
    ensure_worker(&app, &index_state());
}

/// 当前索引状态（同步内存快照，不读盘）
#[tauri::command]
pub fn get_search_status() -> FileSearchStatus {
    index_state().lock().expect("锁中毒").status.clone()
}

/// 手动重建全盘索引（改了排除目录 / 隐藏开关时由渲染层调）
#[tauri::command]
pub fn search_rebuild(app: AppHandle) {
    request_rebuild(&app, &index_state());
}

/// 更新排除目录与隐藏 / 系统文件开关，并触发重扫
/// 启动时（线程尚未初始化）只更新配置，交给线程启动时和落盘配置比对，避免每次启动都误判为「配置变了」
#[tauri::command]
pub fn search_configure(app: AppHandle, excludes: Value, include_hidden: bool) -> Result<(), String> {
    let list: Vec<String> = serde_json::from_value(excludes).unwrap_or_default();
    let status_excludes = list.clone();
    let normalized: Vec<String> = list
        .into_iter()
        .map(|s| s.trim().replace('/', "\\").trim_end_matches('\\').to_lowercase())
        .filter(|s| s.len() >= 2)
        .collect();
    let state = index_state();
    let mut guard = state.lock().expect("锁中毒");
    let changed = guard.excludes != normalized || guard.include_hidden != include_hidden;
    guard.excludes = normalized;
    guard.include_hidden = include_hidden;
    guard.status.excludes = status_excludes;
    guard.status.include_hidden = include_hidden;
    let started = guard.started;
    drop(guard);
    if changed && started {
        request_rebuild(&app, &state);
    }
    Ok(())
}

/// 查询文件名（输入即搜；`terms` 由渲染层拆好）
#[tauri::command(async)]
pub fn file_search_query(input: QueryInput) -> Result<Vec<FileSearchHit>, String> {
    let conn = open_db()?;
    conn.create_scalar_function(
        "regexp",
        2,
        FunctionFlags::SQLITE_UTF8,
        |ctx| {
            let pattern: String = ctx.get(0)?;
            let text: String = ctx.get(1)?;
            let re = Regex::new(&pattern)
                .map_err(|err| rusqlite::Error::UserFunctionError(Box::new(err)))?;
            Ok(re.is_match(&text))
        },
    )
    .map_err(|err| format!("注册 REGEXP 函数失败：{err}"))?;
    query_db(&conn, &input)
}

/// 把命中的路径交给系统打开：文件走默认程序，文件夹在资源管理器里打开该文件夹。
/// 不对路径做 is_file 预检（目录会被误报「文件不存在」）；打不开时不在这里报错。
#[tauri::command(async)]
pub fn file_search_open(path: String) -> Result<(), String> {
    if Path::new(&path).is_dir() {
        crate::system::reveal(&path);
        return Ok(());
    }
    let _ = crate::system::open_path(&path);
    Ok(())
}

/// 在资源管理器里选中 / 定位这条结果
#[tauri::command(async)]
pub fn file_search_reveal(path: String) -> Result<(), String> {
    crate::system::reveal(&path);
    Ok(())
}

/// 复制完整路径到剪贴板
#[tauri::command(async)]
pub fn file_search_copy_path(path: String) -> Result<(), String> {
    crate::clipboard::write_text(&path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Ioctl::{USN_REASON_FILE_CREATE, USN_RECORD_V2};

    fn change(usn: i64, reason: u32, attrs: u32, name: &str) -> Vec<u8> {
        change_with_frn(usn, reason, attrs, name, 123, 5)
    }

    fn change_with_frn(usn: i64, reason: u32, attrs: u32, name: &str, frn: u64, pfrn: u64) -> Vec<u8> {
        let name_units: Vec<u16> = name.encode_utf16().collect();
        let record_len = (USN_V2_HEADER + name_units.len() * 2) as u32;
        let mut buf = vec![0u8; 8 + record_len as usize];
        buf[..8].copy_from_slice(&(usn + 1).to_le_bytes());
        let record = USN_RECORD_V2 {
            RecordLength: record_len,
            MajorVersion: 2,
            MinorVersion: 0,
            FileReferenceNumber: frn,
            ParentFileReferenceNumber: pfrn,
            Usn: usn,
            Reason: reason,
            FileAttributes: attrs,
            FileNameLength: (name_units.len() * 2) as u16,
            FileNameOffset: USN_V2_HEADER as u16,
            ..Default::default()
        };
        let bytes = unsafe {
            std::slice::from_raw_parts(
                &record as *const _ as *const u8,
                USN_V2_HEADER,
            )
        };
        buf[8..8 + USN_V2_HEADER].copy_from_slice(bytes);
        for (i, unit) in name_units.iter().enumerate() {
            let off = 8 + record.FileNameOffset as usize + i * 2;
            buf[off..off + 2].copy_from_slice(&unit.to_le_bytes());
        }
        buf
    }

    #[test]
    fn parse_usn_v2_record() {
        let buf = change(42, USN_REASON_FILE_CREATE, 0, "hello.txt");
        let (next, changes) = parse_usn_records(&buf);
        assert_eq!(next, 43);
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].name, "hello.txt");
        assert_eq!(changes[0].usn, 42);
    }

    #[test]
    fn parse_usn_keeps_one_char_name() {
        // 1 个字符的文件名记录只有 62 字节，小于带对齐填充的 struct size (64)，不能被当成残缺截断
        let buf = change(5, 0, 0, "a");
        let (_, changes) = parse_usn_records(&buf);
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].name, "a");
    }

    #[test]
    fn volume_device_path_uses_device_form() {
        assert_eq!(volume_device_path("C:\\"), "\\\\.\\C:");
        assert_eq!(volume_device_path("E:/"), "\\\\.\\E:");
    }

    #[test]
    fn parse_usn_normalizes_file_reference_number() {
        // 真实 USN 里引用号带高 16 位序列号：根目录实测是 0x0005_0000_0000_0005
        let buf = change_with_frn(7, USN_REASON_FILE_CREATE, 0, "a.txt", 0x0005_0000_0000_0010, 0x0005_0000_0000_0005);
        let (_, changes) = parse_usn_records(&buf);
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].record_key, "16");
        assert_eq!(changes[0].parent_key, "5");
    }

    #[test]
    fn excludes_match_path_segment() {
        let excludes = vec!["c:\\windows".to_string(), "e:\\node_modules".to_string()];
        assert!(excluded("C:\\Windows\\System32\\cmd.exe", &excludes));
        assert!(!excluded("C:\\WindowsApps\\app.exe", &excludes));
        assert!(!excluded("E:\\project\\node_modules\\a.js", &excludes));
        assert!(excluded("E:\\node_modules\\a.js", &excludes));
    }

    #[test]
    fn skip_hidden_and_system() {
        assert!(skip_attrs(FILE_ATTRIBUTE_HIDDEN, false));
        assert!(skip_attrs(FILE_ATTRIBUTE_SYSTEM, false));
        assert!(!skip_attrs(FILE_ATTRIBUTE_HIDDEN, true));
        assert!(!skip_attrs(0, false));
    }

    #[test]
    fn escape_like_keeps_wildcards_literal() {
        assert_eq!(escape_like("a%b_c\\d"), "a\\%b\\_c\\\\d");
    }

    fn open_test_db() -> Connection {
        let conn = Connection::open_in_memory().expect("建内存索引库");
        init_schema(&conn).expect("建测试表");
        conn
    }

    #[test]
    fn init_schema_repairs_legacy_triggers() {
        // 旧版触发器写的是不存在的 id 列，执行时才会报 no such column: old.id
        let conn = Connection::open_in_memory().expect("建内存库");
        conn.execute_batch(
            "CREATE TABLE files (
                 root TEXT NOT NULL, record_key TEXT NOT NULL, parent_key TEXT NOT NULL,
                 name TEXT NOT NULL, path TEXT NOT NULL UNIQUE, is_dir INTEGER NOT NULL,
                 PRIMARY KEY (root, record_key)
             );
             CREATE VIRTUAL TABLE files_fts USING fts5(
                 name, path, content='files', content_rowid='rowid', tokenize='trigram'
             );
             CREATE TRIGGER files_ad AFTER DELETE ON files BEGIN
                 INSERT INTO files_fts(files_fts, rowid, name, path) VALUES ('delete', old.id, old.name, old.path);
             END;",
        )
        .expect("旧结构");
        init_schema(&conn).expect("升级结构");
        conn.execute("DELETE FROM files", []).expect("清空不再报错");
        conn.execute(
            "INSERT INTO files VALUES ('C:\\', '1', '5', 'a.txt', 'C:\\a.txt', 0)",
            [],
        )
        .expect("写入成功");
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .expect("读版本");
        assert_eq!(version, SCHEMA_VERSION);
    }

    #[test]
    fn apply_entries_upsert_handles_duplicate_path() {
        let mut conn = open_test_db();
        let entries = vec![
            Entry { key: "1".into(), parent_key: "5".into(), name: "a.txt".into(), path: "C:\\a.txt".into(), is_dir: false },
            Entry { key: "2".into(), parent_key: "5".into(), name: "a.txt".into(), path: "C:\\a.txt".into(), is_dir: false },
            Entry { key: "2".into(), parent_key: "5".into(), name: "b.txt".into(), path: "C:\\b.txt".into(), is_dir: false },
        ];
        apply_entries(&mut conn, "C:\\", &entries, &[]).expect("写入");
        let rows: Vec<(String, String)> = conn
            .prepare("SELECT record_key, path FROM files ORDER BY record_key")
            .expect("查 files")
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .expect("遍历")
            .map(|row| row.expect("行"))
            .collect();
        assert_eq!(rows, vec![("2".to_string(), "C:\\b.txt".to_string())]);
    }

    #[test]
    fn apply_entries_handles_rename_swap_and_occupied_path() {
        let entry = |key: &str, path: &str| Entry {
            key: key.into(),
            parent_key: "5".into(),
            name: path.rsplit(['\\', '/']).next().unwrap_or(path).into(),
            path: path.into(),
            is_dir: false,
        };
        let rows_of = |conn: &Connection| -> Vec<(String, String)> {
            conn.prepare("SELECT record_key, path FROM files ORDER BY record_key")
                .expect("查 files")
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
                .expect("遍历")
                .map(|row| row.expect("行"))
                .collect()
        };
        let mut conn = open_test_db();
        apply_entries(&mut conn, "C:\\", &[entry("1", "C:\\a.txt"), entry("2", "C:\\b.txt")], &[])
            .expect("写入初始行");
        // 两个文件互换名字：先改谁都会撞到另一行占着的 path
        apply_entries(&mut conn, "C:\\", &[entry("1", "C:\\b.txt"), entry("2", "C:\\a.txt")], &[])
            .expect("改名交换");
        assert_eq!(
            rows_of(&conn),
            vec![("1".to_string(), "C:\\b.txt".to_string()), ("2".to_string(), "C:\\a.txt".to_string())]
        );
        // 记录键已有的文件改到另一个记录键占着的路径：旧占位行被顶掉
        apply_entries(&mut conn, "C:\\", &[entry("2", "C:\\b.txt")], &[]).expect("覆盖占位路径");
        assert_eq!(rows_of(&conn), vec![("2".to_string(), "C:\\b.txt".to_string())]);
    }

    #[test]
    fn apply_entries_handles_multiple_chunks() {
        let mut conn = open_test_db();
        let entries: Vec<Entry> = (0..UPSERT_CHUNK + 5)
            .map(|i| Entry {
                key: i.to_string(),
                parent_key: "5".into(),
                name: format!("f{i}.txt"),
                path: format!("C:\\f{i}.txt"),
                is_dir: false,
            })
            .collect();
        apply_entries(&mut conn, "C:\\", &entries, &[]).expect("写入");
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM files", [], |row| row.get(0))
            .expect("count");
        assert_eq!(count as usize, UPSERT_CHUNK + 5);
    }

    #[test]
    fn resolve_paths_builds_files_and_applies_excludes() {
        let mut conn = open_test_db();
        conn.execute_batch(PENDING_SCHEMA).expect("建 pending");
        let insert = |conn: &Connection, key: &str, parent: &str, name: &str, is_dir: bool| {
            conn.execute(
                "INSERT INTO pending (root, record_key, parent_key, name, is_dir) VALUES ('C:\\', ?1, ?2, ?3, ?4)",
                params![key, parent, name, is_dir as i32],
            )
            .expect("写 pending");
        };
        insert(&conn, "10", "5", "Work", true);
        insert(&conn, "20", "10", "src", true);
        insert(&conn, "11", "20", "a.md", false);
        insert(&conn, "12", "5", "top.txt", false);
        insert(&conn, "30", "5", "Windows", true);
        insert(&conn, "31", "30", "cmd.exe", false);
        let excludes = vec!["c:\\windows".to_string()];
        resolve_paths(&mut conn, "C:\\", &excludes, |_| {}).expect("解析路径");
        let mut paths: Vec<String> = conn
            .prepare("SELECT path FROM files ORDER BY path")
            .expect("查 files")
            .query_map([], |row| row.get(0))
            .expect("遍历")
            .map(|row| row.expect("行"))
            .collect();
        paths.sort();
        assert_eq!(
            paths,
            vec![
                "C:\\Work".to_string(),
                "C:\\Work\\src".to_string(),
                "C:\\Work\\src\\a.md".to_string(),
                "C:\\top.txt".to_string(),
            ]
        );
        let left: i64 = conn
            .query_row("SELECT COUNT(*) FROM pending", [], |row| row.get(0))
            .expect("count pending");
        assert_eq!(left, 0);
    }

    #[test]
    fn query_short_cjk_term_uses_like() {
        let mut conn = open_test_db();
        apply_entries(
            &mut conn,
            "C:\\",
            &[Entry {
                key: "1".into(),
                parent_key: "5".into(),
                name: "画图.txt".into(),
                path: "C:\\Work\\画图.txt".into(),
                is_dir: false,
            }],
            &[],
        )
        .expect("写入");
        for term in ["画", "画图"] {
            let hits = query_db(
                &conn,
                &QueryInput {
                    terms: vec![term.into()],
                    extensions: vec![],
                    path: String::new(),
                    only_files: None,
                    case_sensitive: false,
                    regex: false,
                    limit: 50,
                },
            )
            .expect("查询");
            assert_eq!(hits.len(), 1, "短词 {term} 应命中");
            assert_eq!(hits[0].name, "画图.txt");
        }
    }

    #[test]
    fn query_fts_trigram_and_filters() {
        let mut conn = open_test_db();
        apply_entries(
            &mut conn,
            "C:\\",
            &[
                Entry {
                    key: "1".into(),
                    parent_key: "5".into(),
                    name: "report-2026.md".into(),
                    path: "C:\\Work\\src\\report-2026.md".into(),
                    is_dir: false,
                },
                Entry {
                    key: "2".into(),
                    parent_key: "5".into(),
                    name: "src".into(),
                    path: "C:\\Work\\src".into(),
                    is_dir: true,
                },
            ],
            &[],
        )
        .expect("写入");
        let hits = query_db(
            &conn,
            &QueryInput {
                terms: vec!["report".into()],
                extensions: vec!["md".into()],
                path: String::new(),
                only_files: Some(true),
                case_sensitive: false,
                regex: false,
                limit: 50,
            },
        )
        .expect("查询");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].name, "report-2026.md");
    }

    #[test]
    fn parent_path_and_rename_subtree() {
        let mut conn = open_test_db();
        apply_entries(
            &mut conn,
            "C:\\",
            &[
                Entry {
                    key: "5".into(),
                    parent_key: "0".into(),
                    name: "C:".into(),
                    path: "C:\\".into(),
                    is_dir: true,
                },
                Entry {
                    key: "10".into(),
                    parent_key: "5".into(),
                    name: "Work".into(),
                    path: "C:\\Work".into(),
                    is_dir: true,
                },
                Entry {
                    key: "11".into(),
                    parent_key: "10".into(),
                    name: "a.md".into(),
                    path: "C:\\Work\\a.md".into(),
                    is_dir: false,
                },
            ],
            &[],
        )
        .expect("写入");
        assert_eq!(parent_path_of_key(&conn, "C:\\", "5"), Some("C:\\".into()));
        assert_eq!(path_of_key(&conn, "C:\\", "11"), Some("C:\\Work\\a.md".into()));
        rename_subtree(&conn, "C:\\", "C:\\Work", "C:\\Projects");
        assert_eq!(path_of_key(&conn, "C:\\", "11"), Some("C:\\Projects\\a.md".into()));
    }
}
