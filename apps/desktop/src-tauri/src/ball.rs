//! 悬浮球：桌面上随便摆的一颗网速球，拖到屏幕左右那条边才收成一条竖流量条。
//!
//! ## 一个判据：贴没贴住屏幕的左右边
//!
//! **贴着左右边**（`dock_of`）就是收起态 —— 贴在边上的 6×48 竖流量条，鼠标移开 1.5 秒收回去；
//! **浮在桌面上**就是 76×76 的整颗球，鼠标移开也不收（屏幕中间摆着的一条竖条既不像东西、
//! 也没地方可贴）。**没有吸附**：松手停在哪儿就是哪儿，只有「往屏幕外拖、被边夹住」那一下
//! 才算贴边；贴边就自动收起、拖出来就自动展开（都在 `settle_drop`）。
//!
//! **窗口尺寸必须等于可见形状**：透明窗口的隐形区域照样吃鼠标点击（见 screenshot.md 的
//! 「透明不影响点击」），开一个大窗口只画一小颗球的话，那圈看不见的地方会把桌面上的点击
//! 全吃掉。所以收起 / 展开要真的改窗口尺寸与位置 —— 这两件事都由 Rust 做，
//! 前端一条都不碰（capability 里那几个权限一个都不给）。
//!
//! ## 拖动：完全自由，只有撞到屏幕边才被夹住
//!
//! 拖动由 **Rust 自己搬**（`drag_loop`，前端在 `pointerdown` 时经 `ball_drag` 叫起来）：
//! 按下那一刻记下光标在窗口里的偏移，之后每帧按光标位置摆一次，**两个方向都只夹进工作区**
//! （不出屏幕、不压任务栏），横向不往边上吸 —— 一吸球就飞回原来那条边，也就摆不到桌子中间去。
//! 交给系统那条路（`data-tauri-drag-region` → Windows 的模态移动循环）在这扇「透明 + 不抢焦点 +
//! 置顶」的小窗上**只画一个矩形轮廓、不搬内容**（用户报的），所以不走它。
//! 贴没贴边留到松手之后再判（见 `settle_drop`）。判「松手了没有」认左键（见 `dragging`）：
//! 只判静默分不出「拖着停住」与「已经松手」。
//!
//! ## 记账
//!
//! 位置落在 `data\ball.json`（`pins.json` 同一待遇）：位置是这块屏上的坐标，换台机器不成立，
//! 也不进同步仓库。记的是「窗口左上角 + 贴没贴边」；展开还是收起不记 —— 那是位置的即时结果，
//! 重启回来按记账里的位置重算（贴边的回到那条边、浮着的还在原地，见 `place`）。

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::{
    AppHandle, LogicalSize, Manager, PhysicalPosition, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};

use crate::paths;
use crate::screen;
use crate::store::JsonStore;

/// 窗口标签（capabilities/capture.json 里按它放行）
pub const BALL_LABEL: &str = "ball";

static BALL: OnceLock<JsonStore> = OnceLock::new();

pub fn ball_store() -> &'static JsonStore {
    BALL.get_or_init(|| JsonStore::new(paths::ball_file, "保存悬浮球位置"))
}

/// 收起态：贴着屏幕边的一条竖流量条（逻辑像素）。
/// **窗口就是这条竖条本身** —— 外面没有半圆底、也没有阴影。
const TUCKED_W: f64 = 6.0;
const TUCKED_H: f64 = 48.0;
/// 展开态：整颗球（逻辑像素）
const OPEN_D: f64 = 76.0;
/// 悬停卡片：**球和卡片是分开的两块**，球在上一角、卡片在下面（逻辑像素）。
/// 窗口高度 = 球 + 空隙 + 卡片；两者不许叠在一起，也不许让卡片垫在球底下。
const CARD_W: f64 = 232.0;
const CARD_H: f64 = 216.0;
/// 球与卡片之间留的缝隙：两块物件之间要有可见的间隔，不是贴在球底下的一个底
const CARD_GAP: f64 = 8.0;
/// 卡片态的窗口高度（球 + 空隙 + 卡片）
const CARD_WINDOW_H: f64 = OPEN_D + CARD_GAP + CARD_H;

/// 贴哪一侧
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BallSide {
    Left,
    Right,
}

/// 卡片里球靠哪一侧（另一边排程序排行）
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum BallAnchor {
    Left,
    Right,
}

/// 球现在的三副样子。收起 / 展开由鼠标进出推，卡片态是「悬停看排行」。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Present {
    Tucked,
    Open,
    Card,
}

impl Present {
    fn is_open(self) -> bool {
        !matches!(self, Present::Tucked)
    }

    fn is_card(self) -> bool {
        matches!(self, Present::Card)
    }
}

/// 记账。字段名走 camelCase 出到渲染层，落盘也是这一份。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BallRecord {
    /// 窗口左沿（物理像素）。**只在浮着时算数** —— 贴着边时 x 由那条边算出来（见 `place`），
    /// 免得换个状态（6 宽 / 76 宽）或换块屏就错位
    pub x: i32,
    /// 窗口上沿的 y（物理像素）
    pub y: i32,
    /// 贴着屏幕哪一侧。`None` = 浮在桌面上 —— 这时鼠标移开也不收起（见 `set_present`）
    pub side: Option<BallSide>,
}

/// 渲染层问「我现在是什么状态」时的回答
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BallContext {
    /// 贴着哪一侧，`None` = 浮着。前端照它决定鼠标移开收不收（收起只发生在贴边时）
    pub side: Option<BallSide>,
    pub y: i32,
    /// 展开（整颗球）还是收起（贴边那条竖条）
    pub open: bool,
    /// 鼠标悬停展开的排行卡片（卡片态下 `open` 必为真）
    pub card: bool,
    /// 卡片里球靠哪一侧：`left` 时球在左、排行在右
    pub anchor: BallAnchor,
}

/// 松手之后多久落定（判贴没贴边 + 摆位）。
///
/// 「松手了没有」自己认：**左键抬起**（见 `dragging`）+ 静默这么久。
/// 静默那一半是给「抬起后画面还在动」留的余量。
const DRAG_SETTLE_MS: u64 = 250;

/// 自己搬窗口时每帧的间隔（约 60fps）。够跟手，也不至于让 Moved 事件刷爆。
const DRAG_TICK_MS: u64 = 16;

/// 起手这点距离之内不算拖动（物理像素）。
///
/// 双击球是「唤出主界面」，按的那两下不该把球挪走；手也总会抖一两个像素。
/// 只有真越过这条线才开始搬窗口 —— 没搬过就**不落定**（见 `ball_drag`）。
const DRAG_SLOP: i32 = 3;

