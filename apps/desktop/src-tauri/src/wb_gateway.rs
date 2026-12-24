//! 网关的生命周期与状态。
//!
//! 一处拥有、多处借用：账号列表与监听句柄都在 [`Inner`] 里，路由处理函数通过
//! `Arc<Mutex<Inner>>` 借用。**没有模块级全局变量** —— 原项目那套 `POOL` / `SCHEDULER`
//! 让"这块状态到底被谁改"变成一件要靠读全仓库才能回答的事。
//!
//! 前端只通过本文件的几个函数与命令交互；开关、端口、状态全在这里收口。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use crate::common::now_secs;
use crate::relay_core;
use crate::wb_account::{self, Account};
use crate::wb_api_auth::{self, LoginStart, PollOutcome};
use crate::wb_credits::Credits;
use crate::wb_server::{self, Server};

/// 配置、密钥与状态 / 接入信息的形状在 `relay_core`（两套网关同一份）；这里只绑路径与端口。
pub use crate::relay_core::{Access, Status};

// 任务福利拆到子模块；pub use 让 main.rs 的命令注册路径（wb_gateway::wb_gateway_*）不变。
// 子模块通过 super:: 借用 Gateway / Inner / 共享类型，无需放宽可见性。
#[path = "wb_gateway_perks.rs"]
mod wb_gateway_perks;
pub use wb_gateway_perks::*;

pub fn load_config() -> relay_core::Config {
    relay_core::load_config(crate::paths::gateway_settings_file(), DEFAULT_PORT)
}

pub fn save_config(config: &relay_core::Config) -> Result<(), String> {
    relay_core::save_config(crate::paths::gateway_settings_file(), config)
}

/// 一段随机密钥。`wbg-` 前缀只是让它在配置里认得出来。
pub fn new_key() -> String {
    relay_core::new_key()
}


/// 福利自动跑的开关与「每个号上次跑过的本地自然日」。
///
/// 单独一份文件（`perks-auto.json`），不与 `settings.json` 混在一起：开关是用户配置，
/// 日期标记是运行状态，而且自动跑可能持续几分钟，别和端口 / 密钥的写入互相覆盖。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PerksAuto {
    /// 用户显式打开的开关；关着时不做任何自动请求
    pub enabled: bool,
    /// uid → `YYYY-MM-DD`：白天轮（签到 + 一键做任务）
    pub daily: HashMap<String, String>,
    /// uid → `YYYY-MM-DD`：夜间轮（只跑夜猫子）
    pub night: HashMap<String, String>,
    /// uid → Unix 秒：上次检查猫猫是否归来可领。独立于每日闸门，按 30 分钟节流
    pub travel_checked_at: HashMap<String, i64>,
}

/// 猫猫领奖轮的节流间隔：30 分钟。猫猫要数小时才归来，太密只是白打上游。
const TRAVEL_CHECK_GAP_SECS: i64 = 30 * 60;

