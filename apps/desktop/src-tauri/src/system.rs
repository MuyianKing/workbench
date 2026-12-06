//! 系统能力：端口检测、结束进程树、在资源管理器中定位、用系统程序打开链接、在 VS Code 里打开目录。
//!
//! 端口到进程的翻译走 Win32 的 TCP 表（`GetExtendedTcpTable`），不再 shell 出去解析
//! `netstat` / `tasklist` 的文本输出 —— 见 `find_pid_by_port` 上方的说明。

use percent_encoding::{utf8_percent_encode, AsciiSet, CONTROLS};
use serde::Serialize;
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use crate::encoding::wide;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

/// CREATE_NO_WINDOW：GUI 应用起子进程时不能闪出控制台窗口
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn hidden(command: &str) -> Command {
    let mut cmd = Command::new(command);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd
}

/// 端口是否有人在监听。判据与渲染层一致：127.0.0.1 上连得上就算在监听。
///
/// **连不上分两种**：拒绝连接 / 超时 = 没人监听（正常状态）；其余错误（权限、地址不可用）
/// 说明这次探测本身没做成，交给调用方报出来，不能当成「端口空着」。
pub fn port_in_use(port: u16) -> Result<bool, String> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    match TcpStream::connect_timeout(&addr, Duration::from_millis(400)) {
        Ok(_) => Ok(true),
        Err(err)
            if matches!(
                err.kind(),
                std::io::ErrorKind::ConnectionRefused
                    | std::io::ErrorKind::TimedOut
                    | std::io::ErrorKind::AddrNotAvailable
            ) =>
        {
            Ok(false)
        }
        Err(err) => Err(format!("检测端口 {port} 失败：{err}")),
    }
}

/// 按端口找占用进程 PID（只认监听中的 IPv4 套接字，与原来的 `netstat -p tcp` 同口径）。
///
/// **一次系统调用换一次文本解析**：这条路不起子进程，也不依赖 netstat 的列格式与系统语言。
/// 启动时的全量检测会并发问十几个端口，原先每个端口要起 netstat + tasklist 两个进程。
fn find_pid_by_port(port: u16) -> Result<Option<u32>, String> {
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetExtendedTcpTable, MIB_TCPTABLE_OWNER_PID, TCP_TABLE_OWNER_PID_LISTENER,
    };
    use windows_sys::Win32::Networking::WinSock::AF_INET;

    // 第一次只问需要多大缓冲：此时返回非 0（ERROR_INSUFFICIENT_BUFFER），尺寸写进 size
    let mut size: u32 = 0;
    unsafe {
        GetExtendedTcpTable(
            std::ptr::null_mut(),
            &mut size,
            0,
            AF_INET as u32,
            TCP_TABLE_OWNER_PID_LISTENER,
            0,
        );
    }
    if size == 0 {
        return Err("读取 TCP 监听表失败：缓冲区大小为 0".into());
    }

    // u32 而不是 u8：下面那张表是 4 字节对齐的结构体，拿 Vec<u8> 的指针去转是未定义行为
    let mut buffer = vec![0u32; (size as usize).div_ceil(4)];
    let mut size = (buffer.len() * 4) as u32;
    let status = unsafe {
        GetExtendedTcpTable(
            buffer.as_mut_ptr().cast(),
            &mut size,
            0,
            AF_INET as u32,
            TCP_TABLE_OWNER_PID_LISTENER,
            0,
        )
    };
    if status != 0 {
        return Err(format!("读取 TCP 监听表失败（Win32 错误码 {status}）"));
    }

    unsafe {
        let table = buffer.as_ptr() as *const MIB_TCPTABLE_OWNER_PID;
        let count = (*table).dwNumEntries as usize;
        let rows = std::slice::from_raw_parts((*table).table.as_ptr(), count);
        Ok(rows
            .iter()
            // dwLocalPort 的低 16 位是网络字节序的端口号，要换回来才比得上
            .find(|row| u16::from_be(row.dwLocalPort as u16) == port)
            .map(|row| row.dwOwningPid))
    }
}

