//! 远程协助开机服务：不依赖用户登录，开机即把无界面被控端拉起在
//! 活动控制台会话里（SYSTEM），登录前（登录界面 / 锁屏）也能被远程控制。
//!
//! - 本文件实现 `--remote-service <remote data dir>`：SCM 服务（`WorkbenchRemote`，LocalSystem，自动启动）。
//!   服务本身在会话 0，只做监督：活动控制台会话里有 `winlogon.exe` 就复制它的 SYSTEM 令牌、用
//!   `CreateProcessAsUserW`（失败回退 `CreateProcessWithTokenW`）在同一会话拉起 `--remote-host <data dir>`。
//! - 交互会话里出现主界面 `workbench.exe`（非 SYSTEM、非本服务拉起的宿主 / 其子进程）时：写 `host.stop`
//!   让无界面宿主优雅退出（GUI 启动时也会写同一个停止标志并等它退出，见 `wait_for_headless_host`）；
//!   主界面退出 / 注销后自动把宿主拉回来。
//! - 托盘界面仍由任务计划程序的登录任务以最高权限拉起（提权清单的 GUI 不能从 SYSTEM 服务静默拉起）。
//! - `install` / `uninstall` 供 `commands::set_autostart` 调用（只碰 `WorkbenchRemote` 服务）；
//!   NSIS 安装 / 卸载钩子按同名服务停、删与拉起（见 `nsis-hooks.nsh`）。

