//! 腾讯云实时语音识别（WebSocket V2）。
//!
//! 使用方式：全局热键按一下开始 → waveIn 采 16k/16bit/mono PCM → 40ms 一帧经 WSS
//! 发往 asr.cloud.tencent.com → 再按一下停止 → 完整文本写进剪贴板并弹通知。
//! 中途的增量文本通过 `asr:text` 事件回传渲染层。
//!
//! 凭据一律从构建期内嵌的 `oauth.local.json` 读（见 oauth.rs），不读 vault、不落盘、不回渲染层。
//! 网络出口白名单只有 asr.cloud.tencent.com 一个主机（见 docs/modules/asr.md）。

use std::io::ErrorKind;
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hmac::{Hmac, KeyInit, Mac};
use serde::Serialize;
use serde_json::{json, Value};
use sha1::Sha1;
use tauri::{AppHandle, Emitter, Manager};
use tungstenite::client::connect;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Error as WsError, Message};
use uuid::Uuid;

use crate::asr_audio::{Capture, FRAME_BYTES};

const ASR_HOST: &str = "asr.cloud.tencent.com";
const ASR_PATH_PREFIX: &str = "/asr/v2/";
const END_MESSAGE: &str = r#"{"type":"end"}"#;
/// 读循环的一次等待上限：到期就回去看看有没有新的音频帧 / 停止信号。
const READ_TICK: Duration = Duration::from_millis(100);
/// 收尾时等 final 的最长时间，防止对面不回包时挂死。
const FINISH_TIMEOUT: Duration = Duration::from_secs(20);

/// 会话状态机。RECORDING  carrying 停止信号；FINALIZING 表示已停止但旧会话线程还在
/// 关麦克风 / 等 final —— 这期间绝不允许再开一次 waveIn（Windows 上会挂死）。
#[derive(Default, PartialEq, Eq, Debug, Clone, Copy)]
enum Phase {
    #[default]
    Idle,
    Recording,
    Finalizing,
}

/// 会话模式（按下热键那一刻根据键盘焦点定死，中途切焦点不换）：
/// 0 = 焦点在输入框（实时打字，Enter 结束）；1 = 焦点不在输入框（不打字，
/// 指示窗上方显示实时文字，悬停胶囊变「完成」可点结束）。
pub const MODE_INPUT: u8 = 0;
pub const MODE_DISPLAY: u8 = 1;

#[derive(Default)]
pub struct AsrState {
    phase: Mutex<Phase>,
    stop: Mutex<Option<Arc<AtomicBool>>>,
    /// 最近一帧麦克风响度（rms_level，0.1 精度：0~1000，除以 10 = 真 rms），会话期间每帧更新。
    /// 指示窗动画只认它：前端 120ms 轮询 `asr_indicator_state` 读取、直接映射波幅，
    /// 不经过任何「是否在说话」的判定。不用 eval / 事件（真机上两者都不可靠，踩过）。
    level: AtomicU32,
    /// 本次会话模式（MODE_INPUT / MODE_DISPLAY），开始录音时定。
    mode: AtomicU8,
    /// 当前累积识别文本（供模式 1 的指示窗轮询显示）。
    live_text: Mutex<String>,
    /// 复制成功提示标志：模式 1 写完剪贴板后短暂置 true，指示窗显示
    /// 「已复制到剪贴板」，随后 Rust 清掉并隐藏窗。
    copied: AtomicBool,
    /// 会话代号：每轮开始 +1。延迟隐藏 / 清 copied 的线程用它判断自己那轮是否已过时，
    /// 免得把新会话刚显示的窗收掉（老坑：finish() 放行后用户立刻开新一轮）。
    generation: AtomicU64,
}

impl AsrState {
    /// 一次按键的逻辑：返回 `Rec` 要开新会话、`Stop` 要发停止、`Ignore` 是收尾中拒绝。
    /// 纯逻辑，可单测。
    fn transition(phase: Phase) -> (Phase, Action) {
        match phase {
            Phase::Idle => (Phase::Recording, Action::Rec),
            Phase::Recording => (Phase::Finalizing, Action::Stop),
            Phase::Finalizing => (Phase::Finalizing, Action::Ignore),
        }
    }

