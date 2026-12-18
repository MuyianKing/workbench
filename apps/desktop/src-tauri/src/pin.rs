//! 钉图：把一张图钉在屏幕上（置顶、可拖动、可缩放、可调透明度）。
//!
//! ## 一张钉图的两半
//!
//! **图片**落在 `data\pins\<id>.png`（钉图关掉时连文件一起删），**记账**落在
//! `data\pins.json`（位置 / 尺寸 / 透明度）。记账进 JsonStore 的防抖落盘，
//! 与工作日志同一套；下次启动时 `restore` 照着记账把图重新钉回来 ——
//! 一段没做完的工作不该因为重启就散掉。
//!
//! ## 窗口池（预建 + 复用）
//!
//! 钉图窗口是按「槽」建的一池 webview（标签 `pin-<槽号>`），不是一张图一个窗口：
//! 建一块 WebView2 窗口比钉图本身还贵（起 webview、加载 JS 包、跑起 Vue），
//! 每次钉图现建会让人看见「点了过一会才出来」。所以启动后先在后台预建一块藏在屏幕外
//! （`prewarm`），钉图时把空闲槽拿过来：改几何 → 定向推 `pin:sync` → 等画面解码好
//! （`pin_ready`）→ 显示。关掉钉图时窗口只藏不关、退回池子给下一张用。
//!
//! 槽标签不随记账 id 走，**窗口与记账的对应关系只在内存里**（`PinState::active`），
//! 窗口前端通过 `pin_context`（按自己的窗口标签查）和定向的 `pin:sync` 认领自己当前那张图。
//! 事件必须定向发（`emit_to`）：钉图可能同时钉好几张，广播一条会让别的窗也跟着换图。
//!
//! ## 为什么钉图窗口是透明的
//!
//! 透明度（Snipaste 的 Ctrl+滚轮）只能靠 CSS 的 `opacity`，而 WebView2 的窗口底色默认
//! 是不透明的 —— CSS 再透明，底下露出来的也是窗口底色而不是桌面。所以窗口要开
//! `transparent(true)`，页面里的 `html` / `body` 也必须真的透明（见 pin.html）。
//! 代价是没有窗口阴影（`shadow(false)`），换来的是能透过图看到桌面。
//!
use std::collections::HashMap;
use std::io::Cursor;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::{
    AppHandle, Emitter, EventTarget, Manager, PhysicalPosition, PhysicalSize, WebviewUrl,
    WebviewWindow, WebviewWindowBuilder,
};

use crate::fs_util;
use crate::paths;
use crate::store::JsonStore;

/// 钉图窗口的标签前缀；完整标签是 `pin-<槽号>`（见 `pin_label`）
pub const PIN_PREFIX: &str = "pin-";

/// 藏在屏幕外待命的空闲窗口上限：一块就够（顺序钉图时下一张立刻能用；
/// 同时钉多张不够用就现建，关掉时多余的空闲窗直接关掉，不无限囤 webview）
const IDLE_POOL_MAX: usize = 1;

/// 等钉图窗口报「图已经画上来了」的上限。
///
/// 正常情况下预热的窗口几十毫秒就报（图从 asset 协议解码完）；这个数只是兜底 ——
/// 窗口起不来 / 页面出错也不能让用户在遮罩上干等，到点照样显示窗口。
const READY_TIMEOUT: Duration = Duration::from_millis(1000);

static PINS: OnceLock<JsonStore> = OnceLock::new();

pub fn pin_store() -> &'static JsonStore {
    PINS.get_or_init(|| JsonStore::new(paths::pins_file, "保存钉图记录"))
}

/// 一张钉图。字段名走 camelCase 出到渲染层，落盘也是这一份（这份文件不对外，怎么顺手怎么来）
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PinRecord {
    pub id: String,
    /// 图片的绝对路径（`data\pins\<id>.png`）
    pub file: String,
    pub x: i32,
    pub y: i32,
    /// 窗口尺寸（物理像素）
    pub width: u32,
    pub height: u32,
    /// 不透明度（百分比，20~100）
    pub opacity: u32,
    /// 图片的原始长宽比（宽 / 高）：缩放时按它保持比例
    pub ratio: f64,
}

