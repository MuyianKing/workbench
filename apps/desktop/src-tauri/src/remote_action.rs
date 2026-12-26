//! 手机端快捷指令的执行端（隐私屏 / 关机）。
//!
//! 指令走已通过 SPAKE2 认证的远程协助被控会话（`signal.data.kind = "host-action"`），
//! 由 `ppdesk-core` 校验命令白名单后投 `Effect::HostAction`，两端（GUI 与无界面宿主）都在这里执行。
//!
//! **隐私屏**：调 `privacy_screen::enable()` / `disable()` 切换本机黑屏（抓屏排除，
//! 远程协助画面仍可见）。关机前若开着隐私屏先收掉，避免 SYSTEM 无界面宿主残留黑窗。
//!
//! **关机**：`InitiateSystemShutdownExW`（10 秒倒计时、强制关闭应用、不重启），
//! 先给进程令牌开 `SeShutdownPrivilege`。应用清单是 `requireAdministrator`、
//! 无界面宿主是 SYSTEM，两者都有该权限；失败时如实记日志，不静默吞掉。

use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE, LUID};
use windows_sys::Win32::Security::{
    AdjustTokenPrivileges, LookupPrivilegeValueW, LUID_AND_ATTRIBUTES, SE_PRIVILEGE_ENABLED, SE_SHUTDOWN_NAME,
    TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY,
};
use windows_sys::Win32::System::Shutdown::{InitiateSystemShutdownExW, SHTDN_REASON_FLAG_PLANNED, SHTDN_REASON_MINOR_OTHER};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// 执行手机端快捷指令，返回是否成功（失败原因写 error.log）。
///
/// `report` 由调用方提供：把执行后的最新状态回给控制端（隐私屏点亮图标用）。
pub fn execute_with_report(action: &str, report: impl FnOnce(&str, bool)) -> Result<(), String> {
    match action {
        "privacy" => {
            let result = if crate::privacy_screen::is_active() {
                crate::privacy_screen::disable()
            }
            else {
                crate::privacy_screen::enable()
            };
            report("privacy", crate::privacy_screen::is_active());
            result
        }
        "shutdown" => shutdown(),
        _ => Err(format!("不支持的快捷指令：{action}")),
    }
}

/// 关机前收掉隐私屏（GUI 与无界面宿主共用；进程退出时黑窗必须消失）。
pub fn shutdown() -> Result<(), String> {
    if crate::privacy_screen::is_active() {
        let _ = crate::privacy_screen::disable();
    }
    unsafe {
        enable_shutdown_privilege()?;
        // 10 秒倒计时、强制关掉未保存的应用、不重启
        if InitiateSystemShutdownExW(
            std::ptr::null(),
            std::ptr::null(),
            10,
            1,
            0,
            SHTDN_REASON_FLAG_PLANNED | SHTDN_REASON_MINOR_OTHER,
        ) == 0
        {
            return Err(format!("发起关机失败：{}", GetLastError()));
        }
    }
    Ok(())
}

/// 给当前进程令牌启用 `SeShutdownPrivilege`。
unsafe fn enable_shutdown_privilege() -> Result<(), String> {
    let mut token: HANDLE = std::ptr::null_mut();
    if OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut token) == 0 {
        return Err(format!("打开进程令牌失败：{}", GetLastError()));
    }
    let mut luid = LUID { LowPart: 0, HighPart: 0 };
    let ok = LookupPrivilegeValueW(std::ptr::null(), SE_SHUTDOWN_NAME, &mut luid);
    if ok == 0 {
        let _ = CloseHandle(token);
        return Err(format!("查询关机权限失败：{}", GetLastError()));
    }
    let state = TOKEN_PRIVILEGES {
        PrivilegeCount: 1,
        Privileges: [LUID_AND_ATTRIBUTES { Luid: luid, Attributes: SE_PRIVILEGE_ENABLED }],
    };
    let adjusted = AdjustTokenPrivileges(token, 0, &state, 0, std::ptr::null_mut(), std::ptr::null_mut());
    let err = GetLastError();
    let _ = CloseHandle(token);
    if adjusted == 0 || err != 0 {
        return Err(format!("启用关机权限失败：{err}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 未白名单的指令被拒绝() {
        assert!(execute_with_report("reboot", |_, _| {}).is_err());
        assert!(execute_with_report("", |_, _| {}).is_err());
    }
}
