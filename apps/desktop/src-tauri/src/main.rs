// 发布态不要额外的控制台窗口
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
// 生产代码里禁止裸 `unwrap()`：release 档是 `panic = "abort"`，一处 unwrap 失手就是进程
// 凭空消失（数据还在 300ms 去抖窗口里，也没机会落盘）。要显式终止就用 `expect("原因")`
// —— 它带得走一句话，还会落到 panic.log（见 panic_log.rs）。
// `cfg(test)` 下不设：用例里 unwrap 出真实原因本身就是它的价值。
// 配 `clippy.toml` 的 allow-unwrap-in-tests，`--all-targets` 也能干净通过。
#![cfg_attr(not(test), deny(clippy::unwrap_used))]

mod ai;
mod ai_news;
mod asr;
mod asr_audio;
mod asr_focus;
mod asr_indicator;
mod asr_typing;
mod ball;
mod ble_battery;
mod capture;
mod clipboard;
mod commands;
mod common;
mod credentials;
mod design;
mod encoding;
mod env;
mod error_log;
mod etf;
mod file_search;
mod fs_util;
mod hang_watch;
mod http;
mod icon;
mod imaging;
mod kb;
mod mail;
mod mail_watch;
mod md_window;
mod net;
mod net_proc;
mod nrm;
mod notes;
mod notify;
mod nvm;
mod oauth;
mod ocr;
mod panic_log;
mod paths;
mod pi_skills;
mod pin;
mod privacy_brightness;
mod privacy_input;
mod privacy_screen;
mod proc;
mod project_git;
mod qoder_cleanup;
mod quick_panel;
mod relay_core;
mod remote;
mod remote_action;
mod remote_host;
mod remote_service;
mod native;
mod viewer_drop;
mod repo_git;
mod screen;
mod session;
mod skills;
mod store;
mod sync;
mod sync_images;
mod system;
mod token;
mod update;
mod vault;
mod wb_activity;
mod video;
mod video_window;
mod wb_account;
mod wb_api_auth;
mod wb_api_billing;
mod wb_api_chat;
mod wb_credits;
mod wb_fingerprint;
mod wb_gateway;
mod wb_identity;
mod wb_jwt;
mod wb_models;
mod wb_pool;
mod wb_quota;
mod wb_relay;
mod wb_pricing;
mod wb_router;
mod wb_sanitize;
mod wb_server;
mod wb_sse;
mod wb_tasks;
mod wb_upstream;
mod wb_usage;
mod weather;
mod wechat_ocr;
mod zentao;

use serde_json::{json, Value};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::Mutex;
use std::time::Duration;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::webview::PageLoadEvent;
use tauri::{AppHandle, Emitter, Manager, WebviewUrl};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};
use windows_sys::Win32::Foundation::RECT;
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GW_HWNDPREV, GWL_EXSTYLE, GetWindow, GetWindowLongW, GetWindowRect, GetWindowThreadProcessId,
    IsWindowVisible, WS_EX_TOOLWINDOW,
};

/// 最大化状态的上一次观测值：窗口事件推的是「变化」，不是每次 resize 都发
struct MaximizedFlag(Mutex<bool>);

/// 退出确认等待中的应答通道；渲染层回传选择后由这里唤醒
struct PendingQuit(Mutex<Option<Sender<String>>>);

fn main_window(app: &AppHandle) -> Option<tauri::WebviewWindow> {
    app.get_webview_window("main")
}

