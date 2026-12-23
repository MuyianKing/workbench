//! 网关的任务福利命令与编排。
//!
//! 从 `wb_gateway` 拆出来的子模块：`Gateway` / `PerksAuto` 这些共享状态与类型
//! 仍定义在父模块，这里通过 `super::` 借用（子模块能访问父模块的私有项，所以无需放宽
//! 可见性）。**所有网络请求都在状态锁外**：拿快照时 `lock()` 只 clone 账号，跑完只合回
//! 续期三件套与额度标记（见 `persist_tokens`）—— 与 `gateway.md` 的红线一致。
//! 业务网络与解析在 `wb_tasks` / `wb_api_billing` / `wb_credits`，这里只编排命令与落盘。

use std::collections::HashMap;

use serde::Serialize;

use super::{Gateway, PerksAuto, PerksAutoConfig, PerksAutoRun, travel_due};
use crate::common::now_secs;
use crate::wb_account::Account;
use crate::wb_api_auth;

/// 福利页顶上的账号选择项。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskAccount {
    pub uid: String,
    pub label: String,
}

/// 福利页的任务快照。任务与汇总都是**当前选中那个号**的，不是全部账号的。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TasksSnapshot {
    pub tasks: Vec<crate::wb_tasks::GrowthTask>,
    pub summary: crate::wb_tasks::GrowthSummary,
    /// Buddy 加油站的签到状态（真实连签 / 赛季累计 / 今日是否已签）
    pub checkin: crate::wb_tasks::CheckinStatus,
    /// 这份快照属于哪个号；没有国内账号时是空串
    pub account: String,
    pub accounts: Vec<TaskAccount>,
    pub msg: String,
}

/// 一轮成长任务的执行结果。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskRun {
    pub ok: bool,
    pub logs: Vec<String>,
    pub credit_added: i64,
}

/// 一个账号的积分发放流水（界面上按发放日汇总成近一个月）。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GrantAccount {
    pub uid: String,
    pub nickname: String,
    pub grants: Vec<crate::wb_credits::Grant>,
    /// 这次没读到时的原因；空串表示读到了
    pub error: String,
}

/// 签到 / 每日活跃 / 猫猫旅行 / 成长连登：每个号一条结果。
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionResult {
    pub uid: String,
    pub nickname: String,
    pub ok: bool,
    pub message: String,
    /// 猫猫旅行的动作名（`claim` / `depart` / `traveling`…），其余动作是空串
    pub action: String,
    pub credit: i64,
}

fn snapshot_accounts(state: &tauri::State<'_, Gateway>) -> Result<Vec<Account>, String> {
    let mut inner = state.lock()?;
    inner.ensure_loaded();
    Ok(inner.accounts.clone())
}

/// 按 uid 选目标：`uid` 为空 / `all` 时取全部**已启用**的号。
fn targets_of(accounts: Vec<Account>, uid: Option<&str>) -> Vec<Account> {
    match uid.map(str::trim).filter(|value| !value.is_empty() && *value != "all") {
        Some(uid) => accounts.into_iter().filter(|item| item.uid == uid).collect(),
        None => accounts.into_iter().filter(|item| item.enabled && !item.auth_failed).collect(),
    }
}

/// 这个号今天还没跑过（没有标记 = 该跑；标记是别的日期 = 跨天了，也该跑）。
pub(crate) fn day_due(marks: &HashMap<String, String>, uid: &str, today: &str) -> bool {
    marks.get(uid).is_none_or(|date| date != today)
}

/// token 快过期时续一次。返回是否真的续过（续过就要把 token 字段写回）。
fn refresh_if_needed(account: &mut Account) -> Result<bool, String> {
    if !account.needs_refresh() {
        return Ok(false);
    }
    wb_api_auth::refresh(account)?;
    Ok(true)
}

