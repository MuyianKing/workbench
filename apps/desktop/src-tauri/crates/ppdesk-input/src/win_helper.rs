//! Windows 锁屏 / 安全桌面输入辅助（docs/modules/remote-desk.md）。
//!
//! 锁屏、登录界面与 UAC 确认框都在 `WinSta0\Winlogon` 安全桌面上（SYSTEM 完整性级别）。应用进程即使以
//! 管理员运行（High 完整性级别）也打不到这个桌面：`SendInput` 返回拒绝访问，`OpenInputDesktop` 也拿不到
//! 可用的输入桌面。主流远控（RustDesk / AnyDesk 等）的做法是让 SYSTEM 权限的进程在交互会话里跟随输入桌面
//! 注入，这里同一套做法：
//! - 应用进程（发布版清单 requireAdministrator）启用 `SeDebugPrivilege`，复制活动会话里 `winlogon.exe` 的
//!   SYSTEM 令牌，用 `CreateProcessWithTokenW`（经 seclogon，只要管理员都有的 `SeImpersonatePrivilege`；
//!   提权管理员令牌默认没有 `SeAssignPrimaryTokenPrivilege`，直接 `CreateProcessAsUserW` 会报 1314 / 0x80070522，
//!   故只在它失败时回退）拉起同一可执行文件的辅助进程：
//!   `workbench.exe --ppdesk-input-helper <端口> <令牌> [日志]`（`main` 开头拦截参数，不进 Tauri）；
//! - 辅助进程经 127.0.0.1 回环连回应用侧监听端口（首个行是令牌），之后逐行收 JSON 输入事件，
//!   复用同一个 [`crate::InputSession`] 注入；注入线程每次 `SendInput` 前查当前输入桌面
//!   （`OpenInputDesktop` + `SetThreadDesktop`）跟过去，Default ↔ Winlogon 切换都有效；
//! - `Ctrl+Alt+Del` 无法用 `SendInput` 合成，走 `SendSAS`（临时把 `SoftwareSASGeneration` 置 1 再恢复）。
//!
//! 应用侧只在安全桌面激活时把事件转发给辅助进程（[`HelperClient`]），普通桌面仍由应用进程直接注入。
//! 辅助进程随会话结束（回环连接关闭）退出；拉不起来（非管理员 / 找不到 winlogon.exe）时返回原因，
//! 调用方回退本地注入并提示一次。

use crate::{Bounds, InputConfig, InputEvent, InputSession, Target};
use serde_json::{json, Value};
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::core::{w, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, GetLastError, HANDLE};
use windows::Win32::Security::Authentication::Identity::SendSAS;
use windows::Win32::Security::{
    AdjustTokenPrivileges, DuplicateTokenEx, LookupPrivilegeValueW, SecurityImpersonation, TokenPrimary, LUID_AND_ATTRIBUTES,
    SE_PRIVILEGE_ENABLED, TOKEN_ADJUST_PRIVILEGES, TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE, TOKEN_PRIVILEGES, TOKEN_QUERY,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock};
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegGetValueW, RegOpenKeyExW, RegSetValueExW, HKEY, HKEY_LOCAL_MACHINE, KEY_SET_VALUE, REG_DWORD,
    REG_VALUE_TYPE, RRF_RT_REG_DWORD,
};
use windows::Win32::System::RemoteDesktop::{ProcessIdToSessionId, WTSGetActiveConsoleSessionId};
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, GetThreadDesktop, GetUserObjectInformationW, OpenInputDesktop, SetThreadDesktop, DESKTOP_ACCESS_FLAGS,
    DESKTOP_CONTROL_FLAGS, DESKTOP_READOBJECTS, HDESK, UOI_NAME,
};
use windows::Win32::System::Threading::{
    CreateProcessAsUserW, CreateProcessWithTokenW, GetCurrentProcess, GetCurrentProcessId, GetCurrentThreadId, OpenProcess, OpenProcessToken,
    CREATE_NO_WINDOW, CREATE_PROCESS_LOGON_FLAGS, CREATE_UNICODE_ENVIRONMENT, PROCESS_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION,
    STARTUPINFOW,
};

