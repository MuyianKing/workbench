//! 一次对话请求的编排：解析 → 选号 → 续期 → 发出去 → 按客户端的口味写回来。
//!
//! 这一层**不实现协议**：请求体的归一化是纯函数（本文件的 `normalize_body`），
//! 帧的处理交给 [`crate::wb_sse`]，网络交给 [`crate::wb_api_chat`]。
//! 它只负责把这几段按顺序接起来，并在每一步失败时给出一个 OpenAI 形状的错误。
//!
//! 选号按 `wb_pool` 的优先级顺序：额度用完的号先打标记再换下一个；
//! 不是额度问题的错误不换号，原样翻给调用方。续期失败也会跳到下一个号，
//! 一个坏号不该把整池拖住。

use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};

use crate::common::{key_tail, now_secs};
use crate::wb_account::Account;
use crate::wb_api_chat::{self, ChatCall, UpstreamEvent};
use crate::wb_identity;
use crate::wb_server::{Request, Response};
use crate::wb_sse::{self, Aggregator, Decoder, Frame, Normalizer, DONE_FRAME, STREAM_INTERRUPTED_FRAME};
use crate::wb_usage::{self, UsageRow};

/// 认不出的 429（上游 `code 14003`「模型繁忙 / too many requests」这类）最多再换几个号。
///
/// 只多试一个：限流要是整站的，把整池跑一遍只会让客户端白等 ——
/// 实测一次 429 往返要 2–7 秒，四个号全试最坏多等十几秒。
const THROTTLE_RETRIES: u8 = 1;

/// 11133（`model_param_invalid`）偶发时同号重试的等待。
///
/// 多数 11133 是确定性的请求级拒绝，但线上实测同一段大 prompt 拒前烧了 7.4 秒、
/// 19 秒后重放即成功 —— 说明偶发。换号会丢掉账号级前缀缓存，所以只钉同号重试一次。
const PARAM_INVALID_RETRY_WAIT: Duration = Duration::from_millis(500);

/// 11153 已确认需要「工具结果后补空 assistant」的模型（进程级，重启即清）。
fn after_tools_models() -> &'static Mutex<HashSet<String>> {
    static MODELS: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    MODELS.get_or_init(|| Mutex::new(HashSet::new()))
}

/// 流式停滞上限：两个有效 `data:` 帧之间超过这么久就主动收尾。
///
/// 保活帧（`data: : ping` / `: heartbeat`）在 `Decoder` 里就被丢掉，不产生负载，
/// 所以「连接还在、心跳还在来、正文早停」不会被误判为活跃 —— 这正是要治的场景。
/// 只从**首字出现后**开始计时：首字之前的上游排队 / 模型思考可能 legitimately 很久，
/// 那一段交给 WinHTTP 的 300s 读超时兜底，别在这里误杀慢首帧。
const STREAM_IDLE_TIMEOUT: Duration = Duration::from_secs(120);