/// 这个号的猫猫是否到了该检查领奖的时候。没查过 / 距上次超过间隔才查。
fn travel_due(marks: &HashMap<String, i64>, uid: &str, now: i64) -> bool {
    marks
        .get(uid)
        .is_none_or(|last| now - last >= TRAVEL_CHECK_GAP_SECS)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PerksAutoConfig {
    pub enabled: bool,
}

/// 一轮自动跑的结果。`ran` 为 false 表示当前没有该跑的事（已跑过 / 不在窗口）。
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PerksAutoRun {
    pub ran: bool,
    pub accounts: usize,
    /// 签到成功（含「今天已签到」）的账号数
    pub checkin: usize,
    /// 本轮新增积分
    pub credit_added: i64,
    /// 夜间轮推进的账号数
    pub night: usize,
    /// 独立领奖轮领到猫猫旅行奖的账号数
    pub travel_claimed: usize,
    /// 这一轮里没成功的动作数（签到 / 任务 / 夜猫子 / 续期）
    pub failed: usize,
    /// 给用户的一句话；空串表示无事发生
    pub message: String,
}

/// 默认端口。避开原项目的 8788（用户可能两个都装）。
pub const DEFAULT_PORT: u16 = 17878;

/// 网关的可变状态。
#[derive(Default)]
struct Inner {
    server: Option<Server>,
    /// 从磁盘载入的账号。第一次用到时载入，之后由命令与对话路径共同维护
    accounts: Vec<Account>,
    loaded: bool,
    /// 进行中的登录：state → 发起时刻。十分钟不用就回收
    logins: HashMap<String, LoginSession>,
    /// 本代理自己的访问密钥
    api_key: String,
}

struct LoginSession {
    created: i64,
}

/// Tauri managed state。Clone 只是为了把它交给监听线程，成本是一次 `Arc` 克隆。
#[derive(Default, Clone)]
pub struct Gateway {
    inner: Arc<Mutex<Inner>>,
}

impl Gateway {
    /// 启动监听。已经在跑就直接返回当前端口（幂等）。
    pub fn start(&self, port: u16) -> Result<u16, String> {
        let mut inner = self.lock()?;
        if let Some(server) = inner.server.as_ref() {
            return Ok(server.port());
        }
        inner.ensure_loaded();
        inner.api_key = ensure_key()?;

        // 处理函数要一个 'static 的东西，所以把共享状态克隆进去，而不是借用 self
        let shared = Arc::clone(&self.inner);
        let handler: wb_server::Handler = relay_core::handler(move |request: &wb_server::Request| {
            // **网络在锁外**：上游首帧最长要等到读超时（300s），锁着它的话界面所有
            // async 命令都堵在同一个锁上，工作线程耗尽时整个应用一起「卡死」。
            // 锁内只取快照、只合回续期与额度标记（与查余额同一条规矩）。
            let (mut accounts, key) = {
                let inner = relay_core::lock_or_recover(&shared);
                (inner.accounts.clone(), inner.api_key.clone())
            };
            let response = crate::wb_router::route(request, &mut accounts, &key);
            {
                let mut inner = relay_core::lock_or_recover(&shared);
                merge_request_state(&mut inner, &accounts);
            }
            response
        });

        relay_core::start(&mut inner.server, port, handler)
    }

    /// 停止监听。没在跑就什么都不做。
    pub fn stop(&self) -> Result<(), String> {
        let mut inner = self.lock()?;
        relay_core::stop(&mut inner.server);
        Ok(())
    }

    /// 当前状态。界面拿它渲染开关与地址。
    pub fn status(&self) -> Result<Status, String> {
        let mut inner = self.lock()?;
        inner.ensure_loaded();
        let ready = inner.accounts.iter().filter(|item| item.is_ready()).count();
        let config = load_config();
        Ok(Status {
            running: inner.server.is_some(),
            port: relay_core::running_port(&inner.server, config.port),
            base_url: relay_core::base_url(&inner.server),
            accounts: inner.accounts.len(),
            ready,
            auto_start: config.auto_start,
        })
    }

    /// 账号快照（不含 token —— 界面不需要，也不该拿得到）。
    pub fn accounts(&self) -> Result<Vec<AccountView>, String> {
        let mut inner = self.lock()?;
        inner.ensure_loaded();
        Ok(inner
            .accounts
            .iter()
            .map(view_of)
            .collect())
    }

    /// 导出全部账号的完整凭据（含明文 token）。
    ///
    /// **这是账号视图之外唯一回读 token 的通道**：只由用户显式点「导出」触发，
    /// 结果直接交给渲染层供复制，不进任何列表 / 同步仓库。
    pub fn export_accounts(&self) -> Result<String, String> {
        let mut inner = self.lock()?;
        inner.ensure_loaded();
        wb_account::export_accounts(&inner.accounts)
    }

    /// 导入一批账号：`overwrite` 决定同 uid 是覆盖本机那份还是跳过。
    ///
    /// 先全部解析、再逐个落盘，写成功之后才改内存；任一文件写失败就带着 uid 返回，
    /// 内存保持原样（已写成的文件下次 reload 会被读回来）。
    pub fn import_accounts(
        &self,
        imported: Vec<Account>,
        overwrite: bool,
    ) -> Result<ImportResult, String> {
        let dir = crate::paths::gateway_accounts_dir();
        let mut inner = self.lock()?;
        inner.ensure_loaded();
        let (plan, result) = plan_import(&inner.accounts, imported, overwrite);
        for account in &plan {
            account.save(&dir)?;
        }
        for account in plan {
            match inner.accounts.iter().position(|item| item.uid == account.uid) {
                Some(index) => inner.accounts[index] = account,
                None => inner.accounts.push(account),
            }
        }
        // 与 `load_all` 同一口径：重启前后账号池顺序一致
        inner.accounts.sort_by_key(|account| account.added_at);
        Ok(result)
    }

    /// 重新从磁盘载入账号（登录完成、导入之后调用）。
    pub fn reload(&self) -> Result<(), String> {
        let mut inner = self.lock()?;
        inner.accounts = wb_account::load_all(&crate::paths::gateway_accounts_dir());
        inner.loaded = true;
        Ok(())
    }

    /// 接入信息：地址、密钥、模型清单。界面直接展示这一块。
    pub fn access(&self) -> Result<Access, String> {
        let mut inner = self.lock()?;
        let config = load_config();
        if inner.api_key.is_empty() {
            inner.api_key = ensure_key()?;
        }
        Ok(Access {
            base_url: wb_server::api_base(relay_core::running_port(&inner.server, config.port)),
            api_key: inner.api_key.clone(),
            models: model_views().into_iter().map(|item| item.id).collect(),
        })
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Inner>, String> {
        self.inner
            .lock()
            .map_err(|_| "网关状态被上一次失败污染了，重启应用即可".to_string())
    }
}

/// 读 TBuddy 自己的密钥；没有就生成并落盘。
fn ensure_key() -> Result<String, String> {
    relay_core::ensure_key(crate::paths::gateway_settings_file(), DEFAULT_PORT)
}

impl Inner {
    /// 换掉或加入一个账号（登录完成后调用）。
    fn upsert(&mut self, account: Account) {
        match self.accounts.iter_mut().find(|item| item.uid == account.uid) {
            Some(existing) => *existing = account,
            None => self.accounts.push(account),
        }
        self.loaded = true;
    }

    /// 回收过期的登录会话。
    fn prune_logins(&mut self) {
        let now = now_secs();
        self.logins
            .retain(|_, session| now - session.created <= relay_core::LOGIN_TTL_SECS);
    }

    fn ensure_loaded(&mut self) {
        if self.loaded {
            return;
        }
        self.accounts = wb_account::load_all(&crate::paths::gateway_accounts_dir());
        self.loaded = true;
    }
}

/// 把请求在锁外跑完之后的改动合回共享状态。
///
/// **只合请求真会改的字段**（续期三件套、额度标记）：整份覆盖会把用户同时做的
/// 优先级 / 备注 / 删除冲掉。请求期间被删掉的号不再复活。
fn merge_request_state(inner: &mut Inner, accounts: &[Account]) {
    for account in accounts {
        let Some(slot) = inner.accounts.iter_mut().find(|item| item.uid == account.uid) else {
            continue;
        };
        slot.access_token = account.access_token.clone();
        slot.refresh_token = account.refresh_token.clone();
        slot.expires_at = account.expires_at;
        slot.token_expired = account.token_expired;
        slot.quota_exhausted_at = account.quota_exhausted_at;
        slot.quota_resets_at = account.quota_resets_at;
        slot.quota_models = account.quota_models.clone();
        slot.auth_failed = account.auth_failed;
    }
}

/// 上游回 401 后打标并落盘。只动 `auth_failed`（必要时带上刚续好的 token），
/// 不动 `enabled` 与用户偏好。
fn mark_auth_failed(
    state: &tauri::State<'_, Gateway>,
    uid: &str,
    renewed: bool,
    snapshot: &Account,
) -> Result<(), String> {
    let mut inner = state.lock()?;
    if let Some(slot) = inner.accounts.iter_mut().find(|item| item.uid == uid) {
        slot.mark_auth_failed();
        if renewed {
            slot.access_token = snapshot.access_token.clone();
            slot.refresh_token = snapshot.refresh_token.clone();
            slot.expires_at = snapshot.expires_at;
            slot.domain = snapshot.domain.clone();
            slot.enterprise_id = snapshot.enterprise_id.clone();
            slot.token_expired = snapshot.token_expired;
        }
        slot.save(&crate::paths::gateway_accounts_dir())?;
    }
    Ok(())
}


/// 清单里的一行模型：id 加上价表查出来的单价（每百万 token，人民币）。
///
/// 单价**在这一层算**：价表是按前缀匹配的（`glm-5.2` 要能命中客户端传来的 `glm-5.2-0930`），
/// 那套规则只该有 `wb_pricing` 一份。界面拿到 `None` 就显示「未定价」，不自己猜一个 0。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelView {
    pub id: String,
    /// 上游给的名字。缓存里没有（种子清单那几条）就是空串
    pub name: String,
    /// 消费倍率原文（`0.29x`）。只用于显示，不参与计价
    pub rate: String,
    pub context: i64,
    pub max_output: i64,
    pub supports_vision: bool,
    pub supports_tools: bool,
    pub supports_reasoning: bool,
    pub efforts: Vec<String>,
    pub default_effort: String,
    pub input_cny: Option<f64>,
    pub output_cny: Option<f64>,
}

impl ModelView {
    fn of(entry: &crate::wb_models::ModelEntry) -> Self {
        let price = crate::wb_pricing::price_of(&entry.id);
        Self {
            id: entry.id.clone(),
            name: entry.name.clone(),
            rate: entry.rate.clone(),
            context: entry.context,
            max_output: entry.max_output,
            supports_vision: entry.supports_vision,
            supports_tools: entry.supports_tools,
            supports_reasoning: entry.supports_reasoning,
            efforts: entry.efforts.clone(),
            default_effort: entry.default_effort.clone(),
            input_cny: price.map(|p| p.input_cny),
            output_cny: price.map(|p| p.output_cny),
        }
    }

}

/// 网关能转发的模型，带单价。读的是 `models.json` —— 用户点「重新获取」时拉下来的那一份。
///
/// **没拉过就是空表**：种子那四条只是 `/v1/models` 首启时的兜底（见 `wb_relay::models`），
/// 不该当成真实目录摆进界面。界面见到空表会显示「点右上角重新获取」。
pub fn model_views() -> Vec<ModelView> {
    crate::wb_models::cached().iter().map(ModelView::of).collect()
}


/// 给界面的账号行。**不含 token**。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountView {
    pub uid: String,
    pub label: String,
    pub product: String,
    pub enterprise: bool,
    pub enabled: bool,
    pub ready: bool,
    pub needs_refresh: bool,
    /// 上游回 401 打过标：不参与自动选号，显式刷新续期成功后自动恢复
    pub auth_failed: bool,
    /// 选号优先级（账号文件里的 `weight`，数大的先用）
    pub priority: u8,
    /// 额度标记是否还在生效（生效时这个号不会被选中）
    pub quota_exhausted: bool,
    /// 额度预计恢复的时刻（Unix 秒）。没标记是 `None`
    pub quota_resets_at: Option<i64>,
    /// 按模型记的额度用完标记（上游 code 6004）：只挡列表里这些模型
    pub model_quotas: Vec<ModelQuotaView>,
    pub note: String,
}