/// 左键现在按着吗。
///
/// **这才是「还在拖」的真凭据**。只看「多久没 `Moved`」分不出「拖着停住了」和「已经松手」：
/// 拖到一半停下来想一下超过 `DRAG_SETTLE_MS`，就会被当成松手，球在手里被摆一次
/// （现象是拖动不跟手）；而真松手那一下**不产生任何 `Moved`**，那一轮已经用掉，
/// 于是没人再补一次 —— 球停在半路上。
fn dragging() -> bool {
    // 最高位是「此刻按下」，低位是「上次按键以来按过」，只认最高位
    unsafe { (GetAsyncKeyState(VK_LBUTTON as i32) as u16 & 0x8000) != 0 }
}

/// 该落定了吗：**手已经松开**，且窗口静默够久。纯函数，两个分支各有用例。
fn should_settle(pressed: bool, quiet_ms: u64) -> bool {
    !pressed && quiet_ms >= DRAG_SETTLE_MS
}

static CLOCK: OnceLock<Instant> = OnceLock::new();

fn now_ms() -> u64 {
    CLOCK.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// 摆位的写锁：`set_size` 与 `set_position` 是一对，中间不许别的写者插进来。
///
/// 写者有仨 —— 展开、收起（前端推的两条命令各跑在一条工作线程上）与松手落定（巡检线程）。
/// `size` 与 `position` 分开算、分开下发，插在中间的那一笔就会把两者的档位配错：
/// 尺寸落成展开的 76、位置却是收起那一档的 x —— 球只剩贴着屏幕边的一条
/// （用户报的「收不起来 / 只剩一条」）。整对一起落地就没这个窗口。
static PLACE_LOCK: Mutex<()> = Mutex::new(());

/// 拿摆位写锁。锁里只放两个下发调用，没有嵌套、也没有重入，中毒了也接着用
/// （这把锁不守任何不变量，只是一段互斥）
fn place_guard() -> std::sync::MutexGuard<'static, ()> {
    PLACE_LOCK.lock().unwrap_or_else(|err| err.into_inner())
}

/// 供挂起看门狗探测（见 hang_watch.rs）：此刻被占的锁。占着 = 有人卡在里面 ——
/// 摆位锁的三个写者都在工作线程上、主线程不碰它，所以它被占而主线程又停泵，
/// 多半是哪个写者正卡在「等主线程回包」的窗口调用上（见 PLACE_LOCK 的说明）。
pub(crate) fn hang_probe(app: &AppHandle) -> Vec<String> {
    let mut held = Vec::new();
    if PLACE_LOCK.try_lock().is_err() {
        held.push("ball.摆位锁".to_string());
    }
    if let Some(state) = app.try_state::<BallState>() {
        if state.record.try_lock().is_err() {
            held.push("ball.记账".to_string());
        }
    }
    held
}

/// 记账 + 当前展开状态。记账是内存里这份为真源，每次改完同步进 JsonStore。
#[derive(Default)]
pub struct BallState {
    record: Mutex<Option<BallRecord>>,
    open: AtomicBool,
    /// 悬停卡片开着（排行面板）。卡片态下窗口是两百多像素宽的一张卡，
    /// 拖动 / 松手落定之前必须先收回整颗球（见 `ball_drag`）。
    card: AtomicBool,
    /// 正在程序化地改尺寸 / 位置（收起 / 展开那一瞬间）。
    ///
    /// 这一小段里的 `Moved` / `Resized` **不参与落定**：事件是异步派发的，
    /// 处理时读到的还是改之前的状态，于是会拿「收起态该在的 x」去覆盖刚摆好的展开态位置 ——
    /// 现象是窗口宽 76、位置却还在贴边那一档（看着像一个压扁的椭圆）。
    moving: AtomicBool,
    /// 最后一次 `Moved` 的时刻（毫秒）。拖动中它一直在跳，停手之后就不动了 —— 靠它认「松手了」
    last_move: AtomicU64,
    /// 已经安排了一次「松手落定」的巡检线程，别重复起
    settle_pending: AtomicBool,
}