/// 处理 `POST /v1/chat/completions`（以及 `/v1/completions` —— 上游只有 chat，
/// 老式 completions 也按 chat 语义走）。
///
/// `api_key` 只用来在流水里记下**调用方用的是哪把钥匙**（末四位），不参与鉴权 ——
/// 那是 `wb_router` 在进这里之前就做完的事。
pub fn chat(request: &Request, accounts: &mut [Account], api_key: &str) -> Response {
    let value: Value = match serde_json::from_slice(&request.body) {
        Ok(value) => value,
        Err(err) => {
            return Response::error(400, "invalid_request_error", &format!("请求体不是 JSON：{err}"))
        }
    };

    let Some(model) = value
        .get("model")
        .and_then(Value::as_str)
        .map(str::to_string)
        .filter(|name| !name.trim().is_empty())
    else {
        return Response::error(400, "invalid_request_error", "缺少 model 字段");
    };

    let wants_stream = value
        .get("stream")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let mut prepared = normalize_body(value);
    // 11153 命中过的模型：出站前直接补空 assistant，不必每条都先吃一次 400
    let after_tools_known = after_tools_models()
        .lock()
        .map(|models| models.contains(&model))
        .unwrap_or(false);
    if after_tools_known {
        reply_after_tools(&mut prepared);
    }
    let mut body = match serde_json::to_string(&prepared) {
        Ok(text) => text,
        Err(err) => {
            return Response::error(500, "internal_error", &format!("重新序列化请求失败：{err}"))
        }
    };
    // 客户端不带会话头时的兜底投名：首条用户消息。会话 id 一稳，上游的前缀缓存才认得
    // 这是同一段对话（见 wb_identity::new_ids 的说明）。
    let content_seed = wb_identity::content_seed(&prepared);

    // 选号：优先级高的先用，整号额度标记与本模型额度标记没过期的都跳过
    // （顺序见 wb_pool）。每次请求都重新取一次 now —— 额度标记的到期判定跟着墙钟走。
    let now = now_secs();
    let order = crate::wb_pool::order(accounts, &model, now);
    if order.is_empty() {
        return unavailable(accounts, &model, now);
    }

    let ua: String = request
        .header("user-agent")
        .unwrap_or("未知")
        .chars()
        .take(120)
        .collect();
    let effort = effort_of(&prepared);
    let api_key_tail = key_tail(api_key);
    let mut last_error: Option<String> = None;
    let mut last_meta: Option<UsageMeta> = None;
    let mut saw_quota = false;
    let mut saw_throttle = false;
    let mut saw_auth_failed = false;
    let mut throttle_retries = 0u8;
    let mut param_invalid_retried = false;
    // 同号重试：钉死这一个号的 id，保住账号级前缀缓存（11133 / 11153）
    let mut pinned: Option<(usize, wb_identity::Ids)> = None;
    let mut order_iter = order.into_iter();

    loop {
        let (index, ids) = match pinned.take() {
            Some(item) => item,
            None => {
                let Some(index) = order_iter.next() else {
                    break;
                };
                let ids = wb_identity::new_ids(
                    accounts[index].product,
                    &accounts[index].uid,
                    request.header("x-conversation-id"),
                    request
                        .header("x-session-id")
                        .or_else(|| prepared.get("conversation_id").and_then(Value::as_str)),
                    None,
                    content_seed.as_deref(),
                );
                (index, ids)
            }
        };
        let account = &mut accounts[index];

        if account.needs_refresh() {
            if let Err(message) = crate::wb_api_auth::refresh(account) {
                // 这个号续不上就先换下一个；一个坏号不该把整池拖住
                last_error = Some(message);
                continue;
            }
            // 续期成功后顺手落盘，下次启动不用再续一次
            let _ = account.save(&crate::paths::gateway_accounts_dir());
        }

        let meta = UsageMeta {
            uid: account.uid.clone(),
            model: model.clone(),
            ua: ua.clone(),
            effort: effort.clone(),
            stream: wants_stream,
            api_key: api_key_tail.clone(),
        };

        // 请求体每个号一份：第一个号失败后还要留给下一个（clone 的是几 KB 的 JSON）
        let mut handle = wb_api_chat::spawn(ChatCall {
            account: account.clone(),
            ids: ids.clone(),
            model: Some(model.clone()),
            body: body.clone(),
        });

        match handle.head() {
            Ok(200) => {
                return if wants_stream {
                    stream_response(handle, meta)
                } else {
                    aggregate_response(handle, meta)
                };
            }
            Ok(status) => {
                let text = drain_text(&mut handle);
                // 上游的限额是按模型的（code 6004）：只挡这一个模型，别的照用。
                // 正文里通常带「将在 … UTC+8 重置」，能解出来就按它，解不出按 24 小时兜底。
                if crate::wb_quota::model_scoped(status, &text) {
                    saw_quota = true;
                    let resets = crate::wb_quota::reset_in_body(&text)
                        .unwrap_or(now + crate::wb_quota::QUOTA_COOLDOWN_SECS);
                    account.mark_model_exhausted(&model, now, resets);
                    let _ = account.save(&crate::paths::gateway_accounts_dir());
                    last_error = Some(text);
                    last_meta = Some(meta);
                    continue;
                }
                if crate::wb_quota::looks_exhausted(status, &text) {
                    // 整号额度用完（余额 / 积分）：打标记后换下一个号重试。
                    // 恢复时间先用正文里的重置时刻；下一次「查余额」拿到企业周期
                    // 结束时间时会覆盖成更准的那一个。
                    saw_quota = true;
                    let resets = crate::wb_quota::reset_in_body(&text)
                        .unwrap_or(now + crate::wb_quota::QUOTA_COOLDOWN_SECS);
                    account.mark_quota_exhausted(now, resets);
                    let _ = account.save(&crate::paths::gateway_accounts_dir());
                    last_error = Some(text);
                    last_meta = Some(meta);
                    continue;
                }
                // 裸 429（上游 code 14003「模型繁忙」这类）：不封号 —— 实测同一个号
                // 几秒后就正常出数 —— 但换一个号再试一次；还被拒就原样报给客户端。
                if status == 429 {
                    let message = upstream_text(status, &text);
                    saw_throttle = true;
                    last_meta = Some(meta);
                    if throttle_retries < THROTTLE_RETRIES {
                        throttle_retries += 1;
                        last_error = Some(message);
                        continue;
                    }
                    if let Some(meta) = last_meta.as_ref() {
                        record(meta, &Capture::new(), false, &error_summary(status, &text));
                    }
                    return Response::error(429, "rate_limit_error", &message);
                }
                if status == 401 || crate::wb_api_billing::is_unauthorized(&text) {
                    // 上游把 token 判失效（本地还没到期）：打标，让这个号退出自动选号；
                    // 显式刷新余额时续期成功后会自动恢复。记账后换下一个号重试。
                    // 错误串用统一友好文案，不把 openresty 的 HTML 长文透传给客户端。
                    account.mark_auth_failed();
                    let _ = account.save(&crate::paths::gateway_accounts_dir());
                    saw_auth_failed = true;
                    last_error = Some(crate::wb_api_billing::AUTH_FAILED_MESSAGE.to_string());
                    last_meta = Some(meta);
                    continue;
                }
                // 11133 / 11153 偶发或请求形态可修：同号重试一次，不换号、不罚号、
                // 不占选号槽位，保住账号级前缀缓存。
                if !param_invalid_retried && is_model_param_invalid(&text) {
                    param_invalid_retried = true;
                    std::thread::sleep(PARAM_INVALID_RETRY_WAIT);
                    pinned = Some((index, ids));
                    last_error = Some(text);
                    last_meta = Some(meta);
                    continue;
                }
                if after_tools_refused(&text) {
                    let mut fixed = prepared.clone();
                    if reply_after_tools(&mut fixed) {
                        if let Ok(next) = serde_json::to_string(&fixed) {
                            body = next;
                            prepared = fixed;
                            if let Ok(mut models) = after_tools_models().lock() {
                                models.insert(model.clone());
                            }
                            pinned = Some((index, ids));
                            last_error = Some(text);
                            last_meta = Some(meta);
                            continue;
                        }
                    }
                    // 形态不符合（例如结尾是 assistant prefill）：这是请求级错误，
                    // 不轮转整池，直接把上游原文透传给客户端
                    record(&meta, &Capture::new(), false, &error_summary(status, &text));
                    return Response::error(status, "upstream_error", &upstream_text(status, &text));
                }
                // 不是额度问题：不换号，原样翻给调用方
                record(&meta, &Capture::new(), false, &error_summary(status, &text));
                return Response::error(status, "upstream_error", &upstream_text(status, &text));
            }
            Err(message) => {
                record(&meta, &Capture::new(), false, &message);
                return Response::error(502, "upstream_error", &message);
            }
        }
    }

    // 走到这里说明每个号都试过了：只有「续期失败」「额度用完」与「限流」三种可能
    if saw_quota {
        if let Some(meta) = last_meta.as_ref() {
            record(meta, &Capture::new(), false, "额度用完");
        }
        return Response::error(
            429,
            "quota_exhausted",
            &format!("{model} 的额度都用完了：已自动跳过这些账号，恢复后会自动放回池子"),
        );
    }
    if saw_throttle {
        let message = last_error.unwrap_or_else(|| "上游限流".to_string());
        if let Some(meta) = last_meta.as_ref() {
            record(meta, &Capture::new(), false, &error_summary(429, &message));
        }
        return Response::error(429, "rate_limit_error", &message);
    }
    if saw_auth_failed {
        let message = last_error.unwrap_or_else(|| crate::wb_api_billing::AUTH_FAILED_MESSAGE.to_string());
        if let Some(meta) = last_meta.as_ref() {
            record(meta, &Capture::new(), false, &error_summary(401, &message));
        }
        return Response::error(
            401,
            "token_expired",
            &format!("{message}；账号已标记为鉴权失败、不再参与自动选号"),
        );
    }
    let message = last_error.unwrap_or_else(|| "没有可用的账号".to_string());
    Response::error(401, "token_expired", &message)
}

