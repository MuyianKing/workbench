//! 按进程的网络字节数：ETW 的内核网络事件 → 按 PID 聚合。
//!
//! ## 为什么是 ETW，为什么应用要整体以管理员运行
//!
//! Windows 没有「普通权限就能读的、按进程的网络字节计数器」：接口表（`net.rs` 的
//! `GetIfTable2`）只有整机合计；`GetPerTcpConnectionEStats` 要逐连接开启收集，而
//! `SetPerTcpConnectionEStats` 与 ETW 的 `StartTrace` 都要求控制事件跟踪会话的权限。
//! 试过「不加管理员、只把账户加进 `Performance Log Users` 组」这条路：`StartTrace` 能过，
//! 但 **`EnableTraceEx2` 打开 `Microsoft-Windows-Kernel-Network` 仍然返回 5（拒绝访问）** ——
//! 内核网络提供者的启用权限硬要求管理员。
//!
//! 所以应用清单直接写 `requireAdministrator`（`app.manifest`）：整个应用以管理员运行，
//! 本模块在应用进程里开会话即可。没有这条权限（开发态 / 便携 exe 被剥离清单）时这条通道报
//! `need-privilege`，界面提示，而不是把「没有数据」画成「没有流量」。
//!
//! 事件源是 `Microsoft-Windows-Kernel-Network` 的四个数据事件族（TCP / UDP × IPv4 / IPv6）：
//! 每条事件的前两个字段就是 **PID 与字节数**，所以不需要 TDH 逐条解字段 ——
//! 访问地址与端口我们也不用，只要把 PID 归堆。
//!
//! | 事件 | 含义 |
//! | --- | --- |
//! | 10 / 11 | TCPv4 发送 / 接收 |
//! | 26 / 27 | TCPv6 发送 / 接收 |
//! | 42 / 43 | UDPv4 发送 / 接收 |
//! | 58 / 59 | UDPv6 发送 / 接收 |
//!
//! 重传（14 / 30）与连接建立 / 关闭这些不算字节，一律忽略。
//!
//! ## 这里只取原始数
//!
//! 与 `net.rs` 同一条口径：Rust 只报「某个 PID 自采样开始以来的累计字节」，
//! 速率 / 按程序合并 / 排序都在 `@workbench/net-meter` 的 process.ts 里算。

use std::collections::HashMap;
use std::mem;
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::Instant;

use serde::Serialize;
use windows_sys::core::GUID;
use windows_sys::Win32::System::Diagnostics::Etw::{
    CloseTrace, ControlTraceW, EnableTraceEx2, OpenTraceW, ProcessTrace, QueryAllTracesW,
    StartTraceW, CONTROLTRACE_HANDLE, EVENT_CONTROL_CODE_ENABLE_PROVIDER, EVENT_RECORD,
    EVENT_TRACE_CONTROL_STOP, EVENT_TRACE_LOGFILEW, EVENT_TRACE_LOGFILEW_0,
    EVENT_TRACE_LOGFILEW_1, EVENT_TRACE_PROPERTIES, EVENT_TRACE_REAL_TIME_MODE,
    PROCESS_TRACE_MODE_EVENT_RECORD, PROCESS_TRACE_MODE_REAL_TIME, PROCESSTRACE_HANDLE,
    WNODE_FLAG_TRACED_GUID,
};