/// 屏幕工作区（物理像素）：不含任务栏那一块
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct WorkArea {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

/// 摆位结果，都是物理像素
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Placement {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// 整颗球（76×76）的摆位：贴边时由那条边算 x，浮着时用记账里的位置，两个方向都夹进工作区。
fn open_placement(work: WorkArea, record: BallRecord, scale: f64) -> Placement {
    let width = (OPEN_D * scale).round() as i32;
    let height = (OPEN_D * scale).round() as i32;

    let max_x = (work.right - width).max(work.left);
    let x = match record.side {
        Some(BallSide::Left) => work.left,
        Some(BallSide::Right) => max_x,
        None => record.x.clamp(work.left, max_x),
    };

    // 纵向夹进工作区：下沿不压任务栏、上沿不出屏幕
    let max_y = (work.bottom - height).max(work.top);
    Placement {
        x,
        y: record.y.clamp(work.top, max_y),
        width,
        height,
    }
}

/// 卡片里球靠哪一侧：贴左 / 贴右跟着那条边；浮着的球按它在屏幕中线哪边算 ——
/// 卡片总是往屏内那一侧展开，不往屏幕外长。
fn anchor_of(work: WorkArea, record: BallRecord, scale: f64) -> BallAnchor {
    match record.side {
        Some(BallSide::Left) => BallAnchor::Left,
        Some(BallSide::Right) => BallAnchor::Right,
        None => {
            let at = open_placement(work, record, scale);
            if at.x + at.width / 2 <= (work.left + work.right) / 2 {
                BallAnchor::Left
            } else {
                BallAnchor::Right
            }
        }
    }
}

/// 算一次摆位。**纯函数**：屏幕尺寸、DPI、贴没贴边、四个方向的夹取都能单独测。
///
/// 宽度按 `scale` 折成物理像素再算 x 与夹取 —— 尺寸本身给的是逻辑像素（DPI 变了系统自己跟着缩放），
/// 但位置是物理像素，两者混着算就会在缩放屏上错位（与遮罩窗口同一条口径）。
///
/// **贴边那一档的 x 由那条边算出来**（左：工作区左沿；右：右沿减窗口宽）。收起 6 宽、展开 76 宽，
/// 要是照搬记账里的 x，换个状态就会露一条缝或者伸出屏幕外；另外贴边不留缝还有一条老原因 ——
/// 鼠标甩到屏幕边时会被系统钳在最后一个像素上，那一像素落在缝里就是「不在窗口内」，
/// 展开态的球收不到 hover，于是「收起 → 指针落回竖条 → 展开」每两秒来回抖一次。
///
/// **浮着那一档的 x 就是记账里那个**，只夹进工作区 —— 让球待在屏幕外等于把它弄丢。
///
/// **卡片态以整颗球的位置为锚**：球原地不动，卡片往屏内展开、往下铺；铺到屏幕外就整张往回收，
/// 球跟着卡片挪一点（最多差一个卡片高度，指针仍在卡片里，不会触发收起）。
fn place(work: WorkArea, record: BallRecord, present: Present, scale: f64) -> Placement {
    match present {
        Present::Open => open_placement(work, record, scale),
        Present::Tucked => {
            let width = (TUCKED_W * scale).round() as i32;
            let height = (TUCKED_H * scale).round() as i32;
            let max_x = (work.right - width).max(work.left);
            let x = match record.side {
                Some(BallSide::Left) => work.left,
                Some(BallSide::Right) => max_x,
                None => record.x.clamp(work.left, max_x),
            };
            let max_y = (work.bottom - height).max(work.top);
            Placement {
                x,
                y: record.y.clamp(work.top, max_y),
                width,
                height,
            }
        }
        Present::Card => {
            let card_w = (CARD_W * scale).round() as i32;
            let window_h = (CARD_WINDOW_H * scale).round() as i32;
            // 球贴在窗口上沿：卡片只往球下面铺，绝不垫到球底下
            let ball = open_placement(work, record, scale);
            let x = match anchor_of(work, record, scale) {
                BallAnchor::Left => ball.x,
                BallAnchor::Right => ball.x + ball.width - card_w,
            }
            .clamp(work.left, (work.right - card_w).max(work.left));
            // 从上沿铺：铺不下就整张往上收，球跟着上移；工作区比窗口还矮时贴住上沿
            let y = ball.y.clamp(work.top, (work.bottom - window_h).max(work.top));
            Placement {
                x,
                y,
                width: card_w,
                height: window_h,
            }
        }
    }
}

/// 拖动中的一次摆位：光标位置减掉「按下那一刻光标在窗口里的偏移」，再夹进工作区。
///
/// **纯函数**（`drag_loop` 每帧调它一次）：两边都是物理像素，DPI 不参与 ——
/// 位置给的就是物理像素（与 `place` 同一条口径）。夹取跟 `sync_from_window` 一模一样：
/// 拖出屏幕就看不见了，拖到任务栏底下也不行；横向**不往边上吸**，贴没贴边等松手再判。
fn drag_target(
    work: WorkArea,
    width: i32,
    height: i32,
    offset: (i32, i32),
    cursor: (i32, i32),
) -> (i32, i32) {
    let max_x = (work.right - width).max(work.left);
    let max_y = (work.bottom - height).max(work.top);
    (
        (cursor.0 - offset.0).clamp(work.left, max_x),
        (cursor.1 - offset.1).clamp(work.top, max_y),
    )
}

fn work_area(window: &WebviewWindow) -> Option<WorkArea> {
    let monitor = window
        .current_monitor()
        .ok()
        .flatten()
        .or_else(|| window.primary_monitor().ok().flatten())?;
    let area = monitor.work_area();
    Some(WorkArea {
        left: area.position.x,
        top: area.position.y,
        right: area.position.x + area.size.width as i32,
        bottom: area.position.y + area.size.height as i32,
    })
}

/// 首次出现的落点：右侧、纵向居中（用户定的）
fn default_record(app: &AppHandle) -> BallRecord {
    let work = app
        .primary_monitor()
        .ok()
        .flatten()
        .map(|monitor| {
            let area = monitor.work_area();
            WorkArea {
                left: area.position.x,
                top: area.position.y,
                right: area.position.x + area.size.width as i32,
                bottom: area.position.y + area.size.height as i32,
            }
        })
        .unwrap_or(WorkArea {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        });

    let span = (work.bottom - work.top - TUCKED_H as i32).max(0);
    BallRecord {
        // 默认贴着右边（x 由那条边算，见 place，这儿给什么都不算数）
        x: work.right,
        y: work.top + span / 2,
        side: Some(BallSide::Right),
    }
}

fn record_of(app: &AppHandle) -> BallRecord {
    let state = app.state::<BallState>();
    let current = *state.record.lock().expect("锁中毒");
    current.unwrap_or_else(|| default_record(app))
}

/// 启动时把记账读回来（读不出、格式不对都当「没记过」，不影响启动）
pub fn load(app: &AppHandle) {
    // 读不出来 / 文件坏掉都当「没记过」：这是网速球的本地记账，不影响启动
    let raw = ball_store().load().unwrap_or(Value::Null);
    let record: Option<BallRecord> = serde_json::from_value(raw).unwrap_or(None);
    *app.state::<BallState>().record.lock().expect("锁中毒") = record;
}

fn persist(app: &AppHandle) {
    let record = *app.state::<BallState>().record.lock().expect("锁中毒");
    ball_store().set(serde_json::to_value(record).unwrap_or(Value::Null));
    ball_store().schedule();
}

/// 把窗口摆到记账里那个位置该在的地方
fn apply_placement(
    window: &WebviewWindow,
    record: BallRecord,
    present: Present,
) -> Result<Placement, String> {
    // 摆的这几步会派发出 Moved / Resized，先举旗：这一小段里的事件不参与落定（见 BallState::moving）
    let state = window.app_handle().state::<BallState>();
    state.moving.store(true, Ordering::Relaxed);
    let result = place_now(window, record, present);
    state.moving.store(false, Ordering::Relaxed);
    result
}

/// 摆位落地。**调用方必须已持 `PLACE_LOCK`**（见那把锁的说明）：算尺寸、算位置、下发。
/// 回带算出来的那一档落点 —— `create_window` 拿它给首次出现的球落第一笔账。
fn place_locked(
    window: &WebviewWindow,
    record: BallRecord,
    present: Present,
) -> Result<Placement, String> {
    let Some(work) = work_area(window) else {
        return Err("找不到这块屏幕".to_string());
    };
    let scale = window.scale_factor().unwrap_or(1.0);
    let at = place(work, record, present, scale);

    // 尺寸给逻辑像素：DPI 变了系统自己跟着缩放（位置是物理像素，见 place 的说明）
    let (logical_w, logical_h) = match present {
        Present::Tucked => (TUCKED_W, TUCKED_H),
        Present::Open => (OPEN_D, OPEN_D),
        Present::Card => (CARD_W, CARD_WINDOW_H),
    };
    window
        .set_size(LogicalSize::new(logical_w, logical_h))
        .map_err(|err| format!("定悬浮球尺寸失败：{err}"))?;
    window
        .set_position(PhysicalPosition::new(at.x, at.y))
        .map_err(|err| format!("摆悬浮球失败：{err}"))?;
    Ok(at)
}

/// 摆位落地（自己拿锁）。收起 / 展开 / 卡片走这条：它要摆的形状由调用方给定，不含「读当前状态」这一步。
fn place_now(
    window: &WebviewWindow,
    record: BallRecord,
    present: Present,
) -> Result<Placement, String> {
    let _guard = place_guard();
    place_locked(window, record, present)
}

/// 窗口现在是不是贴住了屏幕左右那条边；贴住了就是那条边，浮着就是 `None`。
///
/// 判据是**撞到墙**：拖动中 `drag_target` / `sync_from_window` 会把横向夹进工作区（见那两处），
/// 所以「往屏幕外拖」落到这儿是精确贴边 —— 不留容差、也不是磁吸。
/// 拖到屏幕中间就返回 `None`：球停在人家中间，不收起来（用户要的就是这个）。
fn dock_of(work: WorkArea, x: i32, width: i32) -> Option<BallSide> {
    if x <= work.left {
        Some(BallSide::Left)
    } else if x + width >= work.right {
        Some(BallSide::Right)
    } else {
        None
    }
}

/// 拖动中把位置读回来：**两个方向都只夹进工作区，不往边上吸**。
///
/// 横向不在这里贴边 —— 一贴窗口就弹回原来那条边、中心永远跨不过屏幕中线，
/// 球也就摆不到桌子中间（用户报的「无法左右拖动」就是它）。贴没贴边留到松手之后判，
/// 见 `settle_drop`；这里夹的只是「不许拖出屏幕」（拖出去就看不见了）。
fn sync_from_window(app: &AppHandle) {
    let Some(window) = app.get_webview_window(BALL_LABEL) else {
        return;
    };
    // 正在程序化地摆位（收起 / 展开）：这一小段里的事件不落定
    if app.state::<BallState>().moving.load(Ordering::Relaxed) {
        return;
    }
    let (Ok(position), Ok(size)) = (window.outer_position(), window.inner_size()) else {
        return;
    };
    let Some(work) = work_area(&window) else {
        return;
    };

    // 两个方向都夹进工作区（不压任务栏、不出屏幕顶、也不让球跑到屏幕外）
    let max_x = (work.right - size.width as i32).max(work.left);
    let x = position.x.clamp(work.left, max_x);
    let max_y = (work.bottom - size.height as i32).max(work.top);
    let y = position.y.clamp(work.top, max_y);
    if x != position.x || y != position.y {
        let _ = window.set_position(PhysicalPosition::new(x, y));
    }

    // **往下的每一笔（记账、落盘、安排落定）都只认「手按着拖出来的」位移**。判据就是左键
    // （`dragging`，与「松手了没有」同一条）：拖动中手一直按着，程序化摆位那几下指针没按键。
    //
    // 为什么记账必须过这道闸 —— Moved / Resized 在程序化摆位（创建、收起、展开、落定自己）时
    // 也会到，而那些 set_size / set_position 是**排队下发**的，事件到达时窗口可能还停在半路：
    // 拿瞬态几何写账会把坏位置存下来（实证：账里出现过 `(0,0)`，即窗口出生的 OS 默认位）；
    // 工作区短暂退化（开机 / 显示器重配的瞬间）时上面的夹取还会把 y 钳到顶 —— 写进账球就从此
    // 赖在右侧顶部，工作区恢复也不回去（用户报「球经常出现在右侧顶部」）。夹取矫正照做 ——
    // 那是视觉修正；账只认拖动与落定（`settle_drop`），夹取不改写用户选的位置，工作区恢复后
    // 球还能回到原地。悬停展开 / 收起也走这闸：它们不该进账，更不该进落定 —— 否则刚摊开的球
    // 会在 250ms 后按「贴边就收起」被收回去，指针还压着球就又摊开，收放没完（用户报过）。
    if !dragging() {
        return;
    }

    let changed = {
        let state = app.state::<BallState>();
        let mut guard = state.record.lock().expect("锁中毒");
        // 拖动过程中先不动贴边状态：贴没贴边等松手之后按落点判（见 settle_drop）。
        // 还没有记账时（首次启动、文件被改坏）按窗口现在的位置判 —— 与松手那条同一个判据，
        // 不会凭空把浮着的球当成贴边的（写死一侧就会）。
        let side = match *guard {
            Some(record) => record.side,
            None => dock_of(work, x, size.width as i32),
        };
        let next = Some(BallRecord { x, y, side });
        let changed = *guard != next;
        *guard = next;
        changed
    };
    if changed {
        persist(app);
    }

    let state = app.state::<BallState>();
    state.last_move.store(now_ms(), Ordering::Relaxed);
    if !state.settle_pending.swap(true, Ordering::Relaxed) {
        schedule_settle(app);
    }
}

/// 松手之后落定：**左键松开**、且静默 `DRAG_SETTLE_MS` 没再动过，就判贴没贴边、摆位。
/// **只有拖动才会走到这儿**（见 `sync_from_window` 那条闸）。
///
/// **这一轮要活到真的松手**：巡检线程不能一看到「静默够了」就动手 —— 手还按着的时候
/// 位置归他（见 `dragging`），所以按着就一直等；等真松手了再落定。反过来（只看静默）
/// 会在手里把球摆一道，而且那一轮用掉之后不再补，松手就没着落了。
fn schedule_settle(app: &AppHandle) {
    let handle = app.clone();
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_millis(80));
        // 球已经关了（用户关掉开关）：这一轮收摊，别让 settle_pending 一直挂着
        if handle.get_webview_window(BALL_LABEL).is_none() {
            handle
                .state::<BallState>()
                .settle_pending
                .store(false, Ordering::Relaxed);
            return;
        }
        let state = handle.state::<BallState>();
        if state.moving.load(Ordering::Relaxed) {
            continue; // 正在程序化摆位，等它摆完再说
        }
        let quiet = now_ms().saturating_sub(state.last_move.load(Ordering::Relaxed));
        if !should_settle(dragging(), quiet) {
            continue; // 还在拖（含「按着不动」），或者刚动过
        }
        // **先落旗、再落定**：落定那一下自己也会派发 `Moved`，落旗排在后面就会被它吞掉，
        // 「落定途中又动过」的那一轮就没了着落。先落旗，那条 `Moved` 会自己再起一轮
        state.settle_pending.store(false, Ordering::Relaxed);
        settle_drop(&handle);
        return;
    });
}