/// 某个监听端口上的已建立连接数（环境页「连接」那一格）。
///
/// 与 `find_pid_by_port` 读同一张 Win32 TCP 表，只是换 `TCP_TABLE_OWNER_PID_ALL` 并只数
/// `ESTABLISHED`：不连数据库、不要账号密码，MYSQL / Redis 都通用。读表失败返回 Err，
/// 由调用方决定是留空还是当 0 —— 别把「没问到」画成 0 条连接。
pub fn established_connections(port: u16) -> Result<u32, String> {
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetExtendedTcpTable, MIB_TCP_STATE_ESTAB, MIB_TCPTABLE_OWNER_PID, TCP_TABLE_OWNER_PID_ALL,
    };
    use windows_sys::Win32::Networking::WinSock::AF_INET;

    let mut size: u32 = 0;
    unsafe {
        GetExtendedTcpTable(
            std::ptr::null_mut(),
            &mut size,
            0,
            AF_INET as u32,
            TCP_TABLE_OWNER_PID_ALL,
            0,
        );
    }
    if size == 0 {
        return Err("读取 TCP 连接表失败：缓冲区大小为 0".into());
    }

    let mut buffer = vec![0u32; (size as usize).div_ceil(4)];
    let mut size = (buffer.len() * 4) as u32;
    let status = unsafe {
        GetExtendedTcpTable(
            buffer.as_mut_ptr().cast(),
            &mut size,
            0,
            AF_INET as u32,
            TCP_TABLE_OWNER_PID_ALL,
            0,
        )
    };
    if status != 0 {
        return Err(format!("读取 TCP 连接表失败（Win32 错误码 {status}）"));
    }

    unsafe {
        let table = buffer.as_ptr() as *const MIB_TCPTABLE_OWNER_PID;
        let count = (*table).dwNumEntries as usize;
        let rows = std::slice::from_raw_parts((*table).table.as_ptr(), count);
        Ok(rows
            .iter()
            .filter(|row| {
                u16::from_be(row.dwLocalPort as u16) == port
                    && row.dwState == MIB_TCP_STATE_ESTAB as u32
            })
            .count() as u32)
    }
}

/// 进程的映像文件名（不带目录）。用完即关句柄，不给 GDI / 内核句柄留下泄漏。
pub(crate) fn process_name_of(pid: u32) -> Option<String> {
    process_image_path(pid)?
        .rsplit(['\\', '/'])
        .next()
        .map(str::to_string)
}

/// 进程的完整映像路径。环境页用它回答「3306 上那个 mysqld 装在哪」，
/// 再把路径缓存起来供下次启动用 —— 拿不到就返回 None，调用方按「已运行但认不出程序」处理。
pub fn process_image_path(pid: u32) -> Option<String> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return None;
    }

    // MAX_PATH 大小的缓冲；进程路径比它长时 API 返回失败，此时宁可没有名字（调用方按「未知」显示）
    let mut buffer = [0u16; 260];
    let mut len = buffer.len() as u32;
    let ok = unsafe { QueryFullProcessImageNameW(handle, 0, buffer.as_mut_ptr(), &mut len) };
    unsafe { CloseHandle(handle) };
    if ok == 0 {
        return None;
    }

    Some(String::from_utf16_lossy(&buffer[..len as usize]))
}

/// 端口检测：port / inUse / pid? / processName?
// @contract
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PortCheckResult {
    pub port: u16,
    pub in_use: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub process_name: Option<String>,
}

pub fn check_port(port: u16) -> Result<PortCheckResult, String> {
    if !port_in_use(port)? {
        return Ok(PortCheckResult {
            port,
            in_use: false,
            pid: None,
            process_name: None,
        });
    }
    let pid = find_pid_by_port(port)?;
    let name = pid.and_then(process_name_of);
    Ok(PortCheckResult {
        port,
        in_use: true,
        pid,
        process_name: name,
    })
}

