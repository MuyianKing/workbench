//! 语音识别过程中的悬浮指示窗：录音期间在**光标所在屏**的底部居中浮一枚绿色胶囊
//! （麦克风 + 声波动画）。焦点不在输入框时（模式 1）窗口放大为「实时文字 + 胶囊」
//! 的面板，胶囊悬停变「完成」可点结束。
//!
//! 关键约束（决定成败，改之前先读 docs/modules/asr.md）：
//! - `focused(false)`：显示时不激活窗口，键盘焦点留在用户光标所在的输入框 —— 否则
//!   SendInput（asr_typing.rs）会把识别出的字打进这个窗口而不是目标输入框。这是
//!   ball.rs 悬浮球已经踩过的同一条路。
//! - 模式 0（焦点在输入框）：`set_ignore_cursor_events(true)`，透明区域 / 胶囊都吃不了
//!   鼠标点击，绝不挡住光标定位；Enter 结束。
//! - 模式 1（焦点不在输入框）：`set_ignore_cursor_events(false)`，胶囊可悬停 / 点击；
//!   窗口放大到 W1×H1，但胶囊中心仍落在模式 0 那一枚的原位（见 place_at）。
//! - 预建 + hide/show：建一块 WebView2 比热键的整个预算还贵（capture.rs 的池子同理），
//!   启动时建好藏起来，识别开始 show、结束 hide。
//! - 绝不能调 set_focus()。

use tauri::{AppHandle, LogicalSize, Manager, PhysicalPosition, WebviewUrl, WebviewWindowBuilder};

pub const LABEL: &str = "asr-indicator";
const PAGE: &str = "asr.html";

/// 模式 0 胶囊的可视尺寸（逻辑像素）——窗口尺寸严格等于它，不留透明边距。
const W: f64 = 96.0;
const H: f64 = 36.0;
/// 模式 1 面板尺寸（逻辑像素）：上方白色气泡（实时文字）+ 底部胶囊。胶囊在面板底部居中，
/// 面板比胶囊高出的部分都向上长，使胶囊中心仍落在模式 0 的原位（见 place_at）。
const W1: f64 = 320.0;
const H1: f64 = 150.0;

/// 启动时预建隐藏窗。必须在主线程调用（setup 里），WebviewWindowBuilder::build 要泵消息。
pub fn create(app: &AppHandle) -> Result<(), String> {
    if app.get_webview_window(LABEL).is_some() {
        return Ok(());
    }
    let window = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App(PAGE.into()))
        .decorations(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .shadow(false)
        .resizable(false)
        .transparent(true)
        .visible(false)
        // 不抢焦点：否则字打不进用户正在输入的框（见模块头注释）
        .focused(false)
        .title("语音识别")
        .build()
        .map_err(|err| format!("创建语音指示窗失败：{err}"))?;

    // 默认纯穿透（模式 0）；模式 1 显示时再打开鼠标事件。
    let _ = window.set_ignore_cursor_events(true);
    center(&window, false);
    Ok(())
}

/// 摆到**光标所在那块屏**的底部居中：语音输入时输入框在哪块屏，注意力就在哪块屏。
/// 判据是光标位置（用户刚点过输入框，光标必然在那块屏上）；取不到光标（锁屏 / 安全桌面）
/// 或没匹配到任何屏时，退回主屏。
fn center(window: &tauri::WebviewWindow, interactive: bool) {
    let app = window.app_handle();
    let monitor = monitor_of_cursor(app)
        .or_else(|| window.current_monitor().ok().flatten())
        .or_else(|| app.primary_monitor().ok().flatten());
    let Some(monitor) = monitor else { return };
    place_at(window, &monitor, interactive);
}

/// 光标所在的那块屏：遍历所有显示器，找包含光标物理坐标的那一块。
fn monitor_of_cursor(app: &AppHandle) -> Option<tauri::Monitor> {
    let (cx, cy) = crate::screen::cursor_point()?;
    app.available_monitors()
        .ok()?
        .into_iter()
        .find(|m| monitor_contains(m, cx, cy))
}

/// 物理坐标是否落在这块屏的范围内（position / size 都是物理像素，可为负原点）。
fn monitor_contains(monitor: &tauri::Monitor, x: i32, y: i32) -> bool {
    let pos = monitor.position();
    let size = monitor.size();
    rect_contains(x, y, pos.x, pos.y, size.width, size.height)
}