/// 把续期后的 token 字段写回内存与磁盘。只动这几个字段：任务跑几分钟，
/// 期间用户可能改过优先级 / 启停，整份覆盖会把那些改动一起冲掉。
fn persist_tokens(state: &tauri::State<'_, Gateway>, account: &Account) {
    let Ok(mut inner) = state.lock() else {
        return;
    };
    let Some(slot) = inner.accounts.iter_mut().find(|item| item.uid == account.uid) else {
        return;
    };
    slot.access_token = account.access_token.clone();
    slot.refresh_token = account.refresh_token.clone();
    slot.expires_at = account.expires_at;
    slot.domain = account.domain.clone();
    slot.enterprise_id = account.enterprise_id.clone();
    slot.token_expired = account.token_expired;
    let _ = slot.save(&crate::paths::gateway_accounts_dir());
}

/// 福利页的任务快照：读当前号的成长任务与汇总。任务清单与汇总（合计四五次请求）
/// 并行发出去，等的是两边都到齐。
#[tauri::command(async)]
pub fn wb_gateway_tasks(
    state: tauri::State<'_, Gateway>,
    uid: Option<String>,
) -> Result<TasksSnapshot, String> {
    let cn = targets_of(snapshot_accounts(&state)?, None);
    if cn.is_empty() {
        return Ok(TasksSnapshot {
            tasks: Vec::new(),
            summary: Default::default(),
            checkin: Default::default(),
            account: String::new(),
            accounts: Vec::new(),
            msg: "未找到可用的账号".into(),
        });
    }
    let accounts = cn
        .iter()
        .map(|item| TaskAccount {
            uid: item.uid.clone(),
            label: item.label(),
        })
        .collect();
    let mut target = match uid.as_deref().map(str::trim).filter(|value| !value.is_empty() && *value != "all") {
        Some(wanted) => cn
            .iter()
            .find(|item| item.uid == wanted)
            .cloned()
            .or_else(|| cn.first().cloned()),
        None => cn.first().cloned(),
    }
    .ok_or_else(|| "未找到可用的账号".to_string())?;

    if refresh_if_needed(&mut target)? {
        persist_tokens(&state, &target);
    }

    // 三块并行：任务清单 1 次、汇总 4 次（内部也并行）、签到状态 1 次。
    // 这一栏等的是「几块都到齐」，串着来就是白白多等一倍。
    // 任务清单失败仍然整个命令失败 —— 那是这一栏的主体内容，不是可吞的一块。
    let tasks_account = target.clone();
    let summary_account = target.clone();
    let checkin_account = target.clone();
    let tasks_handle =
        std::thread::spawn(move || crate::wb_tasks::fetch_growth_tasks(&tasks_account));
    let summary_handle =
        std::thread::spawn(move || crate::wb_tasks::fetch_growth_summary(&summary_account));
    let checkin_handle =
        std::thread::spawn(move || crate::wb_tasks::checkin_status(&checkin_account));
    // 外层是线程 join（panic 会变成 Err），内层是上游请求本身的失败
    let tasks = tasks_handle
        .join()
        .map_err(|_| "读取成长任务失败".to_string())??;
    let summary = summary_handle.join().unwrap_or_default();
    let checkin = checkin_handle.join().ok().flatten().unwrap_or_default();
    Ok(TasksSnapshot {
        tasks,
        summary,
        checkin,
        account: target.uid,
        accounts,
        msg: String::new(),
    })
}