/// 会话名前缀：后面接本进程的 PID。
///
/// 带上 PID 是为了**两个工作台同时开着也各采各的**（开发版与安装版用的是两套数据目录，
/// 但 ETW 会话名是全机器共用的）：同名会话会互相把对方停掉。
const SESSION_PREFIX: &str = "Workbench-Net-Meter";
/// `Microsoft-Windows-Kernel-Network` 的提供者 GUID（`logman query providers` 可查）
const PROVIDER: GUID = GUID {
    data1: 0x7dd4_2a49,
    data2: 0x5329,
    data3: 0x4832,
    data4: [0x8d, 0xfd, 0x43, 0xd9, 0x79, 0x15, 0x3a, 0x88],
};
/// `KERNEL_NETWORK_KEYWORD_IPV4 | KERNEL_NETWORK_KEYWORD_IPV6`：两族数据事件都要
const KEYWORDS: u64 = 0x10 | 0x20;
/// 信息级（这个提供者的事件都在第 4 级）
const LEVEL: u8 = 4;
/// 累计数很久没动的 PID 直接丢掉（PID 复用时不把旧账并到新进程上）
const PRUNE_MS: u64 = 5 * 60 * 1000;
/// Starting 超过这么久还没变成 Running 就判僵死、重建会话（启动时偶发竞态会让会话建不起来，
/// 而 `start` 的幂等守卫遇上卡住的 Starting 会永不重试 —— 只能重启应用。每秒查询时自愈）。
const START_TIMEOUT_MS: u64 = 3000;

static SHARED: OnceLock<Mutex<Shared>> = OnceLock::new();
static CLOCK: OnceLock<Instant> = OnceLock::new();

fn shared() -> MutexGuard<'static, Shared> {
    SHARED
        .get_or_init(|| Mutex::new(Shared::default()))
        .lock()
        .unwrap_or_else(|err| err.into_inner())
}

fn now_ms() -> u64 {
    CLOCK.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// 采样状态。`need-privilege` 是给界面看的：不是「没流量」，是「没权限采集」
/// （应用清单是 requireAdministrator，正常安装版不会走到这一档）。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum State {
    #[default]
    Stopped,
    Starting,
    Running,
    Stopping,
    NeedPrivilege,
    Failed,
}