use crate::remote_host::{HOST_PID_FILE, HOST_STOP_FILE};
use std::collections::HashMap;
use std::ffi::OsStr;
use std::io::Write;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_SERVICE_ALREADY_RUNNING, ERROR_SERVICE_DOES_NOT_EXIST,
    ERROR_SERVICE_MARKED_FOR_DELETE, HANDLE, LUID, NO_ERROR, WAIT_TIMEOUT,
};
use windows_sys::Win32::Security::{
    AdjustTokenPrivileges, DuplicateTokenEx, GetTokenInformation, LookupPrivilegeValueW, LUID_AND_ATTRIBUTES,
    SE_PRIVILEGE_ENABLED, SID, SecurityImpersonation, TOKEN_ADJUST_PRIVILEGES, TOKEN_ALL_ACCESS, TOKEN_ASSIGN_PRIMARY,
    TOKEN_DUPLICATE, TOKEN_PRIVILEGES, TOKEN_QUERY, TOKEN_USER, TokenPrimary, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::DELETE;
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::RemoteDesktop::{ProcessIdToSessionId, WTSGetActiveConsoleSessionId};
use windows_sys::Win32::System::Services::{
    ChangeServiceConfig2W, ChangeServiceConfigW, CloseServiceHandle, ControlService, CreateServiceW, DeleteService,
    OpenSCManagerW, OpenServiceW, QueryServiceStatus, RegisterServiceCtrlHandlerExW, SERVICE_ACCEPT_SHUTDOWN,
    SERVICE_ACCEPT_STOP, SERVICE_ALL_ACCESS, SERVICE_AUTO_START, SERVICE_CHANGE_CONFIG, SERVICE_CONFIG_DESCRIPTION,
    SERVICE_CONTROL_INTERROGATE, SERVICE_CONTROL_SHUTDOWN, SERVICE_CONTROL_STOP, SERVICE_DESCRIPTIONW,
    SERVICE_ERROR_NORMAL, SERVICE_NO_CHANGE, SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_START,
    SERVICE_START_PENDING, SERVICE_STATUS, SERVICE_STATUS_HANDLE, SERVICE_STOP, SERVICE_STOP_PENDING, SERVICE_STOPPED,
    SERVICE_FAILURE_ACTIONSW, SERVICE_TABLE_ENTRYW, SERVICE_WIN32_OWN_PROCESS, SC_ACTION, SC_ACTION_RESTART,
    SC_MANAGER_CONNECT, SC_MANAGER_CREATE_SERVICE, SERVICE_CONFIG_FAILURE_ACTIONS, SetServiceStatus,
    StartServiceCtrlDispatcherW, StartServiceW,
};
use windows_sys::Win32::System::Threading::{
    CreateProcessAsUserW, CreateProcessWithTokenW, GetCurrentProcess, OpenProcess, OpenProcessToken,
    QueryFullProcessImageNameW, TerminateProcess, WaitForSingleObject, CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT,
    PROCESS_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE, STARTUPINFOW,
};

/// 服务名（NSIS 安装 / 卸载钩子 nsis-hooks.nsh 里同名）
pub const SERVICE_NAME: &str = "WorkbenchRemote";
const SERVICE_DISPLAY_NAME: &str = "Workbench 远程协助服务";
const SERVICE_DESCRIPTION: &str = "开机即运行 Workbench 远程协助被控端，不依赖用户登录";

// ---------------------------------------------------------------- 服务安装 / 卸载（set_autostart 调用）

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn wide_os(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

/// 建 / 更新 `WorkbenchRemote` 服务并确保它已启动。ImagePath 带启用者那份远程数据目录
/// （服务跑在 SYSTEM，自己的 %APPDATA% 不是用户的）。
pub fn install(data_dir: &Path) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("定位程序位置失败（{e}）"))?;
    let _ = std::fs::create_dir_all(data_dir);
    let bin = format!("\"{}\" --remote-service \"{}\"", exe.display(), data_dir.display());
    unsafe {
        let scm = OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT | SC_MANAGER_CREATE_SERVICE);
        if scm.is_null() {
            return Err(format!("打开服务管理器失败：{}", std::io::Error::last_os_error()));
        }
        let name = wide(SERVICE_NAME);
        let display = wide(SERVICE_DISPLAY_NAME);
        let bin_w = wide(&bin);
        let mut svc = OpenServiceW(scm, name.as_ptr(), SERVICE_CHANGE_CONFIG | SERVICE_START | SERVICE_QUERY_STATUS);
        if svc.is_null() {
            if GetLastError() != ERROR_SERVICE_DOES_NOT_EXIST {
                let err = std::io::Error::last_os_error();
                CloseServiceHandle(scm);
                return Err(format!("打开远程协助服务失败：{err}"));
            }
            svc = CreateServiceW(
                scm,
                name.as_ptr(),
                display.as_ptr(),
                SERVICE_ALL_ACCESS,
                SERVICE_WIN32_OWN_PROCESS,
                SERVICE_AUTO_START,
                SERVICE_ERROR_NORMAL,
                bin_w.as_ptr(),
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
            );
            if svc.is_null() {
                let err = std::io::Error::last_os_error();
                CloseServiceHandle(scm);
                return Err(format!("创建远程协助服务失败：{err}"));
            }
        } else if ChangeServiceConfigW(
            svc,
            SERVICE_NO_CHANGE,
            SERVICE_AUTO_START,
            SERVICE_ERROR_NORMAL,
            bin_w.as_ptr(),
            std::ptr::null(),
            std::ptr::null_mut(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            display.as_ptr(),
        ) == 0
        {
            let err = std::io::Error::last_os_error();
            CloseServiceHandle(svc);
            CloseServiceHandle(scm);
            return Err(format!("更新远程协助服务失败：{err}"));
        }
        let mut desc = wide(SERVICE_DESCRIPTION);
        let sd = SERVICE_DESCRIPTIONW { lpDescription: desc.as_mut_ptr() };
        let _ = ChangeServiceConfig2W(svc, SERVICE_CONFIG_DESCRIPTION, &sd as *const _ as *const core::ffi::c_void);
        // 服务意外退出时由 SCM 自动拉起（5s / 10s / 30s，一天零重置）
        let mut actions = [
            SC_ACTION { Type: SC_ACTION_RESTART, Delay: 5000 },
            SC_ACTION { Type: SC_ACTION_RESTART, Delay: 10000 },
            SC_ACTION { Type: SC_ACTION_RESTART, Delay: 30000 },
        ];
        let fa = SERVICE_FAILURE_ACTIONSW {
            dwResetPeriod: 86400,
            lpRebootMsg: std::ptr::null_mut(),
            lpCommand: std::ptr::null_mut(),
            cActions: actions.len() as u32,
            lpsaActions: actions.as_mut_ptr(),
        };
        let _ = ChangeServiceConfig2W(svc, SERVICE_CONFIG_FAILURE_ACTIONS, &fa as *const _ as *const core::ffi::c_void);

        let mut st = status_zeroed();
        if QueryServiceStatus(svc, &mut st) != 0 && st.dwCurrentState == SERVICE_STOPPED && StartServiceW(svc, 0, std::ptr::null()) == 0 {
            let err = GetLastError();
            if err != ERROR_SERVICE_ALREADY_RUNNING {
                let msg = std::io::Error::last_os_error().to_string();
                CloseServiceHandle(svc);
                CloseServiceHandle(scm);
                return Err(format!("启动远程协助服务失败：{msg}"));
            }
        }
        CloseServiceHandle(svc);
        CloseServiceHandle(scm);
    }
    Ok(())
}