/// 账号行上的一个「这个模型额度用完」标记。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelQuotaView {
    pub model: String,
    /// 预计恢复的时刻（Unix 秒）
    pub resets_at: i64,
}

// ---------- 登录 ----------

/// 发起登录。返回授权链接，界面拿去开浏览器，state 留在内存里等轮询。
#[tauri::command(async)]
pub fn wb_gateway_login_start(
    state: tauri::State<'_, Gateway>,
) -> Result<LoginStart, String> {
    let start = wb_api_auth::start_login()?;
    let mut inner = state.lock()?;
    inner.prune_logins();
    inner.logins.insert(
        start.state.clone(),
        LoginSession {
            created: now_secs(),
        },
    );
    Ok(start)
}

/// 轮询登录。用户没点完时回 `{done:false}` —— 这不是错误。
#[tauri::command(async)]
pub fn wb_gateway_login_poll(
    state: tauri::State<'_, Gateway>,
    login_state: String,
) -> Result<LoginPoll, String> {
    {
        // 每次轮询都按 LOGIN_TTL_SECS 回收：用户开了浏览器走开、或上游一直回 pending，
        // 超过有效期就当成过期，前端收到 Err 后收尾（清提示、恢复按钮），不会无限轮询。
        let mut inner = state.lock()?;
        inner.prune_logins();
        if !inner.logins.contains_key(login_state.trim()) {
            return Err("这个登录已过期或不存在，请重新发起".into());
        }
    }

    match wb_api_auth::poll_login(&login_state)? {
        PollOutcome::Pending(message) => Ok(LoginPoll {
            done: false,
            message,
            account: None,
        }),
        PollOutcome::Ready(account) => {
            let view = view_of(&account);
            let mut inner = state.lock()?;
            inner.logins.remove(login_state.trim());
            inner.upsert(*account);
            Ok(LoginPoll {
                done: true,
                message: "登录完成".into(),
                account: Some(view),
            })
        }
    }
}

/// 轮询结果。
#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LoginPoll {
    pub done: bool,
    pub message: String,
    pub account: Option<AccountView>,
}

