//! 通用网关的一次转发：把 OpenAI 兼容请求原样递给上游，再把响应原样递回客户端。
//!
//! 与 `wb_relay` 的关键差别：这里**不做任何形状归一、指纹清洗、账号池或积分记账** ——
//! DeepSeek 与 OpenCode Zen 都是标准 `openai-completions`，上游回什么就转什么。
//! 只做两件通用事：先拿上游状态码再决定回 SSE 还是错误 JSON（两根线程 + 通道），
//! 以及首字后 120 秒无有效帧时主动收尾（防止长思考后挂死占着连接）。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::time::Duration;

use crate::generic_provider::Provider;
use crate::http;
use crate::wb_server::{ChunkedWriter, Response};
use crate::wb_sse::{self, Decoder, Frame};

/// 首字之后，连续这么久没有有效 `data:` 帧就主动收尾。
/// 心跳帧在 `Decoder` 里被丢掉、不刷新计时（与 TBuddy 网关同一条判据）。
const STREAM_IDLE_TIMEOUT: Duration = Duration::from_secs(120);

/// 一次上游调用的完整输入。密钥只在这里出现，不写日志、不回渲染层。
pub struct Call {
    pub url: String,
    pub api_key: String,
    pub body: Vec<u8>,
}

/// 上游事件：字节不是帧，切帧是 `wb_sse` 的事。
enum Event {
    Head(u16),
    Chunk(Vec<u8>),
    End,
    Failed(String),
}

/// 发起调用，立刻返回句柄；真正的网络在后台线程里。
pub fn spawn(call: Call) -> Handle {
    let (sender, receiver) = channel();
    let stopped = Arc::new(AtomicBool::new(false));
    let stopped_in_thread = Arc::clone(&stopped);

    let spawned = std::thread::Builder::new()
        .name("generic-upstream".into())
        .spawn(move || {
            let body = String::from_utf8_lossy(&call.body);
            let headers = [
                ("Authorization", format!("Bearer {}", call.api_key)),
                ("Content-Type", "application/json".to_string()),
            ];
            let refs: Vec<(&str, &str)> = headers
                .iter()
                .map(|(name, value)| (*name, value.as_str()))
                .collect();
            let head_sender = sender.clone();
            let chunk_sender = sender.clone();
            let result = http::request_url_stream(
                "POST",
                &call.url,
                &refs,
                Some(&body),
                &mut |status| {
                    let _ = head_sender.send(Event::Head(status));
                },
                &mut |chunk| {
                    if stopped_in_thread.load(Ordering::Relaxed) {
                        return false;
                    }
                    chunk_sender.send(Event::Chunk(chunk.to_vec())).is_ok()
                },
            );
            let _ = match result {
                Ok(_) => sender.send(Event::End),
                Err(message) => sender.send(Event::Failed(message)),
            };
        });

    if let Err(err) = spawned {
        let (fallback_sender, fallback) = channel();
        let _ = fallback_sender.send(Event::Failed(format!("上游调用线程起不来：{err}")));
        return Handle {
            receiver: fallback,
            stopped: Arc::new(AtomicBool::new(false)),
        };
    }

    Handle { receiver, stopped }
}

pub struct Handle {
    receiver: Receiver<Event>,
    stopped: Arc<AtomicBool>,
}

impl Handle {
    pub fn stop(&self) {
        self.stopped.store(true, Ordering::Relaxed);
    }

    /// 等到状态码。这是唯一一次阻塞等待。
    pub fn head(&mut self) -> Result<u16, String> {
        loop {
            match self.receiver.recv() {
                Ok(Event::Head(status)) => return Ok(status),
                Ok(Event::Failed(message)) => return Err(message),
                Ok(Event::Chunk(_)) | Ok(Event::End) => continue,
                Err(_) => return Err("上游连接提前断开".into()),
            }
        }
    }