/// 积分发放流水：福利页那张「近一个月每天积分」的柱状图。
///
/// `uid` 为空 / `all` 时取全部已启用的号，界面按发放日相加；每个号一次只读 POST。
/// 某个号失败只把 `error` 填上，其余账号照常返回 —— 一个号的 token 过期不该把整张图清空。
/// 整段包历史原样回去，裁最近 30 天是界面那一层的事（与用量流水的分工一致）。
///
/// **各号并行**：这一发打的是 `get-user-resource` 的宽时间窗（16 年 + 每页 500 条），
/// 单发就要好几秒；几个号排着来就是好几倍。续期与取数都在线程里做，
/// 写回 token 回到主线程（状态锁不跨线程用）。
#[tauri::command(async)]
pub fn wb_gateway_credit_grants(
    state: tauri::State<'_, Gateway>,
    uid: Option<String>,
) -> Result<Vec<GrantAccount>, String> {
    let targets = targets_of(snapshot_accounts(&state)?, uid.as_deref());
    if targets.is_empty() {
        return Err("未找到已启用的账号".into());
    }

    // 续期与取数都在线程里做（各号并行），写回 token 回到主线程（状态锁不跨线程用）
    type Job = crate::common::ParallelJob<
        Account,
        (Account, Vec<crate::wb_credits::Grant>, String, bool),
    >;
    let jobs: Vec<(Account, Job)> = targets
        .into_iter()
        .map(|account| {
            let work: Job = Box::new(move |mut account: Account| {
                let mut error = String::new();
                let mut refreshed = false;
                match refresh_if_needed(&mut account) {
                    Ok(did) => refreshed = did,
                    Err(message) => error = format!("续期失败：{message}"),
                }
                let grants = if error.is_empty() {
                    match crate::wb_api_billing::fetch_credit_grants(&account) {
                        Ok(grants) => grants,
                        Err(message) => {
                            error = message;
                            Vec::new()
                        }
                    }
                } else {
                    Vec::new()
                };
                Ok((account, grants, error, refreshed))
            });
            (account, work)
        })
        .collect();

    let results = crate::common::run_parallel(jobs);
    let mut rows = Vec::with_capacity(results.len());
    for (account, outcome) in results {
        match outcome {
            Ok((account, grants, error, refreshed)) => {
                if refreshed {
                    persist_tokens(&state, &account);
                }
                rows.push(GrantAccount {
                    uid: account.uid.clone(),
                    nickname: account.label(),
                    grants,
                    error,
                });
            }
            Err(message) => rows.push(GrantAccount {
                uid: account.uid.clone(),
                nickname: account.label(),
                grants: Vec::new(),
                error: message,
            }),
        }
    }
    Ok(rows)
}

/// 一键做任务领积分。`uid` 为空 / `all` 时对全部已启用的国内账号逐个跑。
#[tauri::command(async)]
pub fn wb_gateway_tasks_run(
    state: tauri::State<'_, Gateway>,
    uid: Option<String>,
) -> Result<TaskRun, String> {
    let targets = targets_of(snapshot_accounts(&state)?, uid.as_deref());
    if targets.is_empty() {
        return Err("未找到已启用的账号".into());
    }

    let mut logs: Vec<String> = Vec::new();
    let mut total = 0;
    for (index, mut account) in targets.iter().cloned().enumerate() {
        let nickname = account.label();
        logs.push(format!(
            "====== 正在为账号 [{nickname} ({})] 执行全自动成长任务 ({}/{}) ======",
            account.uid,
            index + 1,
            targets.len()
        ));
        if let Err(message) = refresh_if_needed(&mut account) {
            logs.push(format!("  ! 续期失败，跳过：{message}"));
            continue;
        }
        persist_tokens(&state, &account);
        let outcome = crate::wb_tasks::run_growth_tasks(&account, 1.0);
        total += outcome.earned_credit;
        logs.extend(outcome.logs.into_iter().map(|line| format!("  {line}")));
        if !outcome.msg.is_empty() {
            logs.push(format!("  {}", outcome.msg));
        }
        if index + 1 < targets.len() {
            std::thread::sleep(std::time::Duration::from_millis(1500));
        }
    }
    logs.push(format!(
        "====== 全部 {} 个账号任务执行完毕，累计新增积分：+{total} ======",
        targets.len()
    ));
    Ok(TaskRun {
        ok: true,
        logs,
        credit_added: total,
    })
}

/// 猫猫旅行：到站领奖 / 在家出发 / 报告正在路上。
#[tauri::command(async)]
pub fn wb_gateway_tasks_travel(
    state: tauri::State<'_, Gateway>,
    uid: Option<String>,
) -> Result<Vec<ActionResult>, String> {
    let targets = targets_of(snapshot_accounts(&state)?, uid.as_deref());
    if targets.is_empty() {
        return Err("未找到已启用的账号".into());
    }
    let mut results = Vec::new();
    for mut account in targets {
        if let Err(message) = refresh_if_needed(&mut account) {
            results.push(ActionResult {
                uid: account.uid.clone(),
                nickname: account.label(),
                ok: false,
                message: format!("续期失败：{message}"),
                action: String::new(),
                credit: 0,
            });
            continue;
        }
        persist_tokens(&state, &account);
        let outcome = crate::wb_tasks::do_cat_travel(&account);
        results.push(ActionResult {
            uid: account.uid.clone(),
            nickname: account.label(),
            ok: outcome.ok,
            message: outcome.msg,
            action: outcome.action,
            credit: outcome.credit,
        });
        std::thread::sleep(std::time::Duration::from_millis(1000));
    }
    Ok(results)
}