/// 松手落定：看窗口现在贴住哪条边，**贴边就收起、浮着就展开**，然后记账 + 摆位。
///
/// 这一步是「收起 / 展开」的第三个入口（前两个是前端推的那两条命令），而且**位置说了算**：
/// 拖到墙边松手 → 收成竖条；从墙边拖出来松手 → 摊回整颗球。前端那条 hover 链只管
/// 「贴边的球鼠标移进来临时展开」，收不收最后还是看它贴没贴边 —— 但**只对拖动生效**：
/// 那条 hover 链自己也会摆位，跟着走一遍就成了「谁也别想摊开」（见 `sync_from_window`）。
///
/// **读位置、判贴边、落地三件事在同一把锁里**（见 `PLACE_LOCK`）：中间被展开 / 收起插一脚，
/// 就会拿「刚才那个位置」去算、拿「现在的尺寸」落地 —— 两个档位对不上，
/// 球最后是一颗挂在收起那一档 x 上的球（屏幕上只剩贴着边的一条），
/// 或者一条落在展开那一档 x 上的竖条。所以落地那一下也**连尺寸一起比对**：
/// 被拆开过的窗口在这里收回来。
fn settle_drop(app: &AppHandle) {
    let Some(window) = app.get_webview_window(BALL_LABEL) else {
        return;
    };
    let (Ok(position), Ok(size)) = (window.outer_position(), window.inner_size()) else {
        return;
    };

    let _guard = place_guard();
    let Some(work) = work_area(&window) else {
        return;
    };
    let side = dock_of(work, position.x, size.width as i32);
    // 贴边收起、浮着展开：这一档由位置定，跟前端推的意图无关。
    // 松手落定一定是在拖动之后，而拖动前卡片已经收回了（见 ball_drag），所以这里只可能是收起或展开。
    let present = if side.is_none() { Present::Open } else { Present::Tucked };
    let scale = window.scale_factor().unwrap_or(1.0);
    let at = place(work, BallRecord { x: position.x, y: position.y, side }, present, scale);
    // 夹过之后的 x / y 才是它真待着的地方
    let record = BallRecord { x: at.x, y: at.y, side };

    // **先记状态再摆位**：摆位会派发 Moved / Resized，事件读的就是这个值（同 set_present）
    {
        let state = app.state::<BallState>();
        state.open.store(present.is_open(), Ordering::Relaxed);
        state.card.store(false, Ordering::Relaxed);
    }
    {
        let state = app.state::<BallState>();
        let mut guard = state.record.lock().expect("锁中毒");
        *guard = Some(record);
    }
    persist(app);

    let torn = at.x != position.x
        || at.y != position.y
        || at.width != size.width as i32
        || at.height != size.height as i32;
    if torn {
        let state = app.state::<BallState>();
        state.moving.store(true, Ordering::Relaxed);
        let _ = place_locked(&window, record, present);
        state.moving.store(false, Ordering::Relaxed);
    }
}