    /// 首字前阻塞等；首字后按剩余时间等，超时交给调用方判定。
    fn next(&mut self, idle_deadline: Option<std::time::Instant>) -> Result<Option<Vec<u8>>, RecvTimeoutError> {
        let event = match idle_deadline {
            None => self.receiver.recv().ok(),
            Some(deadline) => {
                let wait = deadline.saturating_duration_since(std::time::Instant::now());
                match self.receiver.recv_timeout(wait) {
                    Ok(event) => Some(event),
                    Err(RecvTimeoutError::Timeout) => return Err(RecvTimeoutError::Timeout),
                    Err(RecvTimeoutError::Disconnected) => None,
                }
            }
        };
        let Some(event) = event else {
            return Ok(None);
        };
        match event {
            Event::Chunk(bytes) => Ok(Some(bytes)),
            Event::End | Event::Failed(_) => Ok(None),
            // 状态码已经在 head() 里取过；再出现就跳过
            Event::Head(_) => self.next(idle_deadline),
        }
    }
}

/// 把一次请求转成 `Response`：先等状态码，非 200 原样回错误体，200 则按请求里的
/// `stream` 决定回聚合 JSON 还是 SSE 流。调用方已经把请求体解析过了，这里复用那份
/// `stream` 标志，避免重复解析。
pub fn response(mut handle: Handle, stream: bool, model: String, started: std::time::Instant) -> Response {
    let status = match handle.head() {
        Ok(status) => status,
        Err(message) => return Response::error(502, "upstream_connect_error", &message),
    };
    if !(200..300).contains(&status) {
        // 上游的错误体在流里，先聚合起来回给客户端（错误本来就不是流）
        let bytes = collect_bytes(&mut handle, None);
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let message = if text.is_empty() {
            format!("上游返回 HTTP {status}")
        } else {
            crate::common::excerpt(text.trim(), 500)
        };
        return Response::error(status, "upstream_error", &message);
    }

    if stream {
        stream_response(handle, started)
    } else {
        aggregate_response(handle, model, started)
    }
}

/// 非流式：收完整段直接回。上游给的本来就是 OpenAI `chat.completion`，不改字节。
fn aggregate_response(mut handle: Handle, model: String, started: std::time::Instant) -> Response {
    let bytes = collect_bytes(&mut handle, None);
    if bytes.is_empty() {
        return Response::error(502, "empty_upstream", "上游返回了空响应");
    }
    // 非流式上游偶尔也回 SSE（客户端没写 stream 它却按流给），这里兜底聚合一次
    let text = String::from_utf8_lossy(&bytes);
    if text.contains("data:") {
        let mut decoder = Decoder::new();
        let mut parts: Vec<serde_json::Value> = Vec::new();
        for payload in decoder.push(&bytes).into_iter().chain(decoder.finish()) {
            match wb_sse::parse_frame(&payload) {
                Frame::Json(value) => parts.push(value),
                Frame::Error { message, .. } => {
                    return Response::error(502, "upstream_error", &message)
                }
                Frame::Done | Frame::Ignore => {}
            }
        }
        let value = serde_json::json!({
            "id": format!("chatcmpl-generic-{}", crate::common::now_secs()),
            "object": "chat.completion",
            "created": crate::common::now_secs(),
            "model": model,
            "choices": [{"index": 0, "message": {"role": "assistant", "content": parts
                .iter()
                .filter_map(|part| part["choices"][0]["delta"]["content"].as_str())
                .collect::<String>()}, "finish_reason": "stop"}],
        });
        return Response::json(&value);
    }
    let mut response = Response::json(&serde_json::Value::Null);
    response.status = 200;
    response.content_type = "application/json; charset=utf-8".into();
    response.body = crate::wb_server::Body::Bytes(bytes);
    // 计时只是留痕（日志在 router 那层写），不改响应体
    let _ = started.elapsed();
    response
}