/// 池子里一个能用的号都没有时的回复。整号额度用完、这个模型额度用完与
/// 「没登录 / 全停用」分开说，否则用户会以为要重新登录。
fn unavailable(accounts: &[Account], model: &str, now: i64) -> Response {
    if !accounts.is_empty() && accounts.iter().any(|account| account.quota_blocked(now)) {
        return Response::error(
            429,
            "quota_exhausted",
            "没有可用的账号：额度用完的号还没到恢复时间",
        );
    }
    // 整号都好的，只是这个模型被上游按模型限流了 —— 给出最近的一个恢复时刻
    let resets = accounts
        .iter()
        .filter(|account| account.is_ready())
        .flat_map(|account| account.model_quotas(now))
        .filter(|item| item.model == model)
        .map(|item| item.resets_at)
        .min();
    if let Some(at) = resets {
        return Response::error(
            429,
            "quota_exhausted",
            &format!(
                "{model} 的额度都用完了：预计 {} 恢复，先换个模型",
                crate::wb_api_billing::format_wall_clock(at)
            ),
        );
    }
    if accounts.iter().any(|account| account.auth_failed) {
        return Response::error(
            401,
            "token_expired",
            "没有可用的账号：部分账号鉴权失败，在网关页点「刷新积分」续期后自动恢复",
        );
    }
    Response::error(
        503,
        "no_account",
        "没有可用的账号：先去网关页登录一个，或把已停用的账号启用",
    )
}

/// 上游错误正文：空正文时给一句能读的话，别把空串交给客户端。
fn upstream_text(status: u16, text: &str) -> String {
    if text.trim().is_empty() {
        format!("上游返回 HTTP {status}")
    } else {
        text.to_string()
    }
}

/// 落盘的失败摘要：状态码 + 正文前一段（空白压平）。
///
/// 上游用同一个 429 表达「模型繁忙」与「模型额度用完」，不记正文事后分不出来；
/// 但流水会被人翻着看，整段正文（含 requestId）没有留存价值，截断就好。
fn error_summary(status: u16, text: &str) -> String {
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.is_empty() {
        return format!("HTTP {status}");
    }
    let truncated = flat.chars().count() > 200;
    let body: String = flat.chars().take(200).collect();
    if truncated {
        format!("HTTP {status}: {body}…")
    } else {
        format!("HTTP {status}: {body}")
    }
}

/// 一条请求记账时要用的固定信息。
struct UsageMeta {
    uid: String,
    model: String,
    ua: String,
    /// 客户端要求的推理强度（见 `effort_of`）
    effort: String,
    stream: bool,
    /// 网关密钥末四位（见 `key_tail`）
    api_key: String,
}

/// 客户端要求的推理强度。各家客户端把这件事放在不同位置：
/// OpenAI 系的 `reasoning_effort`、有些放在 `reasoning.effort`、还有 `thinking.effort`。
/// 都没有就是空串 —— 依次试，不猜默认档（默认档是服务端的事，不是这次请求的事实）。
fn effort_of(body: &Value) -> String {
    let direct = body
        .get("reasoning_effort")
        .or_else(|| body.get("model_reasoning_effort"))
        .and_then(Value::as_str);
    let nested = body
        .get("reasoning")
        .and_then(|item| item.get("effort"))
        .or_else(|| body.get("thinking").and_then(|item| item.get("effort")))
        .and_then(Value::as_str);
    direct
        .or(nested)
        .unwrap_or("")
        .trim()
        .chars()
        .take(16)
        .collect()
}

/// 从流里捡 token 数、首帧与首字时刻。
struct Capture {
    started: Instant,
    /// 第一个有效 `data:` 帧到达的时刻（上游开始回话），与 ttft 分开记
    first_ms: Option<i64>,
    /// 第一个有正文的帧到达的时刻（首字）
    ttft_ms: Option<i64>,
    prompt: i64,
    completion: i64,
    total: i64,
    cached: i64,
    reasoning: i64,
    /// 上游在末帧给的这次扣费（积分）。没给就一直是 `None`
    credit: Option<f64>,
}

impl Capture {
    fn new() -> Self {
        Self {
            started: Instant::now(),
            first_ms: None,
            ttft_ms: None,
            prompt: 0,
            completion: 0,
            total: 0,
            cached: 0,
            reasoning: 0,
            credit: None,
        }
    }

    /// 第一个有效 data 帧（上游开始回话）记一次，后面不重复。
    fn see_frame(&mut self) {
        if self.first_ms.is_none() {
            self.first_ms = Some(self.started.elapsed().as_millis() as i64);
        }
    }

    fn see(&mut self, chunk: &Value) {
        if self.ttft_ms.is_none() && has_content(chunk) {
            self.ttft_ms = Some(self.started.elapsed().as_millis() as i64);
        }
        if let Some(usage) = chunk.get("usage").filter(|value| !value.is_null()) {
            let numbers = wb_usage::parse_usage(usage);
            // 末帧的 token 数才算准；前面偶尔带 0
            if numbers.total >= self.total {
                self.prompt = numbers.prompt;
                self.completion = numbers.completion;
                self.total = numbers.total;
                self.cached = numbers.cached;
                self.reasoning = numbers.reasoning;
            }
            if let Some(credit) = wb_usage::parse_credit(usage) {
                self.credit = Some(credit);
            }
        }
    }
}

fn has_content(chunk: &Value) -> bool {
    chunk
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|list| list.first())
        .and_then(|choice| choice.get("delta"))
        .and_then(Value::as_object)
        .map(|delta| {
            delta
                .get("content")
                .and_then(Value::as_str)
                .map(|text| !text.is_empty())
                .unwrap_or(false)
        })
        .unwrap_or(false)
}

fn record(meta: &UsageMeta, capture: &Capture, ok: bool, error: &str) {
    let duration = capture.started.elapsed().as_millis() as i64;
    let row = UsageRow {
        ts: now_secs(),
        uid: meta.uid.clone(),
        machine: crate::sync::host_name(),
        model: meta.model.clone(),
        prompt_tokens: capture.prompt,
        completion_tokens: capture.completion,
        total_tokens: capture.total,
        cached_tokens: capture.cached,
        // 首帧：老流水没记过这一项，按首字回落（最早只到首字那帧；没有就按总耗时）
        first_ms: capture.first_ms.or(capture.ttft_ms).unwrap_or(duration),
        ttft_ms: capture.ttft_ms.unwrap_or(duration),
        duration_ms: duration,
        ok,
        error: error.to_string(),
        ua: meta.ua.clone(),
        effort: meta.effort.clone(),
        stream: Some(meta.stream),
        reasoning_tokens: capture.reasoning,
        credit: capture.credit,
        api_key: meta.api_key.clone(),
        // 估算花费在记账时折一次并落盘：价表以后会改，这一行记的是当时那笔账
        cost_cny: wb_usage::cost_for(&meta.model, capture.prompt, capture.completion)
            .map(wb_usage::round2),
    };
    // 记账失败不打断用户：账本的问题不该让对话报错
    let _ = wb_usage::append(&row);
}


