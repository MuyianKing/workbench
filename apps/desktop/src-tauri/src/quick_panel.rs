//! 快捷面板：一扇**独立**的置顶无边框小窗（窗口 label `quick-panel`）。
//!
//! 与主窗口互不影响：主窗口开着就还在原地、收在托盘也照样能呼出；面板开关 / 拖动 / 滑入滑出
//! 全作用在这扇独立窗口上，不碰主窗口的位置、尺寸与可见性。
//!
//! 面板里的十块卡片沿用首页组件，但它在自己的 WebView2 上下文里，数据经 `quick-panel-client.ts`
//! 的 RPC 代理转发到主窗口的真实 `window.workbench` 执行（主窗口始终是唯一写者，不会两个窗口
//! 抢写同一批 JSON）。窗口本身只由这里管：
//! - 预热：启动时在 `create` 里隐藏建好，第一次呼出不用现等 WebView2；
//! - 几何：所有矩形按客户区（inner）物理像素算（`client_rect_of` / `client_to_outer`），
//!   直接同步 `SetWindowPos` 改窗，不走 Tauri 的排队 `set_size` / `set_position`（会积压、会因
//!   外框隐形边距「突然变宽」）；
//! - 动画：靠鼠标在工作区左半 / 右半决定靠左还是靠右，从该侧屏外滑入、滑出；
//! - 显示前先让面板窗口准备好数据（`quick-panel:enter` → 渲染层刷新后回 `quick_panel_view_ready`）。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use serde::Serialize;
use serde_json::json;
use tauri::{
    AppHandle, Emitter, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder,
};
use windows_sys::Win32::Foundation::{POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::ClientToScreen;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_ESCAPE, VK_LBUTTON};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetClientRect, GetWindowRect, HWND_NOTOPMOST, HWND_TOPMOST, IsWindowVisible, SetWindowPos,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
};

/// 独立窗口的标签（capabilities/quick-panel.json 按它放行）
pub const LABEL: &str = "quick-panel";
const PAGE: &str = "quick-panel.html";

/// 热键按下：向主窗口发切换请求（开关状态由主窗口渲染层持有）
pub const EVENT_TOGGLE: &str = "quick-panel:toggle";
/// 面板收起后通知主窗口复位 open 状态（面板内 Esc / 关闭按钮 / Alt+F4 引起的也算）
pub const EVENT_CLOSED: &str = "quick-panel:closed";
/// 通知面板窗口：要显示了（刷新数据、准备重绘）
const EVENT_ENTER: &str = "quick-panel:enter";
/// 通知面板窗口：要收起了（标记收起态，不再接指针）
const EVENT_LEAVE: &str = "quick-panel:leave";

/// 拖边缘时的轮询间隔：约 60fps。直接同步改窗口（见 apply_rect），主线程忙时自然放慢，不积压
const DRAG_TICK_MS: u64 = 16;
/// 呼出 / 收回的滑入滑出时长（毫秒）与帧间隔
const OPEN_ANIM_MS: u64 = 200;
const CLOSE_ANIM_MS: u64 = 150;
const ANIM_TICK_MS: u64 = 8;

/// 与 @workbench/appearance 的 quick-panel.ts 同一组边界；这里只做窗口侧的兜底
const WIDTH_MIN: f64 = 200.0;
const WIDTH_MAX: f64 = 1400.0;
const HEIGHT_MIN: f64 = 120.0;
/// 与工作区边缘留的边距（逻辑像素）
const WORK_MARGIN: f64 = 16.0;
/// 面板顶边落在剩余空间的前 10%（类似居中偏上，视线不用往下找）
const TOP_RATIO: f64 = 0.10;
/// 滑出时多退出屏幕一点的余量（物理像素）：把无边框窗的隐藏阴影边也甩到屏外
const OFFSCREEN_EXTRA: i32 = 32;

/// 面板靠屏幕哪一侧：由呼出时鼠标在屏幕左半还是右半决定，也决定滑入 / 滑出方向
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PanelSide {
    Left,
    Right,
}

#[derive(Default)]
pub struct QuickPanelState {
    inner: Mutex<PanelState>,
    /// 窗口几何动画（开 / 关 / 拖动）互斥
    anim: Mutex<()>,
    /// 面板渲染层已刷新完数据并画好当前一帧（见 `quick_panel_view_ready`）
    ready: AtomicBool,
}

#[derive(Default)]
struct PanelState {
    open: bool,
    side: Option<PanelSide>,
}