/// 渲染层改钉图状态时递上来的补丁（只带改动的项）
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct PinPatch {
    pub x: Option<i32>,
    pub y: Option<i32>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub opacity: Option<u32>,
}

/// 快路径 `pin_create_frame` 递上来的选区（遮罩画布坐标、物理像素）
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PinCropRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// 钉图窗口摆位与初始透明度（位置 / 尺寸都是物理像素）
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PinPlacement {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub opacity: u32,
}

/// 等待某个窗口报「新图已经画好」的哨兵
struct PendingReady {
    /// 这次分配的是哪条记账（防上一张图迟到的 ready 把新一张放过去）
    id: String,
    signal: Arc<(Mutex<bool>, Condvar)>,
}

/// 钉图的内存状态：记账 + 窗口池的分配表。
///
/// 记账里不存窗口标签：窗口是按槽复用的，槽号换了记账就不一样，对应关系只在 `active` 里。
#[derive(Default)]
struct PinState {
    records: Vec<PinRecord>,
    /// 活跃窗口：窗口标签 → 正在显示的那条记账 id
    active: HashMap<String, String>,
    /// 空闲窗口标签（预建好或刚退下来的，藏着待命）
    idle: Vec<String>,
    /// 下一个槽号（只增不减，旧窗口销毁后不撞标签）
    next_slot: u64,
    /// 等渲染层报画好：窗口标签 → 哨兵
    pending_ready: HashMap<String, PendingReady>,
}

/// 当前钉着的那几张（内存里的那份才是真源，每次改完同步进 JsonStore）
#[derive(Default)]
pub struct Pins(Mutex<PinState>);

/// 串行化「建钉图窗口 / 从池子取窗口」：预建线程与热路径可能撞上，
/// 撞上就两边各建一批、互相把对方关掉。取锁次序永远是 `BUILD` → `Pins`。
static BUILD: Mutex<()> = Mutex::new(());

/// 供挂起看门狗探测（见 hang_watch.rs）：这把锁的临界区都是微秒级，被占只作线索。
pub(crate) fn hang_probe(app: &AppHandle) -> Vec<String> {
    let Some(pins) = app.try_state::<Pins>() else {
        return Vec::new();
    };
    if pins.0.try_lock().is_err() {
        vec!["pin.钉图".to_string()]
    } else {
        Vec::new()
    }
}

/// 槽标签：`pin-<槽号>`（capabilities/capture.json 的 `pin-*` 通配盖得住）
pub fn pin_label(slot: u64) -> String {
    format!("{PIN_PREFIX}{slot}")
}

fn alloc_label(state: &mut PinState) -> String {
    let slot = state.next_slot;
    state.next_slot += 1;
    pin_label(slot)
}

/// 启动时把记账读回来（读不出、格式不对都当「没有钉图」，不影响启动）
pub fn load(app: &AppHandle) {
    // 读不出来 / 文件坏掉都当「没有钉图」：这是本机记账，不影响启动
    let raw = pin_store().load().unwrap_or(Value::Null);
    let records: Vec<PinRecord> = serde_json::from_value(raw).unwrap_or_default();
    let state = app.state::<Pins>();
    let mut guard = state.0.lock().expect("锁中毒");
    guard.records = records;
}

/// 启动时把上次钉着的图重新钉回来。图不在了（用户删过、盘没挂上）就丢掉那条记录。
///
/// 走的是「启动前已在记账里的图」：窗口现建、建好立刻显示（不等画面就绪 ——
/// 这时候主线程正忙，等不了；页面加载完自己会经 `pin_context` 问到这条记账）。
pub fn restore(app: &AppHandle) {
    let records = {
        let state = app.state::<Pins>();
        let guard = state.0.lock().expect("锁中毒");
        guard.records.clone()
    };
    let mut kept = Vec::new();

    for record in records {
        if !Path::new(&record.file).is_file() {
            continue;
        }
        // asset 协议的授权是进程内的：重启之后要重新按文件给一遍
        if app.asset_protocol_scope().allow_file(&record.file).is_err() {
            continue;
        }
        match restore_window(app, &record) {
            Ok(()) => kept.push(record),
            Err(err) => crate::error_log::warn("钉图", format!("恢复钉图窗口失败：{err}")),
        }
    }

    let changed = kept.len() != {
        let state = app.state::<Pins>();
        let guard = state.0.lock().expect("锁中毒");
        guard.records.len()
    };
    {
        let state = app.state::<Pins>();
        let mut guard = state.0.lock().expect("锁中毒");
        guard.records = kept;
    }
    if changed {
        let all = {
            let state = app.state::<Pins>();
            let guard = state.0.lock().expect("锁中毒");
            guard.records.clone()
        };
        persist(&all);
    }
}