/// 流式：上游已经回了 200，这里只管把帧翻出去。
fn stream_response(mut handle: wb_api_chat::StreamHandle, meta: UsageMeta) -> Response {
    Response::sse(move |writer| {
        let mut decoder = Decoder::new();
        let mut normalizer = Normalizer::new();
        let mut capture = Capture::new();
        let mut emitted = false;
        let mut saw_done = false;
        let mut failure: Option<String> = None;
        // 最近一个有效 `data:` 帧的时刻。心跳（`:` 注释 / `data: : ping`）在
        // Decoder 里被丢掉、不产生 payload，所以不会更新它 —— 这正是停滞判据的关键。
        let mut last_frame = Instant::now();

        loop {
            // 首字之前不启用停滞计时：上游排队 / 模型思考可能 legitimately 很久，
            // 那一段交给 WinHTTP 的 300s 读超时。首字出现后才开始数 120s。
            // 而且每次都从「上一个有效帧」重算剩余时间 —— 心跳虽然会唤醒 recv，
            // 但不会重置 `last_frame`，所以攒够 120s 无正文照样触发。
            let event: Option<UpstreamEvent> = if capture.ttft_ms.is_some() {
                let remaining = STREAM_IDLE_TIMEOUT.checked_sub(last_frame.elapsed());
                match remaining {
                    None => None, // 已经超时，下面的 idle 检查会收尾
                    Some(wait) => handle.next_timeout(wait).unwrap_or_default(),
                }
            } else {
                // 首字之前：阻塞等下一个事件，不启用停滞计时
                handle.next()
            };
            // ttft 已出现、且上一个有效帧到现在超过上限：主动收尾
            let idle = capture.ttft_ms.is_some() && last_frame.elapsed() >= STREAM_IDLE_TIMEOUT;
            if idle {
                handle.stop();
                let message = format!(
                    "上游流式响应停滞超过 {} 秒，已主动结束",
                    STREAM_IDLE_TIMEOUT.as_secs()
                );
                writer.write_text(&wb_sse::frame_text(&serde_json::json!({
                    "error": {
                        "message": &message,
                        "type": "upstream_error",
                        "code": "stream_idle_timeout"
                    }
                })))?;
                writer.write_text(DONE_FRAME)?;
                record(&meta, &capture, false, &message);
                return Ok(());
            }
            let Some(event) = event else { break };
            let UpstreamEvent::Chunk(bytes) = event else {
                continue;
            };
            let payloads = decoder.push(&bytes);
            // 只有真正解出 `data:` 帧才算活跃：纯保活心跳在 Decoder 里被丢掉，
            // 解出的 payload 为空，不会刷新停滞计时。
            if !payloads.is_empty() {
                last_frame = Instant::now();
                capture.see_frame();
            }
            for payload in payloads {
                if !emit(
                    &payload,
                    writer,
                    &mut normalizer,
                    &mut capture,
                    &mut emitted,
                    &mut saw_done,
                    &mut failure,
                )? {
                    record(
                        &meta,
                        &capture,
                        failure.is_none(),
                        failure.as_deref().unwrap_or(""),
                    );
                    return Ok(());
                }
            }
        }
        for payload in decoder.finish() {
            if !emit(
                &payload,
                writer,
                    &mut normalizer,
                    &mut capture,
                    &mut emitted,
                    &mut saw_done,
                    &mut failure,
                )? {
                record(
                    &meta,
                    &capture,
                    failure.is_none(),
                    failure.as_deref().unwrap_or(""),
                );
                return Ok(());
            }
        }

        // 一帧有效内容都没有：按上游空流报错，别让客户端干等
        if !emitted {
            writer.write_text(&wb_sse::frame_text(&serde_json::json!({
                "error": {
                    "message": "上游返回了空流",
                    "type": "upstream_error",
                    "code": "empty_stream"
                }
            })))?;
            writer.write_text(DONE_FRAME)?;
            record(&meta, &capture, false, "上游返回了空流");
            return Ok(());
        }
        writer.write_text(DONE_FRAME)?;
        // 上游断流（没给 [DONE] 也没给 finish_reason）：补结构化 error 帧，
        // 让 Agent 客户端按失败重试，而不是当正常结束或撞输出上限。
        // 零输出流已在上面按空流报错，这里必然有正文，补帧是安全的。
        if !saw_done && failure.is_none() {
            writer.write_text(STREAM_INTERRUPTED_FRAME)?;
            record(
                &meta,
                &capture,
                false,
                "上游流式响应中断（未收到 [DONE] 或 finish_reason）",
            );
            return Ok(());
        }
        record(
            &meta,
            &capture,
            failure.is_none(),
            failure.as_deref().unwrap_or(""),
        );
        Ok(())
    })
}

/// 处理一帧。返回 false 表示这一轮该收尾了；`failure` 记下流内错误，
/// 让调用方按失败记账（否则上游 200 之后的 error 帧会被算成成功）。
fn emit(
    payload: &str,
    writer: &mut crate::wb_server::ChunkedWriter<'_>,
    normalizer: &mut Normalizer,
    capture: &mut Capture,
    emitted: &mut bool,
    saw_done: &mut bool,
    failure: &mut Option<String>,
) -> Result<bool, String> {
    match wb_sse::parse_frame(payload) {
        Frame::Done => {
            writer.write_text(DONE_FRAME)?;
            // 上游自己给了结束标记：到此为止，外层不要再补一个
            *emitted = true;
            *saw_done = true;
            Ok(false)
        }
        Frame::Error { code, message } => {
            writer.write_text(&wb_sse::frame_text(&serde_json::json!({
                "error": { "message": &message, "type": "upstream_error", "code": &code }
            })))?;
            writer.write_text(DONE_FRAME)?;
            *emitted = true;
            *failure = Some(match code {
                Some(code) => format!("{message}（code {code}）"),
                None => message,
            });
            Ok(false)
        }
        Frame::Ignore => Ok(true),
        Frame::Json(chunk) => {
            if let Some(message) = chunk_failure(&chunk) {
                *failure = Some(message);
            }
            capture.see(&chunk);
            if let Some(clean) = normalizer.normalize(&chunk) {
                writer.write_text(&wb_sse::frame_text(&clean))?;
                *emitted = true;
            }
            Ok(true)
        }
    }
}

/// 11133 家族判定：与 `11103`（后端未启用）等其它 `ErrModelParamInvalid` 区分开，
/// 只有 11133 家族实测会偶发，值得同号重试一次。
fn is_model_param_invalid(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    for marker in [
        "\"code\":11133",
        "\"code\": 11133",
        "\"code\":\"11133",
        "\"code\": \"11133",
        "\"code\":\" 11133",
        "\"code\": '11133",
    ] {
        if let Some(pos) = lower.find(marker) {
            let rest = &lower[pos + marker.len()..];
            let next = rest.chars().next();
            if next.map(|ch| !ch.is_ascii_digit()).unwrap_or(true)
                && (marker.contains('"') || rest.starts_with('"') || rest.starts_with(' '))
            {
                return true;
            }
        }
    }
    lower.contains("model_param_invalid")
        || lower.contains("invalid request parameters")
        || lower.contains("request parameters do not meet the current model requirements")
}