/// 停止并删除 `WorkbenchRemote` 服务；本来就没装算成功。
pub fn uninstall() -> Result<(), String> {
    unsafe {
        let scm = OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT);
        if scm.is_null() {
            return Err(format!("打开服务管理器失败：{}", std::io::Error::last_os_error()));
        }
        let name = wide(SERVICE_NAME);
        let svc = OpenServiceW(scm, name.as_ptr(), SERVICE_STOP | SERVICE_QUERY_STATUS | DELETE);
        if svc.is_null() {
            let err = GetLastError();
            let io_err = std::io::Error::last_os_error();
            CloseServiceHandle(scm);
            if err == ERROR_SERVICE_DOES_NOT_EXIST {
                return Ok(());
            }
            return Err(format!("打开远程协助服务失败：{io_err}"));
        }
        let mut st = status_zeroed();
        if QueryServiceStatus(svc, &mut st) != 0 && st.dwCurrentState != SERVICE_STOPPED {
            let mut tmp = status_zeroed();
            let _ = ControlService(svc, SERVICE_CONTROL_STOP, &mut tmp);
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(8) {
                if QueryServiceStatus(svc, &mut st) != 0 && st.dwCurrentState == SERVICE_STOPPED {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        let ok = DeleteService(svc) != 0;
        let err = GetLastError();
        let io_err = std::io::Error::last_os_error();
        CloseServiceHandle(svc);
        CloseServiceHandle(scm);
        if ok || err == ERROR_SERVICE_DOES_NOT_EXIST || err == ERROR_SERVICE_MARKED_FOR_DELETE {
            Ok(())
        } else {
            Err(format!("删除远程协助服务失败：{io_err}"))
        }
    }
}

fn status_zeroed() -> SERVICE_STATUS {
    SERVICE_STATUS {
        dwServiceType: 0,
        dwCurrentState: 0,
        dwControlsAccepted: 0,
        dwWin32ExitCode: 0,
        dwServiceSpecificExitCode: 0,
        dwCheckPoint: 0,
        dwWaitHint: 0,
    }
}

// ---------------------------------------------------------------- SCM 服务模式（--remote-service）

static DATA_DIR: OnceLock<PathBuf> = OnceLock::new();
static STOP: AtomicBool = AtomicBool::new(false);
static SERVICE_STATE: AtomicU32 = AtomicU32::new(SERVICE_STOPPED);
static STATUS_HANDLE: AtomicPtr<core::ffi::c_void> = AtomicPtr::new(std::ptr::null_mut());

fn service_log(data_dir: &Path, msg: &str) {
    let dir = data_dir.join("logs");
    let _ = std::fs::create_dir_all(&dir);
    let line = format!("{} SERVICE {msg}\n", ppdesk_core::filelog::iso_now());
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("service.log")) {
        let _ = f.write_all(line.as_bytes());
    }
}

fn report_status(state: u32, controls: u32, wait_hint: u32) {
    let h = STATUS_HANDLE.load(Ordering::SeqCst);
    SERVICE_STATE.store(state, Ordering::SeqCst);
    if h.is_null() {
        return;
    }
    let st = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: state,
        dwControlsAccepted: controls,
        dwWin32ExitCode: NO_ERROR,
        dwServiceSpecificExitCode: 0,
        dwCheckPoint: 0,
        dwWaitHint: wait_hint,
    };
    unsafe {
        SetServiceStatus(h as SERVICE_STATUS_HANDLE, &st);
    }
}