/// 流式：切帧、原样写回、[DONE] 收尾。不重建帧（上游已是 OpenAI 形状），
/// 只把 `data:` 负载重新包一层，保证行尾干净。
fn stream_response(mut handle: Handle, started: std::time::Instant) -> Response {
    Response::sse(move |writer: &mut ChunkedWriter<'_>| {
        let mut decoder = Decoder::new();
        let mut emitted = false;
        let mut saw_done = false;
        let mut last_frame = std::time::Instant::now();
        let mut timed_out = false;

        loop {
            let deadline = if emitted {
                Some(last_frame + STREAM_IDLE_TIMEOUT)
            } else {
                None
            };
            let bytes = match handle.next(deadline) {
                Ok(Some(bytes)) => bytes,
                Ok(None) => break,
                Err(RecvTimeoutError::Timeout) => {
                    handle.stop();
                    timed_out = true;
                    break;
                }
                Err(RecvTimeoutError::Disconnected) => break,
            };
            let payloads = decoder.push(&bytes);
            if !payloads.is_empty() {
                last_frame = std::time::Instant::now();
            }
            for payload in payloads {
                match wb_sse::parse_frame(&payload) {
                    Frame::Done => {
                        saw_done = true;
                        writer.write_text(wb_sse::DONE_FRAME)?;
                        emitted = true;
                    }
                    Frame::Error { code, message } => {
                        let value = serde_json::json!({
                            "error": {"message": message, "type": "upstream_error", "code": code}
                        });
                        writer.write_text(&wb_sse::frame_text(&value))?;
                        writer.write_text(wb_sse::DONE_FRAME)?;
                        saw_done = true;
                        emitted = true;
                    }
                    Frame::Json(value) => {
                        // 第一帧有效内容出现才开始计时（首字前交给读超时兜底）
                        emitted = true;
                        writer.write_text(&wb_sse::frame_text(&value))?;
                    }
                    Frame::Ignore => {}
                }
            }
        }

        for payload in decoder.finish() {
            match wb_sse::parse_frame(&payload) {
                Frame::Json(value) => {
                    emitted = true;
                    writer.write_text(&wb_sse::frame_text(&value))?;
                }
                Frame::Done => {
                    saw_done = true;
                    writer.write_text(wb_sse::DONE_FRAME)?;
                }
                Frame::Error { message, .. } => {
                    writer.write_text(&wb_sse::frame_text(&serde_json::json!({
                        "error": {"message": message, "type": "upstream_error"}
                    })))?;
                    writer.write_text(wb_sse::DONE_FRAME)?;
                    saw_done = true;
                }
                Frame::Ignore => {}
            }
        }

        if timed_out {
            writer.write_text(&wb_sse::frame_text(&serde_json::json!({
                "error": {
                    "message": "上游流式响应停滞超过 120 秒，已主动结束",
                    "type": "upstream_error",
                    "code": "stream_idle_timeout"
                }
            })))?;
        }
        if !emitted {
            writer.write_text(&wb_sse::frame_text(&serde_json::json!({
                "error": {"message": "上游返回了空流", "type": "upstream_error", "code": "empty_stream"}
            })))?;
        }
        if !saw_done {
            writer.write_text(wb_sse::DONE_FRAME)?;
        }
        let _ = started.elapsed();
        Ok(())
    })
}

/// 收完整段字节。非 200 错误体与聚合路径共用。
fn collect_bytes(handle: &mut Handle, deadline: Option<std::time::Instant>) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        // 带 deadline 时只等一轮：超时就收尾，不反复重置等待把连接挂死
        let effective = deadline.map(|d| {
            let now = std::time::Instant::now();
            if d <= now { std::time::Duration::ZERO } else { d - now }
        });
        let event = match effective {
            Some(wait) => handle.receiver.recv_timeout(wait).ok(),
            None => handle.receiver.recv().ok(),
        };
        let Some(event) = event else { break };
        match event {
            Event::Chunk(bytes) => out.extend_from_slice(&bytes),
            Event::End | Event::Failed(_) | Event::Head(_) => {
                // 错误体收完就停；继续等下一个事件只会把结束帧丢掉
                break;
            }
        }
    }
    out
}

/// 只给路由层用的一次性探活：拼好 URL 与 key 打 `{baseUrl}/models`。
pub fn fetch_models(provider: &Provider) -> Result<Vec<String>, String> {
    let key = crate::credentials::read(&crate::generic_provider::credential_name(&provider.name))
        .ok_or_else(|| "这个服务还没配 API Key".to_string())?;
    let url = crate::generic_provider::endpoint(&provider.base_url, "models");
    let headers = [("Authorization", format!("Bearer {key}"))];
    let refs: Vec<(&str, &str)> = headers
        .iter()
        .map(|(name, value)| (*name, value.as_str()))
        .collect();
    let response = http::request_json("GET", &url, &refs, None, 8 << 20, 200)?;
    Ok(crate::generic_provider::parse_models(&response))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 模型目录的空回包是空表() {
        assert!(crate::generic_provider::parse_models(&serde_json::json!({})).is_empty());
    }
}