// ---------- 账号操作 ----------

/// 查一次余额。会顺带续期（token 快过期时），并把续期后的 token 落盘。
///
/// **网络请求不占着状态锁**：界面的「刷新积分」是对着每个号各发一次，
/// 握着锁去等 HTTP 等于把并发按回串行 —— 第二个号要等第一个号返回才轮到。
/// 所以这里只在一头一尾拿锁：先取一份账号快照，查完（连同续期）再写回。
#[tauri::command(async)]
pub fn wb_gateway_credits(
    state: tauri::State<'_, Gateway>,
    uid: String,
) -> Result<Credits, String> {
    let mut account = {
        let mut inner = state.lock()?;
        inner.ensure_loaded();
        inner
            .accounts
            .iter()
            .find(|item| item.uid == uid)
            .cloned()
            .ok_or_else(|| format!("没有这个账号：{uid}"))?
    };

    // 显式刷新要把 401 打过标的号救回来：先强制续一次，拿不到新 token 就保留标记，
    // 别拿旧 token 再去撞上游；续期成功则清标、继续查余额。
    let had_auth_failure = account.auth_failed;
    let mut renewed = false;
    if had_auth_failure || account.needs_refresh() {
        match wb_api_auth::refresh(&mut account) {
            Ok(()) => {
                renewed = true;
                account.clear_auth_failed();
            }
            Err(message) => {
                if crate::wb_api_billing::is_unauthorized(&message) {
                    mark_auth_failed(&state, &uid, false, &account)?;
                }
                return Err(message);
            }
        }
    }
    let credits = match crate::wb_api_billing::fetch(&account) {
        Ok(credits) => credits,
        Err(message) => {
            if crate::wb_api_billing::is_unauthorized(&message) {
                // 续期失败后仍打标（比如旧 token 恰好还能续期但新 token 依旧被拒）
                mark_auth_failed(&state, &uid, renewed, &account)?;
            }
            return Err(message);
        }
    };

    // 余额是额度标记的第二个来源（第一个是对话失败时的错误正文）：
    // 上游明确说「一分不剩」就打标记；查到还有余额就把旧标记（可能是 24 小时兜底）清掉。
    let now = now_secs();
    let mut quota_changed = false;
    if credits.size > 0.0 && credits.remain <= 0.0 {
        let resets = crate::wb_quota::recovery_at(now, Some(&credits));
        if !account.quota_blocked(now) || account.quota_until() != resets {
            account.mark_quota_exhausted(now, resets);
            quota_changed = true;
        }
    } else if credits.remain > 0.0 {
        quota_changed = account.clear_quota();
    }

    // 选号的第一关键字（`wb_pool`）：落地「最早一笔快作废的流量」到什么时刻。
    // 它跟着这次查询刷新，用户没查过余额的号保持旧值 / 0，按「没有紧迫的包」处理。
    let expiry = crate::wb_credits::earliest_expiry(&credits, now);
    let expiry_changed = account.credit_expires_at != expiry;
    account.credit_expires_at = expiry;

    // 只把这次真的动过的字段写回内存里那一份：查询期间用户可能改过优先级 / 启停，
    // 拿整份快照覆盖会把那些改动一起冲掉。
    if renewed || had_auth_failure || quota_changed || expiry_changed {
        let mut inner = state.lock()?;
        if let Some(slot) = inner.accounts.iter_mut().find(|item| item.uid == uid) {
            if renewed {
                slot.access_token = account.access_token;
                slot.refresh_token = account.refresh_token;
                slot.expires_at = account.expires_at;
                slot.domain = account.domain;
                slot.enterprise_id = account.enterprise_id;
                slot.token_expired = account.token_expired;
            }
            if had_auth_failure {
                slot.auth_failed = account.auth_failed;
            }
            if quota_changed {
                slot.quota_exhausted_at = account.quota_exhausted_at;
                slot.quota_resets_at = account.quota_resets_at;
            }
            if expiry_changed {
                slot.credit_expires_at = expiry;
            }
            slot.save(&crate::paths::gateway_accounts_dir())?;
        }
    }
    Ok(credits)
}

/// 接入信息（地址 / 密钥 / 模型）。
#[tauri::command(async)]
pub fn wb_gateway_access(state: tauri::State<'_, Gateway>) -> Result<Access, String> {
    state.access()
}

/// 重新生成一个访问密钥。旧密钥立刻失效。
#[tauri::command(async)]
pub fn wb_gateway_rotate_key(state: tauri::State<'_, Gateway>) -> Result<String, String> {
    let key = new_key();
    let mut config = load_config();
    config.api_key = key.clone();
    save_config(&config)?;
    state.lock()?.api_key = key.clone();
    Ok(key)
}

/// 本机旧流水没有 `machine`，读出来补上主机名；远端行缺这个字段时由
/// `read_gateway_rows` 用设备目录名补。
fn fill_machine(rows: &mut [crate::wb_usage::UsageRow]) {
    let machine = crate::sync::host_name();
    for row in rows {
        if row.machine.trim().is_empty() {
            row.machine = machine.clone();
        }
    }
}

/// 同步仓库里别的机器的流水。读失败只记一行日志，**不挡本机出数**。
fn remote_rows(repo: &str, device: &str, since: i64) -> Vec<crate::wb_usage::UsageRow> {
    match crate::sync::read_gateway_rows(repo, device, since) {
        Ok(rows) => rows,
        Err(err) => {
            crate::error_log::error("读取网关同步流水", &err);
            Vec::new()
        }
    }
}

/// 一段流水：统计窗口的起点 + 覆盖到它的行（旧→新）。
///
/// 行可能比 `since` **更早**：时序图固定看最近 24 小时，取数窗口至少要铺满它
/// （见 `wb_usage::fetch_start`）。KPI 与明细表由渲染层按 `since` 再裁一次。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageWindow {
    pub since: i64,
    pub rows: Vec<crate::wb_usage::UsageRow>,
}