/// 桌面句柄的完整访问权限（`GENERIC_ALL`，SYSTEM 身份下 `OpenInputDesktop` 才拿得到 Winlogon 桌面）
const GENERIC_ALL: u32 = 0x1000_0000;
/// `DuplicateTokenEx` 的 MAXIMUM_ALLOWED
const MAXIMUM_ALLOWED: u32 = 0x0200_0000;
/// `SoftwareSASGeneration`：1 = 允许服务/系统进程生成 SAS
const SOFTWARE_SAS_KEY: PCWSTR = w!("SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Policies\\System");
const SOFTWARE_SAS_VALUE: PCWSTR = w!("SoftwareSASGeneration");

/// 桌面名（`GetUserObjectInformationW(UOI_NAME)`）
pub(crate) fn desktop_name(h: HDESK) -> Option<String> {
    let mut needed = 0u32;
    // SAFETY: 先查长度；句柄由调用方保证有效
    let _ = unsafe { GetUserObjectInformationW(HANDLE(h.0), UOI_NAME, None, 0, Some(&mut needed)) };
    if needed == 0 {
        return None;
    }
    let mut buf = vec![0u16; (needed as usize).div_ceil(2)];
    // SAFETY: buf 足够装下 needed 字节
    let ok = unsafe {
        GetUserObjectInformationW(HANDLE(h.0), UOI_NAME, Some(buf.as_mut_ptr().cast()), needed, None).is_ok()
    };
    if !ok {
        return None;
    }
    let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..end]))
}

/// 当前输入桌面名（打不开返回 None）
pub fn input_desktop_name() -> Option<String> {
    // SAFETY: OpenInputDesktop 返回的句柄用完关闭
    let h = unsafe { OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_READOBJECTS) }.ok()?;
    let name = desktop_name(h);
    // SAFETY: 只关闭上面打开的句柄
    unsafe {
        let _ = CloseDesktop(h);
    }
    name
}

/// 安全桌面（锁屏 / 登录界面 / UAC 确认框）是否正显示：输入桌面不是 `Default`，或应用进程打不开输入桌面
pub fn secure_desktop_active() -> bool {
    match input_desktop_name() {
        Some(n) => !n.eq_ignore_ascii_case("Default"),
        None => true,
    }
}

/// 应用侧到辅助进程的连接：首次需要时拉起辅助进程（同一可执行文件的 `--ppdesk-input-helper` 模式），
/// 经 127.0.0.1 回环发送事件；写入失败（辅助进程被杀 / 退出）下次重新拉起，失败后 2 秒内不重试。
pub(crate) struct HelperClient {
    log_file: Option<PathBuf>,
    stream: Option<TcpStream>,
    last_try: Option<Instant>,
    last_err: String,
    logged: bool,
}

impl HelperClient {
    pub fn new(log_file: Option<PathBuf>) -> HelperClient {
        HelperClient { log_file, stream: None, last_try: None, last_err: String::new(), logged: false }
    }

    /// 转发一个输入事件（含 `from` 与注入目标显示器）
    pub fn forward(&mut self, evt: &InputEvent, from: &str, target: &Target) -> Result<(), String> {
        let mut msg = evt.to_wire();
        if let Value::Object(m) = &mut msg {
            m.insert("from".into(), json!(from));
            m.insert(
                "target".into(),
                json!({
                    "display_id": target.display_id,
                    "x": target.bounds.x,
                    "y": target.bounds.y,
                    "width": target.bounds.width,
                    "height": target.bounds.height,
                }),
            );
        }
        self.send_line(&msg)
    }

    /// `Ctrl+Alt+Del`：由 SYSTEM 辅助进程调 `SendSAS`（需要时拉起辅助进程）
    pub fn send_sas(&mut self) -> Result<(), String> {
        self.send_line(&json!({ "t": "sas" }))
    }

    /// 会话结束 / 切回本地注入时抬起辅助进程按下的键（没连过辅助进程就什么都不做，不为此拉起进程）
    pub fn release_all(&mut self) -> Result<(), String> {
        if self.stream.is_none() {
            return Ok(());
        }
        self.send_line(&json!({ "t": "release-all" }))
    }