/// 唤出主窗口。托盘 / 全局快捷键走它，邮件通知被点击时也一样（mail_watch.rs）。
///
/// 任务栏按钮交给系统随 hide / show 自动摘装，不要手动 set_skip_taskbar：
/// 它走 ITaskbarList 的 DeleteTab / AddTab，AddTab 出来的按钮系统盯不住前台状态，
/// 点它会走「已激活 → 最小化」的切换，把压在别的程序后面的窗口收起来而不是调到前面。
pub(crate) fn show_main_window(app: &AppHandle) {
    if let Some(window) = main_window(app) {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

fn hide_main_window(app: &AppHandle) {
    if let Some(window) = main_window(app) {
        let _ = window.hide();
    }
}

/// 主窗口是不是被别的程序压住了：z 序排在它前面、可见、与它相交的顶层窗口里有一个就算。
///
/// 工具窗口（任务栏、托盘、输入法候选框这些 shell 自己的壳，实测都带 WS_EX_TOOLWINDOW）
/// 与本进程自己的窗口不算 —— 它们不是用户点开的「别的程序」，被它们挡住不影响
/// 「窗口就在眼前」这个判断。
fn covered_by_other_app(window: &tauri::WebviewWindow) -> bool {
    let Ok(hwnd) = window.hwnd() else { return false };
    let (Ok(position), Ok(size)) = (window.outer_position(), window.outer_size()) else {
        return false;
    };

    let ours = RECT {
        left: position.x,
        top: position.y,
        right: position.x + size.width as i32,
        bottom: position.y + size.height as i32,
    };
    let this = hwnd.0;
    let pid = unsafe { GetCurrentProcessId() };

    // GetWindow 的 GW_HWNDPREV 是 z 序里的上一个窗口，一路往上就是压在它上面的那些
    let mut above = unsafe { GetWindow(this, GW_HWNDPREV) };
    while !above.is_null() {
        let ex_style = unsafe { GetWindowLongW(above, GWL_EXSTYLE) } as u32;
        if (ex_style & WS_EX_TOOLWINDOW == 0) && unsafe { IsWindowVisible(above) } != 0 {
            let mut other_pid = 0;
            unsafe { GetWindowThreadProcessId(above, &mut other_pid) };
            let mut rect = RECT { left: 0, top: 0, right: 0, bottom: 0 };
            let overlaps = unsafe { GetWindowRect(above, &mut rect) } != 0
                && rect.left < ours.right
                && rect.right > ours.left
                && rect.top < ours.bottom
                && rect.bottom > ours.top;
            if other_pid != pid && overlaps {
                return true;
            }
        }
        above = unsafe { GetWindow(above, GW_HWNDPREV) };
    }
    false
}

/// 托盘左键 / 全局快捷键：窗口没被别的程序压住就收起，被压住（或收在托盘、最小化）就调到前面。
///
/// 不能只看「可见」：窗口被别的程序遮住时照样可见，按可见就收起会把这一步做成
/// 「把程序收起来」，而那时想要的恰恰是「调到前面」（判定见 covered_by_other_app）。
fn toggle_main_window(app: &AppHandle) {
    if let Some(window) = main_window(app) {
        let visible = window.is_visible().unwrap_or(false);
        let minimized = window.is_minimized().unwrap_or(false);
        if visible && !minimized && !covered_by_other_app(&window) {
            hide_main_window(app);
        } else {
            show_main_window(app);
        }
    }
}

/// 首屏快照的同步注入。
///
/// Tauri 没有 `sendSync` 那种同步 IPC，而渲染层要在 mount 之前拿到明暗与主题色，
/// 异步的话第一帧已经画完了（见 src/renderer/src/bootstrap.ts）。
/// 用初始化脚本在页面加载前把快照挂到 window 上，比同步 IPC 更彻底：
/// 它连一次跨进程往返都不需要，也不阻塞渲染线程。
///
/// 只注入原始设置与布局，不做 sanitize —— 收敛逻辑在 TS 侧，与异步路径用的是同一份。
///
/// `markdownWindowTheme` 只有独立编辑窗口用（它自己的明暗，不跟随系统与主窗口）；
/// 主窗口拿到这个字段也不读，多一点体积而已 —— 少一条只对某扇窗成立的注入路径更省事。
pub(crate) fn bootstrap_script() -> String {
    let data = commands::data_store().get();
    let payload = json!({
        "settings": data.get("settings").cloned().unwrap_or(Value::Null),
        "themeConfig": commands::theme_store().get(),
        "markdownWindowTheme": crate::md_window::saved_theme(),
        // 禅道运行期配置是否配齐：顶栏那颗入口图标按它决定显不显示。放进快照是因为
        // 要在第一帧之前决定布局（异步探测会让图标晚一帧冒出来、把旁边几颗按钮挤动一下）。
        "zentaoConfigured": crate::zentao::configured(),
    });
    format!("window.__WB_BOOTSTRAP__ = {payload};")
}

/**
 * 关掉 WebView2 自带的右键菜单（返回 / 刷新 / 另存为 / 打印 / 更多工具 / 检查）。
 *
 * WebView2 管这个菜单的开关是 `AreDefaultContextMenusEnabled`，Tauri 没把它暴露出来，
 * 只能在事件上拦：菜单是 `contextmenu` 的默认行为，preventDefault 掉就不弹了。
 * 挂在捕获阶段是抢在页面自己的处理之前，且**不** stopPropagation —— 将来渲染层要自建
 * 右键菜单仍然收得到事件。键盘上的菜单键 / Shift+F10 触发的是同一个事件，一并盖住。
 *
 * 放进初始化脚本而不是渲染层入口：它比其他任何页面脚本都早，连首帧之前那段空窗也盖住了。
 * 代价是原生菜单里的「检查」没了，调试改走 CDP 远程调试端口（见 AGENTS.md 第 6 节）。
 */
pub(crate) fn no_context_menu_script() -> &'static str {
    "window.addEventListener('contextmenu', (event) => event.preventDefault(), { capture: true });"
}

/// 窗口事件在窗口建好之后挂：Tauri 2 的 `WebviewWindowBuilder` 没有 `on_window_event`，
/// 事件要挂在窗口实例上（等价于 Electron 的 `mainWindow.on(...)`）。
fn attach_window_events(window: &tauri::WebviewWindow) {
    let handle = window.clone();

    window.on_window_event(move |event| match event {
        // 关闭按钮 = 收进托盘。托盘是常驻的，退出只能从托盘菜单走。
        tauri::WindowEvent::CloseRequested { api, .. } => {
            api.prevent_close();
            let _ = handle.hide();
        }
        // 最大化状态从窗口事件推，不由按钮自己记：拖边缘、双击标题栏、
        // 系统快捷键都能最大化，按钮只管画。
        tauri::WindowEvent::Resized(_) => {
            let maximized = handle.is_maximized().unwrap_or(false);
            // 先放开锁再发事件，避免在持锁期间触发重入
            let changed = {
                let flag = handle.state::<MaximizedFlag>();
                let mut last = flag.0.lock().expect("锁中毒");
                let changed = *last != maximized;
                *last = maximized;
                changed
            };
            if changed {
                let _ = handle.emit("window:state-changed", json!({ "maximized": maximized }));
            }
        }
        _ => {}
    });
}

/// 主窗口与独立 Markdown 编辑窗口共用的导航边界。
///
/// 邮件正文（sandbox iframe）里的链接统一 target="_top" 往顶层窗口导航
/// （见 @workbench/mail 的 htmlBody），在这里拦下：应用自己的页面照常放行，
/// 其余 http(s) / mailto 交给系统浏览器开，别的 scheme 一律取消 ——
/// 邮件的 HTML 不带宿主能力，这条边界不因放行链接而破。
pub(crate) fn handle_navigation(url: &tauri::Url) -> bool {
    let text = url.as_str();
    let own = text.starts_with("http://tauri.localhost")
        || text.starts_with("https://tauri.localhost")
        || text.starts_with("tauri://localhost")
        || text.starts_with("about:");
    if own || (cfg!(dev) && text.starts_with("http://localhost:5274")) {
        return true;
    }
    if text.starts_with("http://") || text.starts_with("https://") || text.starts_with("mailto:") {
        let _ = crate::system::open_external(text);
    }
    false
}

/// 建应用自己的 WebView 窗口的统一入口。
///
/// 统一关掉 WebView2 自带的浏览器快捷键（`AreBrowserAcceleratorKeysEnabled`）：
/// F3 / Ctrl+F 会从窗口右上角弹出页内查找条，F5 / Ctrl+R 刷新、Ctrl+P 打印 ——
/// 桌面应用里这些只会把界面状态弄乱。新开窗口一律从这里起，别直接 `WebviewWindowBuilder::new`。
pub(crate) fn new_app_window<'a>(
    app: &'a AppHandle,
    label: impl Into<String>,
    url: WebviewUrl,
) -> tauri::WebviewWindowBuilder<'a, tauri::Wry, AppHandle> {
    tauri::WebviewWindowBuilder::new(app, label, url).browser_accelerator_keys(false)
}