    /// 会话线程收尾完毕：回到 Idle（仅当确实在 Finalizing），清停止信号。
    fn finish(&self) {
        let mut p = self.phase.lock().expect("锁中毒");
        if *p == Phase::Finalizing {
            *p = Phase::Idle;
        }
        let mut s = self.stop.lock().expect("锁中毒");
        *s = None;
    }

    /// 指示窗前端一次轮询拿全量状态（响度 / 实时文字 / 模式 / 复制提示）。
    fn snapshot(&self) -> IndicatorSnapshot {
        IndicatorSnapshot {
            level: self.level.load(Ordering::Relaxed),
            text: self.live_text.lock().expect("锁中毒").clone(),
            mode: self.mode.load(Ordering::Relaxed),
            copied: self.copied.load(Ordering::Relaxed),
        }
    }
}

/// 指示窗一次轮询拿到的快照。前端据此切模式、画实时文字、显示复制提示。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndicatorSnapshot {
    pub level: u32,
    pub text: String,
    pub mode: u8,
    pub copied: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum Action {
    Rec,
    Stop,
    Ignore,
}

/// 从构建期内嵌的 `oauth.local.json` 读凭据（见 oauth.rs），与禅道同一套机制。
/// 只驻 Rust 内存，不回渲染层、不写数据文件。
pub struct Config {
    pub appid: String,
    pub secret_id: String,
    pub secret_key: String,
    pub engine: String,
    /// 已规整成腾讯要求的 `热词|权重,热词|权重`；None 表示不带热词参数。
    pub hotwords: Option<String>,
}

impl Config {
    pub fn from_config() -> Result<Self, String> {
        let cfg = crate::oauth::asr_config()?;
        Ok(Self {
            appid: cfg.appid,
            secret_id: cfg.secret_id,
            secret_key: cfg.secret_key,
            engine: cfg.engine,
            hotwords: hotword_list(&cfg.hotwords),
        })
    }
}

/// 把 `oauth.local.json` 里 `asr.hotwords` 的数组规整成腾讯 V2 的 `hotword_list` 值。
/// 腾讯的硬规则：最多 128 个，单个热词不超过 30 个字符（按 UTF-8 计，即最多 10 个汉字）且不能含空格，
/// 权重只能 1~11（11 = 超级热词）或 100（同音强制替换，仅 8k_zh/16k_zh）。不带 `|权重` 的条目按普通热词 10 处理；
/// 不合规的条目直接丢掉 —— 一个坏条目会把整次识别打成错误码，宁可少几个热词。
fn hotword_list(words: &[String]) -> Option<String> {
    let mut out: Vec<String> = Vec::new();
    for raw in words {
        let entry = raw.trim();
        if entry.is_empty() {
            continue;
        }
        let (word, weight) = match entry.split_once('|') {
            Some((w, weight)) => (w.trim(), weight.trim()),
            None => (entry, "10"),
        };
        if word.is_empty() || word.len() > 30 || word.contains(char::is_whitespace) {
            continue;
        }
        let weight_ok = weight
            .parse::<u32>()
            .map(|n| (1..=11).contains(&n) || n == 100)
            .unwrap_or(false);
        if !weight_ok {
            continue;
        }
        out.push(format!("{word}|{weight}"));
        if out.len() >= 128 {
            break;
        }
    }
    if out.is_empty() { None } else { Some(out.join(",")) }
}

/// 签名原文：不含协议的地址 + 除 signature 外所有参数按字典序拼接。
fn signature_string(appid: &str, params: &[(&str, String)]) -> String {
    let mut sorted: Vec<(&str, &str)> = params.iter().map(|(k, v)| (*k, v.as_str())).collect();
    sorted.sort_by_key(|(k, _)| *k);
    let query = sorted
        .into_iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("&");
    format!("{ASR_HOST}{ASR_PATH_PREFIX}{appid}?{query}")
}

/// Base64(HmacSha1(签名原文, SecretKey))。
fn sign(secret_key: &str, text: &str) -> String {
    use base64::Engine;
    let mut mac = Hmac::<Sha1>::new_from_slice(secret_key.as_bytes()).expect("HMAC 接受任意长度密钥");
    mac.update(text.as_bytes());
    base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes())
}

fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// 握手 URL：timestamp 用当前秒，expired 取 +1 小时（必须 > timestamp 且差 < 90 天）。
fn build_url(cfg: &Config, voice_id: &str, timestamp: u64, nonce: u64) -> String {
    let expired = timestamp + 3600;
    let mut params = vec![
        ("engine_model_type", cfg.engine.clone()),
        ("expired", expired.to_string()),
        ("needvad", "1".to_string()),
        ("nonce", nonce.to_string()),
        ("secretid", cfg.secret_id.clone()),
        ("timestamp", timestamp.to_string()),
        ("voice_format", "1".to_string()), // 1 = pcm
        ("voice_id", voice_id.to_string()),
    ];
    if let Some(hotwords) = &cfg.hotwords {
        params.push(("hotword_list", hotwords.clone()));
    }
    let raw = signature_string(&cfg.appid, &params);
    let signature = sign(&cfg.secret_key, &raw);
    // 签名原文用**原始值**（腾讯示例如此）；query 里每个值都要 urlencode ——
    // 热词带中文 / `,` / `|`，不编码会被握手截断、与签名对不上。
    let query = params
        .iter()
        .map(|(k, v)| format!("{k}={}", urlencode(v)))
        .collect::<Vec<_>>()
        .join("&");
    format!(
        "wss://{ASR_HOST}{ASR_PATH_PREFIX}{}?{query}&signature={}",
        cfg.appid,
        urlencode(&signature),
    )
}

fn rand_nonce() -> u64 {
    (Uuid::new_v4().as_u128() & 0x3FFF_FFFF) as u64
}

/// 把一帧结果按句子序号存进 by_id（同一句的新文本覆盖旧的 —— 云端逐步累积/修正）。
/// 标准引擎 `16k_zh` 返回 `result.voice_text_str`（累积文本）+ `result.index`（句序号）；
/// 说话人分离引擎返回 `sentences[].sentence` + `sentence_id`。两种都认。返回是否有变化。
fn merge_sentences(parsed: &Value, by_id: &mut std::collections::BTreeMap<i64, String>) -> bool {
    let mut changed = false;
    // 标准引擎：result 是单个对象，voice_text_str 是**从句子开头到当前的累积文本**。
    if let Some(result) = parsed.get("result") {
        if let Some(s) = result.get("voice_text_str").and_then(Value::as_str) {
            if !s.is_empty() {
                let id = result.get("index").and_then(Value::as_i64).unwrap_or(0);
                if by_id.get(&id).map(String::as_str) != Some(s) {
                    by_id.insert(id, s.to_string());
                    changed = true;
                }
            }
        }
    }
    // 说话人分离引擎：sentences 是对象或数组。
    let items: Vec<&Value> = match parsed.get("sentences") {
        Some(Value::Array(v)) => v.iter().collect(),
        Some(v) => vec![v],
        None => Vec::new(),
    };
    for sentence in items {
        let Some(s) = sentence.get("sentence").and_then(Value::as_str) else {
            continue;
        };
        if s.is_empty() {
            continue;
        }
        let id = sentence.get("sentence_id").and_then(Value::as_i64).unwrap_or(-1);
        if by_id.get(&id).map(String::as_str) != Some(s) {
            by_id.insert(id, s.to_string());
            changed = true;
        }
    }
    changed
}

/// 按句 id 升序拼出当前完整文本（句子自带标点，直接连接）。
fn joined_text(by_id: &std::collections::BTreeMap<i64, String>) -> String {
    by_id.values().cloned().collect::<Vec<_>>().join("")
}

/// 给底层 TCP 设读超时，让 read() 周期性地返回 WouldBlock/TimedOut，
/// 好在同一条线程里交替「读云端结果」和「发音频帧」。
fn set_read_timeout(ws: &mut tungstenite::WebSocket<MaybeTlsStream<TcpStream>>, timeout: Duration) {
    match ws.get_mut() {
        MaybeTlsStream::Plain(stream) => {
            let _ = stream.set_read_timeout(Some(timeout));
        }
        MaybeTlsStream::NativeTls(stream) => {
            let _ = stream.get_ref().set_read_timeout(Some(timeout));
        }
        _ => {}
    }
}

/// 把一句识别结果投递给前端（增量文本）。
fn emit_text(app: &AppHandle, voice_id: &str, text: &str) {
    let _ = app.emit("asr:text", json!({ "voiceId": voice_id, "text": text }));
}