    fn send_line(&mut self, msg: &Value) -> Result<(), String> {
        let s = self.ensure()?;
        let mut line = msg.to_string();
        line.push('\n');
        let r = s.write_all(line.as_bytes()).and_then(|_| s.flush());
        if let Err(e) = r {
            self.stream = None;
            let m = format!("写入锁屏输入辅助进程失败：{e}");
            self.last_err = m.clone();
            return Err(m);
        }
        Ok(())
    }

    fn ensure(&mut self) -> Result<&mut TcpStream, String> {
        if self.stream.is_none() {
            if self.last_try.is_some_and(|t| t.elapsed() < Duration::from_secs(2)) {
                return Err(self.last_err.clone());
            }
            self.last_try = Some(Instant::now());
            match self.connect() {
                Ok(s) => {
                    self.stream = Some(s);
                    self.logged = false;
                }
                Err(e) => {
                    self.last_err = e.clone();
                    if !self.logged {
                        self.logged = true;
                        log::warn!("[input] 启动锁屏输入辅助进程失败：{e}");
                    }
                    return Err(e);
                }
            }
        }
        self.stream.as_mut().ok_or_else(|| "辅助进程连接为空".into())
    }

    fn connect(&mut self) -> Result<TcpStream, String> {
        let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| format!("绑定回环端口失败：{e}"))?;
        let port = listener.local_addr().map_err(|e| format!("取回环端口失败：{e}"))?.port();
        let _ = listener.set_nonblocking(true);
        let token = random_token();
        spawn_helper(port, &token, self.log_file.as_deref())?;
        let start = Instant::now();
        loop {
            match listener.accept() {
                Ok((stream, _)) => {
                    // 只认带着正确令牌连进来的辅助进程；别的本地连接直接丢掉
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(Duration::from_millis(1500)));
                    let Ok(cloned) = stream.try_clone() else { continue };
                    let mut reader = BufReader::new(cloned);
                    let mut line = String::new();
                    if reader.read_line(&mut line).is_err() || line.trim() != token {
                        continue;
                    }
                    let _ = stream.set_read_timeout(None);
                    let _ = stream.set_nodelay(true);
                    return Ok(stream);
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    if start.elapsed() > Duration::from_secs(3) {
                        return Err("等待锁屏输入辅助进程连接超时".into());
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(e) => return Err(format!("接受辅助进程连接失败：{e}")),
            }
        }
    }
}

fn random_token() -> String {
    use std::hash::{BuildHasher, Hasher};
    let a = std::collections::hash_map::RandomState::new().build_hasher().finish();
    let b = std::collections::hash_map::RandomState::new().build_hasher().finish();
    format!("{a:016x}{b:016x}")
}

/// 启用当前进程令牌的一个特权（管理员默认没启用 `SeDebugPrivilege`）
fn enable_privilege(name: PCWSTR) -> Result<(), String> {
    // SAFETY: 打开自身令牌、查询 LUID、改特权，句柄用完关闭
    unsafe {
        let mut tok = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut tok)
            .map_err(|e| format!("OpenProcessToken 失败：{e}"))?;
        let mut luid = windows::Win32::Foundation::LUID::default();
        let r = LookupPrivilegeValueW(None, name, &mut luid);
        let out = match r {
            Ok(()) => {
                let tp = TOKEN_PRIVILEGES {
                    PrivilegeCount: 1,
                    Privileges: [LUID_AND_ATTRIBUTES { Luid: luid, Attributes: SE_PRIVILEGE_ENABLED }],
                };
                let a = AdjustTokenPrivileges(tok, false, Some(&tp), 0, None, None);
                let err = GetLastError();
                match a {
                    Ok(()) if err.0 == 0 => Ok(()),
                    // AdjustTokenPrivileges 返回成功但 ERROR_NOT_ALL_ASSIGNED（1300）：令牌里没有这个特权（非管理员）
                    Ok(()) => Err(format!("客户端没有所需的特权（{:#x}）", err.0)),
                    Err(e) => Err(format!("AdjustTokenPrivileges 失败：{e}")),
                }
            }
            Err(e) => Err(format!("LookupPrivilegeValueW 失败：{e}")),
        };
        let _ = CloseHandle(tok);
        out
    }
}