/// 面板的物理矩形：x / y / 宽高都是**客户区（可见内容）**的物理像素
#[derive(Debug, Clone, Copy, PartialEq)]
struct PanelRect {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
}

/// 目标屏的工作区（物理像素）与缩放比
#[derive(Clone, Copy, Debug)]
struct WorkArea {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    scale: f64,
}

/// 改尺寸前窗口当前的框（客户区物理像素）
#[derive(Clone, Copy, Debug)]
struct CurrentBox {
    x: i32,
    y: i32,
    width: u32,
}

/// 把逻辑宽高收敛并换成目标屏物理像素（宽度 / 高度都夹进工作区能放下的范围）。
///
/// `fill` 为真时高度直接取工作区可用高度（至少有一行自适应，面板要撑满屏幕给剩余空间分配）；
/// 否则按内容总高夹进工作区，全是固定高度时窗口就是内容那么高。
fn panel_size(width: f64, height: f64, fill: bool, work_w: u32, work_h: u32, scale: f64) -> (u32, u32) {
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let work_w_logical = work_w as f64 / scale;
    let work_h_logical = work_h as f64 / scale;
    let max_w = (work_w_logical - WORK_MARGIN).max(1.0);
    let max_h = (work_h_logical - WORK_MARGIN).max(1.0);

    let w = clamp_number(width, WIDTH_MIN, WIDTH_MAX, 390.0).min(max_w);
    let h = if fill {
        max_h
    } else {
        clamp_number(height, HEIGHT_MIN, HEIGHT_MIN.max(max_h), 420.0).min(max_h)
    };

    (
        (w * scale).round().max(1.0) as u32,
        (h * scale).round().max(1.0) as u32,
    )
}

/// 鼠标在屏幕左半还是右半（按工作区中线分；光标物理坐标）
fn side_at(area: &WorkArea, cursor_x: i32) -> PanelSide {
    if cursor_x < area.x + area.width as i32 / 2 {
        PanelSide::Left
    } else {
        PanelSide::Right
    }
}

/// 打开面板时的摆放：靠鼠标所在那一侧（左 / 右留 16 逻辑像素边距），纵向从剩余空间的 10% 处开始
fn panel_rect(width: f64, height: f64, fill: bool, area: &WorkArea, side: PanelSide) -> PanelRect {
    let (pw, ph) = panel_size(width, height, fill, area.width, area.height, area.scale);
    let margin = (WORK_MARGIN * area.scale).round() as i32;
    let x = match side {
        PanelSide::Left => area.x + margin,
        PanelSide::Right => area.x + area.width as i32 - pw as i32 - margin,
    };
    let spare = (area.height as i64 - ph as i64).max(0) as f64;
    let y = area.y + (spare * TOP_RATIO).round() as i32;
    PanelRect {
        x,
        y,
        width: pw,
        height: ph,
    }
}

/// 完全滑出屏幕那一侧的起 / 终点：左滑出贴着工作区左边、右滑出贴着右边
fn offscreen_rect(rect: &PanelRect, area: &WorkArea, side: PanelSide) -> PanelRect {
    let x = match side {
        PanelSide::Left => area.x - rect.width as i32 - OFFSCREEN_EXTRA,
        PanelSide::Right => area.x + area.width as i32 + OFFSCREEN_EXTRA,
    };
    PanelRect {
        x,
        y: rect.y,
        width: rect.width,
        height: rect.height,
    }
}

/// 面板开着时改宽高的摆放。
///
/// `anchor` 是**钉住不动的那条竖边**（= 用户在拖的对边）：
/// - `Some("left")`（拖右缘）：左缘不动，右缘跟着指针；
/// - `Some("right")`（拖左缘）：右缘不动，左缘跟着指针；
/// - `None`（卡片 / 间距变化导致总高变了）：左缘保持不动，顶边尽量不动（高度变高时上移收进工作区）。
fn resize_rect(
    width: f64,
    height: f64,
    fill: bool,
    area: &WorkArea,
    current: &CurrentBox,
    anchor: Option<&str>,
) -> PanelRect {
    let (pw, ph) = panel_size(width, height, fill, area.width, area.height, area.scale);
    let max_x = area.x + (area.width as i64 - pw as i64).max(0) as i32;
    let max_y = area.y + (area.height as i64 - ph as i64).max(0) as i32;
    let x = match anchor {
        Some("left") => current.x.clamp(area.x, max_x),
        Some("right") => (current.x + current.width as i32 - pw as i32).clamp(area.x, max_x),
        _ => current.x.clamp(area.x, max_x),
    };
    let y = current.y.clamp(area.y, max_y);
    PanelRect {
        x,
        y,
        width: pw,
        height: ph,
    }
}