impl State {
    fn as_str(self) -> &'static str {
        match self {
            State::Running => "ok",
            State::NeedPrivilege => "need-privilege",
            State::Failed => "failed",
            // Stopped / Starting / Stopping：还在起或已经收摊，界面按「采样中」处理
            State::Stopped | State::Starting | State::Stopping => "starting",
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Counting {
    in_octets: u64,
    out_octets: u64,
    /// 最后一次收到该 PID 事件的时刻（毫秒），用来修剪长期不动的账
    touched: u64,
}

#[derive(Default)]
struct Shared {
    state: State,
    /// 最近一次进入 Starting 的时刻（now_ms）。用来识别「卡在 Starting 不动」的僵死启动
    starting_at: u64,
    counters: HashMap<u32, Counting>,
    /// `StartTraceW` 拿到的会话句柄（0 = 没有）
    control: u64,
    /// `OpenTraceW` 拿到的消费句柄（0 = 没有）
    trace: u64,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// 一个 PID 的累计数（`net_process_usage` 原样出给渲染层）
#[derive(Clone, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessCounters {
    pub pid: u32,
    /// 映像文件名（不带目录）；问不到时是空串
    pub name: String,
    pub in_octets: u64,
    pub out_octets: u64,
}

/// 一次查询的回答：状态 + 当前所有有账的 PID
#[derive(Clone, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessUsage {
    pub state: &'static str,
    pub processes: Vec<ProcessCounters>,
}

/// 事件的字节数归上行还是下行
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Direction {
    In,
    Out,
}

/// 哪些事件算字节、算哪个方向。连接建立 / 关闭 / 重传 / 失败都不在里面。
fn direction_of(id: u16) -> Option<Direction> {
    match id {
        10 | 26 | 42 | 58 => Some(Direction::Out),
        11 | 27 | 43 | 59 => Some(Direction::In),
        _ => None,
    }
}

/// 事件 UserData 的前两个字段：PID、字节数（见文件头的事件表）。
///
/// 只取这两个字段是有意的：地址 / 端口在 IPv4 与 IPv6 事件里宽度不同，
/// 而排行只需要 PID。不足 8 字节或数值不合理的记录原样丢掉 —— 宁可少一条，不记歪账。
fn payload_of(user_data: &[u8]) -> Option<(u32, u64)> {
    if user_data.len() < 8 {
        return None;
    }
    let pid = u32::from_ne_bytes([user_data[0], user_data[1], user_data[2], user_data[3]]);
    let size = u32::from_ne_bytes([user_data[4], user_data[5], user_data[6], user_data[7]]);
    if pid == 0 || size == 0 {
        return None;
    }
    Some((pid, size as u64))
}

fn apply(
    counters: &mut HashMap<u32, Counting>,
    direction: Direction,
    pid: u32,
    size: u64,
    touched: u64,
) {
    let entry = counters.entry(pid).or_default();
    match direction {
        Direction::In => entry.in_octets = entry.in_octets.saturating_add(size),
        Direction::Out => entry.out_octets = entry.out_octets.saturating_add(size),
    }
    entry.touched = touched;
}

/// 一条 ETW 事件进来：认方向、抠 PID 与字节数、进账。
///
/// 与 Win32 那一段分开，合成数据就能覆盖（真会话要采集权限，CI 跑不了）。
fn record_event(id: u16, user_data: &[u8], counters: &mut HashMap<u32, Counting>, touched: u64) {
    let Some(direction) = direction_of(id) else {
        return;
    };
    let Some((pid, size)) = payload_of(user_data) else {
        return;
    };
    apply(counters, direction, pid, size, touched);
}

fn prune(counters: &mut HashMap<u32, Counting>, now: u64) {
    counters.retain(|_, entry| now.saturating_sub(entry.touched) < PRUNE_MS);
}

/// ETW 回调：跑在 `ProcessTrace` 那条线程上，**必须快**（每包一条事件）。
unsafe extern "system" fn on_event(record: *mut EVENT_RECORD) {
    if record.is_null() {
        return;
    }
    let record = &*record;
    let timestamp = now_ms();
    let length = record.UserDataLength as usize;
    if length == 0 || record.UserData.is_null() {
        return;
    }
    let user_data = std::slice::from_raw_parts(record.UserData.cast::<u8>(), length);
    let mut state = shared();
    record_event(
        record.EventHeader.EventDescriptor.Id,
        user_data,
        &mut state.counters,
        timestamp,
    );
}

/// 构造 `EVENT_TRACE_PROPERTIES`（尾部跟着会话名）。返回的缓冲必须活到 StartTrace 返回。
///
/// 用 `Vec<u64>` 而不是 `Vec<u8>`：那张表要求 8 字节对齐，按 u8 申请到的缓冲不保证对齐
/// （`system.rs` 读 TCP 表时用 `Vec<u32>` 是同一条理由）。
fn properties(name: &[u16]) -> Vec<u64> {
    let header = mem::size_of::<EVENT_TRACE_PROPERTIES>();
    let total = header + name.len() * 2;
    let mut buffer = vec![0u64; total.div_ceil(8)];
    let props = buffer.as_mut_ptr().cast::<EVENT_TRACE_PROPERTIES>();
    unsafe {
        (*props).Wnode.BufferSize = total as u32;
        (*props).Wnode.Flags = WNODE_FLAG_TRACED_GUID;
        // QPC 时间戳；实时会话不落盘，环形缓冲够用即可
        (*props).Wnode.ClientContext = 1;
        (*props).LogFileMode = EVENT_TRACE_REAL_TIME_MODE;
        (*props).BufferSize = 32;
        (*props).MinimumBuffers = 4;
        (*props).MaximumBuffers = 64;
        (*props).FlushTimer = 1;
        (*props).LoggerNameOffset = header as u32;
        // LogFileNameOffset 保持 0：不写文件
        std::ptr::copy_nonoverlapping(
            name.as_ptr(),
            buffer.as_mut_ptr().cast::<u8>().add(header).cast::<u16>(),
            name.len(),
        );
    }
    buffer
}

fn session_name() -> Vec<u16> {
    let mut name: Vec<u16> = format!("{SESSION_PREFIX}-{}", std::process::id())
        .encode_utf16()
        .collect();
    name.push(0);
    name
}

/// 停掉一个按名字叫出来的会话（上一次应用崩掉留下的同名会话会挡住这次启动）
fn stop_named(name: &[u16]) {
    let props = properties(name);
    unsafe {
        ControlTraceW(
            CONTROLTRACE_HANDLE { Value: 0 },
            name.as_ptr(),
            props.as_ptr() as *mut EVENT_TRACE_PROPERTIES,
            EVENT_TRACE_CONTROL_STOP,
        );
    }
}

/// 停掉所有本功能遗留的 ETW 会话（`Workbench-Net-Meter-*`）。
///
/// 应用退出（尤其是 dev 热重启 / 强停）时来不及 `stop()`，上一次的会话会留在系统里、
/// 进程已经死了却还开着 `Microsoft-Windows-Kernel-Network` provider。多个实时会话同时启
/// 用这同一个 provider 时，**新会话的 `ProcessTrace` 收不到任何事件**（2026-12-15 实测：
/// 清掉 12 个残留会话后，同一个正在跑的应用回调从 0 立刻涨到几千/秒）。所以启动时不光要停
/// 自己名字那条（`stop_named`），还要把所有前缀相同的残留会话清干净。
///
/// `QueryAllTracesW` 返回每个会话的 `EVENT_TRACE_PROPERTIES`，会话名紧跟在结构尾部
/// （`LoggerNameOffset` 处）；逐一取出来按前缀判断。`QueryAllTracesW` 只查不写，不需要额外权限。
fn stop_stale_sessions() {
    const MAX_SESSIONS: u32 = 64;
    // 每条会话一块属性缓冲：结构大小 + 会话名（比完整会话名宽裕）
    const PROP_BYTES: usize = 4096;
    let mut buffers = vec![0u64; (PROP_BYTES / 8) * MAX_SESSIONS as usize];
    let mut props: Vec<*mut EVENT_TRACE_PROPERTIES> = (0..MAX_SESSIONS)
        .map(|i| unsafe {
            let p = buffers
                .as_mut_ptr()
                .add(i as usize * (PROP_BYTES / 8))
                .cast::<EVENT_TRACE_PROPERTIES>();
            // **必须**先把每块属性的 Wnode.BufferSize 设为缓冲大小：QueryAllTracesW 据此
            // 知道该往哪儿写。漏了这一步它会返回成功但 count=0（2026-12-16 实测：
            // 漏掉时枚举不到任何会话，修复版的清理逻辑等于没跑，残留会话只能靠重启清）。
            (*p).Wnode.BufferSize = PROP_BYTES as u32;
            p
        })
        .collect();
    let mut count = 0u32;
    let status = unsafe {
        QueryAllTracesW(props.as_mut_ptr(), MAX_SESSIONS, &mut count)
    };
    if status != 0 {
        crate::error_log::warn("网速球", format!("枚举 ETW 会话失败（Win32 错误码 {status}）"));
        return;
    }
    let prefix = SESSION_PREFIX.encode_utf16().collect::<Vec<_>>();
    for &p in props.iter().take(count as usize) {
        let offset = unsafe { (*p).LoggerNameOffset } as usize;
        if offset == 0 || offset >= PROP_BYTES {
            continue;
        }
        let name_ptr = unsafe { (p.cast::<u8>()).add(offset).cast::<u16>() };
        // 读出会话名（到 0 结尾）；只认前缀，停掉本功能的所有残留
        let mut name = Vec::new();
        for i in 0..128 {
            let c = unsafe { *name_ptr.add(i) };
            if c == 0 {
                break;
            }
            name.push(c);
        }
        if name.starts_with(&prefix) {
            unsafe {
                ControlTraceW(
                    CONTROLTRACE_HANDLE { Value: 0 },
                    name_ptr,
                    p,
                    EVENT_TRACE_CONTROL_STOP,
                );
            }
        }
    }
}

fn stop_control(control: u64, name: &[u16]) {
    let props = properties(name);
    unsafe {
        ControlTraceW(
            CONTROLTRACE_HANDLE { Value: control },
            name.as_ptr(),
            props.as_ptr() as *mut EVENT_TRACE_PROPERTIES,
            EVENT_TRACE_CONTROL_STOP,
        );
    }
}

/// 开会话 → 开提供者 → 消费。**要求管理员**（应用清单已经提权）；
/// 没权限时返回 `NeedPrivilege` 由界面提示。
fn session_thread() {
    let name = session_name();
    // 清掉所有遗留会话（自己名字的 + 之前进程崩溃/热重启留下的），否则多个会话同时开
    // 同一个 kernel-network provider 会让新会话的 ProcessTrace 收不到事件（见 stop_stale_sessions）
    stop_stale_sessions();

    let props = properties(&name);
    let mut control = CONTROLTRACE_HANDLE { Value: 0 };
    let mut status = unsafe {
        StartTraceW(
            &mut control,
            name.as_ptr(),
            props.as_ptr() as *mut EVENT_TRACE_PROPERTIES,
        )
    };
    if status == 183 {
        // ERROR_ALREADY_EXISTS：上面那次没停掉（多半是刚退出），再停一次重试
        stop_named(&name);
        status = unsafe {
            StartTraceW(
                &mut control,
                name.as_ptr(),
                props.as_ptr() as *mut EVENT_TRACE_PROPERTIES,
            )
        };
    }
    if status == 5 {
        // ERROR_ACCESS_DENIED：没以管理员运行（开发态 / 便携 exe）
        shared().state = State::NeedPrivilege;
        return;
    }
    if status != 0 {
        crate::error_log::error("网速球", format!("开 ETW 会话失败（Win32 错误码 {status}）"));
        shared().state = State::Failed;
        return;
    }

    let enabled = unsafe {
        EnableTraceEx2(
            control,
            &PROVIDER,
            EVENT_CONTROL_CODE_ENABLE_PROVIDER,
            LEVEL,
            KEYWORDS,
            0,
            0,
            std::ptr::null(),
        )
    };
    if enabled != 0 {
        crate::error_log::error(
            "网速球",
            format!("开启内核网络事件失败（Win32 错误码 {enabled}）"),
        );
        stop_control(control.Value, &name);
        shared().state = State::Failed;
        return;
    }

    // 会话已经起来了：窗口在这一小段里关掉的话，收摊前先退出
    if shared().state == State::Stopping {
        stop_control(control.Value, &name);
        shared().state = State::Stopped;
        return;
    }

    let mut logfile = EVENT_TRACE_LOGFILEW {
        LoggerName: name.as_ptr() as *mut u16,
        Anonymous1: EVENT_TRACE_LOGFILEW_0 {
            ProcessTraceMode: PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD,
        },
        Anonymous2: EVENT_TRACE_LOGFILEW_1 {
            EventRecordCallback: Some(on_event),
        },
        ..Default::default()
    };

    let trace = unsafe { OpenTraceW(&mut logfile) };
    if trace.Value == 0 || trace.Value == u64::MAX {
        stop_control(control.Value, &name);
        shared().state = State::Failed;
        return;
    }

    let stopped_early = {
        let mut state = shared();
        if state.state == State::Stopping {
            // 起会话这一小段里窗口关掉了：这条会话我们自己收，别让它去 ProcessTrace 里等
            true
        } else {
            state.control = control.Value;
            state.trace = trace.Value;
            state.state = State::Running;
            false
        }
    };
    if stopped_early {
        unsafe {
            CloseTrace(trace);
        }
        stop_control(control.Value, &name);
        shared().state = State::Stopped;
        return;
    }

    // 阻塞到会话被停（或窗口关掉时 stop 调 ControlTrace / CloseTrace）。
    // 返回值在「主动收摊」时本来就不是 0，不当失败记。
    unsafe {
        ProcessTrace(&trace, 1, std::ptr::null(), std::ptr::null());
        CloseTrace(trace);
    }
    {
        let mut state = shared();
        state.control = 0;
        state.trace = 0;
        if state.state == State::Running || state.state == State::Stopping {
            state.state = State::Stopped;
        }
    }
}

/// 开采样（球窗口出现时）。已经在跑 / 没权限时重复调用无副作用。
pub fn start() {
    {
        let mut state = shared();
        if matches!(state.state, State::Starting | State::Running | State::NeedPrivilege) {
            return;
        }
        state.state = State::Starting;
        state.starting_at = now_ms();
    }
    let thread = std::thread::spawn(session_thread);
    shared().thread = Some(thread);
}

/// 每秒查询时兜底：会话卡在 Starting（启动竞态导致 session_thread 没能推进到 Running）时，
/// 强制收掉僵死线程、清掉残留会话重来。正常 Running 完全不碰。
fn ensure_running() {
    let stuck = {
        let state = shared();
        state.state == State::Starting && now_ms().saturating_sub(state.starting_at) > START_TIMEOUT_MS
    };
    if !stuck {
        return;
    }
    // 先把状态从 Starting 摘下来，stop() 才会真正去收线程（它只处理 Starting / Running）
    {
        let mut state = shared();
        state.state = State::Stopping;
        if state.control != 0 {
            stop_control(state.control, &session_name());
            state.control = 0;
        }
    }
    if let Some(thread) = shared().thread.take() {
        let _ = thread.join();
    }
    shared().state = State::Stopped;
    start();
}

/// 收采样（球窗口关掉时）。停会话、关消费、等那条线程退干净 —— 同名的下一次启动才不会撞车。
pub fn stop() {
    let (control, trace) = {
        let mut state = shared();
        if !matches!(state.state, State::Starting | State::Running) {
            // 没在跑：顺手把已经结束的线程收掉
            state.thread.take();
            return;
        }
        state.state = State::Stopping;
        (state.control, state.trace)
    };
    let name = session_name();
    if control != 0 {
        stop_control(control, &name);
    }
    if trace != 0 {
        unsafe {
            CloseTrace(PROCESSTRACE_HANDLE { Value: trace });
        }
    }
    // 会话线程随后把状态改成 Stopped；在这里等它退干净，下一次 start 才不会和它抢同一个会话名
    let thread = shared().thread.take();
    if let Some(thread) = thread {
        let _ = thread.join();
    }
}

/// 取一次当前累计数（顺手剪掉长期不动的账）。返回状态与 `(pid, in, out)`。
fn collect_counters() -> (&'static str, Vec<(u32, u64, u64)>) {
    let now = now_ms();
    let mut shared = shared();
    prune(&mut shared.counters, now);
    let counters = shared
        .counters
        .iter()
        .map(|(pid, entry)| (*pid, entry.in_octets, entry.out_octets))
        .collect();
    (shared.state.as_str(), counters)
}

/// 读一次各 PID 的累计数（前端每秒问一次）。
///
/// 状态不是 `ok` 时返回空表 + 状态，不去逐个进程问名字 —— 「没权限 / 没起来」与
/// 「没流量」必须在界面上分得开。
#[tauri::command(async)]
pub fn net_process_usage() -> ProcessUsage {
    // 球开着但会话卡在 Starting 时自愈重建（启动竞态兜底，见 ensure_running）
    ensure_running();
    let (state, counters) = collect_counters();
    if state != "ok" {
        return ProcessUsage {
            state,
            processes: Vec::new(),
        };
    }
    let processes = counters
        .into_iter()
        .map(|(pid, in_octets, out_octets)| ProcessCounters {
            pid,
            name: crate::system::process_name_of(pid).unwrap_or_default(),
            in_octets,
            out_octets,
        })
        .collect();
    ProcessUsage { state, processes }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 只认四个数据事件族的方向() {
        for id in [10, 26, 42, 58] {
            assert_eq!(direction_of(id), Some(Direction::Out), "事件 {id} 该算上行");
        }
        for id in [11, 27, 43, 59] {
            assert_eq!(direction_of(id), Some(Direction::In), "事件 {id} 该算下行");
        }
        // 连接建立 / 关闭 / 重传 / 失败不算字节
        for id in [12, 13, 14, 15, 16, 17, 18, 28, 30, 31, 32, 34, 49] {
            assert_eq!(direction_of(id), None, "事件 {id} 不该进账");
        }
    }

    #[test]
    fn 从事件前两个字段抠出_pid_与字节数() {
        let mut data = Vec::new();
        data.extend_from_slice(&1234u32.to_ne_bytes());
        data.extend_from_slice(&65_536u32.to_ne_bytes());
        // 后面的地址与端口不管（IPv4 / IPv6 宽度不同）
        data.extend_from_slice(&[0x7f, 0, 0, 1]);
        assert_eq!(payload_of(&data), Some((1234, 65_536)));
    }

    #[test]
    fn 过短的记录与零值不进账() {
        assert_eq!(payload_of(&[]), None);
        assert_eq!(payload_of(&[1, 2, 3]), None);
        let mut zero_pid = Vec::new();
        zero_pid.extend_from_slice(&0u32.to_ne_bytes());
        zero_pid.extend_from_slice(&100u32.to_ne_bytes());
        assert_eq!(payload_of(&zero_pid), None);
        let mut zero_size = Vec::new();
        zero_size.extend_from_slice(&4u32.to_ne_bytes());
        zero_size.extend_from_slice(&0u32.to_ne_bytes());
        assert_eq!(payload_of(&zero_size), None);
    }

    #[test]
    fn 上下行分别累加() {
        let mut counters = HashMap::new();
        apply(&mut counters, Direction::In, 7, 100, 1);
        apply(&mut counters, Direction::Out, 7, 20, 2);
        apply(&mut counters, Direction::In, 7, 50, 3);
        let entry = counters.get(&7).expect("应该有账");
        assert_eq!(entry.in_octets, 150);
        assert_eq!(entry.out_octets, 20);
        assert_eq!(entry.touched, 3);
    }

    #[test]
    fn 事件进来走完整条路() {
        let mut counters = HashMap::new();
        let mut data = Vec::new();
        data.extend_from_slice(&9u32.to_ne_bytes());
        data.extend_from_slice(&300u32.to_ne_bytes());

        record_event(11, &data, &mut counters, 10);
        record_event(10, &data, &mut counters, 11);
        // 非数据事件原样忽略
        record_event(12, &data, &mut counters, 12);

        let entry = counters.get(&9).expect("应该有账");
        assert_eq!(entry.in_octets, 300);
        assert_eq!(entry.out_octets, 300);
        assert_eq!(entry.touched, 11);
    }

    #[test]
    fn 累计不溢出() {
        let mut counters = HashMap::new();
        counters.insert(
            1,
            Counting {
                in_octets: u64::MAX - 1,
                out_octets: u64::MAX,
                touched: 0,
            },
        );
        apply(&mut counters, Direction::In, 1, 10, 1);
        apply(&mut counters, Direction::Out, 1, 10, 1);
        let entry = counters.get(&1).expect("应该有账");
        assert_eq!(entry.in_octets, u64::MAX);
        assert_eq!(entry.out_octets, u64::MAX);
    }

    #[test]
    fn 长期不动的账被修剪() {
        let mut counters = HashMap::new();
        apply(&mut counters, Direction::In, 1, 10, 0);
        apply(&mut counters, Direction::In, 2, 10, PRUNE_MS);
        prune(&mut counters, PRUNE_MS);
        assert!(!counters.contains_key(&1), "五分钟没动的账该丢掉");
        assert!(counters.contains_key(&2), "刚动过的账要留着");
    }

    #[test]
    fn 属性缓冲里名字紧跟结构体() {
        let name = session_name();
        let props = properties(&name);
        // 缓冲按 8 字节对齐申请（Vec<u64>），字节长度向上取整
        let expected = mem::size_of::<EVENT_TRACE_PROPERTIES>() + name.len() * 2;
        assert!(props.len() * 8 >= expected);
        let bytes = props.as_ptr().cast::<u8>();
        let header = bytes.cast::<EVENT_TRACE_PROPERTIES>();
        unsafe {
            assert_eq!((*header).Wnode.BufferSize as usize, expected);
            assert_eq!(
                (*header).LoggerNameOffset as usize,
                mem::size_of::<EVENT_TRACE_PROPERTIES>()
            );
            let stored = std::slice::from_raw_parts(
                bytes.add((*header).LoggerNameOffset as usize).cast::<u16>(),
                name.len(),
            );
            assert_eq!(stored, name.as_slice());
        }
    }
}