/// 找 `session` 会话里名为 `name` 的进程（优先 winlogon.exe）
fn find_process_in_session(name: &str, session: u32) -> Option<u32> {
    // SAFETY: 快照句柄用完关闭；PROCESSENTRY32W.dwSize 按文档填好
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()?;
        let mut entry = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut found = None;
        let mut ok = Process32FirstW(snap, &mut entry).is_ok();
        while ok {
            let end = entry.szExeFile.iter().position(|c| *c == 0).unwrap_or(entry.szExeFile.len());
            let exe = String::from_utf16_lossy(&entry.szExeFile[..end]);
            if exe.eq_ignore_ascii_case(name) {
                let mut s = 0u32;
                if ProcessIdToSessionId(entry.th32ProcessID, &mut s).is_ok() && s == session {
                    found = Some(entry.th32ProcessID);
                    break;
                }
            }
            ok = Process32NextW(snap, &mut entry).is_ok();
        }
        let _ = CloseHandle(snap);
        found
    }
}

/// 以活动交互会话里 `winlogon.exe` 的 SYSTEM 令牌拉起辅助进程
fn spawn_helper(port: u16, token: &str, log_file: Option<&Path>) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    let exe = std::env::current_exe().map_err(|e| format!("取程序路径失败：{e}"))?;
    // 1) 启用 SeDebugPrivilege（管理员才有；非管理员在这里就会失败）。提权管理员令牌默认没有
    //    SeAssignPrimaryTokenPrivilege（CreateProcessAsUser 会报 0x80070522 / 1314），所以先走
    //    CreateProcessWithTokenW（经 seclogon 服务，只需要管理员都有的 SeImpersonatePrivilege），
    //    失败再回退 CreateProcessAsUserW（有该特权 / 被授予时可用）
    enable_privilege(w!("SeDebugPrivilege")).map_err(|e| format!("需要管理员权限：{e}"))?;
    let _ = enable_privilege(w!("SeImpersonatePrivilege"));
    let _ = enable_privilege(w!("SeAssignPrimaryTokenPrivilege"));
    let _ = enable_privilege(w!("SeIncreaseQuotaPrivilege"));
    // 2) 活动控制台会话里的 winlogon.exe（拿不到活动会话号时退回本进程所在会话）
    let mut session = unsafe { WTSGetActiveConsoleSessionId() };
    if session == u32::MAX {
        let mut s = 0u32;
        // SAFETY: 查询自身进程会话号
        if unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut s) }.is_ok() {
            session = s;
        }
    }
    let pid = find_process_in_session("winlogon.exe", session).ok_or_else(|| format!("找不到会话 {session} 的 winlogon.exe"))?;
    // SAFETY: 以下句柄都在函数末尾关闭
    unsafe {
        let proc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).map_err(|e| format!("OpenProcess(winlogon) 失败：{e}"))?;
        let mut tok = HANDLE::default();
        let r_tok = OpenProcessToken(proc, TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY | TOKEN_QUERY, &mut tok);
        if let Err(e) = r_tok {
            let _ = CloseHandle(proc);
            return Err(format!("OpenProcessToken(winlogon) 失败：{e}"));
        }
        let mut dup = HANDLE::default();
        let r_dup = DuplicateTokenEx(
            tok,
            windows::Win32::Security::TOKEN_ACCESS_MASK(MAXIMUM_ALLOWED),
            None,
            SecurityImpersonation,
            TokenPrimary,
            &mut dup,
        );
        let _ = CloseHandle(tok);
        let _ = CloseHandle(proc);
        r_dup.map_err(|e| format!("DuplicateTokenEx 失败：{e}"))?;

        let mut env: *mut core::ffi::c_void = std::ptr::null_mut();
        let env_ok = CreateEnvironmentBlock(&mut env, Some(dup), false).is_ok();

        // 命令行：exe 路径（可能含非 ASCII / 空格）+ 参数；UTF-16 结尾 0
        let mut cmd: Vec<u16> = Vec::new();
        cmd.push(b'"' as u16);
        cmd.extend(exe.as_os_str().encode_wide());
        cmd.push(b'"' as u16);
        for part in [" --ppdesk-input-helper ", &port.to_string(), " ", token, " "] {
            cmd.extend(part.encode_utf16());
        }
        if let Some(p) = log_file {
            cmd.extend(p.as_os_str().encode_wide());
        }
        cmd.push(0);
        let app: Vec<u16> = exe.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        let si = STARTUPINFOW { cb: std::mem::size_of::<STARTUPINFOW>() as u32, ..Default::default() };
        let flags = CREATE_UNICODE_ENVIRONMENT | CREATE_NO_WINDOW;
        let env_ptr = if env_ok { Some(env as *const core::ffi::c_void) } else { None };
        let mut pi = PROCESS_INFORMATION::default();
        let mut method = "CreateProcessWithTokenW";
        let r = match CreateProcessWithTokenW(
            dup,
            CREATE_PROCESS_LOGON_FLAGS(0),
            PCWSTR(app.as_ptr()),
            Some(PWSTR(cmd.as_mut_ptr())),
            flags,
            env_ptr,
            PCWSTR::null(),
            &si,
            &mut pi,
        ) {
            Ok(()) => Ok(()),
            Err(e1) => {
                // CreateProcess 可能改写命令行缓冲，回退时重新准备一份
                let mut cmd2 = cmd.clone();
                let mut pi2 = PROCESS_INFORMATION::default();
                match CreateProcessAsUserW(
                    Some(dup),
                    PCWSTR(app.as_ptr()),
                    Some(PWSTR(cmd2.as_mut_ptr())),
                    None,
                    None,
                    false,
                    flags,
                    env_ptr,
                    PCWSTR::null(),
                    &si,
                    &mut pi2,
                ) {
                    Ok(()) => {
                        pi = pi2;
                        method = "CreateProcessAsUserW";
                        Ok(())
                    }
                    Err(e2) => Err(format!("CreateProcessWithTokenW：{e1}；CreateProcessAsUserW：{e2}")),
                }
            }
        };
        if env_ok {
            let _ = DestroyEnvironmentBlock(env as *const core::ffi::c_void);
        }
        let _ = CloseHandle(dup);
        match r {
            Ok(()) => {
                let _ = CloseHandle(pi.hThread);
                let _ = CloseHandle(pi.hProcess);
                log::info!("[input] 已启动锁屏输入辅助进程（SYSTEM，pid {}，{method}，按输入桌面切换）", pi.dwProcessId);
                Ok(())
            }
            Err(e) => Err(e),
        }
    }
}