fn restore_window(app: &AppHandle, record: &PinRecord) -> Result<(), String> {
    let _build = BUILD.lock().expect("锁中毒");
    // 记账已经在 state.records 里；先把窗口标签与映射挂上再建窗 ——
    // 页面一建出来就会问 pin_context，映射晚于它就会先拿到空。
    let label = {
        let state = app.state::<Pins>();
        let mut guard = state.0.lock().expect("锁中毒");
        let label = alloc_label(&mut guard);
        guard.active.insert(label.clone(), record.id.clone());
        label
    };
    let window = match build_window(app, &label) {
        Ok(window) => window,
        Err(err) => {
            forget_active(app, &label, &record.id);
            return Err(err);
        }
    };
    let placed = window
        .set_position(PhysicalPosition::new(record.x, record.y))
        .map_err(|err| format!("摆钉图窗口失败：{err}"))
        .and_then(|_| {
            window
                .set_size(PhysicalSize::new(record.width, record.height))
                .map_err(|err| format!("定钉图窗口尺寸失败：{err}"))
        })
        .and_then(|_| {
            window
                .show()
                .map_err(|err| format!("显示钉图窗口失败：{err}"))
        });
    if let Err(err) = placed {
        forget_active(app, &label, &record.id);
        let _ = window.close();
        return Err(err);
    }
    Ok(())
}

fn forget_active(app: &AppHandle, label: &str, id: &str) {
    let state = app.state::<Pins>();
    let mut guard = state.0.lock().expect("锁中毒");
    if guard.active.get(label).is_some_and(|current| current == id) {
        guard.active.remove(label);
    }
    guard.pending_ready.remove(label);
}

fn persist(records: &[PinRecord]) {
    pin_store().set(serde_json::to_value(records).unwrap_or(Value::Null));
    pin_store().schedule();
}

/// 预建一块空闲钉图窗口藏在屏幕外（启动后由后台线程调）。
///
/// 已有可用空闲窗就什么都不做；建不出来只记一笔，不影响启动 —— 真钉图时
/// `acquire_window` 会现建，只是那一次慢。
pub fn prewarm(app: &AppHandle) -> Result<(), String> {
    let _build = BUILD.lock().expect("锁中毒");

    let idle = {
        let state = app.state::<Pins>();
        let guard = state.0.lock().expect("锁中毒");
        guard.idle.clone()
    };
    let live: Vec<String> = idle
        .into_iter()
        .filter(|label| app.get_webview_window(label).is_some())
        .collect();
    {
        let state = app.state::<Pins>();
        let mut guard = state.0.lock().expect("锁中毒");
        guard.idle.retain(|label| live.contains(label));
        if !guard.idle.is_empty() {
            return Ok(());
        }
    }

    let label = {
        let state = app.state::<Pins>();
        let mut guard = state.0.lock().expect("锁中毒");
        alloc_label(&mut guard)
    };
    let window = build_window(app, &label)?;
    let kept = {
        let state = app.state::<Pins>();
        let mut guard = state.0.lock().expect("锁中毒");
        if guard.idle.is_empty() {
            guard.idle.push(label.clone());
            true
        } else {
            false
        }
    };
    if !kept {
        let _ = window.close();
    }
    Ok(())
}

/// 拿一块空闲窗口（池子里有就用，没有就按新槽现建）。返回（窗口标签, 窗口）。
fn acquire_window(app: &AppHandle) -> Result<(String, WebviewWindow), String> {
    let _build = BUILD.lock().expect("锁中毒");

    loop {
        let label = {
            let state = app.state::<Pins>();
            let mut guard = state.0.lock().expect("锁中毒");
            guard.idle.pop()
        };
        let Some(label) = label else {
            break;
        };
        if let Some(window) = app.get_webview_window(&label) {
            return Ok((label, window));
        }
        // 空闲列表里剩了已被系统关掉的标签：丢掉继续找
    }

    let label = {
        let state = app.state::<Pins>();
        let mut guard = state.0.lock().expect("锁中毒");
        alloc_label(&mut guard)
    };
    let window = build_window(app, &label)?;
    Ok((label, window))
}