/// 一条会话：单线程持有 WebSocket，循环读结果 + 发音频帧。返回最终完整文本。
fn run_session(
    app: AppHandle,
    cfg: Config,
    audio: std::sync::mpsc::Receiver<Vec<u8>>,
    voice_id: String,
    stop: Arc<AtomicBool>,
) -> Result<String, String> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| format!("取系统时间失败：{e}"))?
        .as_secs();
    let url = build_url(&cfg, &voice_id, now, rand_nonce());
    // &str 直接实现了 IntoClientRequest（不必自己拼 http::Request，免得与 tauri 的 http 版本错位）。
    let (mut ws, _resp) = connect(url.as_str()).map_err(|e| format!("连接腾讯云 ASR 失败：{e}"))?;
    set_read_timeout(&mut ws, READ_TICK);

    let mut by_id: std::collections::BTreeMap<i64, String> = std::collections::BTreeMap::new();
    // 实时打字的状态：当前句 index 与该句已打字符数（见 asr_typing::typing_delta）。
    let mut typed = crate::asr_typing::TypedState::default();
    let mut ending = false;
    let mut end_sent_at: Option<std::time::Instant> = None;
    // 会话级状态一律声明在 loop 外（放循环里会被每 ~100ms 重建——VoiceGate 踩过的坑）。
    let mut level_log_at = std::time::Instant::now();
    // Enter 结束走低级键盘钩子（回调只置原子标志），不受 100ms 轮询采样限制；
    // 不限制模式：焦点判定可能把「在输入框」误判成模式 1，按 Enter 也得能关。
    let _enter_hook = crate::asr_focus::EnterHookGuard::install();
    loop {
        // 1) 读云端结果（带超时，绝不会长时间阻塞）。
        match ws.read() {
            Ok(Message::Text(msg)) => {
                let parsed: Value = match serde_json::from_str(&msg) {
                    Ok(v) => v,
                    Err(_) => continue,
                };
                let code = parsed.get("code").and_then(Value::as_i64).unwrap_or(-1);
                if code != 0 {
                    let message = parsed
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("未知错误")
                        .to_string();
                    return Err(format!("识别失败（{code}）：{message}"));
                }
                if merge_sentences(&parsed, &mut by_id) {
                    let full = joined_text(&by_id);
                    emit_text(&app, &voice_id, &full);
                    // 累积文本喂给指示窗（模式 1 在胶囊上方实时显示）。
                    *app.state::<AsrState>().live_text.lock().expect("锁中毒") = full;
                }
                // 实时打字只在模式 0（焦点在输入框）做：每帧与本句已打文本求公共前缀，
                // 分叉处退格重打（云端中途会改误识、定稿插标点 —— 见 typing_step）。
                // 模式 1（焦点不在输入框）完全不打字，文字只进 live_text / 剪贴板。
                if app.state::<AsrState>().mode.load(Ordering::Relaxed) == MODE_INPUT {
                    if let Some(result) = parsed.get("result") {
                        let idx = result.get("index").and_then(Value::as_i64).unwrap_or(0);
                        if let Some(vts) = result.get("voice_text_str").and_then(Value::as_str) {
                            match crate::asr_typing::typing_step(&mut typed, idx, vts) {
                                crate::asr_typing::Typing::None => {}
                                crate::asr_typing::Typing::Text(text) => {
                                    crate::asr_typing::type_text(&text);
                                }
                                crate::asr_typing::Typing::Correct { backspaces, text } => {
                                    crate::asr_typing::type_backspaces(backspaces);
                                    crate::asr_typing::type_text(&text);
                                }
                            }
                        }
                    }
                }
                if parsed.get("final").and_then(Value::as_i64) == Some(1) {
                    return Ok(joined_text(&by_id));
                }
            }
            Ok(Message::Close(_)) => return Ok(joined_text(&by_id)),
            Ok(_) => {} // ping/pong/binary/frame：交给 tungstenite 自动处理
            Err(WsError::Io(e))
                if e.kind() == ErrorKind::WouldBlock || e.kind() == ErrorKind::TimedOut => {}
            Err(WsError::ConnectionClosed) => return Ok(joined_text(&by_id)),
            Err(e) => return Err(format!("与腾讯云 ASR 通信失败：{e}")),
        }

        // 2) 发音频帧（非阻塞取尽当前攒下的帧），把响度直接喂给指示窗：
        //    拿到音频 → rms_level（0.1 精度，0~1000）→ 存状态 → 前端轮询映射波幅。
        //    不做任何「是否在说话」的判定 —— VAD 那套（预热 / 噪声基线 / 阈值）在
        //    低增益麦克风上不可靠，还把动画和判定耦合死了；响度本身就能区分说话与停顿。
        for frame in audio.try_iter() {
            let rms = crate::asr_typing::rms_level(&frame);
            app.state::<AsrState>()
                .level
                .store(rms, std::sync::atomic::Ordering::Relaxed);
            // 响度采样日志（每 ~2s 一条，标定灵敏度用；校准完成后删）
            if level_log_at.elapsed() >= Duration::from_secs(2) {
                level_log_at = std::time::Instant::now();
                crate::error_log::error("语音识别", format!("响度采样 rms={:.1}", rms as f64 / 10.0));
            }
            if frame.len() >= FRAME_BYTES && ws.send(Message::Binary(frame.into())).is_err() {
                return Err("发送音频到腾讯云 ASR 失败".to_string());
            }
        }

        // 3) 检查停止信号：发 end，进入收尾（继续读直到 final，最多等 FINISH_TIMEOUT）。
        //    Enter 当作「用户主动完成」：走 toggle 的 Stop 分支推进 phase。
        //    **不限制模式** —— 焦点判定（UIA）可能失败而把「在输入框」误判成模式 1，
        //    若只在模式 0 检测，用户看到面板时按 Enter 就关不掉（踩过）。
        if ending {
            if end_sent_at.map(|t| t.elapsed() >= FINISH_TIMEOUT).unwrap_or(false) {
                return Ok(joined_text(&by_id)); // 对面迟迟不回 final，用已收到的文本收尾
            }
            continue;
        }
        if crate::asr_focus::take_enter_pressed() {
            crate::error_log::warn("语音识别", "诊断：钩子捕获 Enter，停止并立即收窗");
            // 与热键停止走同一条路径（推进 phase → 收尾 finish() 回 Idle）。
            toggle(app.clone());
            // 关键：toggle 的 Stop 分支只在 MODE_INPUT 收窗，模式 1 的「小框框」
            // 靠收尾延迟收 —— 用户按 Enter 期望立刻关掉，这里无条件收一次。
            crate::asr_indicator::hide(&app);
        }
        if stop.load(Ordering::SeqCst) {
            ending = true;
            end_sent_at = Some(std::time::Instant::now());
            if ws.send(Message::Text(END_MESSAGE.to_string().into())).is_err() {
                return Err("发送结束标识失败".to_string());
            }
        }
    }
}