/// 成长连登与抽奖：补签 → 礼包 / 补偿 → 档位兑换 → 抽奖。
#[tauri::command(async)]
pub fn wb_gateway_tasks_streak(
    state: tauri::State<'_, Gateway>,
    uid: Option<String>,
) -> Result<Vec<ActionResult>, String> {
    let targets = targets_of(snapshot_accounts(&state)?, uid.as_deref());
    if targets.is_empty() {
        return Err("未找到已启用的账号".into());
    }
    let mut results = Vec::new();
    for mut account in targets {
        if let Err(message) = refresh_if_needed(&mut account) {
            results.push(ActionResult {
                uid: account.uid.clone(),
                nickname: account.label(),
                ok: false,
                message: format!("续期失败：{message}"),
                action: String::new(),
                credit: 0,
            });
            continue;
        }
        persist_tokens(&state, &account);
        let outcome = crate::wb_tasks::run_streak_bonus(&account);
        results.push(ActionResult {
            uid: account.uid.clone(),
            nickname: account.label(),
            ok: outcome.ok,
            message: outcome.msg,
            action: String::new(),
            credit: 0,
        });
        std::thread::sleep(std::time::Duration::from_millis(1000));
    }
    Ok(results)
}

/// Buddy 加油站签到（国内版）。
#[tauri::command(async)]
pub fn wb_gateway_checkin(
    state: tauri::State<'_, Gateway>,
    uid: Option<String>,
) -> Result<Vec<ActionResult>, String> {
    let targets = targets_of(snapshot_accounts(&state)?, uid.as_deref());
    if targets.is_empty() {
        return Err("未找到已启用的账号".into());
    }
    let mut results = Vec::new();
    for mut account in targets {
        if let Err(message) = refresh_if_needed(&mut account) {
            results.push(ActionResult {
                uid: account.uid.clone(),
                nickname: account.label(),
                ok: false,
                message: format!("续期失败：{message}"),
                action: String::new(),
                credit: 0,
            });
            continue;
        }
        persist_tokens(&state, &account);
        let outcome = crate::wb_tasks::checkin(&account);
        results.push(ActionResult {
            uid: account.uid.clone(),
            nickname: account.label(),
            ok: outcome.ok,
            message: outcome.msg,
            action: String::new(),
            credit: 0,
        });
    }
    Ok(results)
}

/// 今天的签到尝试（`activity.jsonl` 里今天那一段）。
#[tauri::command(async)]
pub fn wb_gateway_activity_today() -> Vec<crate::wb_tasks::ActivityRow> {
    crate::wb_tasks::read_today()
}

/// 福利自动跑的开关（只回开关；日期标记是内部状态）。
#[tauri::command(async)]
pub fn wb_gateway_perks_auto_config() -> PerksAutoConfig {
    PerksAutoConfig {
        enabled: load_perks_auto().enabled,
    }
}

#[tauri::command(async)]
pub fn wb_gateway_perks_auto_set(enabled: bool) -> Result<PerksAutoConfig, String> {
    let mut config = load_perks_auto();
    config.enabled = enabled;
    save_perks_auto(&config)?;
    Ok(PerksAutoConfig { enabled })
}