/// `show_on_load` 为 false 时只创建、不显示：从资源管理器「打开方式」启动的那一次
/// 用户要的是编辑窗口，不是主界面 —— 主窗口仍留在后台，托盘与后台服务照常，
/// 之后从托盘「显示主界面」还能把它叫出来。
fn create_main_window(app: &AppHandle, show_on_load: bool) -> tauri::Result<()> {
    let window = new_app_window(app, "main", WebviewUrl::App("index.html".into()))
        // 只是启动那一瞬的占位：渲染层挂载后立刻用设置里的程序名覆盖它（见 commands::set_app_name）。
        // 取 package_info 而不是写死一个字面量，改 productName 时这里跟着走
        .title(app.package_info().name.clone())
        .inner_size(1360.0, 860.0)
        .min_inner_size(1080.0, 680.0)
        // 隐藏原生标题栏：最小化 / 最大化 / 关闭由渲染层自绘（components/TitleBar.vue）。
        // 代价是失去 Windows 11 最大化按钮上的贴靠布局，换来顶栏层次可以随便做。
        .decorations(false)
        // 首帧画好再显示，避免先闪一下白底
        .visible(false)
        .initialization_script(bootstrap_script())
        .initialization_script(no_context_menu_script())
        .on_page_load(move |window, payload| {
            if let PageLoadEvent::Finished = payload.event() {
                if show_on_load {
                    let _ = window.show();
                }
            }
        })
        .on_navigation(handle_navigation)
        .build()?;

    attach_window_events(&window);
    Ok(())
}

/// 托盘：常驻。左键把窗口调到前面（没被别的程序压住时才收起，见 toggle_main_window），右键出菜单。
/// 菜单只留「退出」：唤主界面走左键单击，截图 / 关钉图各有热键与界面入口，托盘不再重复。
fn create_tray(app: &AppHandle) -> tauri::Result<()> {
    let quit = MenuItem::with_id(app, "quit", "退出", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&quit])?;

    let mut builder = TrayIconBuilder::with_id("main")
        // 同窗口标题：占位用构建时的产品名，渲染层随后按设置里的程序名覆盖
        .tooltip(app.package_info().name.clone())
        .menu(&menu)
        // 左键单击留给「唤起窗口」，菜单只在右键出
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| {
            if event.id.as_ref() == "quit" {
                request_quit(app);
            }
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                toggle_main_window(tray.app_handle());
            }
        });

    if let Some(icon) = app.default_window_icon().cloned() {
        builder = builder.icon(icon);
    }

    builder.build(app)?;
    Ok(())
}