/// 一段时间（自然日）内的流水（旧→新）。**统计在前端算**（见 packages/usage 的 gateway-usage）：
/// Rust 只负责把本机与同步仓库里的行按窗口取齐，分组 / 分桶 / 比率的语义留在 TS 侧。
#[tauri::command(async)]
pub fn wb_gateway_usage_rows(days: i64, repo: String, device: String) -> UsageWindow {
    let since = crate::wb_usage::window_start(days);
    UsageWindow {
        since,
        rows: usage_rows_since(crate::wb_usage::fetch_start(days), &repo, &device),
    }
}

fn usage_rows_since(since: i64, repo: &str, device: &str) -> Vec<crate::wb_usage::UsageRow> {
    let mut rows = crate::wb_usage::read_since(since);
    fill_machine(&mut rows);
    if !repo.trim().is_empty() {
        rows.append(&mut remote_rows(repo.trim(), device.trim(), since));
    }
    rows.sort_by_key(|row| row.ts);
    rows
}

/// 最近 N 条请求（新→旧），同样合入别的机器的流水。
#[tauri::command(async)]
pub fn wb_gateway_usage_recent(
    limit: usize,
    repo: String,
    device: String,
) -> Vec<crate::wb_usage::UsageRow> {
    let limit = limit.clamp(1, 500);
    let mut rows = crate::wb_usage::read_recent(limit);
    fill_machine(&mut rows);
    if !repo.trim().is_empty() {
        // 近 90 天足够覆盖「最近请求」；不够再放宽到全部（长时间没用的机器）
        let mut remote = remote_rows(repo.trim(), device.trim(), crate::wb_usage::window_start(90));
        if rows.len() + remote.len() < limit {
            remote = remote_rows(repo.trim(), device.trim(), 0);
        }
        rows.append(&mut remote);
    }
    rows.sort_by_key(|row| std::cmp::Reverse(row.ts));
    rows.truncate(limit);
    rows.reverse();
    rows
}

/// 网关当前提供的模型（`/v1/models` 的那一份），每条带上价表单价。
#[tauri::command(async)]
pub fn wb_gateway_models() -> Vec<ModelView> {
    model_views()
}

/// 从上游拉一次真实模型目录并落盘。**只有用户点「重新获取」会走到这里** ——
/// 不挂定时器：一次拉取就是一次真实的上游往返，而模型一天也不变几回。
///
/// 按选号顺序最多试 3 个号：目录是账号维度的，首号 401 / 失效时顺延下一个，
/// 谁先能用就用谁。拉取失败时沿用上次成功快照，不让界面与 `/v1/models` 整段变空。
#[tauri::command(async)]
pub fn wb_gateway_models_refresh(
    state: tauri::State<'_, Gateway>,
) -> Result<Vec<ModelView>, String> {
    let candidates: Vec<Account> = {
        let mut inner = state.lock()?;
        inner.ensure_loaded();
        // 与对话同一条选号顺序：优先用池子里优先级最高、且没被额度挡住的号，
        // 再按顺序补两个候选（首号 401 / 失效时顺延）
        let now = now_secs();
        let mut indices: Vec<usize> = crate::wb_pool::first(&inner.accounts, now).into_iter().collect();
        for index in crate::wb_pool::order(&inner.accounts, "", now) {
            if !indices.contains(&index) {
                indices.push(index);
                if indices.len() >= 3 {
                    break;
                }
            }
        }
        if indices.len() < 3 {
            for (index, account) in inner.accounts.iter().enumerate() {
                if !indices.contains(&index) && account.enabled && !account.auth_failed {
                    indices.push(index);
                    if indices.len() >= 3 {
                        break;
                    }
                }
            }
        }
        indices
            .into_iter()
            .take(3)
            .map(|index| inner.accounts[index].clone())
            .collect()
    };
    if candidates.is_empty() {
        return Err("没有可用的账号：先登录一个再拉模型目录".to_string());
    }

    // 与查余额同一条规矩：网络请求不占状态锁；续期过就只把 token 字段写回
    // （整份覆盖会冲掉查询期间用户改过的优先级 / 启停）
    let mut renewed_accounts: Vec<Account> = Vec::new();
    let mut prepared: Vec<Account> = Vec::new();
    for mut account in candidates {
        let renewed = account.needs_refresh();
        if renewed {
            if let Err(message) = wb_api_auth::refresh(&mut account) {
                if crate::wb_api_billing::is_unauthorized(&message) {
                    mark_auth_failed(&state, &account.uid, false, &account)?;
                }
                continue;
            }
            renewed_accounts.push(account.clone());
        }
        prepared.push(account);
    }

    let catalog = match crate::wb_models::fetch_first_ok(&prepared) {
        Ok(catalog) => catalog,
        Err(failures) => {
            // 401 的号打标、退出自动选号；其余失败沿用旧快照（不清空）
            let mut messages = Vec::new();
            for (uid, message) in &failures {
                if crate::wb_api_billing::is_unauthorized(message) {
                    if let Some(account) = prepared.iter().find(|item| &item.uid == uid) {
                        let renewed = renewed_accounts.iter().any(|item| item.uid == *uid);
                        mark_auth_failed(&state, uid, renewed, account)?;
                    }
                }
                messages.push(format!("账号 {uid}：{message}"));
            }
            if crate::wb_models::cached().is_empty() {
                let joined = messages.join("；");
                let friendly = if crate::wb_api_billing::is_unauthorized(&joined) {
                    crate::wb_api_billing::AUTH_FAILED_MESSAGE.to_string()
                } else {
                    format!("拉取模型目录失败（{joined}）")
                };
                return Err(friendly);
            }
            return Ok(model_views());
        }
    };
    for account in renewed_accounts {
        let mut inner = state.lock()?;
        if let Some(slot) = inner.accounts.iter_mut().find(|item| item.uid == account.uid) {
            slot.access_token = account.access_token.clone();
            slot.refresh_token = account.refresh_token.clone();
            slot.expires_at = account.expires_at;
            slot.domain = account.domain.clone();
            slot.enterprise_id = account.enterprise_id.clone();
            slot.token_expired = account.token_expired;
            slot.save(&crate::paths::gateway_accounts_dir())?;
        }
    }
    crate::wb_models::save(&catalog)?;
    Ok(catalog.models.iter().map(ModelView::of).collect())
}