unsafe extern "system" fn service_ctrl(dwcontrol: u32, _event_type: u32, _event_data: *mut core::ffi::c_void, _context: *mut core::ffi::c_void) -> u32 {
    match dwcontrol {
        SERVICE_CONTROL_INTERROGATE => {
            let state = SERVICE_STATE.load(Ordering::SeqCst);
            let controls = if state == SERVICE_RUNNING { SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN } else { 0 };
            report_status(state, controls, 0);
        }
        SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN if !STOP.swap(true, Ordering::SeqCst) => {
            report_status(SERVICE_STOP_PENDING, 0, 5000);
        }
        _ => {}
    }
    NO_ERROR
}

unsafe extern "system" fn service_main(_argc: u32, _argv: *mut *mut u16) {
    let name = wide(SERVICE_NAME);
    let handle = RegisterServiceCtrlHandlerExW(name.as_ptr(), Some(service_ctrl), std::ptr::null());
    if handle.is_null() {
        return;
    }
    STATUS_HANDLE.store(handle, Ordering::SeqCst);
    STOP.store(false, Ordering::SeqCst);
    report_status(SERVICE_START_PENDING, 0, 3000);
    let data_dir = DATA_DIR.get().cloned().unwrap_or_default();
    report_status(SERVICE_RUNNING, SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN, 0);
    supervise(&data_dir);
    report_status(SERVICE_STOPPED, 0, 0);
}

/// `--remote-service <remote data dir>`：进 SCM 服务分发（由服务控制管理器启动，不是用户启动的进程）。
pub fn run_service_cli(args: &[std::ffi::OsString]) -> i32 {
    let Some(dir) = args.first() else {
        return 2;
    };
    let _ = DATA_DIR.set(PathBuf::from(dir));
    let mut name = wide(SERVICE_NAME);
    let table = [
        SERVICE_TABLE_ENTRYW { lpServiceName: name.as_mut_ptr(), lpServiceProc: Some(service_main) },
        SERVICE_TABLE_ENTRYW { lpServiceName: std::ptr::null_mut(), lpServiceProc: None },
    ];
    let ok = unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) };
    if ok == 0 {
        // 不是由 SCM 启动（比如手动敲命令）：直接退出
        return 1;
    }
    0
}

// ---------------------------------------------------------------- 监督循环

struct ChildProc {
    handle: HANDLE,
    pid: u32,
    started: Instant,
}

impl ChildProc {
    fn alive(&self) -> bool {
        unsafe { WaitForSingleObject(self.handle, 0) == WAIT_TIMEOUT }
    }
}