/// 11153「the conversation must end with a user message」判定。
/// 末尾数字收口，避免 `111530` 这类更长数字误命中。
fn after_tools_refused(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    if lower.contains("must end with a user message") {
        return true;
    }
    for marker in ["\"code\":11153", "\"code\": 11153", "\"code\":\"11153", "\"code\": \"11153"] {
        if let Some(pos) = lower.find(marker) {
            let rest = &lower[pos + marker.len()..];
            let next = rest.chars().next();
            if next.map(|ch| !ch.is_ascii_digit()).unwrap_or(true) {
                return true;
            }
        }
    }
    false
}

/// 工具结果后直接跟尾部 user 时，在两者之间插一条空 assistant（11153 抢救）。
/// 只认「结尾是若干 user、其前紧邻一条 tool」的形态；结尾是 assistant（prefill）
/// 或全是 user 的不碰 —— 那是客户端自己的形态，上游照旧拒绝。
fn reply_after_tools(value: &mut Value) -> bool {
    let Some(messages) = value
        .get_mut("messages")
        .and_then(Value::as_array_mut)
    else {
        return false;
    };
    let mut i = messages.len();
    while i > 0 {
        let role = messages[i - 1]
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if role != "user" {
            break;
        }
        i -= 1;
    }
    if i == 0 || i >= messages.len() {
        return false;
    }
    let prev = messages[i - 1]
        .get("role")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if prev != "tool" {
        return false;
    }
    messages.insert(i, json!({"role": "assistant", "content": ""}));
    true
}

/// 上游把错误塞进普通 JSON 帧的两种形状：顶层 `error`，或
/// `finish_reason: "error"`。
fn chunk_failure(chunk: &Value) -> Option<String> {
    if let Some(error) = chunk.get("error") {
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("上游流内错误");
        return Some(message.to_string());
    }
    let failed = chunk
        .get("choices")
        .and_then(Value::as_array)
        .map(|choices| {
            choices.iter().any(|choice| {
                choice.get("finish_reason").and_then(Value::as_str) == Some("error")
            })
        })
        .unwrap_or(false);
    if failed {
        Some("上游流内错误".to_string())
    } else {
        None
    }
}

/// 非流式：把整条流聚合成一个 `chat.completion`。上游已经回了 200。
fn aggregate_response(mut handle: wb_api_chat::StreamHandle, meta: UsageMeta) -> Response {
    let mut decoder = Decoder::new();
    let mut aggregator = Aggregator::new();
    let mut capture = Capture::new();
    let mut saw_done = false;
    let mut failure: Option<String> = None;

    while let Some(event) = handle.next() {
        let UpstreamEvent::Chunk(bytes) = event else {
            continue;
        };
        for payload in decoder.push(&bytes) {
            match wb_sse::parse_frame(&payload) {
                Frame::Done => {
                    saw_done = true;
                    break;
                }
                Frame::Error { code, message } => {
                    let message = match code {
                        Some(code) => format!("{message}（code {code}）"),
                        None => message,
                    };
                    record(&meta, &capture, false, &message);
                    return Response::error(502, "upstream_error", &message);
                }
                Frame::Ignore => {}
                Frame::Json(chunk) => {
                    if let Some(message) = chunk_failure(&chunk) {
                        failure = Some(message);
                    }
                    capture.see(&chunk);
                    aggregator.push(&chunk);
                }
            }
        }
        if saw_done {
            break;
        }
    }

    // 没等到 [DONE] 就是被截断了：聚合时丢掉半截工具调用
    record(
        &meta,
        &capture,
        failure.is_none(),
        failure.as_deref().unwrap_or(""),
    );
    Response::json(&aggregator.finish(!saw_done))
}