/// 导入结果：界面拿它拼一句「新增 N 个 / 覆盖 N 个 / 跳过 N 个」。
#[derive(Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportResult {
    pub added: usize,
    pub updated: usize,
    pub skipped: usize,
}

/// 合并判定（纯逻辑，不碰磁盘）：返回需要落盘的账号与计数。
fn plan_import(
    existing: &[Account],
    imported: Vec<Account>,
    overwrite: bool,
) -> (Vec<Account>, ImportResult) {
    let mut plan = Vec::new();
    let mut result = ImportResult::default();
    for account in imported {
        match existing.iter().find(|item| item.uid == account.uid) {
            Some(_) if !overwrite => result.skipped += 1,
            Some(_) => {
                result.updated += 1;
                plan.push(account);
            }
            None => {
                result.added += 1;
                plan.push(account);
            }
        }
    }
    (plan, result)
}

/// 把账号池导成一段 JSON（含明文 token，只给用户点「导出」时用）。
#[tauri::command(async)]
pub fn wb_gateway_accounts_export(state: tauri::State<'_, Gateway>) -> Result<String, String> {
    state.export_accounts()
}

/// 从一段导出的 JSON 导入账号。`overwrite=false` 时同 uid 跳过。
#[tauri::command(async)]
pub fn wb_gateway_accounts_import(
    state: tauri::State<'_, Gateway>,
    payload: String,
    overwrite: bool,
) -> Result<ImportResult, String> {
    let accounts = wb_account::parse_import(&payload)?;
    state.import_accounts(accounts, overwrite)
}

/// 启停一个账号。
#[tauri::command(async)]
pub fn wb_gateway_account_set(
    state: tauri::State<'_, Gateway>,
    uid: String,
    enabled: bool,
) -> Result<(), String> {
    let mut inner = state.lock()?;
    inner.ensure_loaded();
    let account = inner
        .accounts
        .iter_mut()
        .find(|item| item.uid == uid)
        .ok_or_else(|| format!("没有这个账号：{uid}"))?;
    account.enabled = enabled;
    // 手动启用等于把号放回池子：两档额度标记一并清掉，
    // 不然点一次「启用」还是不会被选中（某个模型上也不会）
    if enabled {
        account.clear_quota();
        account.clear_model_quota();
    }
    account.save(&crate::paths::gateway_accounts_dir())
}

/// 改一个号的选号优先级（账号文件里的 `weight`，1..=100，数大的先用）。
#[tauri::command(async)]
pub fn wb_gateway_account_priority(
    state: tauri::State<'_, Gateway>,
    uid: String,
    priority: u8,
) -> Result<(), String> {
    let priority = priority.clamp(1, 100);
    let mut inner = state.lock()?;
    inner.ensure_loaded();
    let account = inner
        .accounts
        .iter_mut()
        .find(|item| item.uid == uid)
        .ok_or_else(|| format!("没有这个账号：{uid}"))?;
    account.weight = priority;
    account.save(&crate::paths::gateway_accounts_dir())
}

/// 删掉一个账号（文件一起删）。
#[tauri::command(async)]
pub fn wb_gateway_account_delete(
    state: tauri::State<'_, Gateway>,
    uid: String,
) -> Result<(), String> {
    wb_account::delete(&crate::paths::gateway_accounts_dir(), &uid)?;
    let mut inner = state.lock()?;
    inner.accounts.retain(|item| item.uid != uid);
    Ok(())
}

// 任务福利的命令与编排在子模块 wb_gateway_perks（见同目录文件），经下面的 pub use 对外呈现。


fn view_of(account: &Account) -> AccountView {
    let now = now_secs();
    let quota_exhausted = account.quota_blocked(now);
    AccountView {
        uid: account.uid.clone(),
        label: account.label(),
        product: account.product.as_str().to_string(),
        enterprise: !account.enterprise_id.trim().is_empty(),
        enabled: account.enabled,
        ready: account.is_ready(),
        needs_refresh: account.needs_refresh(),
        auth_failed: account.auth_failed,
        priority: account.weight,
        quota_exhausted,
        quota_resets_at: if quota_exhausted {
            Some(account.quota_until())
        } else {
            None
        },
        model_quotas: {
            let mut list: Vec<ModelQuotaView> = account
                .model_quotas(now)
                .map(|item| ModelQuotaView {
                    model: item.model.clone(),
                    resets_at: item.resets_at,
                })
                .collect();
            // 先恢复的排前面：界面上那行小字只写第一个，剩下的合并成个数
            list.sort_by_key(|item| item.resets_at);
            list
        },
        note: account.note.clone(),
    }
}



// ---------- Tauri 命令 ----------
//
// 一律 `#[tauri::command(async)]`：都要碰磁盘或起线程，不该占 IPC 主线程。

/// 当前状态（是否在跑、端口、账号数）。
#[tauri::command(async)]
pub fn wb_gateway_status(state: tauri::State<'_, Gateway>) -> Result<Status, String> {
    state.status()
}

/// 启动监听。端口与开关落盘，下次打开应用还能记住。
#[tauri::command(async)]
pub fn wb_gateway_start(state: tauri::State<'_, Gateway>, port: u16) -> Result<u16, String> {
    if port < 1024 {
        return Err("端口要大于 1023（低端口段需要管理员权限）".into());
    }
    let bound = state.start(port)?;
    let mut config = load_config();
    config.port = bound;
    save_config(&config)?;
    Ok(bound)
}