fn sleep_interruptible(ms: u64) {
    let end = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < end && !STOP.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// 服务主循环：交互会话里没有主界面就保证无界面宿主在活动控制台会话里跑着；
/// 主界面一出现就停宿主（同一设备 ID 不能同时连信令），主界面退出 / 注销后拉回来。
fn supervise(data_dir: &Path) {
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => {
            service_log(data_dir, &format!("定位自身路径失败：{e}"));
            return;
        }
    };
    for priv_name in ["SeDebugPrivilege", "SeAssignPrimaryTokenPrivilege", "SeImpersonatePrivilege", "SeIncreaseQuotaPrivilege"] {
        enable_privilege(priv_name);
    }
    let _ = std::fs::remove_file(data_dir.join(HOST_STOP_FILE));
    // 上一轮服务异常退出可能留下孤儿宿主：先结束它，自己重新拉起受监督的
    if let Some(pid) = read_alive_pid(&data_dir.join(HOST_PID_FILE), &exe) {
        if let Some(h) = open_process_any(pid) {
            unsafe {
                TerminateProcess(h, 1);
                WaitForSingleObject(h, 2000);
                CloseHandle(h);
            }
            service_log(data_dir, &format!("清理残留的无界面宿主 pid {pid}"));
        }
    }
    let _ = std::fs::remove_file(data_dir.join(HOST_PID_FILE));

    let mut child: Option<ChildProc> = None;
    let mut last_try: Option<Instant> = None;
    let mut fails: u32 = 0;
    service_log(data_dir, &format!("远程协助服务已启动（数据目录 {}）", data_dir.display()));
    while !STOP.load(Ordering::SeqCst) {
        // 有主界面（用户会话里的 workbench.exe 主进程）就让出信令连接
        let host_pid = child.as_ref().map(|c| c.pid).or_else(|| read_alive_pid(&data_dir.join(HOST_PID_FILE), &exe));
        if !find_gui_processes(&exe, host_pid).is_empty() {
            if let Some(mut c) = child.take() {
                stop_host(&mut c, data_dir, "主界面启动，交接");
                last_try = None;
                fails = 0;
            }
            sleep_interruptible(500);
            continue;
        }
        if let Some(c) = child.as_ref() {
            if !c.alive() {
                let lived = c.started.elapsed();
                let pid = c.pid;
                unsafe {
                    CloseHandle(c.handle);
                }
                child = None;
                service_log(data_dir, &format!("无界面宿主 pid {pid} 退出（运行 {}ms）", lived.as_millis()));
                if lived < Duration::from_secs(10) {
                    fails = (fails + 1).min(4);
                } else {
                    fails = 0;
                }
                last_try = Some(Instant::now());
            }
        }
        if child.is_none() {
            let wait = Duration::from_millis(500u64.saturating_mul(1u64 << fails.min(4))).min(Duration::from_secs(10));
            if last_try.is_none_or(|t| t.elapsed() >= wait) {
                let _ = std::fs::remove_file(data_dir.join(HOST_STOP_FILE));
                last_try = Some(Instant::now());
                match spawn_host_in_console(&exe, data_dir) {
                    Ok(c) => {
                        service_log(data_dir, &format!("已拉起无界面宿主 pid {}", c.pid));
                        child = Some(c);
                        fails = 0;
                    }
                    Err(e) => {
                        service_log(data_dir, &format!("拉起无界面宿主失败：{e}"));
                        fails = (fails + 1).min(4);
                    }
                }
            }
        }
        sleep_interruptible(500);
    }
    if let Some(mut c) = child.take() {
        stop_host(&mut c, data_dir, "服务停止");
    }
    service_log(data_dir, "远程协助服务已停止");
}

/// 请无界面宿主优雅退出（写 `host.stop`），4 秒没退就结束进程。
fn stop_host(c: &mut ChildProc, data_dir: &Path, why: &str) {
    let stop = data_dir.join(HOST_STOP_FILE);
    let _ = std::fs::write(&stop, why);
    let start = Instant::now();
    let mut exited = false;
    while start.elapsed() < Duration::from_secs(4) {
        if unsafe { WaitForSingleObject(c.handle, 100) } != WAIT_TIMEOUT {
            exited = true;
            break;
        }
    }
    if !exited {
        service_log(data_dir, &format!("无界面宿主 pid {} 未在 4 秒内退出，强制结束", c.pid));
        unsafe {
            TerminateProcess(c.handle, 1);
            WaitForSingleObject(c.handle, 2000);
        }
    }
    let stop = data_dir.join(HOST_STOP_FILE);
    // 只删自己写的那份停止文件：主界面交接写的 "gui-handoff" 不能被这里删掉
    if std::fs::read_to_string(&stop).ok().as_deref().map(str::trim) == Some(why) {
        let _ = std::fs::remove_file(&stop);
    }
    unsafe {
        CloseHandle(c.handle);
    }
}