/// 独立的电量托盘图标：常驻，只用来显示 BLE 设备电量，不抢主托盘的交互。
/// 电量每 5 分钟读一次，任务栏明暗每分钟看一次（只读注册表、不碰蓝牙）；
/// 首刷与定时刷都在后台线程：WinRT GATT 是阻塞调用，不能占主线程。
fn create_battery_tray(app: &AppHandle) -> tauri::Result<()> {
    use tauri::image::Image;
    use tauri::tray::TrayIconBuilder;

    /// 按快照与任务栏明暗重画图标和 tooltip；没有电量读数时直接隐藏图标，不显示问号。
    fn draw(tray: &tauri::tray::TrayIcon<tauri::Wry>, snapshot: &ble_battery::BatterySnapshot, light: bool) {
        let Some(percent) = ble_battery::weakest(snapshot).map(|d| d.percent) else {
            let _ = tray.set_visible(false);
            return;
        };
        let (rgba, w, h) = ble_battery::icon_rgba(Some(percent), light);
        let _ = tray.set_icon(Some(Image::new_owned(rgba, w, h)));
        let _ = tray.set_tooltip(Some(&ble_battery::tooltip_text(snapshot)));
        let _ = tray.set_visible(true);
    }

    /// 读一次电量并按当前任务栏明暗重画；失败只写 error.log，图标保留上一帧。
    fn refresh(tray: &tauri::tray::TrayIcon<tauri::Wry>) -> Option<(ble_battery::BatterySnapshot, bool)> {
        let snapshot = match ble_battery::poll_batteries() {
            Ok(s) => s,
            Err(message) => {
                crate::error_log::error("设备电量", format!("读取失败：{message}"));
                return None;
            }
        };
        let light = ble_battery::taskbar_is_light();
        draw(tray, &snapshot, light);
        Some((snapshot, light))
    }

    // 首刷读到电量之前图标不显示（没有问号占位）；首刷在下面的线程里执行。
    let (rgba, w, h) = ble_battery::icon_rgba(None, ble_battery::taskbar_is_light());
    // 左键单击电量图标 = 立刻重读：走同一条刷新线程（channel 通知），避免和定时刷新并发碰蓝牙。
    let (click_tx, click_rx) = channel::<()>();
    let tray = TrayIconBuilder::with_id("battery")
        .tooltip("设备电量")
        .icon(Image::new_owned(rgba, w, h))
        .on_tray_icon_event(move |_tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                let _ = click_tx.send(());
            }
        })
        .build(app)?;
    let _ = tray.set_visible(false);

    std::thread::Builder::new()
        .name("battery-tray-refresh".into())
        .spawn(move || {
            let mut last = refresh(&tray);
            let mut minutes = 0u32;
            loop {
                match click_rx.recv_timeout(std::time::Duration::from_secs(60)) {
                    Ok(()) => {
                        // 手动刷新：读完把 5 分钟周期重新计时；刷新期间又点的合并成下一次，不连续打蓝牙。
                        if let Some(next) = refresh(&tray) {
                            last = Some(next);
                        }
                        minutes = 0;
                        while click_rx.try_recv().is_ok() {}
                    }
                    Err(RecvTimeoutError::Timeout) => {
                        minutes += 1;
                        if minutes.is_multiple_of(5) {
                            // 读失败时保留上一帧，别把已有数字退回问号。
                            if let Some(next) = refresh(&tray) {
                                last = Some(next);
                            }
                        } else if let Some((snapshot, light)) = &mut last {
                            // 主题切换不用等下一轮电量轮询：按上次快照换个颜色就行。
                            let now = ble_battery::taskbar_is_light();
                            if now != *light {
                                draw(&tray, snapshot, now);
                                *light = now;
                            }
                        }
                    }
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
        })
        .expect("起电量刷新线程失败");
    Ok(())
}

/**
 * 一组全局快捷键（解析好之后的那份）。
 *
 * 五条各自独立：唤起/收起主窗口、截图、语音识别、隐私屏、快捷面板。**必须放在一处一起装**
 * —— 插件注册时用的是「先全清再逐条注册」，谁单独调一次都会把别人注销掉（见 register_hotkeys）。
 */
#[derive(Default, Clone)]
struct HotkeySet {
    main: Option<Shortcut>,
    capture: Option<Shortcut>,
    asr: Option<Shortcut>,
    privacy: Option<Shortcut>,
    quick_panel: Option<Shortcut>,
    file_search: Option<Shortcut>,
}

/// 当前装着的那组快捷键。按下时按值比对派发（`Shortcut` 的 id 由修饰键与键码算出，同一串解析两次必然相等）。
#[derive(Default)]
struct Hotkeys(Mutex<HotkeySet>);

/// 把渲染层递上来的两串解析成一组快捷键。
///
/// **值一律由渲染层给**（见 register_hotkeys 的说明）：空串当作不要这一条；
/// 非空但认不出的那一串要报出来 —— 静默丢掉的话，界面上看着「设过了」，按下去却没反应。
fn parse_hotkeys(
    main: Option<String>,
    capture: Option<String>,
    asr: Option<String>,
    privacy: Option<String>,
    quick_panel: Option<String>,
    file_search: Option<String>,
) -> Result<HotkeySet, String> {
    let parse = |name: &str, raw: Option<String>| -> Result<Option<Shortcut>, String> {
        let Some(text) = raw.map(|value| value.trim().to_string()) else {
            return Ok(None);
        };
        if text.is_empty() {
            return Ok(None);
        }
        text.parse::<Shortcut>()
            .map(Some)
            .map_err(|_| format!("{name}的快捷键认不出来：{text}"))
    };

    Ok(HotkeySet {
        main: parse("唤起窗口", main)?,
        capture: parse("截图", capture)?,
        asr: parse("语音识别", asr)?,
        privacy: parse("隐私屏", privacy)?,
        quick_panel: parse("快捷面板", quick_panel)?,
        file_search: parse("文件搜索", file_search)?,
    })
}

/// 注册 / 更换**全部**全局快捷键（哪一项是 None 就是不要那一条）。
///
/// 先全清再逐条注册：设置里改一次快捷键不该留下上一条还活着 —— 那样按新旧两个键都会触发，
/// 很难查出原因。因此五条快捷键只能从这里一次性装好，调用方不许自己 register 一遍。
/// 单条失败（被别的程序占了）不拦其余的，最后把失败的几条一并报出来。
///
/// **值由渲染层推、Rust 自己不读设置**：默认值（默认 F1）只活在 `@workbench/capture` 里，
/// Rust 去盘上读的话，「刚加上的字段还没被写回盘」这一段时间就是空的 —— 首启时按 F1 没反应，
/// 而且之后再没有任何东西会去补注册（踩过一次，就是照着盘读的写法）。
fn register_hotkeys(app: &AppHandle, accelerators: HotkeySet) -> Result<(), String> {
    // 隐私屏输入拦截钩子靠这份配置识别本机隐私屏热键（物理按键全被吞掉时系统热键不会触发）
    crate::privacy_input::set_privacy_hotkey(accelerators.privacy);
    let manager = app.global_shortcut();
    let _ = manager.unregister_all();

    let mut failed = Vec::new();
    for (name, shortcut) in [
        ("唤起窗口", accelerators.main),
        ("截图", accelerators.capture),
        ("语音识别", accelerators.asr),
        ("隐私屏", accelerators.privacy),
        ("快捷面板", accelerators.quick_panel),
        ("文件搜索", accelerators.file_search),
    ] {
        let Some(shortcut) = shortcut else { continue };
        if manager.register(shortcut).is_err() {
            failed.push(format!("{name}（{shortcut}）"));
        }
    }

    *app.state::<Hotkeys>().0.lock().expect("锁中毒") = accelerators;

    if failed.is_empty() {
        Ok(())
    } else {
        Err(format!("这些快捷键被别的程序占用了：{}", failed.join("、")))
    }
}

/**
 * 真正的退出入口（托盘的「退出」）。
 *
 * 关闭按钮只是收进托盘，所以退出确认挪到了这里：只要还有进程在跑就先问一次，
 * 免得用户以为只是关窗口，结果在跑的 dev server 被一起收掉。
 * 三个选项与 Electron 版一致：结束全部进程再退 / 保留进程直接退 / 取消。
 */
fn request_quit(app: &AppHandle) {
    let active = session::active_ids(app);
    if active.is_empty() {
        commands::flush_all();
        app.exit(0);
        return;
    }

    let (tx, rx) = channel::<String>();
    *app.state::<PendingQuit>().0.lock().expect("锁中毒") = Some(tx);

    // 唤出窗口之前的状态（可见 / 最小化），取消退出时照着还原
    let mut before_show: Option<(bool, bool)> = None;

    if let Some(window) = main_window(app) {
        // 这个框是应用内的弹窗，不是系统消息框：窗口收在托盘里、最小化或压在别的程序后面时，
        // 弹了也没人看得见，而这边还要等 60 秒超时才按「直接退出」收场 —— 先把窗口唤到最前再推事件。
        let was = (
            window.is_visible().unwrap_or(false),
            window.is_minimized().unwrap_or(false),
        );
        show_main_window(app);
        let _ = window.emit("app:quit-confirm", json!({ "count": active.len() }));
        before_show = Some(was);
    }

    // 等渲染层回传选择。等待放到独立线程里 —— 菜单事件是在主线程派发的，
    // 在这儿阻塞会把整个界面冻住。渲染层要是没响应（崩了 / 卡住），
    // 超时按「直接退出」处理：宁可留着进程，也不要卡住退不掉。
    let handle = app.clone();
    std::thread::spawn(move || {
        let choice = rx
            .recv_timeout(Duration::from_secs(60))
            .unwrap_or_else(|_| "direct".to_string());
        *handle.state::<PendingQuit>().0.lock().expect("锁中毒") = None;

        match choice.as_str() {
            "cancel" => {
                // 不退了就把窗口放回唤出之前的样子：一次没退成，不该把藏在托盘里的窗口留在桌面上
                match before_show {
                    Some((false, _)) => hide_main_window(&handle),
                    Some((true, true)) => {
                        if let Some(window) = main_window(&handle) {
                            let _ = window.minimize();
                        }
                    }
                    _ => {}
                }
                return;
            }
            "stop" => session::stop_all(&handle),
            // "direct"：进程留在后台，下次启动按端口接成「外部运行中」（见渲染层的残留处理）
            _ => {}
        }

        commands::flush_all();
        handle.exit(0);
    });
}

fn main() {
    // 第一件事：release 档 panic 直接中止进程，只有这个钩子能把那一下记下来
    panic_log::install();

    // 远程协助锁屏输入辅助进程：被控端用活动会话 winlogon.exe 的 SYSTEM
    // 令牌拉起本可执行文件（`--mudesk-input-helper <端口> <令牌> [日志]`），不是用户启动的应用；
    // 必须在单实例插件与 Tauri 初始化之前分流。
    let raw_args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    if raw_args.get(1).is_some_and(|a| a.to_string_lossy() == "--mudesk-input-helper") {
        std::process::exit(mudesk_input::run_helper_cli(&raw_args[2..]));
    }
    // 远程协助开机服务：SCM 服务模式与无界面被控端宿主，
    // 同样不是用户启动的应用，必须在单实例插件与 Tauri 初始化之前分流。
    if raw_args.get(1).is_some_and(|a| a.to_string_lossy() == "--remote-service") {
        std::process::exit(remote_service::run_service_cli(&raw_args[2..]));
    }
    if raw_args.get(1).is_some_and(|a| a.to_string_lossy() == "--remote-host") {
        std::process::exit(remote_host::run_headless_cli(&raw_args[2..]));
    }

    let builder = tauri::Builder::default();

    // 单实例只在正式版注册（必须最先注册）：两个进程各持一份内存数据，后写的一次会把前一次的改动整个覆盖掉。
    // 开发版（`pnpm dev`）刻意不注册：它要和装着的那份同时开。数据目录已经按环境分开
    // （`Workbench-dev` 与 `Workbench`，见 paths.rs），两边各写各的文件；后台轮询与通知仍会各跑一遍，
    // 见 docs/dev-notes/browser-preview-verification.md。
    // dev 下用一条编译期引用告诉 cargo 这条依赖是「有意不注册」而不是忘了用（消掉 unused_dependencies 警告）。
    #[cfg(dev)]
    use tauri_plugin_single_instance as _;
    #[cfg(not(dev))]
    let builder = builder.plugin(tauri_plugin_single_instance::init(|app, argv, cwd| {
        // 探测与建窗整个丢给独立线程：markdown_paths 会对每个参数做 is_file() / canonicalize，
        // 路径落在断开的网络盘上时一次就要等 SMB 超时（几十秒起，与 commands.rs 文件读写那一节
        // 同一条判据），而这个回调在主线程上 —— 留在这儿冻住的是整个窗口消息循环
        // （表现为整个应用「无响应」，与用没用 AI 无关）。
        let handle = app.clone();
        let args = argv;
        let cwd = std::path::PathBuf::from(cwd);
        std::thread::spawn(move || {
            // 资源管理器右键「发送到远程」：先于 Markdown 打开方式处理（选中的 .md 也按发送文件算）
            if let Some(paths) = remote::parse_send_remote_args(&args) {
                remote::queue_context_send(&handle, &paths);
                return;
            }
            let paths = md_window::markdown_paths(&args, &cwd);
            if paths.is_empty() {
                show_main_window(&handle);
                return;
            }
            // 这是第二实例的「打开方式」：只开编辑窗口，不把主界面叫到前面。
            // 建窗口会等主线程泵消息，所以这条链路一步都不进主线程。
            if md_window::open_paths(&handle, &paths) == 0 {
                // 一个都没开起来（文件被删 / 窗口建不出来）：退回原来的行为，让用户至少看得到主界面
                show_main_window(&handle);
            }
        });
    }));

    builder
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        // 应用内自动更新：端点 / 公钥 / 安装模式都在 tauri.conf.json 的 plugins.updater，
        // 检查与安装由 update.rs 的两条命令包一层（见 docs/modules/update.md）
        .plugin(tauri_plugin_updater::Builder::new().build())
        // 开机自启不在这里装插件：提权进程从 Run 注册表项起不来，改由 commands::set_autostart
        // 建任务计划程序里的登录任务（理由见那儿）。
        // 全局快捷键：唤起 / 收起窗口、起截图 —— 按值比对分派
        // （五条快捷键的解析与注册都在 register_hotkeys 里）
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, shortcut, event| {
                    if event.state() != ShortcutState::Pressed {
                        return;
                    }

                    let set = app.state::<Hotkeys>().0.lock().expect("锁中毒").clone();
                    if set.capture.as_ref() == Some(shortcut) {
                        // 抓屏 + 编码是几百毫秒的活，request 自己会丢到工作线程去（热键回调在主线程上）
                        capture::request(app);
                        return;
                    }
                    if set.asr.as_ref() == Some(shortcut) {
                        // 语音识别：按一下开始录音，再按一下停止并写入剪贴板。
                        // toggle 内部起线程，热键回调不阻塞。
                        asr::toggle(app.clone());
                        return;
                    }
                    if set.privacy.as_ref() == Some(shortcut) {
                        // 隐私屏：只投递一条消息给专用窗口线程，热键回调不碰 HWND
                        if let Err(err) = privacy_screen::toggle() {
                            crate::error_log::error("隐私屏", err);
                        }
                        return;
                    }
                    if set.quick_panel.as_ref() == Some(shortcut) {
                        // 快捷面板：热键只推事件给主窗口，开关与宽高由渲染层协调（见 quick_panel.rs）
                        quick_panel::request_toggle(app);
                        return;
                    }
                    if set.file_search.as_ref() == Some(shortcut) {
                        // 文件搜索：直接呼出独立搜索窗（不切主窗口，见 file_search.rs）
                        if let Err(err) = crate::file_search::search_window_show(app.clone()) {
                            crate::error_log::error("文件搜索", err);
                        }
                        return;
                    }
                    if set.main.as_ref() == Some(shortcut) {
                        toggle_main_window(app);
                    }
                })
                .build(),
        )
        .manage(MaximizedFlag(Mutex::new(false)))
        .manage(wb_gateway::Gateway::default())
        .manage(Hotkeys::default())
        .manage(asr::AsrState::default())
        .manage(session::Sessions::default())
        .manage(PendingQuit(Mutex::new(None)))
        .manage(mail_watch::MailWatch::default())
        .manage(capture::CaptureState::default())
        .manage(pin::Pins::default())
        .manage(ball::BallState::default())
        .manage(quick_panel::QuickPanelState::default())
        .manage(video_window::VideoWindowState::default())
        .manage(md_window::MdWindows::default())
        .manage(zentao::ZentaoState::default())
        .manage(zentao::ZentaoWatch::default())
        .manage(env::EnvState::default())
        .invoke_handler(tauri::generate_handler![
            ble_battery::poll_command,
            commands::data_load,
            commands::data_save,
            asr::asr_config_state,
            asr::asr_toggle,
            asr::asr_level,
            asr::asr_indicator_state,
            commands::theme_load,
            commands::theme_save,
            commands::token_load,
            commands::token_save,
            commands::work_log_load,
            commands::work_log_save,
            commands::project_git_log,
            commands::project_git_branches,
            commands::project_git_pull,
            repo_git::repo_git_open,
            repo_git::repo_git_branches,
            repo_git::repo_git_authors,
            repo_git::repo_git_commits,
            repo_git::repo_git_file_commits,
            repo_git::repo_git_tree,
            repo_git::repo_git_commit,
            repo_git::repo_git_compare,
            repo_git::repo_git_patch,
            repo_git::repo_git_file,
            ai_news::ai_news_load,
            ai_news::ai_news_save,
            ai_news::ai_news_fetch,
            ai_news::ai_news_article,
            ai_news::ai_news_sources,
            etf::etf_load,
            etf::etf_save,
            etf::etf_fetch_sse,
            etf::etf_fetch_szse,
            etf::etf_fetch_nav,
            weather::weather_geocode,
            weather::weather_forecast,
            mail::mail_key_save,
            mail::mail_key_state,
            mail::mail_key_clear,
            mail::mail_verify,
            mail::mail_list,
            mail::mail_fetch_body,
            mail::mail_set_seen,
            mail::mail_delete,
            mail::mail_send,
            mail::mail_attachment_save,
            mail_watch::mail_watch_register,
            commands::note_scan,
            commands::note_read,
            commands::note_write,
            commands::note_create,
            commands::note_rename,
            commands::note_move,
            commands::note_delete,
            commands::note_image_upload,
            commands::note_images_list,
            commands::note_images_delete,
            commands::note_images_migrate,
            commands::note_scan_texts,
            commands::note_sync,
            commands::note_pull,
            commands::note_repo_state,
            commands::video_scan,
            commands::allow_video,
            video_window::video_window_open,
            video_window::video_window_command,
            video_window::video_window_context,
            video_window::video_window_report,
            video_window::video_window_on_top,
            md_window::markdown_window_context,
            md_window::markdown_window_open_link,
            md_window::markdown_window_save,
            md_window::markdown_window_close,
            md_window::markdown_window_cancel_close,
            md_window::markdown_window_is_maximized,
            md_window::markdown_window_mtime,
            md_window::markdown_window_set_theme,
            commands::skill_list,
            commands::skill_state,
            commands::skill_sync,
            commands::skill_pull,
            commands::skill_commit,
            commands::skill_history,
            commands::skill_restore,
            commands::skill_version_compare,
            commands::skill_import,
            commands::skill_install,
            commands::skill_installed_versions,
            commands::skill_files,
            commands::kb_scan,
            commands::kb_read,
            commands::kb_index_build,
            commands::kb_fingerprints,
            commands::kb_entry_delete,
            commands::kb_source_sync,
            commands::kb_delete_tree,
            commands::kb_file_delete,
            commands::kb_agents_doc,
            commands::kb_config_write,
            commands::kb_migrate,
            commands::kb_sync,
            commands::kb_pull,
            commands::ai_runtime,
            commands::ai_models_write,
            commands::ai_models_fetch,
            commands::ai_run,
            commands::ai_session_delete,
            commands::ai_key_save,
            commands::ai_key_state,
            commands::ai_key_clear,
            commands::pi_skill_list,
            commands::pi_skill_install_zip,
            commands::pi_skill_install_dir,
            commands::pi_skill_install_url,
            commands::pi_skill_remove,
            commands::data_dir,
            commands::window_minimize,
            commands::window_toggle_maximize,
            commands::window_close,
            commands::window_is_maximized,
            commands::set_app_name,
            commands::app_version,
            update::update_check,
            update::update_install,
            commands::token_zcode_rows,
            commands::token_zstd_decode,
            commands::token_codebuddy_files,
            commands::token_dsh_sessions,
            commands::token_workbuddy_sessions,
            commands::token_device,
            commands::device_claim_state,
            commands::device_claim_set,
            commands::device_claim_dismiss,
            commands::device_claim_delete_shards,
            commands::device_claim_import_gateway,
            commands::token_sync_publish,
            commands::token_sync_config,
            commands::token_sync_shards,
            commands::gateway_sync_publish,
            commands::gateway_sync_pull,
            qoder_cleanup::qoder_cleanup,
            commands::etf_sync_publish,
            commands::etf_sync_pull,
            commands::activity_sync_publish,
            commands::activity_sync_shards,
            commands::work_log_sync_publish,
            commands::work_log_sync_pull,
            commands::mail_contacts_sync_publish,
            commands::mail_contacts_sync_pull,
            commands::auth_status,
            commands::auth_invalid_credentials,
            commands::auth_refresh_account,
            commands::auth_login_start,
            commands::auth_login_poll,
            commands::auth_login_submit,
            commands::auth_login_cancel,
            commands::auth_logout,
            commands::zentao_login,
            commands::zentao_session,
            commands::zentao_logout,
            commands::zentao_page,
            commands::zentao_watch,
            commands::zentao_notify,
            commands::zentao_products,
            commands::zentao_open_site,
            commands::zentao_verify,
            commands::zentao_config_save,
            commands::zentao_key_state,
            commands::check_port,
            commands::kill_port_process,
            commands::reveal,
            commands::open_external,
            commands::open_in_vscode,
            commands::probe_version,
            env::env_scan,
            env::env_set_service_executable,
            env::env_spawn_detached,
            commands::spawn_session,
            commands::session_write,
            commands::frontend_error,
            commands::stop_session,
            commands::nvm_status,
            commands::nvm_node_dir,
            commands::nvm_use,
            commands::nrm_status,
            commands::nrm_use,
            commands::extract_icon,
            commands::image_data_url,
            commands::allow_background,
            commands::open_path,
            commands::app_pid,
            commands::set_autostart,
            commands::apply_hotkeys,
            quick_panel::quick_panel_open,
            quick_panel::quick_panel_resize,
            quick_panel::quick_panel_resize_drag,
            quick_panel::quick_panel_close,
            quick_panel::quick_panel_view_ready,
            file_search::search_start,
            file_search::get_search_status,
            file_search::search_rebuild,
            file_search::search_configure,
            file_search::file_search_query,
            file_search::file_search_open,
            file_search::file_search_reveal,
            file_search::file_search_copy_path,
            file_search::search_window_show,
            file_search::search_window_hide,
            commands::privacy_screen_toggle,
            commands::privacy_screen_active,
            commands::privacy_screen_status,
            commands::resolve_quit_choice,
            commands::process_created_at,
            commands::kill_process_tree,
            commands::fs_read_text,
            commands::fs_write_text,
            commands::fs_read_base64,
            commands::fs_exists,
            commands::fs_is_dir,
            commands::fs_stat_mtime,
            commands::fs_list_dir,
            commands::design_write,
            commands::list_wallpapers,
            vault::vault_load,
            vault::vault_save,
            vault::vault_key_read,
            vault::vault_key_write,
            vault::vault_key_clear,
            vault::vault_key_export,
            vault::vault_key_import,
            vault::vault_verify_password,
            vault::vault_hello_state,
            vault::vault_unlock_hello,
            vault::vault_pull,
            vault::vault_push,
            capture::capture_begin,
            capture::capture_prewarm,
            capture::capture_abort,
            capture::capture_context,
            capture::capture_frame,
            capture::capture_show,
            capture::capture_copy,
            capture::capture_copy_text,
            capture::capture_copy_frame,
            capture::capture_save,
            ocr::capture_ocr,
            pin::pin_create,
            pin::pin_create_frame,
            pin::pin_context,
            pin::pin_ready,
            pin::pin_update,
            pin::pin_close,
            pin::pin_close_all,
            pin::pin_copy,
            pin::pin_save,
            wb_gateway::wb_gateway_status,
            wb_gateway::wb_gateway_start,
            wb_gateway::wb_gateway_stop,
            wb_gateway::wb_gateway_auto_start_set,
            wb_gateway::wb_gateway_accounts,
            wb_gateway::wb_gateway_accounts_export,
            wb_gateway::wb_gateway_accounts_import,
            wb_gateway::wb_gateway_reload,
            wb_gateway::wb_gateway_login_start,
            wb_gateway::wb_gateway_login_poll,
            wb_gateway::wb_gateway_credits,
            wb_gateway::wb_gateway_account_set,
            wb_gateway::wb_gateway_account_priority,
            wb_gateway::wb_gateway_account_delete,
            wb_gateway::wb_gateway_models,
            wb_gateway::wb_gateway_models_refresh,
            wb_gateway::wb_gateway_access,
            wb_gateway::wb_gateway_rotate_key,
            wb_gateway::wb_gateway_usage_rows,
            wb_gateway::wb_gateway_usage_recent,
            wb_gateway::wb_gateway_tasks,
            wb_gateway::wb_gateway_tasks_run,
            wb_gateway::wb_gateway_tasks_travel,
            wb_gateway::wb_gateway_tasks_streak,
            wb_gateway::wb_gateway_checkin,
            wb_gateway::wb_gateway_activity_today,
            wb_gateway::wb_gateway_credit_grants,
            wb_gateway::wb_gateway_perks_auto_config,
            wb_gateway::wb_gateway_perks_auto_set,
            wb_gateway::wb_gateway_perks_auto_run,
            ball::ball_apply,
            ball::ball_context,
            ball::ball_present,
            ball::ball_open_main,
            ball::ball_drag,
            net::net_counters,
            net_proc::net_process_usage,
            remote::remote_get_state,
            remote::remote_set_allow_remote,
            remote::remote_set_verify_mode,
            remote::remote_refresh_temp_code,
            remote::remote_set_fixed_password,
            remote::remote_set_settings,
            remote::remote_connect,
            remote::remote_get_devices,
            remote::remote_set_device_remark,
            remote::remote_remove_device,
            remote::remote_copy_text,
            remote::remote_viewer_get_session,
            remote::remote_session_subscribe,
            remote::remote_session_send_signal,
            remote::remote_viewer_submit_code,
            remote::remote_viewer_close,
            remote::remote_viewer_ended,
            remote::remote_viewer_set_capture_keys,
            remote::remote_viewer_set_title,
            remote::remote_viewer_set_full_screen,
            remote::remote_viewer_is_full_screen,
            remote::remote_viewer_remember,
            remote::remote_viewer_pick_files,
            remote::remote_viewer_drop_files,
            remote::remote_viewer_read_file,
            remote::remote_clip_read,
            remote::remote_clip_write,
            remote::remote_clip_probe,
            remote::remote_clip_prepare,
            remote::remote_clip_read_range,
            remote::remote_clip_put,
            remote::remote_clip_apply,
            remote::remote_viewer_recv_start,
            remote::remote_viewer_recv_write,
            remote::remote_viewer_recv_finish,
            remote::remote_viewer_recv_cancel,
            remote::remote_viewer_recv_reveal,
            remote::remote_log_page,
            native::native_attach,
            native::native_dc_send,
            native::native_dc_send_bin,
            native::native_dc_buffered,
            native::native_stats,
            native::native_layout,
            native::native_close,
            native::native_lat,
        ])
        .setup(|app| {
            let handle = app.handle().clone();
            // args_os + lossy：路径里有非 Unicode 代理对时 std::env::args() 会 panic，
            // 而这条路径只是拿来认「有没有 .md 文件」，认不出就照常显示主界面
            let args: Vec<String> = std::env::args_os()
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect();
            // 资源管理器右键「发送到远程」启动的新进程（没有主界面实例在跑）：没有可发送的被控会话，
            // 提示后退出；不建主窗口 / 不初始化远程协助，避免顶掉后台服务拉起的无界面被控宿主
            if remote::parse_send_remote_args(&args).is_some() {
                remote::context_send_unavailable();
                std::process::exit(0);
            }
            // 数据先载入：窗口的初始化脚本要用到设置与布局
            commands::load_all();
            // 本地代理随程序启动：开关、端口与密钥各自独立，哪一边失败都只记一笔，
            // 界面仍显示「已停止」，用户可手动重试。
            let gateway_config = wb_gateway::load_config();
            if gateway_config.auto_start {
                if let Err(message) = app
                    .state::<wb_gateway::Gateway>()
                    .start(gateway_config.port)
                {
                    crate::error_log::error("网关", format!("随程序启动失败：{message}"));
                }
            }
            // 钉图的记账要早于窗口：restore 照着它把上次钉着的图开回来
            pin::load(&handle);
            // 悬浮球只读记账、不开窗：开不开由设置决定，值由渲染层在 initState 之后推
            // （ball_apply，见 workbench/index.ts 的 syncSystemIntegration）
            ball::load(&handle);
            // 从资源管理器「打开方式」启动：先把编辑窗口开出来，主窗口照建但**不显示** ——
            // 用户要的是编辑那个文件，不是主界面；托盘与后台服务照旧，之后可从托盘叫出主界面。
            // 一个都没开起来（文件已删 / 建窗口失败）就退回正常启动，别让用户看不到任何界面。
            let cwd = std::env::current_dir()
                .unwrap_or_else(|_| std::path::PathBuf::from("."));
            let requested = md_window::markdown_paths(&args, &cwd);
            let opened = md_window::open_paths(&handle, &requested);
            // --hidden：开机自启的任务带这个参数（见 commands::create_logon_task）。登录时不弹主界面，
            // 只在托盘出现；之后点托盘或快捷键照常叫得出来
            let hidden = args.iter().any(|arg| arg == "--hidden");
            create_main_window(&handle, opened == 0 && !hidden)?;
            create_tray(&handle)?;
            // 远程协助：会话状态机与信令在后台常驻，主界面「远程协助」页按需展示
            remote::init(&handle);
            if let Err(err) = create_battery_tray(&handle) {
                crate::error_log::error("设备电量", format!("建托盘图标失败：{err}"));
            }
            pin::restore(&handle);
            // 钉图窗口池：后台预建一块藏在屏幕外，第一张钉图不用现起 WebView2
            // （建窗比钉图本身还贵，见 pin.rs 文件头与 docs/modules/screenshot.md）。
            // 放后台线程，不占启动主线程的时间；建不出来也只是退化成真钉图时现建。
            let prewarm_pin = handle.clone();
            let _ = std::thread::Builder::new()
                .name("pin-prewarm".into())
                .spawn(move || {
                    if let Err(err) = pin::prewarm(&prewarm_pin) {
                        crate::error_log::warn("钉图", format!("预建钉图窗口失败：{err}"));
                    }
                });
            // 语音指示窗预建隐藏：建 WebView2 比热键整个预算还贵，识别开始时才 show。
            // 只在这里建一次，之后 show/hide 复用（见 asr_indicator.rs）。
            if let Err(message) = asr_indicator::create(&handle) {
                crate::error_log::error("语音识别", format!("预建指示窗失败：{message}"));
            }

            // 快捷面板：独立置顶无边框小窗，启动时隐藏建好（数据待首次呼出时才经主窗口 RPC 刷新）
            if let Err(message) = quick_panel::create(&handle) {
                crate::error_log::error("快捷面板", format!("预建面板窗失败：{message}"));
            }

            // 文件搜索：独立搜索窗预建隐藏，热键呼出不用现等 WebView2
            if let Err(message) = file_search::create_window(&handle) {
                crate::error_log::error("文件搜索", format!("预建搜索窗失败：{message}"));
            }

            // 隐私屏：上次进程被强杀 / 崩溃时把物理亮度与对比度还原；专用窗口线程跑消息循环，
            // 建黑窗与显隐都只在那一线程上做，热键 / 命令线程只投递消息，不跨线程碰 HWND。
            crate::privacy_brightness::recover_on_startup();
            let _ = std::thread::Builder::new()
                .name("privacy-screen".into())
                .spawn(privacy_screen::run_message_loop);

            // 全局快捷键不在这里装：五条的值（含默认值）只有渲染层那份收敛过的设置里有，
            // 它在 initState 之后会调 apply_hotkeys 推一次（见 workbench/index.ts 的
            // syncSystemIntegration）；Rust 去数据文件里读会漏掉「刚加的字段还没写回盘」那一段。

            // 邮件后台监视：线程自己每分钟醒一次，到点（满登记的周期）查新邮件、弹通知。
            // 账户清单与周期由渲染层载入设置后经 mail_watch_register 登记进来。
            mail_watch::spawn(&handle);

            // 禅道后台检查：同样每分钟醒一次，到点给渲染层发一条检查事件
            // （取数、比新增与通知都在渲染层，线程只计时）。周期由渲染层载入设置后
            // 经 zentao_watch 登记进来，登记之前只睡。
            zentao::spawn(&handle);

            // 挂起看门狗：主线程停泵消息时抢在用户杀进程之前把证据写进数据目录。
            // 放在 setup 末尾：各状态都已在 builder 上 manage 完，探针取得到。
            hang_watch::install(&handle);

            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("Workbench 初始化失败")
        .run(|app, event| {
            // 退出前同步落盘，防止防抖窗口内的改动丢失
            if let tauri::RunEvent::ExitRequested { .. } = event {
                privacy_screen::shutdown();
                remote::shutdown(app);
                commands::flush_all();
            }
            // 这里**不收进程**：收不收是托盘退出确认里那个选择的事，而选择在 request_quit 里
            // 就已经执行完了 —— 「结束全部进程并退出」当场按进程树收完才退，「直接退出」把进程
            // 留在后台，下次启动按端口接成「外部运行中」。从前这里无条件调 stop_all，而 RunEvent::Exit
            // 是所有退出路径的必经之处（`AppHandle::exit` 就会走到），挡在这儿等于把选择抹平：
            // 选「直接退出」的也一样被收掉。
        });
}