#[tauri::command(async)]
pub fn wb_gateway_stop(state: tauri::State<'_, Gateway>) -> Result<(), String> {
    state.stop()
}

/// 「随程序启动」开关：只改配置，不立刻启停；下次应用启动由 main.rs 的 setup 读它。
#[tauri::command(async)]
pub fn wb_gateway_auto_start_set(enabled: bool) -> Result<(), String> {
    let mut config = load_config();
    config.auto_start = enabled;
    save_config(&config)
}

/// 账号列表（不含 token）。
#[tauri::command(async)]
pub fn wb_gateway_accounts(
    state: tauri::State<'_, Gateway>,
) -> Result<Vec<AccountView>, String> {
    state.accounts()
}

/// 重新从磁盘载入账号。登录完成或手工放文件之后调用。
#[tauri::command(async)]
pub fn wb_gateway_reload(state: tauri::State<'_, Gateway>) -> Result<(), String> {
    state.reload()
}

#[cfg(test)]
impl Gateway {
    /// 用给定的账号造一个网关（不读磁盘）。
    ///
    /// **为什么不直接用 `Gateway::default()` 测**：那会去读真实账号目录，
    /// 于是用例的结果取决于"这台机器上登过几个号"—— 本地跑绿、换台机器跑红。
    fn seeded(accounts: Vec<Account>) -> Self {
        let gateway = Gateway::default();
        {
            let mut inner = gateway.inner.lock().expect("刚创建，不会 poison");
            inner.accounts = accounts;
            inner.loaded = true;
        }
        gateway
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready_account(uid: &str) -> Account {
        Account {
            uid: uid.into(),
            nickname: String::new(),
            domain: String::new(),
            product: crate::wb_identity::Identity::Workbuddy,
            enterprise_id: String::new(),
            access_token: "tok".into(),
            refresh_token: String::new(),
            expires_at: 0,
            added_at: 0,
            source: "oauth".into(),
            enabled: true,
            weight: 1,
            credit_expires_at: 0,
            note: String::new(),
            quota_exhausted_at: 0,
            quota_resets_at: 0,
            quota_models: Vec::new(),
            token_expired: false,
            auth_failed: false,
        }
    }

    #[test]
    fn 登录会话按系统配置的_ttl_回收() {
        // 轮询会先 prune 再判 contains_key：超过 LOGIN_TTL_SECS 的 state 必须被回收，
        // 这样「开了浏览器走开」或上游一直回 pending 的登录不会无限轮询下去。
        let mut inner = Inner::default();
        let now = crate::common::now_secs();
        inner.logins.insert(
            "fresh".into(),
            LoginSession { created: now },
        );
        inner.logins.insert(
            "stale".into(),
            LoginSession {
                created: now - relay_core::LOGIN_TTL_SECS - 1,
            },
        );
        inner.prune_logins();
        assert!(inner.logins.contains_key("fresh"), "有效期内的登录要留着");
        assert!(!inner.logins.contains_key("stale"), "超过系统配置 TTL 的要回收");
    }

    #[test]
    fn 默认配置随程序启动() {
        // 文件不存在时回到默认：随程序启动 + 默认端口（Config 的 Default 由 relay_core 的 fallback 表达）
        let config = relay_core::load_config(std::path::PathBuf::from("no-such-settings.json"), DEFAULT_PORT);
        assert!(config.auto_start, "默认随程序启动（设置·通用里可关）");
        assert_eq!(config.port, DEFAULT_PORT);
    }

    #[test]
    fn 模型条目带上价表单价与目录字段() {
        let entry = crate::wb_models::ModelEntry {
            id: "glm-5.2".into(),
            name: "GLM-5.2".into(),
            rate: "0.79x".into(),
            context: 1_000_000,
            max_output: 64_000,
            efforts: vec!["low".into(), "high".into()],
            default_effort: "high".into(),
            ..Default::default()
        };
        let view = ModelView::of(&entry);
        assert_eq!(view.id, "glm-5.2");
        assert_eq!(view.context, 1_000_000);
        assert_eq!(view.rate, "0.79x");
        assert_eq!(view.efforts.len(), 2);
        assert_eq!(view.input_cny, Some(4.0));
        assert_eq!(view.output_cny, Some(16.0));
    }

    #[test]
    fn 价表里没有的模型两个单价都是_none() {
        let unknown = ModelView::of(&crate::wb_models::ModelEntry {
            id: "some-model-nobody-priced".into(),
            ..Default::default()
        });
        assert_eq!(unknown.input_cny, None, "查不到就是 None，不退化成 0");
        assert_eq!(unknown.output_cny, None);

        // 前缀匹配：带日期后缀的变体也要落到同一个价上
        let variant = ModelView::of(&crate::wb_models::ModelEntry {
            id: "glm-5.2-0930".into(),
            ..Default::default()
        });
        assert_eq!(variant.input_cny, Some(4.0));
        assert_eq!(variant.output_cny, Some(16.0));
    }

    #[test]
    fn 配置能往返序列化() {
        let config = relay_core::Config {
            auto_start: true,
            port: 18000,
            api_key: "wbg-test".into(),
        };
        let text = serde_json::to_string(&config).unwrap();
        assert!(text.contains("\"autoStart\":true"));
        assert!(text.contains("\"port\":18000"));
        let back: relay_core::Config = serde_json::from_str(&text).unwrap();
        assert!(back.auto_start);
        assert_eq!(back.port, 18000);
    }

    #[test]
    fn 缺字段时用默认值补齐() {
        let back: relay_core::Config = serde_json::from_str(r#"{"port":9999}"#).unwrap();
        assert!(back.auto_start, "缺字段按默认开处理");
        assert_eq!(back.port, 9999);

        // 显式关掉要尊重：设置里关过一次之后，缺别的字段不能把它又打开
        let off: relay_core::Config = serde_json::from_str(r#"{"autoStart":false,"port":9999}"#).unwrap();
        assert!(!off.auto_start);
    }

    #[test]
    fn 福利自动跑缺字段时默认关闭且没有标记() {
        let back: PerksAuto = serde_json::from_str("{}").unwrap();
        assert!(!back.enabled, "默认不自动跑");
        assert!(back.daily.is_empty());
        assert!(back.night.is_empty());
        assert!(back.travel_checked_at.is_empty(), "老配置没有猫猫检查标记");
    }

    #[test]
    fn 猫猫领奖按间隔节流() {
        let mut marks = HashMap::new();
        assert!(travel_due(&marks, "u-1", 1000), "没查过就该查");
        marks.insert("u-1".into(), 1000);
        assert!(!travel_due(&marks, "u-1", 1000 + TRAVEL_CHECK_GAP_SECS - 1), "间隔内不重复查");
        assert!(travel_due(&marks, "u-1", 1000 + TRAVEL_CHECK_GAP_SECS), "到间隔再查");
        assert!(travel_due(&marks, "u-2", 1000), "新加的号立刻查");
    }

    #[test]
    fn 福利自动跑按自然日判断每号是否该跑() {
        let mut marks = HashMap::new();
        assert!(wb_gateway_perks::day_due(&marks, "u-1", "2026-11-05"), "没跑过就该跑");
        marks.insert("u-1".into(), "2026-11-05".into());
        assert!(!wb_gateway_perks::day_due(&marks, "u-1", "2026-11-05"), "同一天不重复");
        assert!(wb_gateway_perks::day_due(&marks, "u-1", "2026-11-06"), "跨天要再跑");
        assert!(wb_gateway_perks::day_due(&marks, "u-2", "2026-11-05"), "新加的号当天要跑");
    }

    #[test]
    fn 未启动时状态里没有_base_url() {
        let gateway = Gateway::seeded(Vec::new());
        let status = gateway.status().unwrap();
        assert!(!status.running);
        assert!(status.base_url.is_none());
        assert_eq!(status.accounts, 0);
        assert_eq!(status.ready, 0);
    }

    #[test]
    fn 账号数与可用数分开算() {
        let mut disabled = ready_account("u-2");
        disabled.enabled = false;
        let gateway = Gateway::seeded(vec![ready_account("u-1"), disabled]);
        let status = gateway.status().unwrap();
        assert_eq!(status.accounts, 2);
        assert_eq!(status.ready, 1, "停用的不算可用");
    }

    #[test]
    fn 账号视图带上优先级与额度标记() {
        let now = now_secs();
        let mut account = ready_account("u-1");
        account.weight = 7;
        account.mark_quota_exhausted(now, now + 3600);
        let view = view_of(&account);
        assert_eq!(view.priority, 7);
        assert!(view.quota_exhausted);
        assert!(view.quota_resets_at.expect("标记中要给恢复时间") > now);
    }

    #[test]
    fn 额度标记过期后视图恢复可用() {
        let now = now_secs();
        let mut account = ready_account("u-1");
        account.mark_quota_exhausted(now - 7200, now - 3600);
        let view = view_of(&account);
        assert!(!view.quota_exhausted);
        assert!(view.quota_resets_at.is_none());
        assert!(view.ready);
    }

    #[test]
    fn 视图带上按模型的额度标记_只列还在生效的() {
        let now = now_secs();
        let mut account = ready_account("u-1");
        account.mark_model_exhausted("deepseek", now, now + 7200);
        account.mark_model_exhausted("glm", now - 7200, now - 3600);

        let view = view_of(&account);
        assert_eq!(view.model_quotas.len(), 1, "视图只列还在生效的");
        assert_eq!(view.model_quotas[0].model, "deepseek");
        assert!(view.model_quotas[0].resets_at > now);
        // 按模型的标记不是整号用完：号的可用状态不受影响
        assert!(!view.quota_exhausted);
        assert!(view.ready);
    }

    #[test]
    fn 导入按开关跳过或覆盖已有账号() {
        let existing = vec![ready_account("u-1")];
        let mut incoming = ready_account("u-1");
        incoming.access_token = "new".into();
        let fresh = ready_account("u-2");

        let (plan, result) = plan_import(&existing, vec![incoming.clone()], false);
        assert!(plan.is_empty(), "跳过时不产生写入");
        assert_eq!(
            result,
            ImportResult {
                added: 0,
                updated: 0,
                skipped: 1,
            }
        );

        let (plan, result) = plan_import(&existing, vec![incoming, fresh], true);
        assert_eq!(plan.len(), 2);
        assert_eq!(
            result,
            ImportResult {
                added: 1,
                updated: 1,
                skipped: 0,
            }
        );
    }

    #[test]
    fn 请求改过的账号字段合回而界面字段不动() {
        let mut inner = Inner::default();
        let mut stored = ready_account("u1");
        stored.weight = 9;
        inner.accounts = vec![stored];

        // 请求拿的是快照：续期、额度标记会改，界面同时改的优先级它看不到
        let mut snapshot = inner.accounts.clone();
        snapshot[0].access_token = "new-token".into();
        snapshot[0].quota_exhausted_at = 42;
        snapshot[0].weight = 1;
        merge_request_state(&mut inner, &snapshot);

        assert_eq!(inner.accounts[0].access_token, "new-token");
        assert_eq!(inner.accounts[0].quota_exhausted_at, 42);
        assert_eq!(inner.accounts[0].weight, 9, "界面改的优先级不该被请求冲掉");
    }

    #[test]
    fn 请求期间被删掉的账号不复活() {
        let mut inner = Inner::default();
        merge_request_state(&mut inner, &[ready_account("u1")]);
        assert!(inner.accounts.is_empty());
    }
}