// ---------------------------------------------------------------- 进程 / 令牌 / 路径工具

fn enable_privilege(name: &str) {
    unsafe {
        let mut tok: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut tok) == 0 {
            return;
        }
        let nw = wide(name);
        let mut luid = LUID { LowPart: 0, HighPart: 0 };
        if LookupPrivilegeValueW(std::ptr::null(), nw.as_ptr(), &mut luid) != 0 {
            let tp =
                TOKEN_PRIVILEGES { PrivilegeCount: 1, Privileges: [LUID_AND_ATTRIBUTES { Luid: luid, Attributes: SE_PRIVILEGE_ENABLED }] };
            let _ = AdjustTokenPrivileges(tok, 0, &tp, 0, std::ptr::null_mut(), std::ptr::null_mut());
        }
        CloseHandle(tok);
    }
}

fn open_process_any(pid: u32) -> Option<HANDLE> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE, 0, pid);
        if h.is_null() { None } else { Some(h) }
    }
}

fn process_image_path(pid: u32) -> Option<String> {
    unsafe {
        let h = open_process_any(pid)?;
        let mut buf = vec![0u16; 32768];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len);
        CloseHandle(h);
        if ok == 0 {
            return None;
        }
        Some(String::from_utf16_lossy(&buf[..len as usize]))
    }
}

/// 进程令牌的用户是不是 LocalSystem（S-1-5-18）
fn is_system_process(pid: u32) -> bool {
    unsafe {
        let Some(h) = open_process_any(pid) else { return false };
        let mut tok: HANDLE = std::ptr::null_mut();
        let ok = OpenProcessToken(h, TOKEN_QUERY, &mut tok);
        CloseHandle(h);
        if ok == 0 {
            return false;
        }
        let mut needed = 0u32;
        let _ = GetTokenInformation(tok, TokenUser, std::ptr::null_mut(), 0, &mut needed);
        if needed == 0 {
            CloseHandle(tok);
            return false;
        }
        // 按 usize 对齐分配：TOKEN_USER 里有指针字段，u8 缓冲按对齐要求不能直接转
        let mut buf = vec![0usize; (needed as usize).div_ceil(std::mem::size_of::<usize>())];
        let ok = GetTokenInformation(
            tok,
            TokenUser,
            buf.as_mut_ptr() as *mut core::ffi::c_void,
            (buf.len() * std::mem::size_of::<usize>()) as u32,
            &mut needed,
        );
        CloseHandle(tok);
        if ok == 0 {
            return false;
        }
        let user = &*(buf.as_ptr() as *const TOKEN_USER);
        let sid = user.User.Sid as *const SID;
        if sid.is_null() {
            return false;
        }
        let s = &*sid;
        s.Revision == 1
            && s.SubAuthorityCount == 1
            && s.IdentifierAuthority.Value[5] == 5
            && s.SubAuthority[0] == 18
    }
}

fn read_alive_pid(pid_path: &Path, exe: &Path) -> Option<u32> {
    let raw = std::fs::read_to_string(pid_path).ok()?;
    let pid: u32 = raw.trim().parse().ok()?;
    if pid == 0 {
        return None;
    }
    let img = process_image_path(pid)?;
    let exe_s = exe.to_string_lossy();
    if img.eq_ignore_ascii_case(&exe_s) { Some(pid) } else { None }
}