/// `Ctrl+Alt+Del`：`SendInput` 不能合成，由 SYSTEM 辅助进程调 `SendSAS`。
/// 调之前临时把 `SoftwareSASGeneration` 置 1（允许服务/系统进程生成 SAS），之后恢复原值 / 删除。
pub fn send_sas() -> Result<(), String> {
    // SAFETY: 注册表读写与 SendSAS 都是标准调用；键句柄用完关闭
    unsafe {
        let mut old = 0u32;
        let mut size = std::mem::size_of::<u32>() as u32;
        let mut typ = REG_VALUE_TYPE(0);
        let got = RegGetValueW(
            HKEY_LOCAL_MACHINE,
            SOFTWARE_SAS_KEY,
            SOFTWARE_SAS_VALUE,
            RRF_RT_REG_DWORD,
            Some(&mut typ),
            Some(&mut old as *mut u32 as *mut core::ffi::c_void),
            Some(&mut size),
        );
        let had_old = got.0 == 0;
        let mut key = HKEY::default();
        let e = RegOpenKeyExW(HKEY_LOCAL_MACHINE, SOFTWARE_SAS_KEY, None, KEY_SET_VALUE, &mut key);
        if e.0 != 0 {
            return Err(format!("打开 SoftwareSASGeneration 键失败（错误 {}）", e.0));
        }
        let one = 1u32.to_le_bytes();
        let s = RegSetValueExW(key, SOFTWARE_SAS_VALUE, None, REG_DWORD, Some(&one));
        if s.0 != 0 {
            let _ = RegCloseKey(key);
            return Err(format!("设置 SoftwareSASGeneration 失败（错误 {}）", s.0));
        }
        SendSAS(false);
        if had_old {
            let bytes = old.to_le_bytes();
            let _ = RegSetValueExW(key, SOFTWARE_SAS_VALUE, None, REG_DWORD, Some(&bytes));
        } else {
            let _ = RegDeleteValueW(key, SOFTWARE_SAS_VALUE);
        }
        let _ = RegCloseKey(key);
    }
    Ok(())
}