/// 结束整棵进程树。实现已下沉到 proc 原语（超时清理也要用它），这里只做端口到 pid 的翻译。
pub fn kill_process_tree(pid: u32) -> Result<(), String> {
    crate::proc::kill_process_tree(pid)
}

pub fn kill_port_process(port: u16) -> Result<(), String> {
    let pid = find_pid_by_port(port)?.ok_or_else(|| format!("端口 {port} 上没找到监听进程"))?;
    kill_process_tree(pid)
}

/// 在资源管理器中打开目标：目录就进到里面，文件则在所在目录里选中它。
///
/// 这两条分支与 Electron 版一致（目录走 `shell.openPath`、文件走 `shell.showItemInFolder`）。
/// 目录若也走 `/select`，资源管理器只会停在**上级目录**把那个文件夹高亮一下 ——
/// 用户要的是看产物，不是看装着产物的那个文件夹。
///
/// explorer 即使成功也常返回非 0 退出码，所以只发起、不校验结果。
pub fn reveal(path: &str) {
    let arg = if Path::new(path).is_dir() {
        path.to_string()
    } else {
        format!("/select,{path}")
    };
    let _ = hidden("explorer").arg(arg).spawn();
}

/// 外部链接交给系统浏览器
pub fn open_external(url: &str) -> Result<(), String> {
    tauri_plugin_opener::open_url(url, None::<&str>).map_err(|err| err.to_string())
}

/// 用系统最自然的方式打开一个路径（等价于 Electron 的 `shell.openPath`，
/// 走的都是 ShellExecute）：.lnk 解析到它自己的目标、.exe 直接运行、
/// .bat/.cmd 自己开控制台、文档按系统关联打开。
/// 进程不归我们管，应用退出也不影响它。
pub fn open_path(path: &str) -> Result<(), String> {
    tauri_plugin_opener::open_path(path, None::<&str>).map_err(|err| err.to_string())
}

/// VS Code 的 URL 里保持原样的 ASCII：RFC 3986 的 unreserved（字母数字与 `-._~`）之外，
/// 再留两个分隔符 —— `/` 是路径分隔符，`:` 只可能跟在盘符后面（Windows 文件名里禁用冒号）。
/// 其余一律转义：路径里的空格、`#`、`?`、`%` 不转义就会被对面按 URL 语义拆开，解析成另一个路径。
const URI_PATH: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'!')
    .add(b'"')
    .add(b'#')
    .add(b'$')
    .add(b'%')
    .add(b'&')
    .add(b'\'')
    .add(b'(')
    .add(b')')
    .add(b'*')
    .add(b'+')
    .add(b',')
    .add(b';')
    .add(b'<')
    .add(b'=')
    .add(b'>')
    .add(b'?')
    .add(b'@')
    .add(b'[')
    .add(b'\\')
    .add(b']')
    .add(b'^')
    .add(b'`')
    .add(b'{')
    .add(b'|')
    .add(b'}');

/// 目录路径 → VS Code 的 URL（文件与目录的写法只差结尾那个 `/`，见 VS Code 的 URL 文档）。
///
/// 反斜杠要先换成 `/`，否则整个路径会被当成一串转义；结尾补 `/` 是「这是个目录」的写法，
/// 只留盘符（`F:\`）时补完就是 `vscode://file/F:/`，不会被削成空路径。
fn vscode_uri(path: &str) -> String {
    let normalized = path.replace('\\', "/");
    let body = utf8_percent_encode(normalized.trim_end_matches('/'), URI_PATH);
    format!("vscode://file/{body}/")
}

