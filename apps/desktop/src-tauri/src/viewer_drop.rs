//! 控制端窗口（viewer-*）接收资源管理器拖入文件的 Windows 兜底（见 docs/modules/remote-desk.md）。
//!
//! 发布版整个应用以管理员运行（requireAdministrator），资源管理器是普通权限：UIPI 会拦掉跨完整性级别的
//! 拖放。wry 在窗口上注册的 OLE `IDropTarget` 在提权进程里收不到中等权限资源管理器的 `DragEnter`，
//! 表现为拖进去毫无反应。做法对齐 notepad4 PR #1340：撤掉 OLE drop target、放开 `WM_DROPFILES` /
//! `WM_COPYGLOBALDATA` / `WM_COPYDATA` 的消息过滤、`DragAcceptFiles` 让资源管理器回退到传统
//! `WM_DROPFILES` 投递；收到后读路径与落点，按 wry 拖放事件的形状发给页面（`tauri://drag-drop`），
//! 前端 `onDragDrop` 照旧处理（普通权限 dev 也走这条路，两边行为一致）。

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use tauri::{AppHandle, Emitter};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::Ole::RevokeDragDrop;
use windows::Win32::UI::Shell::{
    DefSubclassProc, DragAcceptFiles, DragFinish, DragQueryFileW, DragQueryPoint, HDROP, RemoveWindowSubclass,
    SetWindowSubclass,
};
use windows::Win32::UI::WindowsAndMessaging::{
    ChangeWindowMessageFilterEx, EnumChildWindows, MSGFLT_ALLOW, WM_COPYDATA, WM_DROPFILES,
};

/// 未公开的 `WM_COPYGLOBALDATA`（0x0049）：`WM_DROPFILES` 带的是全局内存句柄，跨 UIPI 要放行这条
const WM_COPYGLOBALDATA: u32 = 0x0049;
const SUBCLASS_ID: usize = 0x5742_4452;

struct Target {
    hwnd: isize,
    app: AppHandle,
    label: String,
}

fn targets() -> &'static Mutex<HashMap<isize, Target>> {
    static TARGETS: OnceLock<Mutex<HashMap<isize, Target>>> = OnceLock::new();
    TARGETS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn as_hwnd(raw: isize) -> HWND {
    HWND(raw as *mut core::ffi::c_void)
}

/// 窗口建好后挂上 WM_DROPFILES 接收（须在主线程调用）
pub(crate) fn setup(raw_hwnd: isize, app: AppHandle, label: String) {
    let hwnd = as_hwnd(raw_hwnd);
    unsafe {
        // wry 的 OLE drop target 在提权进程里会被 UIPI 拦掉（子窗口上各注册了一份），撤掉它后
        // 资源管理器才会回退到父窗口的 WM_DROPFILES
        let _ = RevokeDragDrop(hwnd);
        revoke_children(hwnd);
        for msg in [WM_DROPFILES, WM_COPYGLOBALDATA, WM_COPYDATA] {
            let _ = ChangeWindowMessageFilterEx(hwnd, msg, MSGFLT_ALLOW, None);
        }
        DragAcceptFiles(hwnd, true);
        let _ = SetWindowSubclass(hwnd, Some(viewer_wndproc), SUBCLASS_ID, 0);
    }
    targets()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(
            raw_hwnd,
            Target {
                hwnd: raw_hwnd,
                app,
                label,
            },
        );
}

/// 页面加载完再撤一次子窗口上的 OLE drop target：WebView2 的子窗口可能建得晚（须在主线程调用）
pub(crate) fn refresh(raw_hwnd: isize) {
    unsafe { revoke_children(as_hwnd(raw_hwnd)) };
}

/// 窗口销毁时清理（移除子类化、取消接受拖放、丢掉映射）
pub(crate) fn teardown(label: &str) {
    let removed = {
        let mut map = targets().lock().unwrap_or_else(|p| p.into_inner());
        let key = map
            .iter()
            .find(|(_, t)| t.label == label)
            .map(|(k, _)| *k);
        key.and_then(|k| map.remove(&k))
    };
    if let Some(t) = removed {
        let hwnd = as_hwnd(t.hwnd);
        unsafe {
            let _ = RemoveWindowSubclass(hwnd, Some(viewer_wndproc), SUBCLASS_ID);
            DragAcceptFiles(hwnd, false);
        }
    }
}

unsafe fn revoke_children(hwnd: HWND) {
    unsafe extern "system" fn each(child: HWND, _lp: LPARAM) -> windows::core::BOOL {
        let _ = unsafe { RevokeDragDrop(child) };
        windows::core::BOOL(1)
    }
    let _ = unsafe { EnumChildWindows(Some(hwnd), Some(each), LPARAM(0)) };
}

unsafe extern "system" fn viewer_wndproc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _id: usize,
    _ref: usize,
) -> LRESULT {
    if msg == WM_DROPFILES {
        let hdrop = HDROP(wp.0 as *mut core::ffi::c_void);
        let (paths, pos) = unsafe { take_dropped(hdrop) };
        emit_drop(hwnd, paths, pos);
        return LRESULT(0);
    }
    unsafe { DefSubclassProc(hwnd, msg, wp, lp) }
}

/// 从 HDROP 读路径与客户区落点（物理像素），读完必须 DragFinish
unsafe fn take_dropped(hdrop: HDROP) -> (Vec<String>, Option<(i32, i32)>) {
    let mut paths = Vec::new();
    unsafe {
        let count = DragQueryFileW(hdrop, 0xFFFF_FFFF, None);
        for i in 0..count {
            let len = DragQueryFileW(hdrop, i, None) as usize;
            if len == 0 {
                continue;
            }
            let mut buf = vec![0u16; len + 1];
            DragQueryFileW(hdrop, i, Some(&mut buf));
            buf.truncate(len);
            paths.push(String::from_utf16_lossy(&buf));
        }
        let mut pt = POINT::default();
        let pos = if DragQueryPoint(hdrop, &mut pt).as_bool() {
            Some((pt.x, pt.y))
        } else {
            None
        };
        DragFinish(hdrop);
        (paths, pos)
    }
}

fn emit_drop(hwnd: HWND, paths: Vec<String>, pos: Option<(i32, i32)>) {
    if paths.is_empty() {
        return;
    }
    let target = targets()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(&(hwnd.0 as isize))
        .map(|t| (t.app.clone(), t.label.clone()));
    let Some((app, label)) = target else {
        return;
    };
    let mut payload = serde_json::json!({ "paths": paths });
    if let Some((x, y)) = pos {
        payload["position"] = serde_json::json!({ "x": x, "y": y });
    }
    let _ = app.emit_to(label.as_str(), "tauri://drag-drop", payload);
}