// ------------------------------------------------------------------ 辅助进程侧

/// 辅助进程自己的文件日志（`main` 进 Tauri 之前没有应用日志器；写到与应用同一个 ppdesk.log）
struct FileLogger {
    file: Mutex<std::fs::File>,
}

impl log::Log for FileLogger {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        metadata.level() <= log::Level::Info
    }
    fn log(&self, record: &log::Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        if let Ok(mut f) = self.file.lock() {
            let _ = writeln!(f, "{} [input-helper] {}", record.level(), record.args());
        }
    }
    fn flush(&self) {}
}

/// `main` 里拦截 `--ppdesk-input-helper <端口> <令牌> [日志]` 后调用；返回进程退出码
pub fn run_cli(args: &[OsString]) -> i32 {
    let port = args.first().and_then(|a| a.to_string_lossy().parse::<u16>().ok());
    let token = args.get(1).map(|a| a.to_string_lossy().into_owned());
    let (Some(port), Some(token)) = (port, token) else {
        return 2;
    };
    let log = args.get(2).map(PathBuf::from).filter(|p| !p.as_os_str().is_empty());
    match run_helper(port, &token, log) {
        Ok(()) => 0,
        Err(e) => {
            log::warn!("[input-helper] 退出：{e}");
            1
        }
    }
}

fn run_helper(port: u16, token: &str, log: Option<PathBuf>) -> Result<(), String> {
    if let Some(p) = &log {
        if let Ok(f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
            // 辅助进程只跑一次，日志器泄成 'static（log::set_logger 要 &'static）
            let logger: &'static FileLogger = Box::leak(Box::new(FileLogger { file: Mutex::new(f) }));
            if log::set_logger(logger).is_ok() {
                log::set_max_level(log::LevelFilter::Info);
            }
        }
    }
    // 启动诊断：进程落在哪个会话 / 桌面（CreateProcessWithTokenW 落错会话时一眼看得出来）
    let mut sid = u32::MAX;
    let _ = unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut sid) };
    let cur_desktop = unsafe { GetThreadDesktop(GetCurrentThreadId()) }.ok().and_then(desktop_name);
    log::info!(
        "[input-helper] 启动 pid={} session={sid} 线程桌面={:?} 输入桌面={:?}",
        std::process::id(),
        cur_desktop,
        input_desktop_name()
    );
    // 连回应用侧的监听端口（应用侧已经 bind 好，连接只是本机回环）
    let start = Instant::now();
    let stream = loop {
        match TcpStream::connect(("127.0.0.1", port)) {
            Ok(s) => break s,
            Err(e) => {
                if start.elapsed() > Duration::from_secs(5) {
                    return Err(format!("连接应用侧失败：{e}"));
                }
                std::thread::sleep(Duration::from_millis(30));
            }
        }
    };
    let _ = stream.set_nodelay(true);
    let mut out = stream.try_clone().map_err(|e| format!("复制连接失败：{e}"))?;
    out.write_all(format!("{token}\n").as_bytes()).map_err(|e| format!("发送令牌失败：{e}"))?;
    let _ = out.flush();

    // 辅助进程里的注入会话：直接注入（privileged），注入线程在每次 SendInput 前跟随输入桌面
    let session = InputSession::new(
        InputConfig {
            conn_id: "input-helper".into(),
            host_platform: "win".into(),
            fake_log: None,
            fake_panic: false,
            privileged: true,
            helper_log: None,
        },
        Arc::new(|m| log::warn!("[input-helper] {m}")),
    );
    let reader = BufReader::new(stream);
    for line in reader.lines() {
        let Ok(line) = line else { break };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        match v.get("t").and_then(|t| t.as_str()) {
            Some("sas") => match send_sas() {
                Ok(()) => log::info!("[input-helper] 已发送 Ctrl+Alt+Del（SendSAS）"),
                Err(e) => log::warn!("[input-helper] SendSAS 失败：{e}"),
            },
            _ => {
                let Some(evt) = InputEvent::parse(&v) else { continue };
                let from = v.get("from").and_then(|x| x.as_str()).unwrap_or("win").to_string();
                session.handle(evt, &from, &target_of(&v));
            }
        }
    }
    log::info!("[input-helper] 应用侧连接已关闭，退出");
    Ok(())
}