/// 按住球的时候由我们自己搬窗口。**返回最后一帧摆到的位置**（一次都没搬就是 `None`）。
///
/// 原先交给系统（页面上的 `data-tauri-drag-region` → Windows 的模态移动循环），可这颗球是
/// 「透明 + 不抢焦点（`focused(false)`）+ 置顶」的一扇小窗，那条循环对它**只画一个矩形轮廓、
/// 不搬里面的内容**（用户报的「拖动的时候球不走，只有一个矩形边框在走」）。所以改成自己搬：
/// 按下那一刻记下「光标在窗口里的偏移」，之后按光标位置一帧一帧地摆，松开左键收工。
/// 位置仍然一条都不经前端 —— 前端只喊一声「按下了」（见 `ball_drag`）。
///
/// 光标读的是系统坐标，所以窗口跟着走的时候指针一直压在同一个相对位置；拖到屏幕边被夹住
/// 之后指针会跑到窗口外面，这一轮照样继续 —— 判据是左键（`dragging`），不是指针在不在窗口里。
fn drag_loop(window: &WebviewWindow) -> Option<(i32, i32)> {
    let start = screen::cursor_point()?;
    let at = window.outer_position().ok()?;
    // 偏移只跟窗口有关：窗口还没动过，所以这个偏移跟按下那一刻是同一个
    let offset = (start.0 - at.x, start.1 - at.y);
    let mut last: Option<(i32, i32)> = None;

    while dragging() {
        let Some(cursor) = screen::cursor_point() else {
            break;
        };
        if last.is_none() {
            // 起手那几像素不算拖动：双击唤主界面、手抖，都不该把球挪走
            if (cursor.0 - start.0).abs() < DRAG_SLOP && (cursor.1 - start.1).abs() < DRAG_SLOP {
                std::thread::sleep(Duration::from_millis(DRAG_TICK_MS));
                continue;
            }
        }
        let (Ok(size), Some(work)) = (window.inner_size(), work_area(window)) else {
            break;
        };
        let (x, y) = drag_target(work, size.width as i32, size.height as i32, offset, cursor);
        let _ = window.set_position(PhysicalPosition::new(x, y));
        last = Some((x, y));
        std::thread::sleep(Duration::from_millis(DRAG_TICK_MS));
    }

    last
}

/// 等窗口从卡片那一档缩回整颗球（最多 200ms）。
///
/// `set_size` / `set_position` 是排队下发的：刚下发完就读 `outer_position`，读到的还是卡片那一档 ——
/// `ball_drag` 拿它算「光标在窗口里的偏移」，一按下去球就会跳一下。
fn wait_for_open(window: &WebviewWindow) {
    let scale = window.scale_factor().unwrap_or(1.0);
    let target = (OPEN_D * scale).round() as u32;
    let deadline = now_ms() + 200;
    while now_ms() < deadline {
        let Ok(size) = window.inner_size() else {
            break;
        };
        if size.width == target && size.height == target {
            break;
        }
        std::thread::sleep(Duration::from_millis(4));
    }
}