/// 全局热键回调：没在录就开始，录着就停止。
pub fn toggle(app: AppHandle) {
    let state = app.state::<AsrState>();

    // 1) 状态转移（持锁极短，不跨 waveInOpen / 网络）。
    let (action, stop_signal) = {
        let mut phase = state.phase.lock().expect("锁中毒");
        let (next, action) = AsrState::transition(*phase);
        *phase = next;
        let stop_signal = if action == Action::Stop {
            let s = state.stop.lock().expect("锁中毒");
            s.as_ref().cloned()
        } else {
            None
        };
        (action, stop_signal)
    };

    match action {
        Action::Ignore => {
            let _ = app.emit("asr:error", json!({ "message": "上一轮还在收尾，稍等一下再试" }));
            return;
        }
        Action::Stop => {
            // 只发停止信号；模式 1 的胶囊留到写剪贴板后展示「已复制」提示再收，
            // 模式 0 没有提示要展示，这里立即收（与旧行为一致）。
            if let Some(stop) = stop_signal {
                stop.store(true, Ordering::SeqCst);
            }
            let _ = app.emit("asr:state", json!({ "recording": false }));
            if app.state::<AsrState>().mode.load(Ordering::Relaxed) == MODE_INPUT {
                crate::asr_indicator::hide(&app);
            }
            return;
        }
        Action::Rec => {}
    }

    // 2) 开始：读配置 + 开麦（此时不持任何锁）。
    let cfg = match Config::from_config() {
        Ok(c) => c,
        Err(e) => {
            state.finish();
            notify_fail(&app, &e);
            return;
        }
    };
    let (cap, rx) = match Capture::start() {
        Ok(v) => v,
        Err(e) => {
            state.finish();
            notify_fail(&app, &e);
            return;
        }
    };

    let stop = Arc::new(AtomicBool::new(false));
    {
        let mut s = state.stop.lock().expect("锁中毒");
        *s = Some(stop.clone());
    }
    // 判模式：按下热键那一刻看键盘焦点在不在输入框，中途切焦点不换。
    let mode = if crate::asr_focus::focus_is_text_input() {
        MODE_INPUT
    } else {
        MODE_DISPLAY
    };
    state.mode.store(mode, Ordering::Relaxed);
    *state.live_text.lock().expect("锁中毒") = String::new();
    state.copied.store(false, Ordering::Relaxed);
    let generation = state.generation.fetch_add(1, Ordering::SeqCst) + 1;
    let _ = app.emit("asr:state", json!({ "recording": true }));
    if mode == MODE_INPUT {
        // 模式 0：纯穿透胶囊，Enter 结束由 run_session 里的轮询负责。
        crate::asr_indicator::show_passive(&app);
    } else {
        // 模式 1：可交互窗，上半部显示实时文字，胶囊悬停变「完成」。
        crate::asr_indicator::show_interactive(&app);
    }

    let voice_id = Uuid::new_v4().simple().to_string();
    let app2 = app.clone();
    let app3 = app.clone();
    std::thread::spawn(move || {
        let outcome = run_session(app2.clone(), cfg, rx, voice_id, stop.clone());
        // 收尾：先停采集（通知回调别再 requeue + 停设备），再 drop 关设备。
        // 必须在清 Idle / emit done 之前做完 —— 下一轮开麦时设备才干净。
        cap.stop();
        drop(cap);
        let mode = app3.state::<AsrState>().mode.load(Ordering::Relaxed);
        // 清状态回 Idle；此时才允许下一次开始。
        app3.state::<AsrState>().finish();
        let _ = app3.emit("asr:state", json!({ "recording": false }));
        // 模式 0 立即收胶囊；模式 1 留着显示「已复制到剪贴板」，由下面写剪贴板后延迟收。
        // 只在确实没有新会话顶上来时收（老坑：finish() 放行后用户立刻开新会话，
        // 旧线程无条件 hide 会把新胶囊盖掉）。
        if mode == MODE_INPUT
            && *app3.state::<AsrState>().phase.lock().expect("锁中毒") == Phase::Idle
        {
            crate::asr_indicator::hide(&app3);
        }
        match outcome {
            Ok(text) if !text.trim().is_empty() => {
                if let Err(e) = crate::clipboard::write_text(&text) {
                    notify_fail(&app2, &format!("写入剪贴板失败：{e}"));
                } else {
                    if mode == MODE_DISPLAY {
                        // 模式 1：胶囊处显示醒目的「已复制到剪贴板」，2s 后清掉并隐藏窗。
                        app2.state::<AsrState>().copied.store(true, Ordering::Relaxed);
                        let app4 = app2.clone();
                        std::thread::spawn(move || {
                            std::thread::sleep(Duration::from_secs(2));
                            let st = app4.state::<AsrState>();
                            // 只清自己这一轮的提示；期间若开了新一轮，坚决不碰它的窗。
                            if st.generation.load(Ordering::SeqCst) != generation {
                                return;
                            }
                            st.copied.store(false, Ordering::Relaxed);
                            if *st.phase.lock().expect("锁中毒") == Phase::Idle {
                                crate::asr_indicator::hide(&app4);
                            }
                        });
                    }
                    // 成功不弹系统通知：字已实时打进输入框 / 在胶囊上、也在剪贴板里。
                    let _ = app2.emit("asr:done", json!({ "text": text }));
                }
            }
            Ok(_) => {
                let _ = app2.emit("asr:done", json!({ "text": "" }));
                // 空结果：模式 1 的胶囊没人显示，直接收掉。
                if mode == MODE_DISPLAY {
                    crate::asr_indicator::hide(&app2);
                }
            }
            Err(e) => notify_fail(&app2, &e),
        }
    });
}