/// 在 VS Code 里打开一个目录。
///
/// 认的是 VS Code 自己注册的 `vscode://` 协议，而不是去找 `Code.exe` 或 PATH 里的 `code`：
/// 它装到哪个盘（本机就装在 D 盘）、PATH 里有没有那个 `code`，都由用户装的时候定，
/// 只有协议处理器是「这台机器现在用哪个 VS Code」的可靠答案。
/// 没装、或协议没有关联程序时 ShellExecute 直接给错误码（31 = 没有关联），这里翻成一句人话 ——
/// 静默无反应是这类动作最难排查的形态。
pub fn open_in_vscode(path: &str) -> Result<(), String> {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    if !Path::new(path).is_dir() {
        return Err(format!("目录不存在或已被移动：{path}"));
    }

    let operation = wide("open");
    let target = wide(&vscode_uri(path));
    // 返回值是个 HINSTANCE 形状的整数：大于 32 才算成功，其余是错误码（文档给的 0/2/3/5/…）
    let outcome = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            operation.as_ptr(),
            target.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    } as isize;

    if outcome > 32 {
        Ok(())
    } else if outcome == 31 {
        Err("没能打开 VS Code：这台机器上没有它的 vscode:// 关联程序，请确认已经安装".to_string())
    } else {
        Err(format!("打开 VS Code 失败（ShellExecute 返回 {outcome}）"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 自己监听一个端口，再按端口把「自己」找回来。
    /// 这条同时覆盖了 TCP 表的读取、端口字节序换算与进程名查询。
    #[test]
    fn finds_the_process_listening_on_a_port() {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("绑定端口失败");
        let port = listener.local_addr().expect("取本地地址失败").port();

        assert!(port_in_use(port).expect("探测端口失败"), "刚监听的端口应当算占用");
        assert_eq!(
            find_pid_by_port(port).expect("读 TCP 表失败"),
            Some(std::process::id()),
            "按端口找回的 PID 不是当前进程"
        );

        let name = process_name_of(std::process::id()).expect("应当问得到自己的进程名");
        assert!(name.to_lowercase().ends_with(".exe"), "进程名看起来不对: {name}");
    }

    /// 没人监听的端口：既不该算占用，也找不到 PID。
    /// 端口号来自一次「绑定后立刻释放」，正常情况下不会再有人占它。
    #[test]
    fn idle_port_has_no_owner() {
        let port = {
            let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("绑定端口失败");
            listener.local_addr().expect("取本地地址失败").port()
        };

        assert_eq!(
            find_pid_by_port(port).expect("读 TCP 表失败"),
            None,
            "空闲端口不该有占用进程"
        );
        let checked = check_port(port).expect("探测端口失败");
        assert!(!checked.in_use, "空闲端口被报成占用了");
    }

    /// 查不到进程的 PID 一律返回 None，而不是编一个名字出来
    #[test]
    fn unknown_pid_has_no_name() {
        // 4 在 Windows 上不会是一个用户进程
        assert!(process_name_of(4).is_none());
    }

    /// 目录 → VS Code 的 URL：反斜杠换成正斜杠、盘符留着、结尾补一个表示目录的 `/`。
    #[test]
    fn vscode_uri_keeps_the_drive_and_marks_a_directory() {
        assert_eq!(
            vscode_uri(r"F:\projects\workbench"),
            "vscode://file/F:/projects/workbench/"
        );
        // 已经是正斜杠的路径不该被改坏，结尾那个 `/` 也只补一个
        assert_eq!(vscode_uri("F:/projects/blog/"), "vscode://file/F:/projects/blog/");
        // 只有盘符时不能被 trim 削成空路径
        assert_eq!(vscode_uri(r"F:\"), "vscode://file/F:/");
    }

    /// 路径里的空格与非 ASCII 按 UTF-8 百分号转义，`#` / `?` 这类会把 URL 拆开的字符也要转义
    #[test]
    fn vscode_uri_escapes_what_would_break_the_url() {
        assert_eq!(
            vscode_uri(r"F:\项目\我的 项目"),
            "vscode://file/F:/%E9%A1%B9%E7%9B%AE/%E6%88%91%E7%9A%84%20%E9%A1%B9%E7%9B%AE/"
        );
        assert_eq!(vscode_uri("F:/a#b?c"), "vscode://file/F:/a%23b%3Fc/");
    }
}