fn find_process_in_session(name: &str, session: u32) -> Option<u32> {
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap.is_null() || snap == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
            return None;
        }
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut found = None;
        let mut ok = Process32FirstW(snap, &mut e) != 0;
        while ok {
            let end = e.szExeFile.iter().position(|c| *c == 0).unwrap_or(e.szExeFile.len());
            let exe_name = String::from_utf16_lossy(&e.szExeFile[..end]);
            if exe_name.eq_ignore_ascii_case(name) {
                let mut s = 0u32;
                if ProcessIdToSessionId(e.th32ProcessID, &mut s) != 0 && s == session {
                    found = Some(e.th32ProcessID);
                    break;
                }
            }
            ok = Process32NextW(snap, &mut e) != 0;
        }
        CloseHandle(snap);
        found
    }
}

/// 找交互会话（session != 0）里的主界面进程：同路径的 workbench.exe，排除无界面宿主及其子进程。
fn find_gui_processes(exe: &Path, host_pid: Option<u32>) -> Vec<u32> {
    let Some(exe_name) = exe.file_name().and_then(|n| n.to_str()) else {
        return Vec::new();
    };
    let exe_s = exe.to_string_lossy();
    let mut procs: Vec<(u32, u32, String)> = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap.is_null() || snap == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
            return Vec::new();
        }
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut ok = Process32FirstW(snap, &mut e) != 0;
        while ok {
            if e.th32ProcessID != 0 && e.th32ProcessID != std::process::id() {
                let end = e.szExeFile.iter().position(|c| *c == 0).unwrap_or(e.szExeFile.len());
                let name = String::from_utf16_lossy(&e.szExeFile[..end]);
                if name.eq_ignore_ascii_case(exe_name) {
                    procs.push((e.th32ProcessID, e.th32ParentProcessID, name));
                }
            }
            ok = Process32NextW(snap, &mut e) != 0;
        }
        CloseHandle(snap);
    }
    if procs.is_empty() {
        return Vec::new();
    }
    let parents: HashMap<u32, u32> = procs.iter().map(|(pid, ppid, _)| (*pid, *ppid)).collect();
    let mut out = Vec::new();
    for (pid, _, _) in &procs {
        if Some(*pid) == host_pid || is_descendant(*pid, host_pid, &parents) {
            continue;
        }
        // SYSTEM 身份的同名进程（无界面宿主 / --ppdesk-input-helper 辅助进程）不是用户的主界面
        if is_system_process(*pid) {
            continue;
        }
        let Some(img) = process_image_path(*pid) else { continue };
        if !img.eq_ignore_ascii_case(&exe_s) {
            continue;
        }
        let mut session = 0u32;
        if unsafe { ProcessIdToSessionId(*pid, &mut session) } != 0 && session != 0 {
            out.push(*pid);
        }
    }
    out
}

fn is_descendant(mut pid: u32, ancestor: Option<u32>, parents: &HashMap<u32, u32>) -> bool {
    let Some(anc) = ancestor else { return false };
    for _ in 0..32 {
        let Some(&ppid) = parents.get(&pid) else { return false };
        if ppid == anc {
            return true;
        }
        if ppid == 0 || ppid == pid || ppid == 4 || ppid == 8 {
            return false;
        }
        pid = ppid;
    }
    false
}