/// 非有限值回默认、其余夹进区间
fn clamp_number(value: f64, min: f64, max: f64, fallback: f64) -> f64 {
    let base = if value.is_finite() { value } else { fallback };
    base.min(max).max(min)
}

/// 物理坐标是否落在这块屏里（左闭右开；副屏可能在主屏左侧、原点为负）
fn monitor_contains(monitor: &tauri::Monitor, x: i32, y: i32) -> bool {
    let pos = monitor.position();
    let size = monitor.size();
    x >= pos.x
        && x < pos.x + size.width as i32
        && y >= pos.y
        && y < pos.y + size.height as i32
}

/// 光标所在的屏（没有就用面板窗当前屏 / 主屏）
fn monitor_for_panel(app: &AppHandle, window: &WebviewWindow) -> Option<tauri::Monitor> {
    if let Some((cx, cy)) = crate::screen::cursor_point() {
        if let Ok(monitors) = app.available_monitors() {
            if let Some(found) = monitors.into_iter().find(|m| monitor_contains(m, cx, cy)) {
                return Some(found);
            }
        }
    }
    window
        .current_monitor()
        .ok()
        .flatten()
        .or_else(|| app.primary_monitor().ok().flatten())
}

/// 取屏工作区与缩放比（物理像素）
fn work_area_of(monitor: &tauri::Monitor) -> WorkArea {
    let area = monitor.work_area();
    WorkArea {
        x: area.position.x,
        y: area.position.y,
        width: area.size.width,
        height: area.size.height,
        scale: monitor.scale_factor(),
    }
}

/// 读取窗口客户区（可见内容）的物理矩形：x / y 是客户区左上角的屏幕坐标。
///
/// **所有几何都按客户区（inner）算**，不是外框（outer）：无边框带阴影窗的外框比客户区多一圈
/// 隐形边距；把外框尺寸当客户区宽度会让拖一次就突然变宽一截。
fn client_rect_of(window: &WebviewWindow) -> Result<PanelRect, String> {
    let hwnd = window
        .hwnd()
        .map_err(|err| format!("取窗口句柄失败：{err}"))?;
    let mut rc = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    let mut origin = POINT { x: 0, y: 0 };
    let ok = unsafe {
        GetClientRect(hwnd.0, &mut rc) != 0 && ClientToScreen(hwnd.0, &mut origin) != 0
    };
    if !ok {
        return Err("读取面板客户区失败".to_string());
    }
    Ok(PanelRect {
        x: origin.x,
        y: origin.y,
        width: (rc.right - rc.left).max(0) as u32,
        height: (rc.bottom - rc.top).max(0) as u32,
    })
}

/// 把客户区矩形换算成外框矩形（补回无边框带阴影窗那圈隐形边距）。
fn client_to_outer(
    window: &WebviewWindow,
    rect: &PanelRect,
) -> Result<(i32, i32, i32, i32), String> {
    let hwnd = window
        .hwnd()
        .map_err(|err| format!("取窗口句柄失败：{err}"))?;
    let client = client_rect_of(window)?;
    let mut outer = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    if unsafe { GetWindowRect(hwnd.0, &mut outer) } == 0 {
        return Err("读取面板外框失败".to_string());
    }
    let outer_w = outer.right - outer.left;
    let outer_h = outer.bottom - outer.top;
    let left = client.x - outer.left;
    let top = client.y - outer.top;
    let right = outer_w - client.width as i32 - left;
    let bottom = outer_h - client.height as i32 - top;
    Ok((
        rect.x - left,
        rect.y - top,
        rect.width as i32 + left + right,
        rect.height as i32 + top + bottom,
    ))
}

/// 直接 `SetWindowPos` 改窗口（同步）。**不要换回 Tauri 的 `set_size` / `set_position`**：
/// 那两个是往主线程排队的异步消息，拖动时每帧塞两条会积压、卡顿并「突然变宽」。
fn apply_rect(window: &WebviewWindow, rect: PanelRect) -> Result<(), String> {
    let hwnd = window
        .hwnd()
        .map_err(|err| format!("取窗口句柄失败：{err}"))?;
    let (x, y, w, h) = client_to_outer(window, &rect)?;
    let ok = unsafe {
        SetWindowPos(
            hwnd.0,
            std::ptr::null_mut(),
            x,
            y,
            w,
            h,
            SWP_NOZORDER | SWP_NOACTIVATE,
        )
    };
    if ok == 0 {
        return Err("摆放快捷面板失败".to_string());
    }
    Ok(())
}