/// 矩形包含判定（左闭右开）：独立出来是为了单测直接测生产逻辑，
/// 双屏常见布局是副屏在主屏左侧、原点为负，必须覆盖。
fn rect_contains(x: i32, y: i32, px: i32, py: i32, w: u32, h: u32) -> bool {
    x >= px && x < px + w as i32 && y >= py && y < py + h as i32
}

/// 在指定屏的 work_area 底部居中摆位。尺寸用逻辑像素、位置用物理像素
/// （缩放屏上混用会错位，见 ball.rs 的 place/单测）。
///
/// 两种模式都把**胶囊中心**钉在同一处：模式 0 胶囊中心 = (x0+W/2, y0+H/2)；
/// 模式 1 面板的胶囊在底部居中，中心 = (xi+W1/2, yi+H1-H/2)。令两者相等得：
/// xi = x0 - (W1-W)/2 · scale, yi = y0 - (H1-H) · scale（全用物理像素）。
fn place_at(window: &tauri::WebviewWindow, monitor: &tauri::Monitor, interactive: bool) {
    let area = monitor.work_area();
    let scale = monitor.scale_factor();
    let (w, h) = if interactive { (W1, H1) } else { (W, H) };
    let pw = W * scale;
    let ph = H * scale;
    // 模式 0 的基准位置（胶囊窗口左上角）
    let x0 = area.position.x + ((area.size.width as f64 - pw) / 2.0) as i32;
    let y0 = area.position.y + area.size.height as i32 - ph as i32 - (64.0 * scale) as i32;
    let (x, y) = if interactive {
        (
            x0 - (((W1 - W) / 2.0) * scale) as i32,
            y0 - ((H1 - H) * scale) as i32,
        )
    } else {
        (x0, y0)
    };
    let _ = window.set_size(LogicalSize::new(w, h));
    let _ = window.set_position(PhysicalPosition::new(x, y));
}

/// 模式 0：96×36 纯穿透胶囊，显示时不激活窗口（focused(false) 已在 builder 上）。
/// 每次显示前重新摆位：分辨率 / 多屏切换后位置也正确。
pub fn show_passive(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(LABEL) {
        let _ = window.set_ignore_cursor_events(true);
        center(&window, false);
        let _ = window.show();
    }
}

/// 模式 1：W1×H1 面板，鼠标事件放行（胶囊可悬停 / 点「完成」），胶囊中心与模式 0 同位。
pub fn show_interactive(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(LABEL) {
        let _ = window.set_ignore_cursor_events(false);
        center(&window, true);
        let _ = window.show();
    }
}

/// 隐藏指示窗。hide() 后 JS 上下文仍在，前端动画定时器由轮询状态自行重置。
/// 复位为穿透 + 胶囊尺寸，保证下一轮模式 0 干净。
pub fn hide(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(LABEL) {
        let _ = window.set_ignore_cursor_events(true);
        let _ = window.hide();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monitor_contains_covers_negative_origin_screen() {
        // 双屏常见布局：主屏 (0,0) 1920×1080 + 副屏 (-1920,0) 2560×1440
        // 主屏内
        assert!(rect_contains(960, 540, 0, 0, 1920, 1080));
        assert!(!rect_contains(960, 540, -1920, 0, 2560, 1440));
        // 副屏（负原点）内
        assert!(rect_contains(-1000, 700, -1920, 0, 2560, 1440));
        assert!(!rect_contains(-1000, 700, 0, 0, 1920, 1080));
        // 边界：右下角越界一个像素不算在内（左闭右开）
        assert!(rect_contains(1919, 1079, 0, 0, 1920, 1080));
        assert!(!rect_contains(1920, 0, 0, 0, 1920, 1080));
        // 两屏交界处各自认领自己的半边
        assert!(rect_contains(-1, 500, -1920, 0, 2560, 1440));
        assert!(rect_contains(0, 500, 0, 0, 1920, 1080));
    }

    #[test]
    fn capsule_center_stays_same_in_both_modes() {
        // scale=1、屏宽 1920、工作区高 1000 时：x0 = (1920-96)/2 = 912，
        // 模式 0 胶囊中心 = (912+48, y0+18)。模式 1 面板左上角
        // xi = 912-(320-96)/2 = 800，xi+320/2 = 960 = 912+48 ✓。
        let x0 = (1920.0 - W) / 2.0;
        assert_eq!(x0 - (W1 - W) / 2.0 + W1 / 2.0, x0 + W / 2.0);
        // 纵向：yi = y0-(H1-H)，yi+H1-H/2 = y0+H/2 ✓。
        let y0 = 0.0;
        assert_eq!(y0 - (H1 - H) + H1 - H / 2.0, y0 + H / 2.0);
    }
}