/// 在活动控制台会话里以 `winlogon.exe` 的 SYSTEM 令牌拉起 `--remote-host <data dir>`
fn spawn_host_in_console(exe: &Path, data_dir: &Path) -> Result<ChildProc, String> {
    let session = unsafe { WTSGetActiveConsoleSessionId() };
    if session == u32::MAX {
        return Err("没有活动控制台会话".into());
    }
    let winlogon = find_process_in_session("winlogon.exe", session)
        .ok_or_else(|| format!("找不到会话 {session} 的 winlogon.exe"))?;
    let desktop = wide("WinSta0\\Default");
    let app = wide_os(exe.as_os_str());
    let make_cmd = || -> Vec<u16> {
        let mut c: Vec<u16> = Vec::new();
        c.push(b'"' as u16);
        c.extend(exe.as_os_str().encode_wide());
        c.push(b'"' as u16);
        c.extend(" --remote-host \"".encode_utf16());
        c.extend(data_dir.as_os_str().encode_wide());
        c.push(b'"' as u16);
        c.push(0);
        c
    };
    unsafe {
        let proc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, winlogon);
        if proc.is_null() {
            return Err(format!("OpenProcess(winlogon) 失败：{}", std::io::Error::last_os_error()));
        }
        let mut tok: HANDLE = std::ptr::null_mut();
        let r_tok = OpenProcessToken(proc, TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY | TOKEN_QUERY, &mut tok);
        CloseHandle(proc);
        if r_tok == 0 {
            return Err(format!("OpenProcessToken(winlogon) 失败：{}", std::io::Error::last_os_error()));
        }
        let mut dup: HANDLE = std::ptr::null_mut();
        let r_dup = DuplicateTokenEx(tok, TOKEN_ALL_ACCESS, std::ptr::null(), SecurityImpersonation, TokenPrimary, &mut dup);
        CloseHandle(tok);
        if r_dup == 0 {
            return Err(format!("DuplicateTokenEx 失败：{}", std::io::Error::last_os_error()));
        }
        let si = STARTUPINFOW {
            cb: std::mem::size_of::<STARTUPINFOW>() as u32,
            lpDesktop: desktop.as_ptr() as *mut u16,
            ..Default::default()
        };
        let mut pi = PROCESS_INFORMATION::default();
        let flags = CREATE_UNICODE_ENVIRONMENT | CREATE_NO_WINDOW;
        let mut cmd = make_cmd();
        let mut ok = CreateProcessAsUserW(
            dup,
            app.as_ptr(),
            cmd.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            flags,
            std::ptr::null(),
            std::ptr::null(),
            &si,
            &mut pi,
        );
        if ok == 0 {
            // CreateProcessAsUserW 失败回退 CreateProcessWithTokenW（经 seclogon，需要 SeImpersonatePrivilege）
            let mut cmd2 = make_cmd();
            pi = PROCESS_INFORMATION::default();
            ok = CreateProcessWithTokenW(
                dup,
                0,
                app.as_ptr(),
                cmd2.as_mut_ptr(),
                flags,
                std::ptr::null(),
                std::ptr::null(),
                &si,
                &mut pi,
            );
        }
        CloseHandle(dup);
        if ok == 0 {
            return Err(format!("拉起无界面宿主失败：{}", std::io::Error::last_os_error()));
        }
        CloseHandle(pi.hThread);
        Ok(ChildProc { handle: pi.hProcess, pid: pi.dwProcessId, started: Instant::now() })
    }
}

// ---------------------------------------------------------------- GUI 与无界面宿主交接

/// 主界面启动时调用（`remote::init`）：如果无界面宿主在跑（开机服务拉起的），写 `host.stop`
/// 并等它退出（服务也会在检测到主界面后停它）；同一设备 ID 不能同时连信令，否则会互相顶号。
pub fn wait_for_headless_host(data_dir: &Path, timeout: Duration) {
    let pid_path = data_dir.join(HOST_PID_FILE);
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(_) => return,
    };
    let start = Instant::now();
    let mut logged = false;
    loop {
        let Some(pid) = read_alive_pid(&pid_path, &exe) else { return };
        if pid == std::process::id() {
            return;
        }
        if !logged {
            log::info!("[remote-host] 检测到无界面被控端（pid {pid}），请求其退出后由主界面接管");
            logged = true;
        }
        let _ = std::fs::write(data_dir.join(HOST_STOP_FILE), "gui-handoff");
        if start.elapsed() >= timeout {
            log::warn!("[remote-host] 等待无界面被控端（pid {pid}）退出超时，强制结束后继续启动主界面");
            // 同一设备 ID 不能同时连信令（会互相顶号）：超时后按 PID 强制结束旧宿主
            if let Some(h) = open_process_any(pid) {
                unsafe {
                    TerminateProcess(h, 1);
                    WaitForSingleObject(h, 2000);
                    CloseHandle(h);
                }
            }
            let _ = std::fs::remove_file(data_dir.join(HOST_PID_FILE));
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}