fn create_window(app: &AppHandle, record: BallRecord) -> Result<(), String> {
    let window = WebviewWindowBuilder::new(app, BALL_LABEL, WebviewUrl::App("ball.html".into()))
        .decorations(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .shadow(false)
        .resizable(false)
        // 透明度要靠它：WebView2 的窗口底色默认不透明（见 pin.rs 的同一条说明）
        .transparent(true)
        .visible(false)
        // 展开是靠鼠标悬停触发的，抢焦点会让底下正在打字的窗口断掉
        .focused(false)
        .title("网速球")
        .build()
        .map_err(|err| format!("开悬浮球窗口失败：{err}"))?;

    // DPI 变化与别处的摆位都靠这两个事件把几何读回来（拖动是 `drag_loop` 在搬，前端不碰）
    let handle = app.clone();
    window.on_window_event(move |event| match event {
        tauri::WindowEvent::Moved(_) | tauri::WindowEvent::Resized(_) => sync_from_window(&handle),
        _ => {}
    });

    // 开出来是什么形状看记账落在哪儿：贴边的（含首次出现）是那条竖条，浮着的是整颗球
    let present = if record.side.is_none() { Present::Open } else { Present::Tucked };
    {
        let state = app.state::<BallState>();
        state.open.store(present.is_open(), Ordering::Relaxed);
        state.card.store(false, Ordering::Relaxed);
    }
    let at = apply_placement(&window, record, present)?;
    // 排行的采集跟球一起开。应用以管理员运行（清单 requireAdministrator），
    // 所以内核网络提供者能开；开发态 / 便携 exe 不是管理员时这条会报 need-privilege。
    crate::net_proc::start();
    // 还没有账（首次开启、文件被改坏）就把这次摆位落成第一笔：球出现的那一刻 ball.json 就该有。
    // 记账不再由 Moved / Resized 事件代笔（见 sync_from_window 那道闸），这里是唯一的「没账变有账」
    let seeded = {
        let state = app.state::<BallState>();
        let mut guard = state.record.lock().expect("锁中毒");
        if guard.is_none() {
            *guard = Some(BallRecord {
                x: at.x,
                y: at.y,
                side: record.side,
            });
            true
        } else {
            false
        }
    };
    if seeded {
        persist(app);
    }
    window
        .show()
        .map_err(|err| format!("显示悬浮球失败：{err}"))?;
    Ok(())
}

/// 开 / 关悬浮球。**值由渲染层推**：Rust 不去数据文件里读设置（见 register_hotkeys 的说明 ——
/// 盘上那份在「刚加的字段还没写回盘」那一段是空的）。
pub fn apply(app: &AppHandle, visible: bool) -> Result<(), String> {
    if !visible {
        if let Some(window) = app.get_webview_window(BALL_LABEL) {
            let _ = window.close();
        }
        {
            let state = app.state::<BallState>();
            state.open.store(false, Ordering::Relaxed);
            state.card.store(false, Ordering::Relaxed);
        }
        crate::net_proc::stop();
        return Ok(());
    }

    if app.get_webview_window(BALL_LABEL).is_some() {
        return Ok(());
    }

    create_window(app, record_of(app))
}

fn context_of(app: &AppHandle) -> BallContext {
    let record = record_of(app);
    let anchor = app
        .get_webview_window(BALL_LABEL)
        .and_then(|window| {
            let work = work_area(&window)?;
            Some(anchor_of(work, record, window.scale_factor().unwrap_or(1.0)))
        })
        .unwrap_or(BallAnchor::Left);
    let state = app.state::<BallState>();
    BallContext {
        side: record.side,
        y: record.y,
        open: state.open.load(Ordering::Relaxed),
        card: state.card.load(Ordering::Relaxed),
        anchor,
    }
}

/// 收起 / 展开 / 卡片。意图（鼠标进出 + 防抖）在渲染层，窗口尺寸与位置在这里。
///
/// **浮着的球不收**：收起是「贴边」的形态 —— 屏幕中间摆着的一条 6×48 竖条既不像东西、
/// 也没地方可贴。所以这一档直接回绝，把现在的状态原样返回，前端照它对齐就行
/// （它那边拿到 `open: true` 也就不会再推了）。贴边的球照旧收放。
///
/// **卡片态以整颗球的位置为锚**（见 `place`）：球原地不动，卡片往屏内展开。
pub fn set_present(app: &AppHandle, present: Present) -> Result<BallContext, String> {
    let window = app
        .get_webview_window(BALL_LABEL)
        .ok_or("悬浮球没开着")?;
    let record = record_of(app);
    if present == Present::Tucked && record.side.is_none() {
        return Ok(context_of(app));
    }
    // **先记状态再摆位**：摆位会派发 Moved / Resized，事件处理读的就是这个值 ——
    // 反过来的话那两条事件读到的还是旧状态，会按旧状态把位置改回去（见 BallState::moving）
    {
        let state = app.state::<BallState>();
        state.open.store(present.is_open(), Ordering::Relaxed);
        state.card.store(present.is_card(), Ordering::Relaxed);
    }
    apply_placement(&window, record, present)?;
    Ok(context_of(app))
}

// ---------- 命令 ----------

/// 开关悬浮球（角色同 capture_prewarm：设置改了就推一次）
///
/// 标 `(async)` 不是因为它慢，而是**建 webview 窗口不能跑在主线程上**：
/// IPC 命令默认在主线程执行，而 `WebviewWindowBuilder::build()` 要等主线程去泵消息 ——
/// 在主线程里等主线程就是死锁（现象是这条通道永远不返回、窗口停在 about:blank）。
/// capture_prewarm / pin_create 两条建窗口的命令同此。
#[tauri::command(async)]
pub fn ball_apply(app: AppHandle, visible: bool) -> Result<(), String> {
    apply(&app, visible)
}

/// 球窗口问自己现在贴哪一侧、收起 / 展开 / 卡片
#[tauri::command]
pub fn ball_context(app: AppHandle) -> BallContext {
    context_of(&app)
}

/// 收起 / 展开 / 卡片（改窗口尺寸与位置，同样走工作线程，别占主线程）
#[tauri::command(async)]
pub fn ball_present(app: AppHandle, present: Present) -> Result<BallContext, String> {
    set_present(&app, present)
}

/// 把主界面唤出来（双击球）。球是常驻的，主窗口可能收在托盘里、也可能被别的程序压住，
/// 所以走托盘左键那套判定（见 main.rs 的 show_main_window）。
#[tauri::command(async)]
pub fn ball_open_main(app: AppHandle) {
    crate::show_main_window(&app);
}

/// 按住球开始拖（前端在 `pointerdown` 里喊一声，见 BallApp.vue）。
///
/// **跑到松手才返回**：前端 `await` 它就知道「搬完了、落定也做完了」，回包里直接拿到最终
/// 那一档（贴边收起 / 浮着摊开），不用等着 resize 事件再猜。
/// 没真的挪动（只是一次点击 / 双击）时**不落定**：展开着的贴边球被点一下不该顺势收回去
/// —— 那会把双击的第二下甩到球外面去。
#[tauri::command(async)]
pub fn ball_drag(app: AppHandle) -> Result<BallContext, String> {
    let window = app
        .get_webview_window(BALL_LABEL)
        .ok_or("悬浮球没开着")?;
    // 卡片开着时按下的是球：先把卡片收回整颗球再拖 —— 拖的是一颗球，不是一整张卡片。
    // `set_present` 的 `set_size` / `set_position` 是排队下发的，等窗口真的缩回去再读位置，
    // 否则 `drag_loop` 会拿卡片那一档的左上角去算偏移，一按下去球就跳一下。
    if app.state::<BallState>().card.load(Ordering::Relaxed) {
        set_present(&app, Present::Open)?;
        wait_for_open(&window);
    }
    let Some(last) = drag_loop(&window) else {
        return Ok(context_of(&app));
    };
    // 最后一笔 `set_position` 是排队下发的：等它真落到窗口上再判贴边，
    // 不然会拿上一帧的位置去决定「收不收起」（最多等 200ms，窗口关了就直接往下走）
    let deadline = now_ms() + 200;
    while now_ms() < deadline {
        match window.outer_position() {
            Ok(at) if (at.x, at.y) == last => break,
            _ => std::thread::sleep(Duration::from_millis(4)),
        }
    }
    settle_drop(&app);
    Ok(context_of(&app))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen() -> WorkArea {
        WorkArea {
            left: 0,
            top: 0,
            right: 1920,
            // 任务栏 40px：工作区下沿是 1040
            bottom: 1040,
        }
    }

    /// 贴着某条边的记账（x 不算数，由那条边算出来）
    fn docked(side: BallSide, y: i32) -> BallRecord {
        BallRecord {
            x: 0,
            y,
            side: Some(side),
        }
    }

    /// 浮在桌面上的记账
    fn floating(x: i32, y: i32) -> BallRecord {
        BallRecord { x, y, side: None }
    }

    #[test]
    fn 贴右边的_x_是工作区右沿减去球宽() {
        let at = place(screen(), docked(BallSide::Right, 300), Present::Open, 1.0);
        assert_eq!(at.width, 76);
        // 不留缝：窗口右沿就是屏幕右沿
        assert_eq!(at.x, 1920 - 76);
        assert_eq!(at.y, 300);
    }

    #[test]
    fn 贴左边的_x_就是工作区左沿() {
        let at = place(screen(), docked(BallSide::Left, 300), Present::Open, 1.0);
        assert_eq!(at.x, 0);
    }

    #[test]
    fn 收起态就是那条竖条本身() {
        let at = place(screen(), docked(BallSide::Right, 300), Present::Tucked, 1.0);
        assert_eq!((at.width, at.height), (6, 48));
        assert_eq!(at.x + at.width, 1920);
    }

    #[test]
    fn 浮着的球就摆在记账里那个位置() {
        let at = place(screen(), floating(880, 300), Present::Open, 1.0);
        assert_eq!((at.x, at.y), (880, 300));
        assert_eq!((at.width, at.height), (76, 76));
    }

    #[test]
    fn 浮着的球拖出屏幕会被夹回来() {
        // 左沿拖出屏幕左沿
        assert_eq!(place(screen(), floating(-400, 300), Present::Open, 1.0).x, 0);
        // 右沿拖出屏幕右沿
        assert_eq!(place(screen(), floating(1900, 300), Present::Open, 1.0).x, 1920 - 76);
    }

    #[test]
    fn 纵向夹在工作区里() {
        // 往上拖出屏幕
        assert_eq!(place(screen(), docked(BallSide::Right, -500), Present::Open, 1.0).y, 0);
        // 往下拖到任务栏底下
        assert_eq!(place(screen(), docked(BallSide::Right, 5000), Present::Open, 1.0).y, 1040 - 76);
        // 收起态更矮，能压得更低
        assert_eq!(place(screen(), docked(BallSide::Right, 5000), Present::Tucked, 1.0).y, 1040 - 48);
        // 浮着的也一样夹
        assert_eq!(place(screen(), floating(300, 5000), Present::Open, 1.0).y, 1040 - 76);
    }

    #[test]
    fn 工作区比球还小时不会算出负的_y() {
        let tiny = WorkArea {
            left: 0,
            top: 0,
            right: 200,
            bottom: 40,
        };
        let at = place(tiny, docked(BallSide::Right, 0), Present::Open, 1.0);
        assert_eq!(at.y, 0);
    }

    #[test]
    fn 缩放屏上按物理像素摆() {
        // 150% 缩放：球是 114 物理像素宽，x 要按 114 算，不能按 76
        let at = place(screen(), docked(BallSide::Right, 300), Present::Open, 1.5);
        assert_eq!(at.width, 114);
        assert_eq!(at.height, 114);
        assert_eq!(at.x, 1920 - 114);
        // 浮着的位置本来就是物理像素：原样摆，不跟着缩放走
        assert_eq!(place(screen(), floating(300, 300), Present::Open, 1.5).x, 300);
    }

    #[test]
    fn 多屏的工作区原点是负的也算得对() {
        // 左边那块屏：工作区从 -1920 开始
        let left_screen = WorkArea {
            left: -1920,
            top: 0,
            right: 0,
            bottom: 1040,
        };
        let at = place(left_screen, docked(BallSide::Left, 100), Present::Open, 1.0);
        assert_eq!(at.x, -1920);
        let at = place(left_screen, docked(BallSide::Right, 100), Present::Open, 1.0);
        assert_eq!(at.x + at.width, 0);
        // 浮在左边那块屏上的球也按负坐标摆
        assert_eq!(place(left_screen, floating(-1500, 100), Present::Open, 1.0).x, -1500);
    }

    #[test]
    fn 贴右边的卡片把球留在右边并往屏内展开() {
        let at = place(screen(), docked(BallSide::Right, 300), Present::Card, 1.0);
        assert_eq!((at.width, at.height), (232, 300));
        // 卡片右沿贴住屏幕右边
        assert_eq!(at.x + at.width, 1920);
        // 球贴在窗口右上角（卡片从球下面 8px 开始，不叠在球底下）
        assert_eq!(at.x + at.width - 76, 1920 - 76);
        assert_eq!(at.y, 300);
    }

    #[test]
    fn 贴左边的卡片不许伸出屏幕() {
        // 卡片贴左沿；球在窗口左上角
        let at = place(screen(), docked(BallSide::Left, 300), Present::Card, 1.0);
        assert_eq!(at.x, 0);
        assert_eq!(at.width, 232);
        assert_eq!(at.y, 300);
    }

    #[test]
    fn 卡片靠下时整张往上收() {
        // 工作区底是 1040、窗口高 300：y 顶到 740，球跟着从 964 上移到 740（卡片在球下面）
        let at = place(screen(), docked(BallSide::Right, 1000), Present::Card, 1.0);
        assert_eq!(at.y, 740);
    }

    #[test]
    fn 浮着的球按屏幕中线选卡片方向() {
        // 球中心在中线左边 → 球靠窗口左边、卡片往右长
        assert_eq!(anchor_of(screen(), floating(300, 300), 1.0), BallAnchor::Left);
        let at = place(screen(), floating(300, 300), Present::Card, 1.0);
        assert_eq!(at.x, 300);

        // 球中心在中线右边 → 球靠窗口右边、卡片往左长
        assert_eq!(anchor_of(screen(), floating(1600, 300), 1.0), BallAnchor::Right);
        let at = place(screen(), floating(1600, 300), Present::Card, 1.0);
        assert_eq!(at.x + at.width, 1600 + 76);
    }

    #[test]
    fn 卡片在缩放屏上按物理像素摆() {
        let at = place(screen(), docked(BallSide::Right, 300), Present::Card, 1.5);
        assert_eq!((at.width, at.height), (348, 450));
        assert_eq!(at.x + at.width, 1920);
        // 记账里的 y 是物理像素：球贴着窗口上沿，窗口也从球的位置往下铺
        assert_eq!(at.y, 300);
    }

    #[test]
    fn 撞到左右边才算贴边() {
        let work = screen();
        // 撞左沿（拖动中横向被夹住就是这一档）
        assert_eq!(dock_of(work, 0, 76), Some(BallSide::Left));
        assert_eq!(dock_of(work, -30, 76), Some(BallSide::Left));
        // 撞右沿
        assert_eq!(dock_of(work, 1920 - 76, 76), Some(BallSide::Right));
        assert_eq!(dock_of(work, 1900, 76), Some(BallSide::Right));
        // 只差一个像素也不吸：球就停在那儿，不收
        assert_eq!(dock_of(work, 1, 76), None);
        assert_eq!(dock_of(work, 1920 - 77, 76), None);
        // 屏幕中间
        assert_eq!(dock_of(work, 880, 76), None);
    }

    #[test]
    fn 负原点的多屏也按各自的边算() {
        let work = WorkArea {
            left: -1920,
            top: 0,
            right: 0,
            bottom: 1040,
        };
        assert_eq!(dock_of(work, -1920, 76), Some(BallSide::Left));
        assert_eq!(dock_of(work, -76, 76), Some(BallSide::Right));
        assert_eq!(dock_of(work, -1000, 76), None);
    }

    #[test]
    fn 拖动中光标在哪球就跟到哪() {
        // 按下时光标落在球的 (10, 20)：之后光标往右下走，窗口整颗跟着平移
        assert_eq!(drag_target(screen(), 76, 76, (10, 20), (300, 400)), (290, 380));
    }

    #[test]
    fn 拖动中拖出屏幕会被夹回工作区() {
        // 出左沿 / 出右沿
        assert_eq!(drag_target(screen(), 76, 76, (10, 20), (-500, 400)), (0, 380));
        assert_eq!(
            drag_target(screen(), 76, 76, (10, 20), (5000, 400)),
            (1920 - 76, 380)
        );
        // 下沿不压任务栏（工作区到 1040）
        assert_eq!(drag_target(screen(), 76, 76, (10, 20), (300, 5000)).1, 1040 - 76);
        // 收起态更窄更矮，能压得更靠边、更靠下
        assert_eq!(
            drag_target(screen(), 6, 48, (1, 10), (5000, 5000)),
            (1920 - 6, 1040 - 48)
        );
    }

    #[test]
    fn 拖到另一块屏按那块屏的工作区夹() {
        let left_screen = WorkArea {
            left: -1920,
            top: 0,
            right: 0,
            bottom: 1040,
        };
        assert_eq!(
            drag_target(left_screen, 76, 76, (10, 20), (-1500, 300)),
            (-1510, 280)
        );
        assert_eq!(
            drag_target(left_screen, 76, 76, (10, 20), (-3000, 300)),
            (-1920, 280)
        );
    }

    #[test]
    fn 收拾起来的竖条撞到边也算贴边() {
        // 收起态宽 6：右沿贴着屏幕右边
        assert_eq!(dock_of(screen(), 1920 - 6, 6), Some(BallSide::Right));
        // 离右边还有一截
        assert_eq!(dock_of(screen(), 1920 - 20, 6), None);
    }

    #[test]
    fn 手还按着就不算松手() {
        // 拖着停住想一下（静默早就够了）也不许落定 —— 位置归手，别在手里把球摆一道
        assert!(!should_settle(true, 0));
        assert!(!should_settle(true, DRAG_SETTLE_MS));
        assert!(!should_settle(true, 60_000));
    }

    #[test]
    fn 松开手还要等静默够了才落定() {
        assert!(!should_settle(false, DRAG_SETTLE_MS - 1));
        assert!(should_settle(false, DRAG_SETTLE_MS));
        // 真松手那一下不产生 Moved：静默只看「最后一次动」，所以松手后等着就是了
        assert!(should_settle(false, 60_000));
    }

    #[test]
    fn 记账_json_往返() {
        let record = floating(880, -120);
        let text = serde_json::to_string(&record).unwrap();
        assert!(text.contains("\"side\":null"));
        let back: BallRecord = serde_json::from_str(&text).unwrap();
        assert_eq!(back, record);

        let record = docked(BallSide::Left, 300);
        let text = serde_json::to_string(&record).unwrap();
        assert!(text.contains("\"side\":\"left\""));
        let back: BallRecord = serde_json::from_str(&text).unwrap();
        assert_eq!(back, record);
    }

    #[test]
    fn 认不出的记账当没记过() {
        // 老版本 / 手改坏的文件：不能把启动带崩，回落成 None 由 default_record 兜
        let record: Option<BallRecord> = serde_json::from_value(Value::Null).unwrap_or(None);
        assert!(record.is_none());
        let record: Option<BallRecord> = serde_json::from_value(
            serde_json::json!({ "side": "up", "x": 0, "y": 3 }),
        )
        .unwrap_or(None);
        assert!(record.is_none());
        // 只记「贴哪侧 + y」的那一版（没有 x）：认不出来，重新落一个默认位置
        let record: Option<BallRecord> =
            serde_json::from_value(serde_json::json!({ "side": "left", "y": 3 })).unwrap_or(None);
        assert!(record.is_none());
    }
}