fn notify_fail(app: &AppHandle, message: &str) {
    let _ = app.emit("asr:error", json!({ "message": message }));
    crate::asr_indicator::hide(app); // 失败也别把胶囊留在屏幕上
    let aumid = app.config().identifier.clone();
    let _ = crate::notify::show_toast(&aumid, "语音识别失败", message, || {});
}

/// 前端「语音测试」用的触发命令：与全局热键走同一条 toggle 路径。
#[tauri::command]
pub fn asr_toggle(app: AppHandle) {
    toggle(app);
}

/// 指示窗前端轮询的响度（0.1 精度，0~1000；除以 10 = 真 rms）。保留供设置页等既有调用。
#[tauri::command]
pub fn asr_level(app: AppHandle) -> u32 {
    app.state::<AsrState>()
        .level
        .load(std::sync::atomic::Ordering::Relaxed)
}

/// 指示窗一次轮询拿全量状态：响度 / 实时文字 / 模式 / 复制提示。invoke 请求-响应，
/// 不走事件 / eval（真机上两者都不可靠，踩过）。
#[tauri::command]
pub fn asr_indicator_state(app: AppHandle) -> IndicatorSnapshot {
    app.state::<AsrState>().snapshot()
}

/// 渲染层查询配置是否齐全（设置页显示状态用）。
// @contract
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AsrConfigState {
    pub ready: bool,
    pub error: Option<String>,
}