/// 直接改窗口置顶态（同步）
fn set_topmost(window: &WebviewWindow, topmost: bool) -> Result<(), String> {
    let hwnd = window
        .hwnd()
        .map_err(|err| format!("取窗口句柄失败：{err}"))?;
    let after = if topmost {
        HWND_TOPMOST
    } else {
        HWND_NOTOPMOST
    };
    let ok = unsafe {
        SetWindowPos(
            hwnd.0,
            after,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        )
    };
    if ok == 0 {
        return Err("设置面板置顶状态失败".to_string());
    }
    Ok(())
}

fn window_visible(window: &WebviewWindow) -> bool {
    window
        .hwnd()
        .map(|hwnd| unsafe { IsWindowVisible(hwnd.0) != 0 })
        .unwrap_or(false)
}

fn wait_until_hidden(window: &WebviewWindow, timeout_ms: u64) {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    loop {
        if !window_visible(window) || Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(4));
    }
}

fn wait_until_visible(window: &WebviewWindow, timeout_ms: u64) {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    loop {
        if window_visible(window) || Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(4));
    }
}

/// 等窗口客户区真的落到目标矩形上（同步 `SetWindowPos` 通常一次就过；兜底超时）
fn wait_for_rect(window: &WebviewWindow, target: &PanelRect, timeout_ms: u64) {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    loop {
        let applied = client_rect_of(window)
            .map(|current| current == *target)
            .unwrap_or(false);
        if applied || Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(4));
    }
}

/// 水平滑入 / 滑出的原生窗口动画（只动位置，宽高保持终点那一份）。
/// `ease_out = true` 用于滑入（先快后慢）、`false` 用于滑出（先慢后快）。
fn animate_rect(
    window: &WebviewWindow,
    from: PanelRect,
    to: PanelRect,
    duration_ms: u64,
    ease_out: bool,
) -> Result<(), String> {
    if from == to {
        return apply_rect(window, to);
    }
    let start = Instant::now();
    let mut last_pos: Option<(i32, i32)> = None;

    loop {
        let elapsed = start.elapsed().as_secs_f64() * 1000.0;
        let t = (elapsed / duration_ms.max(1) as f64).min(1.0);
        let eased = if ease_out {
            1.0 - (1.0 - t).powi(3)
        } else {
            t * t
        };
        let rect = PanelRect {
            x: from.x + ((to.x - from.x) as f64 * eased).round() as i32,
            y: from.y + ((to.y - from.y) as f64 * eased).round() as i32,
            width: to.width,
            height: to.height,
        };
        if last_pos != Some((rect.x, rect.y)) {
            apply_rect(window, rect)?;
            last_pos = Some((rect.x, rect.y));
        }
        if t >= 1.0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(ANIM_TICK_MS));
    }
    // 末帧在循环里 t >= 1 时已经摆过了；再补一次同尺寸 SetWindowPos 会让透明窗在收尾重绘闪一下
    if last_pos != Some((to.x, to.y)) {
        apply_rect(window, to)?;
    }
    Ok(())
}

/// 启动时预建一扇隐藏的面板窗（只建一次，之后开关复用）。
/// 页面脚本会等主窗口的代理服务握手后再初始化数据，所以先建出来不碍事。
pub fn create(app: &AppHandle) -> Result<(), String> {
    if app.get_webview_window(LABEL).is_some() {
        return Ok(());
    }
    let window = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App(PAGE.into()))
        .title("快捷面板")
        .decorations(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .shadow(false)
        .resizable(false)
        // 圆角要靠它：窗口底色不透明的话，CSS 圆角外会露出系统方角
        .transparent(true)
        .visible(false)
        .initialization_script(crate::bootstrap_script())
        .initialization_script(crate::no_context_menu_script())
        .on_navigation(crate::handle_navigation)
        .build()
        .map_err(|err| format!("创建快捷面板窗口失败：{err}"))?;
    // 显隐过渡由 animate_rect 自己做；压掉系统默认的淡入淡出（同钉图 / 遮罩）
    crate::capture::disable_transitions(&window);

    // 面板窗被系统关闭（Alt+F4 等）：等同收起，隐藏并通知主窗口复位开关状态
    let handle = app.clone();
    window.on_window_event(move |event| {
        if let tauri::WindowEvent::CloseRequested { api, .. } = event {
            api.prevent_close();
            force_close(&handle);
        }
    });
    Ok(())
}