/// 从转发事件里取注入目标（当前显示器 bounds）；字段缺失时用主屏兜底
fn target_of(v: &Value) -> Target {
    let t = v.get("target");
    let num = |k: &str| t.and_then(|t| t.get(k)).and_then(|x| x.as_f64());
    Target {
        display_id: t.and_then(|t| t.get("display_id")).and_then(|x| x.as_str()).unwrap_or("").to_string(),
        bounds: Bounds {
            x: num("x").unwrap_or(0.0),
            y: num("y").unwrap_or(0.0),
            width: num("width").unwrap_or(1920.0),
            height: num("height").unwrap_or(1080.0),
        },
    }
}

/// 注入线程的桌面跟随：线程不建窗口、不装钩子，`SetThreadDesktop` 才不会报 ERROR_BUSY；
/// 每次注入前查当前输入桌面，名字变了就切过去并关掉旧句柄。
pub(crate) struct DesktopFollower {
    current: Option<HDESK>,
    name: Option<String>,
}

impl DesktopFollower {
    pub fn new() -> DesktopFollower {
        // SAFETY: 只查询当前线程所在桌面名，返回的句柄属于线程，不关闭
        let name = unsafe { GetThreadDesktop(GetCurrentThreadId()) }.ok().and_then(desktop_name);
        DesktopFollower { current: None, name }
    }

    pub fn ensure(&mut self) {
        // SAFETY: OpenInputDesktop 返回的句柄要么交给 SetThreadDesktop 保存，要么关闭
        let Ok(h) = (unsafe { OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_ACCESS_FLAGS(GENERIC_ALL)) }) else {
            return; // 过渡态 / 无权限：保持当前桌面，SendInput 会自己报错
        };
        let name = desktop_name(h);
        if name.is_some() && name == self.name {
            unsafe {
                let _ = CloseDesktop(h);
            }
            return;
        }
        // SAFETY: 注入线程没有窗口 / 钩子，可以切换桌面
        match unsafe { SetThreadDesktop(h) } {
            Ok(()) => {
                if let Some(old) = self.current.take() {
                    // SAFETY: 旧桌面句柄是我们之前打开的
                    unsafe {
                        let _ = CloseDesktop(old);
                    }
                }
                log::info!("[input-helper] 输入桌面切换 {:?} → {:?}", self.name, name);
                self.current = Some(h);
                self.name = name;
            }
            Err(e) => {
                // SAFETY: 切换失败，句柄没被线程使用，关掉
                unsafe {
                    let _ = CloseDesktop(h);
                }
                log::warn!("[input-helper] 切换输入桌面到 {name:?} 失败：{e}");
            }
        }
    }
}

impl Drop for DesktopFollower {
    fn drop(&mut self) {
        if let Some(old) = self.current.take() {
            // SAFETY: 只关闭自己打开的句柄
            unsafe {
                let _ = CloseDesktop(old);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_parsing_falls_back() {
        let t = target_of(&json!({"t": "mm", "target": {"display_id": "\\\\.\\DISPLAY1", "x": 0, "y": 0, "width": 1920, "height": 1080}}));
        assert_eq!(t.display_id, "\\\\.\\DISPLAY1");
        assert_eq!(t.bounds.width, 1920.0);
        let d = target_of(&json!({"t": "mm"}));
        assert_eq!((d.bounds.width, d.bounds.height), (1920.0, 1080.0));
    }

    #[test]
    fn desktop_name_of_current_thread_is_some() {
        // 普通交互进程所在桌面叫 Default（CI / 无头环境可能拿不到名字，只要求不 panic）
        let name = DesktopFollower::new().name.clone();
        println!("当前桌面名 {name:?}");
    }
}