#[tauri::command]
pub fn asr_config_state() -> Result<AsrConfigState, String> {
    match Config::from_config() {
        Ok(_) => Ok(AsrConfigState { ready: true, error: None }),
        Err(e) => Ok(AsrConfigState { ready: false, error: Some(e) }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signature_is_deterministic_and_key_sensitive() {
        let text = "asr.cloud.tencent.com/asr/v2/1259220000?engine_model_type=16k_zh&expired=1673494772&nonce=1673408372&secretid=AKIDTEST&timestamp=1673408372&voice_format=1&voice_id=abc";
        let sig = sign("SECRETKEY123", text);
        // HMAC-SHA1 = 20 字节 → 28 字符 base64（带一个 '='）。
        assert_eq!(sig.len(), 28);
        assert!(sig.ends_with('='));
        assert_eq!(sig, sign("SECRETKEY123", text));
        assert_ne!(sig, sign("OTHERKEY", text));
    }

    #[test]
    fn signature_string_sorted_alphabetically() {
        let raw = signature_string(
            "1259220000",
            &[
                ("timestamp", "1673408372".to_string()),
                ("secretid", "AKIDTEST".to_string()),
                ("nonce", "1673408372".to_string()),
            ],
        );
        assert_eq!(
            raw,
            "asr.cloud.tencent.com/asr/v2/1259220000?nonce=1673408372&secretid=AKIDTEST&timestamp=1673408372"
        );
    }

    #[test]
    fn urlencode_encodes_base64_specials() {
        assert_eq!(urlencode("abc+/="), "abc%2B%2F%3D");
    }

    #[test]
    fn hotword_list_normalizes_weights_and_drops_invalid() {
        let words: Vec<String> = [
            " node ",
            "pnpm|11",
            "vue|100",
            "type script", // 含空格：腾讯明确不允许，丢掉
            "café|0",      // 权重越界
            "|5",          // 空热词
            "typescript|", // 权重缺失
        ]
        .iter()
        .map(|s| (*s).to_string())
        .collect();
        assert_eq!(
            hotword_list(&words).as_deref(),
            Some("node|10,pnpm|11,vue|100")
        );
        assert_eq!(hotword_list(&[]), None);
        assert_eq!(hotword_list(&["  ".to_string()]), None);
    }

    #[test]
    fn hotword_list_caps_at_128_entries_and_30_chars() {
        let mut words = vec!["a".repeat(31)]; // 超过 30 字符：丢掉
        words.extend((0..200).map(|i| format!("w{i}")));
        let value = hotword_list(&words).expect("有热词");
        let parts: Vec<&str> = value.split(',').collect();
        assert_eq!(parts.len(), 128);
        assert_eq!(parts[0], "w0|10");
        assert!(!value.contains(&"a".repeat(31)));
    }

    #[test]
    fn build_url_encodes_hotwords_but_signs_raw_values() {
        let cfg = Config {
            appid: "1259220000".to_string(),
            secret_id: "AKIDTEST".to_string(),
            secret_key: "SECRETKEY123".to_string(),
            engine: "16k_zh".to_string(),
            hotwords: Some("node|11,语音识别|10".to_string()),
        };
        let url = build_url(&cfg, "abc", 1673408372, 1673408372);
        // query 里热词按 UTF-8 百分号编码（`,` / `|` / 中文都不能裸着）。
        assert!(url.contains(
            "hotword_list=node%7C11%2C%E8%AF%AD%E9%9F%B3%E8%AF%86%E5%88%AB%7C10"
        ));
        // 签名原文仍是原始值：按同一串参数重算出来的签名必须出现在 URL 里。
        let raw = "asr.cloud.tencent.com/asr/v2/1259220000?engine_model_type=16k_zh&expired=1673411972&hotword_list=node|11,语音识别|10&needvad=1&nonce=1673408372&secretid=AKIDTEST&timestamp=1673408372&voice_format=1&voice_id=abc";
        assert!(url.contains(&format!("&signature={}", urlencode(&sign("SECRETKEY123", raw)))));
    }

    #[test]
    fn phase_machine_allows_second_session_only_after_finish() {
        // 开始 → 停止 → 收尾中拒绝再开 → finish 后能再开始
        let (p, a) = AsrState::transition(Phase::Idle);
        assert_eq!((p, a), (Phase::Recording, Action::Rec));
        let (p, a) = AsrState::transition(p);
        assert_eq!((p, a), (Phase::Finalizing, Action::Stop));
        let (p, a) = AsrState::transition(p);
        assert_eq!((p, a), (Phase::Finalizing, Action::Ignore));
        // finish() 之后
        let state = AsrState::default();
        *state.phase.lock().unwrap() = Phase::Finalizing;
        state.finish();
        assert_eq!(*state.phase.lock().unwrap(), Phase::Idle);
        let (p, a) = AsrState::transition(*state.phase.lock().unwrap());
        assert_eq!((p, a), (Phase::Recording, Action::Rec));
    }

    #[test]
    fn merge_result_voice_text_str_accumulates() {
        // 标准引擎 16k_zh 的真实返回：result.voice_text_str 是从句首累积的文本，index 是句号。
        let mut by_id = std::collections::BTreeMap::new();
        let frames = [
            r#"{"code":0,"result":{"slice_type":1,"index":0,"voice_text_str":"今天"}}"#,
            r#"{"code":0,"result":{"slice_type":1,"index":0,"voice_text_str":"今天天气很好"}}"#,
            r#"{"code":0,"result":{"slice_type":2,"index":0,"voice_text_str":"今天天气很好，我们一起去公园散步吧。"}}"#,
        ];
        for f in frames {
            let j: Value = serde_json::from_str(f).unwrap();
            assert!(merge_sentences(&j, &mut by_id));
        }
        assert_eq!(
            joined_text(&by_id),
            "今天天气很好，我们一起去公园散步吧。"
        );
        // 第二句：index=1，拼在第一句后面
        let second: Value = serde_json::from_str(
            r#"{"code":0,"result":{"slice_type":2,"index":1,"voice_text_str":"谢谢。"}}"#,
        )
        .unwrap();
        assert!(merge_sentences(&second, &mut by_id));
        assert_eq!(
            joined_text(&by_id),
            "今天天气很好，我们一起去公园散步吧。谢谢。"
        );
    }

    #[test]
    fn merge_sentences_dedups_and_updates_in_place() {
        let frame: Value = serde_json::from_str(
            r#"{"code":0,"sentences":{"sentence":"今天天气很好。","sentence_id":0,"sentence_type":0}}"#,
        )
        .unwrap();
        let mut by_id = std::collections::BTreeMap::new();
        assert!(merge_sentences(&frame, &mut by_id));
        assert_eq!(joined_text(&by_id), "今天天气很好。");
        // 同一 id  refinements：旧的文本被覆盖，且 join 后不重复
        let refined: Value = serde_json::from_str(
            r#"{"sentences":{"sentence":"今天天气很好，我们散步吧。","sentence_id":0,"sentence_type":1}}"#,
        )
        .unwrap();
        assert!(merge_sentences(&refined, &mut by_id));
        assert_eq!(joined_text(&by_id), "今天天气很好，我们散步吧。");
        assert!(!merge_sentences(&refined, &mut by_id)); // 没变化时不算更新
        // 数组形态 + 多句按 id 顺序拼接
        let arr: Value = serde_json::from_str(
            r#"{"sentences":[{"sentence":"第一句。","sentence_id":1},{"sentence":"第二句。","sentence_id":0}]}"#,
        )
        .unwrap();
        assert!(merge_sentences(&arr, &mut by_id));
        // 数组帧把 id=0 更新成「第二句。」、新增 id=1「第一句。」，按 id 升序拼接
        assert_eq!(joined_text(&by_id), "第二句。第一句。");
    }
}