fn force_close(app: &AppHandle) {
    let state = app.state::<QuickPanelState>();
    let _anim = state.anim.lock().expect("锁中毒");
    {
        let mut guard = state.inner.lock().expect("锁中毒");
        guard.open = false;
        guard.side = None;
    }
    state.ready.store(false, Ordering::SeqCst);
    if let Some(window) = app.get_webview_window(LABEL) {
        let _ = app.emit_to(LABEL, EVENT_LEAVE, json!({}));
        let _ = window.hide();
    }
    notify_main_closed(app);
}

fn notify_main_closed(app: &AppHandle) {
    if let Some(main) = app.get_webview_window("main") {
        let _ = main.emit(EVENT_CLOSED, json!({}));
    }
}

/// 热键按下：只向主窗口推事件（开关决定权在主窗口的 store）
pub fn request_toggle(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        if let Err(err) = window.emit(EVENT_TOGGLE, json!({})) {
            crate::error_log::error("快捷面板", format!("推送切换事件失败：{err}"));
        }
    }
}

/// 打开面板：通知面板窗刷新数据并等它就绪 → 从光标所在那一侧屏外滑入。
pub fn open(app: &AppHandle, width: f64, height: f64, fill: bool) -> Result<(), String> {
    let state = app.state::<QuickPanelState>();
    let _anim = state.anim.lock().expect("锁中毒");
    if state.inner.lock().expect("锁中毒").open {
        return Ok(());
    }
    if app.get_webview_window(LABEL).is_none() {
        create(app)?;
    }
    let window = app
        .get_webview_window(LABEL)
        .ok_or_else(|| "快捷面板窗口不存在".to_string())?;
    let monitor =
        monitor_for_panel(app, &window).ok_or_else(|| "取不到显示器信息".to_string())?;
    let area = work_area_of(&monitor);
    let side = crate::screen::cursor_point()
        .map(|(x, _)| side_at(&area, x))
        .unwrap_or(PanelSide::Left);
    let final_rect = panel_rect(width, height, fill, &area, side);
    let start_rect = offscreen_rect(&final_rect, &area, side);

    {
        let mut guard = state.inner.lock().expect("锁中毒");
        guard.open = true;
        guard.side = Some(side);
    }
    state.ready.store(false, Ordering::SeqCst);

    // 面板窗口可能刚建好还没挂上 enter 监听：在等就绪期间每隔 100ms 重发一次
    let deadline = Instant::now() + Duration::from_millis(1600);
    let mut last_sent: Option<Instant> = None;
    loop {
        if state.ready.load(Ordering::SeqCst) {
            break;
        }
        let now = Instant::now();
        if last_sent.map(|at| now.duration_since(at) >= Duration::from_millis(100)).unwrap_or(true) {
            let _ = app.emit_to(LABEL, EVENT_ENTER, json!({}));
            last_sent = Some(now);
        }
        if now >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(8));
    }

    // 先摆到屏外那一侧、置顶、再显示；窗口显示前已经把内容画好
    if let Err(err) = apply_rect(&window, start_rect) {
        reset_open_state(app);
        return Err(err);
    }
    let _ = set_topmost(&window, true);
    wait_for_rect(&window, &start_rect, 160);
    crate::capture::disable_transitions(&window);
    let _ = window.show();
    wait_until_visible(&window, 160);
    let _ = window.set_focus();

    if let Err(err) = animate_rect(&window, start_rect, final_rect, OPEN_ANIM_MS, true) {
        let _ = window.hide();
        reset_open_state(app);
        notify_main_closed(app);
        return Err(err);
    }
    let _ = window.set_focus();
    Ok(())
}

fn reset_open_state(app: &AppHandle) {
    let state = app.state::<QuickPanelState>();
    let mut guard = state.inner.lock().expect("锁中毒");
    guard.open = false;
    guard.side = None;
    state.ready.store(false, Ordering::SeqCst);
}