fn drain_text(handle: &mut wb_api_chat::StreamHandle) -> String {
    let mut bytes: Vec<u8> = Vec::new();
    while let Some(event) = handle.next() {
        if let UpstreamEvent::Chunk(piece) = event {
            bytes.extend_from_slice(&piece);
            if bytes.len() > 64 << 10 {
                break;
            }
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// 请求体归一化。**只做上游要求的那几件事**，不偷偷改写用户的消息：
/// 1. 强制 `stream: true` —— 上游拒绝非流式（这是硬要求，不是优化）；
/// 2. 缺 `stream_options.include_usage` 就补上，否则拿不到 token 数；
/// 3. `developer` 角色改 `system` —— 上游只认 system；
/// 4. `messages[].content` 的 `null` / 缺失 / `[]` 归一成 `""` —— 上游只认空串，
///    其余形态回 400 / `code 4001`；
/// 5. `tool_choice` / `tools` / `stop` 收敛成上游认的形状（对象形式的 tool_choice、
///    无效的 function.name、字符串 stop 都会 11101 / 11133）；
/// 6. 要求显式思考档位的模型（glm-5.1）补目录默认档（缺档 / 关思考会 11150）。
///
/// 指纹清洗与 reasoning 内容归一在 [`crate::wb_sanitize`]。
pub fn normalize_body(mut value: Value) -> Value {
    let Some(object) = value.as_object_mut() else {
        return value;
    };

    object.insert("stream".to_string(), Value::Bool(true));

    let needs_usage = object
        .get("stream_options")
        .and_then(Value::as_object)
        .map(|options| !options.contains_key("include_usage"))
        .unwrap_or(true);
    if needs_usage {
        let mut options = object
            .get("stream_options")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        options.insert("include_usage".to_string(), Value::Bool(true));
        object.insert("stream_options".to_string(), Value::Object(options));
    }

    if let Some(messages) = object.get_mut("messages").and_then(Value::as_array_mut) {
        for message in messages {
            let Some(entry) = message.as_object_mut() else {
                continue;
            };
            let is_developer = entry
                .get("role")
                .and_then(Value::as_str)
                .map(|role| role == "developer")
                .unwrap_or(false);
            if is_developer {
                entry.insert("role".to_string(), Value::String("system".to_string()));
            }
            // 上游只认 content:"" 这一种「无内容」写法；null / 缺字段 / [] 一律
            // 400 code=4001，换号重试无效（同型缺陷 workbuddy2api-panel b5ca65c）。
            // 带 tool_calls 的 assistant 本可省 content，但补 "" 同样 200。
            let empty_content = match entry.get("content") {
                None | Some(Value::Null) => true,
                Some(Value::Array(parts)) => parts.is_empty(),
                _ => false,
            };
            if empty_content {
                entry.insert("content".to_string(), Value::String(String::new()));
            }
        }
    }

    let model = object
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    normalize_tool_choice(object);
    normalize_tools(object);
    normalize_stop(object);
    ensure_explicit_effort(object, &model);

    // 上游的渠道校验会拦 Claude Code / Codex 的 system 模板句；reasoning 片段与
    // DeepSeek 的 reasoning_content 也在这里归一。见 wb_sanitize 的文件头。
    crate::wb_sanitize::sanitize_body(&mut value);

    value
}

/// `tool_choice` 上游只认字符串。对象形式（OpenAI 规范允许）要降级：
/// `{"type":"function","function":{"name":…}}` → 函数名；`auto` / `required` / `none`
/// 收敛成同名字符串。`none` 时**不删 tools** —— 删了模型会失去工具签名，
/// 把调用退化成正文里的伪 JSON，Agent 客户端反而空转。
fn normalize_tool_choice(object: &mut Map<String, Value>) {
    let Some(value) = object.get("tool_choice").cloned() else {
        return;
    };
    let replacement = match &value {
        Value::String(text) => {
            let lower = text.trim().to_ascii_lowercase();
            if lower == "none" {
                Some(Value::String("none".into()))
            } else {
                Some(value.clone())
            }
        }
        Value::Object(choice) => {
            let kind = choice
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            match kind.as_str() {
                "none" => Some(Value::String("none".into())),
                "auto" | "required" => Some(Value::String(kind)),
                "function" => {
                    let name = choice
                        .get("function")
                        .and_then(|function| function.get("name"))
                        .and_then(Value::as_str)
                        .or_else(|| choice.get("name").and_then(Value::as_str))
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    Some(Value::String(if name.is_empty() {
                        "auto".into()
                    } else {
                        name
                    }))
                }
                _ => None,
            }
        }
        _ => None,
    };
    match replacement {
        Some(value) => {
            object.insert("tool_choice".to_string(), value);
        }
        None => {
            object.remove("tool_choice");
        }
    }
}

/// `tools` 收敛成上游的 function schema。上游客不认的东西一律丢掉：
/// 空 `function`、裸服务端工具（`{"type":"web_search"}`）、不合法的 function.name、
/// 重名。全部不可用时连 `tools` / `tool_choice` 一起删，避免上游按路径报 11133。
fn normalize_tools(object: &mut Map<String, Value>) {
    // 老客户端可能还发根级 `functions`。
    if !object.contains_key("tools") {
        if let Some(Value::Array(functions)) = object.remove("functions") {
            let tools: Vec<Value> = functions
                .into_iter()
                .filter(Value::is_object)
                .map(|function| serde_json::json!({"type": "function", "function": function}))
                .collect();
            if !tools.is_empty() {
                object.insert("tools".to_string(), Value::Array(tools));
            }
        }
    }

    let Some(Value::Array(tools)) = object.get("tools").cloned() else {
        object.remove("tools");
        object.remove("tool_choice");
        return;
    };

    let mut seen = std::collections::HashSet::new();
    let mut normalized = Vec::new();
    for tool in tools {
        let Some(item) = tool.as_object() else {
            continue;
        };
        let (mut function, wrapped) = if let Some(existing) = item
            .get("function")
            .and_then(Value::as_object)
        {
            (existing.clone(), false)
        } else if item.contains_key("name") {
            let mut function = Map::new();
            for key in ["name", "description", "parameters", "strict"] {
                if let Some(value) = item.get(key) {
                    function.insert(key.to_string(), value.clone());
                }
            }
            (function, true)
        } else {
            continue;
        };
        let parameters_ok = function
            .get("parameters")
            .map(Value::is_object)
            .unwrap_or(false);
        if !parameters_ok {
            function.insert(
                "parameters".to_string(),
                serde_json::json!({"type": "object", "properties": {}}),
            );
        }
        let name = function
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if !valid_tool_name(&name) || !seen.insert(name) {
            continue;
        }
        let mut entry = if wrapped { Map::new() } else { item.clone() };
        entry.insert("type".to_string(), Value::String("function".into()));
        entry.insert("function".to_string(), Value::Object(function));
        normalized.push(Value::Object(entry));
    }

    if normalized.is_empty() {
        object.remove("tools");
        object.remove("tool_choice");
    } else {
        object.insert("tools".to_string(), Value::Array(normalized));
    }
}

fn valid_tool_name(name: &str) -> bool {
    let length = name.chars().count();
    (1..=64).contains(&length)
        && name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
}

/// OpenAI 的 `stop` 既可以是字符串也可以是数组；上游把该字段定死成 `[]string`，
/// 收到字符串直接 11101。单字符串 = 单元素数组，语义完全等价。
fn normalize_stop(object: &mut Map<String, Value>) {
    let Some(value) = object.remove("stop") else {
        return;
    };
    let normalized = match value {
        Value::String(text) if !text.is_empty() => Some(Value::Array(vec![Value::String(text)])),
        Value::Array(items) => {
            let kept: Vec<Value> = items
                .into_iter()
                .filter(|item| item.as_str().map(|text| !text.is_empty()).unwrap_or(false))
                .collect();
            if kept.is_empty() {
                None
            } else {
                Some(Value::Array(kept))
            }
        }
        _ => None,
    };
    if let Some(value) = normalized {
        object.insert("stop".to_string(), value);
    }
}

/// 上游要求显式思考档位的模型。实测 glm-5.1 缺档 / 关思考一律 400 / 11150。
const EXPLICIT_EFFORT_MODELS: [&str; 1] = ["glm-5.1"];

fn ensure_explicit_effort(object: &mut Map<String, Value>, model: &str) {
    if !EXPLICIT_EFFORT_MODELS
        .iter()
        .any(|item| model.eq_ignore_ascii_case(item))
    {
        return;
    }
    let disabled = object
        .get("thinking")
        .and_then(|item| item.get("type"))
        .and_then(Value::as_str)
        .map(|kind| kind.trim().eq_ignore_ascii_case("disabled"))
        .unwrap_or(false);
    if disabled {
        object.remove("thinking");
    }
    let key = if object.contains_key("reasoning_effort") {
        "reasoning_effort"
    } else if object.contains_key("reasoningEffort") {
        "reasoningEffort"
    } else {
        "reasoning_effort"
    };
    let current = object
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if !current.is_empty() && !is_off_effort(&current) {
        return;
    }
    let effort = default_effort_for(model).unwrap_or_else(|| "medium".to_string());
    object.insert(key.to_string(), Value::String(effort));
}

fn is_off_effort(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "off" | "none" | "disabled" | "disable"
    )
}

/// 目录里的默认档；目录没声明就交给调用方兜底 `medium`。
fn default_effort_for(model: &str) -> Option<String> {
    let entry = crate::wb_models::cached()
        .into_iter()
        .find(|item| item.id.eq_ignore_ascii_case(model))?;
    if !entry.default_effort.trim().is_empty() {
        return Some(entry.default_effort);
    }
    entry.efforts.first().cloned()
}

/// `GET /v1/models`。优先给缓存里的真实目录（用户点「重新获取」时拉的，见 `wb_models`）；
/// 一次都没拉过才回落种子清单 —— 首启时别让客户端拿到空数组。
pub fn models() -> Response {
    let cached = crate::wb_models::cached();
    let ids: Vec<String> = if cached.is_empty() {
        SEED_MODELS.iter().map(|id| (*id).to_string()).collect()
    } else {
        cached.into_iter().map(|item| item.id).collect()
    };
    let list: Vec<Value> = ids
        .iter()
        .map(|id| {
            serde_json::json!({
                "id": id,
                "object": "model",
                "owned_by": "workbuddy",
            })
        })
        .collect();
    Response::json(&serde_json::json!({
        "object": "list",
        "data": list,
    }))
}

/// 首启兜底清单：**只在一次都没拉过上游目录时**给 `/v1/models` 用（免得客户端拿到空数组）。
/// 真实目录由 `wb_models` 拉并缓存，界面只读那一份。
const SEED_MODELS: [&str; 4] = ["hy3", "hy4-preview-f", "glm-5.2", "deepseek-v4.1-flash"];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wb_server::Body;

    fn body(value: Value) -> Value {
        normalize_body(value)
    }

    /// 首帧在第一个有效 data 帧就记下，之后不重复；首字只认有正文的帧
    #[test]
    fn 首帧与首字分开记() {
        let mut capture = Capture::new();
        // role 帧：有效 data 帧但不是正文 —— 记首帧、不记首字
        capture.see_frame();
        capture.see(&serde_json::json!({
            "choices": [{"index": 0, "delta": {"role": "assistant"}}]
        }));
        assert!(capture.first_ms.is_some());
        assert!(capture.ttft_ms.is_none());
        // 带正文的帧：记首字
        capture.see(&serde_json::json!({
            "choices": [{"index": 0, "delta": {"content": "你好"}}]
        }));
        assert!(capture.ttft_ms.is_some());
        let first = capture.ttft_ms;
        // 后续正文不覆盖首字
        capture.see(&serde_json::json!({
            "choices": [{"index": 0, "delta": {"content": "世界"}}]
        }));
        assert_eq!(capture.ttft_ms, first);
    }

    #[test]
    fn 心跳帧不算正文() {
        assert!(!has_content(&serde_json::json!({
            "choices": [{"index": 0, "delta": {"role": "assistant"}}]
        })));
        assert!(!has_content(&serde_json::json!({
            "choices": [{"index": 0, "delta": {"content": ""}}]
        })));
        assert!(has_content(&serde_json::json!({
            "choices": [{"index": 0, "delta": {"content": "x"}}]
        })));
    }

    /// 三家客户端的写法都认；都没有就是空串（不替服务端猜一个默认档）
    #[test]
    fn 推理强度从哪个字段来都认() {
        assert_eq!(effort_of(&serde_json::json!({ "reasoning_effort": "max" })), "max");
        assert_eq!(
            effort_of(&serde_json::json!({ "reasoning": { "effort": "high" } })),
            "high"
        );
        assert_eq!(
            effort_of(&serde_json::json!({ "thinking": { "effort": "low" } })),
            "low"
        );
        assert_eq!(effort_of(&serde_json::json!({})), "");
    }

    /// 流水会被人翻着看，整把密钥不该躺在里面
    #[test]
    fn 密钥只记末四位() {
        assert_eq!(key_tail("wbg-0123456789abcdef"), "…cdef");
        assert_eq!(key_tail(""), "");
        assert_eq!(key_tail("ab"), "ab");
    }

    #[test]
    fn 强制_stream_并补上用量选项() {
        let out = body(serde_json::json!({
            "model": "glm-5.2",
            "messages": [{"role": "user", "content": "hi"}],
            "stream": false
        }));
        assert_eq!(out["stream"], true);
        assert_eq!(out["stream_options"]["include_usage"], true);
    }

    #[test]
    fn 已有的_stream_options_被保留() {
        let out = body(serde_json::json!({
            "stream": true,
            "stream_options": {"include_usage": false, "other": 1}
        }));
        // 客户端明说了 false 就不改它 —— 那是它的选择
        assert_eq!(out["stream_options"]["include_usage"], false);
        assert_eq!(out["stream_options"]["other"], 1);
    }

    #[test]
    fn developer_角色改成_system() {
        let out = body(serde_json::json!({
            "messages": [
                {"role": "developer", "content": "规则"},
                {"role": "user", "content": "hi"}
            ]
        }));
        assert_eq!(out["messages"][0]["role"], "system");
        assert_eq!(out["messages"][1]["role"], "user");
    }

    #[test]
    fn 出站前清洗_system_里的渠道指纹() {
        let out = body(serde_json::json!({
            "model": "glm-5.2",
            "messages": [{
                "role": "system",
                "content": "Main branch (you will usually use this for PRs): main"
            }]
        }));
        assert_eq!(
            out["messages"][0]["content"],
            "Default branch (you will usually use this for PRs): main"
        );
    }

    /// 非额度失败也要留下上游的说法：同一个 429 既可能是模型繁忙，也可能是额度用完
    #[test]
    fn 失败摘要带正文前一段_超长截断() {
        assert_eq!(error_summary(500, ""), "HTTP 500");
        assert_eq!(
            error_summary(400, "{\"msg\":\"a\n b\"}"),
            "HTTP 400: {\"msg\":\"a b\"}"
        );
        let long = "中".repeat(300);
        let summary = error_summary(429, &long);
        assert!(summary.starts_with("HTTP 429: 中中"));
        assert!(summary.ends_with('…'));
        assert_eq!(
            summary.chars().count(),
            "HTTP 429: ".chars().count() + 200 + 1
        );
    }

    #[test]
    fn 非对象请求体原样返回() {
        let out = body(serde_json::json!("字符串"));
        assert_eq!(out, serde_json::json!("字符串"));
    }

    #[test]
    fn 缺_model_时给_400() {
        let request = Request {
            method: "POST".into(),
            path: "/v1/chat/completions".into(),
            query: String::new(),
            headers: Vec::new(),
            body: br#"{"messages":[]}"#.to_vec(),
        };
        let response = chat(&request, &mut [], "");
        assert_eq!(response.status, 400);
    }

    #[test]
    fn 没有可用账号时给_503() {
        let request = Request {
            method: "POST".into(),
            path: "/v1/chat/completions".into(),
            query: String::new(),
            headers: Vec::new(),
            body: br#"{"model":"glm-5.2","messages":[]}"#.to_vec(),
        };
        let response = chat(&request, &mut [], "");
        assert_eq!(response.status, 503);
    }

    #[test]
    fn 模型清单是_openai_形状() {
        let response = models();
        assert_eq!(response.status, 200);
        let Body::Bytes(bytes) = &response.body else {
            panic!("模型清单不该是流");
        };
        let value: Value = serde_json::from_slice(bytes).unwrap();
        assert_eq!(value["object"], "list");
        assert!(value["data"].as_array().unwrap().len() >= 4);
        assert_eq!(value["data"][0]["object"], "model");
    }

    #[test]
    fn glm_5_1_缺档补默认档并去掉关思考() {
        let out = body(serde_json::json!({
            "model": "glm-5.1",
            "thinking": {"type": "disabled"},
            "messages": [{"role": "user", "content": "hi"}]
        }));
        assert!(out.get("thinking").is_none());
        let effort = out["reasoning_effort"].as_str().unwrap();
        assert!(!effort.is_empty() && effort != "none");
    }

    #[test]
    fn glm_5_1_显式档位不被覆盖() {
        let out = body(serde_json::json!({
            "model": "glm-5.1",
            "reasoning_effort": "high",
            "messages": [{"role": "user", "content": "hi"}]
        }));
        assert_eq!(out["reasoning_effort"], "high");
    }

    #[test]
    fn 字符串_stop_归一成数组() {
        let out = body(serde_json::json!({"model": "glm-5.2", "stop": "END"}));
        assert_eq!(out["stop"], serde_json::json!(["END"]));
        let out = body(serde_json::json!({"model": "glm-5.2", "stop": ""}));
        assert!(out.get("stop").is_none());
        let out = body(serde_json::json!({"model": "glm-5.2", "stop": ["END", "", 1]}));
        assert_eq!(out["stop"], serde_json::json!(["END"]));
    }

    #[test]
    fn tool_choice_对象降级成字符串() {
        let out = body(serde_json::json!({
            "model": "glm-5.2",
            "tools": [{"type": "function", "function": {"name": "Read"}}],
            "tool_choice": {"type": "function", "function": {"name": "Read"}}
        }));
        assert_eq!(out["tool_choice"], "Read");
        let out = body(serde_json::json!({
            "model": "glm-5.2",
            "tools": [{"type": "function", "function": {"name": "Read"}}],
            "tool_choice": {"type": "none"}
        }));
        assert_eq!(out["tool_choice"], "none");
        assert!(out["tools"].as_array().is_some(), "none 时不该删 tools");
    }

    #[test]
    fn 无效工具声明被丢掉_参数补空_schema() {
        let out = body(serde_json::json!({
            "model": "glm-5.2",
            "tools": [
                {"type": "web_search"},
                {"type": "function", "function": {"name": "bad name"}},
                {"type": "function", "function": {"name": "Read"}},
                {"type": "function", "function": {"name": "Read"}},
                {"name": "Write", "description": "写文件"}
            ]
        }));
        let tools = out["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 2);
        assert_eq!(tools[0]["function"]["name"], "Read");
        assert_eq!(
            tools[0]["function"]["parameters"],
            serde_json::json!({"type": "object", "properties": {}})
        );
        assert_eq!(tools[1]["function"]["name"], "Write");
        assert_eq!(tools[1]["type"], "function");
    }

    #[test]
    fn 工具全部不可用时连_tool_choice_一起删() {
        let out = body(serde_json::json!({
            "model": "glm-5.2",
            "tools": [{"type": "web_search"}],
            "tool_choice": "auto"
        }));
        assert!(out.get("tools").is_none());
        assert!(out.get("tool_choice").is_none());
    }

    #[test]
    fn content_为_null_缺失与空数组时归一成空串() {
        let out = body(serde_json::json!({
            "model": "glm-5.2",
            "messages": [
                {"role": "system"},
                {"role": "user", "content": null},
                {"role": "assistant", "content": [], "tool_calls": []},
                {"role": "tool", "content": "ok"},
                {"role": "user", "content": [{"type": "text", "text": "你好"}]}
            ]
        }));
        let messages = out["messages"].as_array().unwrap();
        assert_eq!(messages[0]["content"], "");
        assert_eq!(messages[1]["content"], "");
        assert_eq!(messages[2]["content"], "");
        assert_eq!(messages[3]["content"], "ok");
        assert_eq!(messages[4]["content"][0]["text"], "你好");
    }

    #[test]
    fn 错误码家族判定区分偶发与确定性() {
        assert!(is_model_param_invalid(
            r#"{"code":11133,"msg":"the request parameters were rejected by the model provider"}"#
        ));
        assert!(is_model_param_invalid(r#"{"code": "11133"}"#));
        assert!(is_model_param_invalid(r#"{"extError":{"code":"model_param_invalid"}}"#));
        assert!(!is_model_param_invalid(r#"{"code":11103,"msg":"backend not enabled"}"#));
        assert!(!is_model_param_invalid(r#"{"code":111330,"msg":"other"}"#));

        assert!(after_tools_refused(
            r#"{"code":11153,"msg":"the conversation must end with a user message"}"#
        ));
        assert!(after_tools_refused(r#"{"code": "11153"}"#));
        assert!(!after_tools_refused(r#"{"code":111530}"#));
        assert!(!after_tools_refused(r#"{"code":11133}"#));
    }

    #[test]
    fn 一一一五三只在工具结果与尾部_user_间插空_assistant() {
        let mut value = serde_json::json!({
            "messages": [
                {"role": "user", "content": "hi"},
                {"role": "tool", "tool_call_id": "c1", "content": "ok"},
                {"role": "user", "content": "continue"}
            ]
        });
        assert!(reply_after_tools(&mut value));
        let messages = value["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 4);
        assert_eq!(messages[2], serde_json::json!({"role": "assistant", "content": ""}));

        // 结尾是 assistant（prefill）不碰
        let mut prefill = serde_json::json!({
            "messages": [{"role": "user", "content": "hi"}, {"role": "assistant", "content": "x"}]
        });
        assert!(!reply_after_tools(&mut prefill));
        // 尾部 user 之前不是 tool 不碰
        let mut plain = serde_json::json!({
            "messages": [{"role": "user", "content": "a"}, {"role": "user", "content": "b"}]
        });
        assert!(!reply_after_tools(&mut plain));
    }

    #[test]
    fn 流内错误帧被认出来() {
        assert_eq!(
            chunk_failure(&serde_json::json!({"error": {"message": "boom"}})).as_deref(),
            Some("boom")
        );
        assert!(chunk_failure(&serde_json::json!({
            "choices": [{"delta": {}, "finish_reason": "error"}]
        }))
        .is_some());
        assert!(chunk_failure(&serde_json::json!({
            "choices": [{"delta": {"content": "hi"}, "finish_reason": null}]
        }))
        .is_none());
    }

    #[test]
    fn 根级_functions_也归一成_tools() {
        let out = body(serde_json::json!({
            "model": "glm-5.2",
            "functions": [{"name": "Read", "parameters": {"type": "object"}}]
        }));
        assert_eq!(out["tools"][0]["type"], "function");
        assert_eq!(out["tools"][0]["function"]["name"], "Read");
        assert!(out.get("functions").is_none());

        let out = body(serde_json::json!({
            "model": "glm-5.2",
            "functions": [{"name": "bad name"}]
        }));
        assert!(out.get("tools").is_none());
    }
}