/// 启动后补跑 / 跨天补跑的入口。没有调度器：由渲染层每隔十分钟问一次，
/// 这里按本地自然日与 23:00–08:00 窗口判断**该不该动**；不该动就直接返回，不联网。
///
/// 白天轮是「签到 + 一键做任务」，夜间轮只跑夜猫子（`black_cat`），每个号每个自然日各一次。
/// 续期失败不记完成，下一轮还会再试；其余失败记完成，避免每十分钟锤一次上游。
#[tauri::command(async)]
pub fn wb_gateway_perks_auto_run(
    state: tauri::State<'_, Gateway>,
) -> Result<PerksAutoRun, String> {
    let mut auto = load_perks_auto();
    if !auto.enabled {
        return Ok(PerksAutoRun::default());
    }

    let today = crate::wb_tasks::local_date();
    let now = now_secs();
    let night_now = crate::wb_tasks::in_night_window();
    let accounts: Vec<Account> = targets_of(snapshot_accounts(&state)?, None)
        .into_iter()
        .filter(|item| item.enterprise_id.trim().is_empty())
        .collect();
    if accounts.is_empty() {
        return Ok(PerksAutoRun::default());
    }

    // 今天已经签成功过的号：不再重复请求，也不往 activity.jsonl 补一行「已签到」
    let signed_today: Vec<String> = crate::wb_tasks::read_today()
        .into_iter()
        .filter(|row| row.ok && row.task == "checkin")
        .map(|row| row.uid)
        .collect();

    let mut report = PerksAutoRun::default();
    let mut notes: Vec<String> = Vec::new();
    let mut checkin_failed = 0usize;
    let mut task_failed = 0usize;
    let mut night_failed = 0usize;
    let mut route_failed = 0usize;

    for mut account in accounts {
        let uid = account.uid.clone();
        let nickname = account.label();

        // 猫猫领奖独立于每日闸门：猫猫要数小时才归来，白天那一轮多半还在 traveling，
        // 之后 10 分钟一次的 tick 又被 daily 标记挡掉，奖就一直挂着。这里按 30 分钟
        // 节流单独回来查，见 arrived 就领。先续期，避免拿过期 token 打上游。
        if travel_due(&auto.travel_checked_at, &uid, now) {
            mark_travel_checked(&mut auto, &uid, now)?;
            if let Err(message) = refresh_if_needed(&mut account) {
                route_failed += 1;
                notes.push(format!("{nickname} 续期失败：{message}"));
                continue;
            }
            persist_tokens(&state, &account);
            let outcome = crate::wb_tasks::claim_arrived_travel(&account);
            if outcome.action == "claim" && outcome.ok {
                report.ran = true;
                report.travel_claimed += 1;
                report.credit_added += outcome.credit;
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        }

        let daily_due = day_due(&auto.daily, &uid, &today);

        if daily_due {
            if let Err(message) = refresh_if_needed(&mut account) {
                route_failed += 1;
                notes.push(format!("{nickname} 续期失败：{message}"));
                continue;
            }
            persist_tokens(&state, &account);
            report.ran = true;
            report.accounts += 1;

            // 服务端签到状态优先：官方客户端 / 另一台机器签过也能认出来，不重复请求；
            // 查不到再回退本地 activity.jsonl。
            let status = crate::wb_tasks::checkin_status(&account);
            let checked_in = status.as_ref().map_or_else(
                || signed_today.iter().any(|item| item == &uid),
                |item| item.checked_in_today,
            );
            let active = status.as_ref().is_none_or(|item| item.active);
            if !active {
                notes.push(format!("{nickname} 签到活动未开启"));
            } else if checked_in {
                report.checkin += 1;
            } else {
                let outcome = crate::wb_tasks::checkin(&account);
                if outcome.ok {
                    report.checkin += 1;
                } else {
                    checkin_failed += 1;
                    notes.push(format!("{nickname} 签到：{}", outcome.msg));
                }
            }

            let outcome = crate::wb_tasks::run_growth_tasks(&account, 1.0);
            report.credit_added += outcome.earned_credit;
            let task_list_ok = outcome.ok;
            if !outcome.ok {
                task_failed += 1;
                let reason = outcome
                    .logs
                    .last()
                    .cloned()
                    .unwrap_or_else(|| outcome.msg.clone());
                if !reason.is_empty() {
                    notes.push(format!("{nickname} 任务：{reason}"));
                }
            }

            // 窗口内这一轮已经把夜猫子顺手做了；任务清单都没读到时别记，
            // 留给夜间轮再试一次。
            mark_perks(
                &mut auto,
                &uid,
                true,
                night_now && task_list_ok,
                &today,
            )?;
            std::thread::sleep(std::time::Duration::from_millis(1500));
            continue;
        }

        if night_now && day_due(&auto.night, &uid, &today) {
            if let Err(message) = refresh_if_needed(&mut account) {
                route_failed += 1;
                notes.push(format!("{nickname} 续期失败：{message}"));
                continue;
            }
            persist_tokens(&state, &account);
            let outcome = crate::wb_tasks::run_night_owl(&account);
            if outcome.attempted {
                report.ran = true;
                report.accounts += 1;
            }
            if outcome.attempted && outcome.ok {
                report.night += 1;
            }
            report.credit_added += outcome.credit;
            if !outcome.ok {
                night_failed += 1;
                notes.push(format!("{nickname} 夜猫子：{}", outcome.msg));
            }
            mark_perks(&mut auto, &uid, false, true, &today)?;
            std::thread::sleep(std::time::Duration::from_millis(1000));
        }
    }

    if report.ran {
        report.failed = checkin_failed + task_failed + night_failed + route_failed;
        let mut parts = Vec::new();
        if report.checkin > 0 {
            parts.push(format!("签到 {} 个号", report.checkin));
        }
        if report.credit_added > 0 {
            parts.push(format!("新增 +{} 积分", report.credit_added));
        }
        if report.night > 0 {
            parts.push(format!("夜猫子推进 {} 个号", report.night));
        }
        if report.travel_claimed > 0 {
            parts.push(format!("猫猫领奖 {} 个号", report.travel_claimed));
        }
        let mut message = if parts.is_empty() {
            "自动福利已跑完".to_string()
        } else {
            format!("自动福利：{}", parts.join("，"))
        };
        if checkin_failed > 0 {
            notes.push(format!("{checkin_failed} 个号签到失败"));
        }
        if task_failed > 0 {
            notes.push(format!("{task_failed} 个号任务未完成"));
        }
        if !notes.is_empty() {
            let detail = notes.iter().take(3).cloned().collect::<Vec<_>>().join("；");
            message.push_str(&format!(
                "（{detail}{}）",
                if notes.len() > 3 { " …" } else { "" }
            ));
        }
        report.message = message;
    }
    Ok(report)
}

// ---------- 配置 ----------

pub fn load_perks_auto() -> PerksAuto {
    let path = crate::paths::gateway_perks_file();
    let Ok(text) = std::fs::read_to_string(path) else {
        return PerksAuto::default();
    };
    serde_json::from_str(&text).unwrap_or_default()
}

fn save_perks_auto(config: &PerksAuto) -> Result<(), String> {
    let path = crate::paths::gateway_perks_file();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|err| format!("建网关目录失败: {err}"))?;
    }
    let text = serde_json::to_string_pretty(config)
        .map_err(|err| format!("序列化福利自动跑配置失败: {err}"))?;
    crate::fs_util::write_atomic(&path, text.as_bytes())
}

/// 记一个号今天已经跑过。落盘前重读一次，避免把用户这期间关掉的开关又写回去。
fn mark_perks(
    auto: &mut PerksAuto,
    uid: &str,
    daily: bool,
    night: bool,
    today: &str,
) -> Result<(), String> {
    let mut latest = load_perks_auto();
    if daily {
        latest.daily.insert(uid.to_string(), today.to_string());
    }
    if night {
        latest.night.insert(uid.to_string(), today.to_string());
    }
    save_perks_auto(&latest)?;
    *auto = latest;
    Ok(())
}

/// 记一个号刚检查过猫猫领奖。同样落盘前重读，别把并行写入的每日标记冲掉。
fn mark_travel_checked(auto: &mut PerksAuto, uid: &str, now: i64) -> Result<(), String> {
    let mut latest = load_perks_auto();
    latest.travel_checked_at.insert(uid.to_string(), now);
    save_perks_auto(&latest)?;
    *auto = latest;
    Ok(())
}