/// 收起面板：通知面板标记收起态 → 滑出屏外 → 藏窗 → 复位状态并通知主窗口。
pub fn close(app: &AppHandle) -> Result<(), String> {
    let state = app.state::<QuickPanelState>();
    let _anim = state.anim.lock().expect("锁中毒");
    let (open, side) = {
        let guard = state.inner.lock().expect("锁中毒");
        (guard.open, guard.side.unwrap_or(PanelSide::Left))
    };
    if !open {
        return Ok(());
    }

    if let Some(window) = app.get_webview_window(LABEL) {
        let _ = app.emit_to(LABEL, EVENT_LEAVE, json!({}));
        if let Ok(current) = client_rect_of(&window) {
            if current.width > 0 && current.height > 0 {
                if let Some(monitor) = monitor_for_panel(app, &window) {
                    let area = work_area_of(&monitor);
                    let offscreen = offscreen_rect(&current, &area, side);
                    let _ = animate_rect(&window, current, offscreen, CLOSE_ANIM_MS, false);
                }
            }
        }
        let _ = window.hide();
        wait_until_hidden(&window, 200);
    }

    reset_open_state(app);
    notify_main_closed(app);
    Ok(())
}

/// 实时调整面板宽高（主窗口配置变了之类）。`anchor` 见 `resize_rect`
pub fn resize(app: &AppHandle, width: f64, height: f64, fill: bool, anchor: Option<&str>) -> Result<(), String> {
    let state = app.state::<QuickPanelState>();
    let _anim = state.anim.lock().expect("锁中毒");
    if !state.inner.lock().expect("锁中毒").open {
        return Ok(());
    }
    let Some(window) = app.get_webview_window(LABEL) else {
        return Ok(());
    };
    let monitor = window
        .current_monitor()
        .ok()
        .flatten()
        .or_else(|| monitor_for_panel(app, &window))
        .ok_or_else(|| "取不到显示器信息".to_string())?;
    let area = work_area_of(&monitor);
    let current_rect = client_rect_of(&window)?;
    let current = CurrentBox {
        x: current_rect.x,
        y: current_rect.y,
        width: current_rect.width,
    };
    let rect = resize_rect(width, height, fill, &area, &current, anchor);
    apply_rect(&window, rect)?;
    let _ = set_topmost(&window, true);
    Ok(())
}

/// 左键现在按着吗（与 ball.rs 的同一条判据：只看最高位「此刻按下」）
fn left_button_down() -> bool {
    unsafe { (GetAsyncKeyState(VK_LBUTTON as i32) as u16 & 0x8000) != 0 }
}

/// 拖边缘途中按 Esc = 放弃这一手、退回起手宽度
fn escape_down() -> bool {
    unsafe { (GetAsyncKeyState(VK_ESCAPE as i32) as u16 & 0x8000) != 0 }
}

/// 一次拖边缘的结果：松手后的宽度（逻辑像素）与是否被 Esc 放弃
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QuickPanelDragResult {
    pub width: u32,
    pub cancelled: bool,
}

/// 拖面板边缘：左键按下后由 Rust 在 worker 线程里按光标位移直接搬窗口，直到松手。
fn resize_drag_loop(app: &AppHandle, side: &str) -> Result<QuickPanelDragResult, String> {
    let state = app.state::<QuickPanelState>();
    let _anim = state.anim.lock().expect("锁中毒");
    if !state.inner.lock().expect("锁中毒").open {
        return Err("快捷面板没开着".to_string());
    }
    let Some(window) = app.get_webview_window(LABEL) else {
        return Err("快捷面板窗口不存在".to_string());
    };
    let monitor = window
        .current_monitor()
        .ok()
        .flatten()
        .or_else(|| monitor_for_panel(app, &window))
        .ok_or_else(|| "取不到显示器信息".to_string())?;
    let area = work_area_of(&monitor);
    let scale = if area.scale.is_finite() && area.scale > 0.0 {
        area.scale
    } else {
        1.0
    };
    let start_rect = client_rect_of(&window)?;
    let start_cursor =
        crate::screen::cursor_point().ok_or_else(|| "取不到光标位置".to_string())?;
    let start_width = start_rect.width as f64 / scale;
    let start_height = start_rect.height as f64 / scale;
    // 拖右缘钉左缘（anchor = "left"），拖左缘钉右缘（"right"）
    let anchor = if side == "left" { "right" } else { "left" };
    let pin_left = anchor == "left";

    let mut last_rect = start_rect;
    let mut cursor = start_cursor;
    let mut cancelled = false;

    loop {
        if let Some(point) = crate::screen::cursor_point() {
            cursor = point;
        }
        let dx = (cursor.0 - start_cursor.0) as f64;
        let logical_width = if pin_left {
            start_width + dx / scale
        } else {
            start_width - dx / scale
        };
        let current = CurrentBox {
            x: start_rect.x,
            y: start_rect.y,
            width: start_rect.width,
        };
        let rect = resize_rect(logical_width, start_height, false, &area, &current, Some(anchor));
        if rect != last_rect {
            apply_rect(&window, rect)?;
            last_rect = rect;
        }

        if escape_down() {
            cancelled = true;
            break;
        }
        if !left_button_down() {
            break;
        }
        std::thread::sleep(Duration::from_millis(DRAG_TICK_MS));
    }

    if cancelled {
        apply_rect(&window, start_rect)?;
        return Ok(QuickPanelDragResult {
            width: start_width.round().max(0.0) as u32,
            cancelled: true,
        });
    }

    Ok(QuickPanelDragResult {
        width: (last_rect.width as f64 / scale).round() as u32,
        cancelled: false,
    })
}