fn build_window(app: &AppHandle, label: &str) -> Result<WebviewWindow, String> {
    let window = WebviewWindowBuilder::new(app, label, WebviewUrl::App("pin.html".into()))
        .decorations(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .shadow(false)
        .resizable(false)
        // 透明度要靠它：WebView2 的窗口底色默认不透明，CSS 的 opacity 会透出底色而不是桌面
        .transparent(true)
        .visible(false)
        .title("钉图")
        .build()
        .map_err(|err| format!("开钉图窗口失败：{err}"))?;

    // 显示 / 隐藏不要系统过渡动画（Windows 默认会给显示补一段淡出），
    // 与遮罩同一条口径（见 capture.rs 的 disable_transitions）
    crate::capture::disable_transitions(&window);

    // 被系统关掉（Alt+F4、任务管理器之类）也要记账：不然下次启动会照着一份旧账
    // 把已经关掉的图又钉回来。我们自己调 close() 时先删了记录，这里就成了空转。
    //
    // Moved / Resized 是**拖动与缩放**那条：拖动是系统在搬窗口（页面上的
    // data-tauri-drag-region），前端并不知道新位置，只能在这儿把几何读回来补记。
    let handle = app.clone();
    let label_owned = label.to_string();
    window.on_window_event(move |event| match event {
        tauri::WindowEvent::CloseRequested { .. } => prune_by_label(&handle, &label_owned),
        tauri::WindowEvent::Moved(_) | tauri::WindowEvent::Resized(_) => {
            sync_geometry(&handle, &label_owned)
        }
        _ => {}
    });

    Ok(window)
}

/// 建一张钉图：先把 PNG 存下来，再开窗（复用池子里的窗口），最后记账。
///
/// `width` / `height` 是**物理像素**（渲染层按 `clampPinSize` 算好递过来），位置同样按
/// 物理像素摆 —— 与遮罩窗口同一条口径（builder 上的 position / inner_size 是逻辑坐标）。
///
/// 等窗口里那张新图解码完（`pin_ready`）再显示，遮罩因此能一直撑到钉图真的画出来，
/// 不会先收遮罩再露出一段透明空窗；超时则照常显示（见 `READY_TIMEOUT`）。
fn create_with_ratio(
    app: &AppHandle,
    png: &[u8],
    placement: PinPlacement,
    ratio: f64,
) -> Result<PinRecord, String> {
    let PinPlacement {
        x,
        y,
        width,
        height,
        opacity,
    } = placement;
    let dir = paths::pins_dir();
    std::fs::create_dir_all(&dir).map_err(|err| format!("建钉图目录失败：{err}"))?;

    let id = uuid::Uuid::new_v4().simple().to_string();
    let file = dir.join(format!("{id}.png"));
    fs_util::write_atomic(&file, png)?;
    if let Err(err) = app.asset_protocol_scope().allow_file(&file) {
        let _ = std::fs::remove_file(&file);
        return Err(format!("把钉图交给界面加载失败：{err}"));
    }

    let record = PinRecord {
        id,
        file: file.to_string_lossy().into_owned(),
        x,
        y,
        width,
        height,
        opacity,
        ratio: if ratio > 0.0 && ratio.is_finite() {
            ratio
        } else {
            1.0
        },
    };

    let (label, window) = match acquire_window(app) {
        Ok(found) => found,
        Err(err) => {
            let _ = std::fs::remove_file(&record.file);
            return Err(err);
        }
    };

    // 先把记账与映射挂上，再摆几何 / 发事件：页面加载早于事件时也会从 pin_context 拿到这条记录。
    let signal = Arc::new((Mutex::new(false), Condvar::new()));
    {
        let state = app.state::<Pins>();
        let mut guard = state.0.lock().expect("锁中毒");
        guard.records.push(record.clone());
        guard.active.insert(label.clone(), record.id.clone());
        guard.pending_ready.insert(
            label.clone(),
            PendingReady {
                id: record.id.clone(),
                signal: signal.clone(),
            },
        );
    }

    let placed = window
        .set_position(PhysicalPosition::new(record.x, record.y))
        .map_err(|err| format!("摆钉图窗口失败：{err}"))
        .and_then(|_| {
            window
                .set_size(PhysicalSize::new(record.width, record.height))
                .map_err(|err| format!("定钉图窗口尺寸失败：{err}"))
        });
    if let Err(err) = placed {
        cleanup_failed(app, &label, &record);
        return Err(err);
    }

    if let Err(err) = app.emit_to(
        EventTarget::webview_window(&label),
        "pin:sync",
        Some(record.clone()),
    ) {
        cleanup_failed(app, &label, &record);
        return Err(format!("把钉图交给窗口失败：{err}"));
    }
    let ready = {
        let (lock, cv) = &*signal;
        let guard = lock.lock().expect("锁中毒");
        let (guard, _) = cv
            .wait_timeout_while(guard, READY_TIMEOUT, |ready| !*ready)
            .expect("锁中毒");
        let ready = *guard;
        drop(guard);
        ready
    };
    {
        let state = app.state::<Pins>();
        let mut guard = state.0.lock().expect("锁中毒");
        if guard
            .pending_ready
            .get(&label)
            .is_some_and(|pending| pending.id == record.id)
        {
            guard.pending_ready.remove(&label);
        }
    }
    if !ready {
        crate::error_log::warn(
            "钉图",
            format!(
                "等钉图窗口画好超时（{}ms），先显示出来",
                READY_TIMEOUT.as_millis()
            ),
        );
    }

    if let Err(err) = window.show() {
        cleanup_failed(app, &label, &record);
        return Err(format!("显示钉图窗口失败：{err}"));
    }

    let all = {
        let state = app.state::<Pins>();
        let guard = state.0.lock().expect("锁中毒");
        guard.records.clone()
    };
    persist(&all);

    Ok(record)
}

/// 建窗路上某一步失败：把刚挂上的记账 / 映射撤掉、删图、窗口关掉，别留半截状态。
fn cleanup_failed(app: &AppHandle, label: &str, record: &PinRecord) {
    {
        let state = app.state::<Pins>();
        let mut guard = state.0.lock().expect("锁中毒");
        if guard.active.get(label).is_some_and(|id| id == &record.id) {
            guard.active.remove(label);
        }
        guard.pending_ready.remove(label);
        guard.records.retain(|item| item.id != record.id);
    }
    let _ = std::fs::remove_file(&record.file);
    if let Some(window) = app.get_webview_window(label) {
        let _ = window.close();
    }
}

/// 把窗口**当前**的几何读回来写进记账。
///
/// 拖动过程中 Moved 会连发很多次，不过 JsonStore 是防抖落盘的（300ms 合并），
/// 一路拖下来只会写一次；几何没变时这里直接返回，连那次写都省掉
/// （我们自己 set_size / set_position 之后系统也会回一个事件）。
fn sync_geometry(app: &AppHandle, label: &str) {
    let Some(window) = app.get_webview_window(label) else {
        return;
    };
    let Ok(position) = window.outer_position() else {
        return;
    };
    let Ok(size) = window.inner_size() else {
        return;
    };

    let all = {
        let state = app.state::<Pins>();
        let mut guard = state.0.lock().expect("锁中毒");
        let Some(id) = guard.active.get(label).cloned() else {
            return;
        };
        let Some(record) = guard.records.iter_mut().find(|record| record.id == id) else {
            return;
        };
        if record.x == position.x
            && record.y == position.y
            && record.width == size.width
            && record.height == size.height
        {
            return;
        }
        record.x = position.x;
        record.y = position.y;
        record.width = size.width;
        record.height = size.height;
        guard.records.clone()
    };

    persist(&all);

    // 拖动是系统在搬窗口，前端不知道新位置（见 PinApp.vue 的 data-tauri-drag-region）。
    // 不清前端记账的话，下一次滚轮缩放会拿拖动前的旧坐标算不动点，把图挪回旧位置。
    // **必须定向发**：钉图窗口是一池复用的，广播会把别的钉图也一起改掉。
    let _ = app.emit_to(
        EventTarget::webview_window(label),
        "pin:geometry",
        json!({
            "x": position.x,
            "y": position.y,
            "width": size.width,
            "height": size.height,
        }),
    );
}

/// 把一条记账（连它的图片）抹掉（窗口被系统关掉时走这里）。
fn prune_by_label(app: &AppHandle, label: &str) {
    let (file, removed, remaining) = {
        let state = app.state::<Pins>();
        let mut guard = state.0.lock().expect("锁中毒");
        guard.idle.retain(|item| item != label);
        guard.pending_ready.remove(label);
        let id = guard.active.remove(label);
        let mut file = None;
        if let Some(id) = id {
            if let Some(index) = guard.records.iter().position(|record| record.id == id) {
                let record = guard.records.remove(index);
                file = Some(record.file);
            }
        }
        let removed = file.is_some();
        (file, removed, guard.records.clone())
    };

    if removed {
        if let Some(file) = file {
            let _ = std::fs::remove_file(file);
        }
        persist(&remaining);
    }
}

fn resolve_id(app: &AppHandle, label: &str) -> Result<String, String> {
    let state = app.state::<Pins>();
    let guard = state.0.lock().expect("锁中毒");
    guard
        .active
        .get(label)
        .cloned()
        .ok_or_else(|| "这张钉图已经不在了".to_string())
}

fn find(app: &AppHandle, id: &str) -> Option<PinRecord> {
    let state = app.state::<Pins>();
    let guard = state.0.lock().expect("锁中毒");
    guard
        .records
        .iter()
        .find(|record| record.id == id)
        .cloned()
}

/// 改钉图状态：窗口几何交给系统，记账跟着更新。
///
/// 缩放与移动都走这里 —— 渲染层用 `@workbench/capture` 里的纯函数把新位置与新尺寸算好
/// （以光标为不动点、保持长宽比、夹住上下限），Rust 只负责把结果落到窗口与磁盘上。
pub fn update(app: &AppHandle, id: &str, patch: PinPatch) -> Result<PinRecord, String> {
    let (label, record, next) = {
        let state = app.state::<Pins>();
        let mut guard = state.0.lock().expect("锁中毒");
        let label = guard
            .active
            .iter()
            .find(|(_, current)| current.as_str() == id)
            .map(|(label, _)| label.clone())
            .ok_or("这张钉图已经不在了")?;
        let record = guard
            .records
            .iter_mut()
            .find(|record| record.id == id)
            .ok_or("找不到这张钉图")?;

        if let Some(x) = patch.x {
            record.x = x;
        }
        if let Some(y) = patch.y {
            record.y = y;
        }
        if let Some(width) = patch.width {
            record.width = width;
        }
        if let Some(height) = patch.height {
            record.height = height;
        }
        if let Some(opacity) = patch.opacity {
            record.opacity = opacity.clamp(20, 100);
        }

        let record = record.clone();
        (label, record, guard.records.clone())
    };

    let window = app
        .get_webview_window(&label)
        .ok_or("这张钉图已经不在了")?;

    // 位置与尺寸分开调用：改一个的时候另一个保持原值
    window
        .set_position(PhysicalPosition::new(record.x, record.y))
        .map_err(|err| format!("挪钉图窗口失败：{err}"))?;
    window
        .set_size(PhysicalSize::new(record.width, record.height))
        .map_err(|err| format!("改钉图窗口尺寸失败：{err}"))?;
    persist(&next);
    Ok(record)
}

/// 关掉一张钉图：先抹掉记账与图片，再把窗口藏起来退回池子（池子满了就关掉）。
///（顺序反了的话窗口事件会先跑一遍 prune，那里会把文件删掉 —— 结果一样，只是白跑一趟）
pub fn close(app: &AppHandle, id: &str) {
    let (file, label, remaining) = {
        let state = app.state::<Pins>();
        let mut guard = state.0.lock().expect("锁中毒");
        let Some(index) = guard.records.iter().position(|record| record.id == id) else {
            return;
        };
        let record = guard.records.remove(index);
        let label = guard
            .active
            .iter()
            .find(|(_, current)| current.as_str() == id)
            .map(|(label, _)| label.clone());
        if let Some(label) = &label {
            guard.active.remove(label);
            guard.pending_ready.remove(label);
        }
        (record.file, label, guard.records.clone())
    };

    let _ = std::fs::remove_file(file);
    persist(&remaining);

    let Some(label) = label else {
        return;
    };
    let Some(window) = app.get_webview_window(&label) else {
        return;
    };

    // 先藏再丢回池子：藏起来用户立刻看不见；清空节奏在池子复用之前完成，
    // 免得下一张图拿到这个标签时旧画面还留着。
    let _ = window.hide();

    let has_room = {
        let state = app.state::<Pins>();
        let guard = state.0.lock().expect("锁中毒");
        guard.idle.len() < IDLE_POOL_MAX && !guard.idle.contains(&label)
    };
    if !has_room {
        let _ = window.close();
        return;
    }

    let _ = app.emit_to(
        EventTarget::webview_window(&label),
        "pin:sync",
        None::<PinRecord>,
    );
    let pooled = {
        let state = app.state::<Pins>();
        let mut guard = state.0.lock().expect("锁中毒");
        if guard.idle.len() < IDLE_POOL_MAX
            && !guard.idle.contains(&label)
            && !guard.active.contains_key(&label)
        {
            guard.idle.push(label.clone());
            true
        } else {
            false
        }
    };
    if !pooled {
        let _ = window.close();
    }
}

// ---------- 命令 ----------

/// 建一张钉图。返回这张钉图的记账（渲染层据此对尺寸 / 透明度）。
///
/// 有标注（只有渲染层会画）时走这条：PNG 从渲染层 base64 递过来，
/// 这里只读 PNG 头拿尺寸（**不整张解码**），再复用池子里的窗口。
#[tauri::command(async)]
pub fn pin_create(
    app: AppHandle,
    png: String,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    opacity: u32,
) -> Result<PinRecord, String> {
    let bytes = crate::encoding::base64_decode(png.trim()).ok_or("钉图数据不完整")?;
    let (image_width, image_height) = png_dimensions(&bytes)?;
    let ratio = if image_height > 0 {
        f64::from(image_width) / f64::from(image_height)
    } else {
        1.0
    };
    create_with_ratio(
        &app,
        &bytes,
        PinPlacement {
            x,
            y,
            width,
            height,
            opacity,
        },
        ratio,
    )
}

/// 没画标注时的快路径：**不用把图搬到渲染层再搬回来** —— 这一场的原始帧
/// 就在 Rust 的截图会话里，直接按选区裁出 PNG 落盘、复用钉图窗口。
#[tauri::command(async)]
pub fn pin_create_frame(
    window: WebviewWindow,
    app: AppHandle,
    rect: PinCropRect,
    placement: PinPlacement,
) -> Result<PinRecord, String> {
    let (png, image_width, image_height) =
        crate::capture::crop_frame_png(&window, &app, rect.x, rect.y, rect.width, rect.height)?;
    let ratio = if image_height > 0 {
        f64::from(image_width) / f64::from(image_height)
    } else {
        1.0
    };
    create_with_ratio(&app, &png, placement, ratio)
}

/// 只读 PNG 头拿宽高（`image::load_from_memory` 会把整张图解码成像素，
/// 钉图只要一个长宽比，没必要付那一笔）。
fn png_dimensions(png: &[u8]) -> Result<(u32, u32), String> {
    image::ImageReader::new(Cursor::new(png))
        .with_guessed_format()
        .map_err(|err| format!("钉图：这张图解不开（{err}）"))?
        .into_dimensions()
        .map_err(|err| format!("钉图：这张图解不开（{err}）"))
}

/// 钉图窗口问自己是谁的记账（池子里空闲时回 null，页面据此等待 `pin:sync`）
#[tauri::command]
pub fn pin_context(window: WebviewWindow, app: AppHandle) -> Result<Option<PinRecord>, String> {
    let state = app.state::<Pins>();
    let guard = state.0.lock().expect("锁中毒");
    Ok(guard
        .active
        .get(window.label())
        .and_then(|id| guard.records.iter().find(|record| &record.id == id).cloned()))
}

/// 钉图窗口报「新图已经画到页面上了」（`<img>` 的 load / error 都报；Rust 等到它再显示）
#[tauri::command]
pub fn pin_ready(window: WebviewWindow, app: AppHandle, id: String) {
    let signal = {
        let state = app.state::<Pins>();
        let guard = state.0.lock().expect("锁中毒");
        let Some(pending) = guard.pending_ready.get(window.label()) else {
            return;
        };
        if pending.id != id {
            return;
        }
        pending.signal.clone()
    };
    let (lock, cv) = &*signal;
    if let Ok(mut ready) = lock.lock() {
        *ready = true;
        cv.notify_all();
    };
}

#[tauri::command(async)]
pub fn pin_update(
    window: WebviewWindow,
    app: AppHandle,
    patch: PinPatch,
) -> Result<PinRecord, String> {
    let id = resolve_id(&app, window.label())?;
    update(&app, &id, patch)
}

#[tauri::command]
pub fn pin_close(window: WebviewWindow, app: AppHandle) {
    if let Ok(id) = resolve_id(&app, window.label()) {
        close(&app, &id);
    }
}

/// 把这张钉图的图放进剪贴板（读盘上的那份，不用渲染层再编一遍）。
///
/// DPI 取这张钉图当前所在那块屏的缩放：记账里没有「当初截自哪块屏」这一项，
/// 而它现在已经摆在这块屏上了 —— 按这块屏写，粘到同样 DPI-aware 的程序里才是 1:1。
#[tauri::command(async)]
pub fn pin_copy(window: WebviewWindow, app: AppHandle) -> Result<(), String> {
    let id = resolve_id(&app, window.label())?;
    let record = find(&app, &id).ok_or("这张钉图已经不在了")?;
    let bytes = std::fs::read(&record.file).map_err(|err| format!("读钉图失败：{err}"))?;
    let dpi = crate::clipboard::dpi_for_scale(window.scale_factor().unwrap_or(1.0));
    crate::clipboard::write_png(&bytes, dpi)
}

/// 把这张钉图另存一份
#[tauri::command(async)]
pub fn pin_save(
    window: WebviewWindow,
    app: AppHandle,
    dir: String,
    name: String,
    unique: bool,
) -> Result<String, String> {
    let id = resolve_id(&app, window.label())?;
    let record = find(&app, &id).ok_or("这张钉图已经不在了")?;
    let bytes = std::fs::read(&record.file).map_err(|err| format!("读钉图失败：{err}"))?;
    crate::capture::save_bytes(&dir, &name, unique, &bytes)
}

/// 关掉所有钉图（托盘菜单里那一项）
#[tauri::command]
pub fn pin_close_all(app: AppHandle) {
    let ids: Vec<String> = {
        let state = app.state::<Pins>();
        let guard = state.0.lock().expect("锁中毒");
        guard
            .records
            .iter()
            .map(|record| record.id.clone())
            .collect()
    };
    for id in ids {
        close(&app, &id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 槽标签与记账_id_分开() {
        // 窗口按槽复用，标签不再编码记账 id；槽号只增不减
        assert_eq!(pin_label(0), "pin-0");
        assert_eq!(pin_label(12), "pin-12");
        let mut state = PinState::default();
        assert_eq!(alloc_label(&mut state), "pin-0");
        assert_eq!(alloc_label(&mut state), "pin-1");
    }

    #[test]
    fn 记账_json_往返() {
        let record = PinRecord {
            id: "a".into(),
            file: "C:\\x\\a.png".into(),
            x: -100,
            y: 20,
            width: 300,
            height: 200,
            opacity: 80,
            ratio: 1.5,
        };
        let text = serde_json::to_string(&record).unwrap();
        // 出到渲染层与落盘都是 camelCase
        assert!(text.contains("\"opacity\":80"));

        let back: PinRecord = serde_json::from_str(&text).unwrap();
        assert_eq!(back.id, "a");
        assert_eq!(back.x, -100);
    }

    #[test]
    fn 补丁只带改动项() {
        let patch: PinPatch = serde_json::from_str(r#"{"opacity":70}"#).unwrap();
        assert_eq!(patch.opacity, Some(70));
        assert_eq!(patch.x, None);

        let empty: PinPatch = serde_json::from_str("{}").unwrap();
        assert!(empty.opacity.is_none());
    }

    #[test]
    fn 尺寸只读_png_头() {
        let image = image::RgbaImage::from_raw(2, 3, vec![0; 2 * 3 * 4]).unwrap();
        let mut png = Vec::new();
        crate::capture::encode_png(&image, &mut png).unwrap();
        assert_eq!(png_dimensions(&png).unwrap(), (2, 3));
        assert!(png_dimensions(b"not a png").is_err());
    }
}