// ---------- 渲染层调用的通道 ----------

#[tauri::command(async)]
pub fn quick_panel_open(
    app: AppHandle,
    width: f64,
    height: f64,
    fill: Option<bool>,
) -> Result<(), String> {
    open(&app, width, height, fill.unwrap_or(false))
}

#[tauri::command]
pub fn quick_panel_resize(
    app: AppHandle,
    width: f64,
    height: f64,
    fill: Option<bool>,
    anchor: Option<String>,
) -> Result<(), String> {
    resize(&app, width, height, fill.unwrap_or(false), anchor.as_deref())
}

/// 按住面板左右边缘开始拖宽：跑在 worker 线程上，直到松开左键（或 Esc 放弃）才返回
#[tauri::command(async)]
pub fn quick_panel_resize_drag(app: AppHandle, side: String) -> Result<QuickPanelDragResult, String> {
    resize_drag_loop(&app, &side)
}

/// 收起面板（滑出 + 藏窗 + 通知主窗口）
#[tauri::command(async)]
pub fn quick_panel_close(app: AppHandle) -> Result<(), String> {
    close(&app)
}

/// 面板渲染层刷新完数据、画好当前一帧后回叫：主窗口的 `open` 等着它再显示窗口
#[tauri::command]
pub fn quick_panel_view_ready(app: AppHandle) -> Result<(), String> {
    app.state::<QuickPanelState>()
        .ready
        .store(true, Ordering::SeqCst);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area(x: i32, y: i32, width: u32, height: u32, scale: f64) -> WorkArea {
        WorkArea {
            x,
            y,
            width,
            height,
            scale,
        }
    }

    fn current(x: i32, y: i32, width: u32) -> CurrentBox {
        CurrentBox { x, y, width }
    }

    #[test]
    fn panel_rect_docks_to_cursor_side() {
        let work = area(0, 0, 1920, 1040, 1.0);
        let left = panel_rect(760.0, 600.0, false, &work, PanelSide::Left);
        assert_eq!((left.x, left.y), (16, 44)); // 左留 16，顶边 (1040-600)*0.1
        assert_eq!((left.width, left.height), (760, 600));

        let right = panel_rect(760.0, 600.0, false, &work, PanelSide::Right);
        assert_eq!((right.x, right.y), (1920 - 760 - 16, 44));
    }

    #[test]
    fn panel_rect_scales_to_target_monitor() {
        let work = area(0, 0, 2880, 1560, 1.5);
        let left = panel_rect(760.0, 600.0, false, &work, PanelSide::Left);
        assert_eq!((left.width, left.height), (1140, 900));
        assert_eq!((left.x, left.y), (24, 66));

        let right = panel_rect(760.0, 600.0, false, &work, PanelSide::Right);
        assert_eq!(right.x, 2880 - 1140 - 24);
    }

    #[test]
    fn panel_rect_clamps_width_and_height_to_work_area() {
        let work = area(0, 0, 1920, 1080, 1.0);
        let wide = panel_rect(9999.0, 50.0, false, &work, PanelSide::Left);
        assert_eq!(wide.width, 1400);
        assert_eq!(wide.height, HEIGHT_MIN as u32);

        let tall = panel_rect(760.0, 9999.0, false, &work, PanelSide::Right);
        assert_eq!(tall.height, 1080 - WORK_MARGIN as u32);
        assert!(tall.y >= 0);
        assert!(tall.y as i64 + tall.height as i64 <= 1080);
        assert!(tall.x >= 0);
        assert!(tall.x + tall.width as i32 <= 1920);
    }

    #[test]
    fn panel_rect_handles_negative_origin_monitor() {
        let work = area(-1920, 0, 1920, 1080, 1.0);
        let left = panel_rect(760.0, 600.0, false, &work, PanelSide::Left);
        assert_eq!(left.x, -1920 + 16);
        assert!(left.x >= -1920);

        let right = panel_rect(760.0, 600.0, false, &work, PanelSide::Right);
        assert_eq!(right.x, -1920 + 1920 - 760 - 16);
        assert!(right.x + right.width as i32 <= 0);
    }

    #[test]
    fn panel_rect_falls_back_on_non_finite_inputs() {
        let rect = panel_rect(
            f64::NAN,
            f64::INFINITY,
            false,
            &area(0, 0, 1920, 1080, f64::NAN),
            PanelSide::Left,
        );
        assert_eq!(rect.width, 390);
        assert!(rect.height >= HEIGHT_MIN as u32);
        assert!(rect.height <= 1080);
    }

    #[test]
    fn side_at_splits_work_area_in_half() {
        let work = area(0, 0, 1920, 1040, 1.0);
        assert_eq!(side_at(&work, 0), PanelSide::Left);
        assert_eq!(side_at(&work, 959), PanelSide::Left);
        assert_eq!(side_at(&work, 960), PanelSide::Right);
        assert_eq!(side_at(&work, 1919), PanelSide::Right);

        let left_screen = area(-1920, 0, 1920, 1040, 1.0);
        assert_eq!(side_at(&left_screen, -1500), PanelSide::Left);
        assert_eq!(side_at(&left_screen, -900), PanelSide::Right);
    }

    #[test]
    fn offscreen_rect_sits_just_outside_the_side() {
        let work = area(0, 0, 1920, 1040, 1.0);
        let rect = PanelRect {
            x: 16,
            y: 44,
            width: 760,
            height: 600,
        };
        let left = offscreen_rect(&rect, &work, PanelSide::Left);
        assert_eq!(left.x, -760 - OFFSCREEN_EXTRA);
        assert_eq!(left.y, 44);

        let right = offscreen_rect(&rect, &work, PanelSide::Right);
        assert_eq!(right.x, 1920 + OFFSCREEN_EXTRA);
    }

    #[test]
    fn resize_rect_anchors_dragged_side() {
        let work = area(0, 0, 1920, 1040, 1.0);
        // 拖右缘：左缘与顶边不动
        let right = resize_rect(900.0, 600.0, false, &work, &current(600, 100, 760), Some("left"));
        assert_eq!((right.x, right.y), (600, 100));
        assert_eq!((right.width, right.height), (900, 600));

        // 拖左缘：右缘钉住（原右缘 600 + 760 = 1360）
        let left = resize_rect(900.0, 600.0, false, &work, &current(600, 100, 760), Some("right"));
        assert_eq!(left.x, 1360 - 900);
        assert_eq!(left.y, 100);
    }

    #[test]
    fn resize_rect_clamps_dragged_side_into_work_area() {
        let work = area(0, 0, 1920, 1040, 1.0);
        // 左缘拖到工作区左边之外：夹在 0，不把窗口推出去
        let left = resize_rect(1400.0, 600.0, false, &work, &current(10, 100, 760), Some("right"));
        assert_eq!(left.x, 0);
        assert_eq!(left.width, 1400);

        // 右缘拖到超宽：宽度封顶 1400，左缘仍钉住
        let right = resize_rect(3000.0, 600.0, false, &work, &current(200, 100, 760), Some("left"));
        assert_eq!(right.x, 200);
        assert_eq!(right.width, 1400);
    }

    #[test]
    fn resize_rect_keeps_left_and_top_without_anchor() {
        let rect = resize_rect(
            760.0,
            800.0,
            false,
            &area(0, 0, 1920, 1040, 1.0),
            &current(16, 200, 760),
            None,
        );
        assert_eq!(rect.x, 16);
        assert_eq!(rect.y, 200);
        assert_eq!(rect.height, 800);
    }

    #[test]
    fn panel_rect_fills_work_area_height_when_requested() {
        let work = area(0, 0, 1920, 1080, 1.0);
        let filled = panel_rect(760.0, 200.0, true, &work, PanelSide::Left);
        assert_eq!(filled.height, 1080 - WORK_MARGIN as u32);
        assert!(filled.y >= 0);
        assert!(filled.y as i64 + filled.height as i64 <= 1080);

        let resized = resize_rect(760.0, 200.0, true, &work, &current(16, 0, 760), None);
        assert_eq!(resized.height, 1080 - WORK_MARGIN as u32);
    }
}
