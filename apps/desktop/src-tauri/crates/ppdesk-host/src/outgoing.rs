//! 被控端 → 控制端的文件发送（`hfile-start` → 16KB 二进制分片 → `hfile-end`）。
//!
//! 控制端收齐落盘后回 `file-done`（`path` 是控制端保存路径，失败时带 `error`）；控制端取消或本端取消 /
//! 失败时发 `file-cancel {id}`，让对端删掉半截文件。背压沿用剪贴板发送那一套：`paused`（对端发来
//! `file-pause` / `file-resume`）或数据通道缓冲超过 [`SEND_HIGH`] 时等一等。

use crate::files::CHUNK_SIZE;
use bytes::BytesMut;
use serde_json::json;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use webrtc::data_channel::DataChannel;

/// 一次从磁盘读的块大小（再切成 [`CHUNK_SIZE`] 的分片发）
const READ_BLOCK: usize = 1024 * 1024;
/// 数据通道里还没送出去的字节超过这个就等一等（不让内存里堆太多）
const SEND_HIGH: usize = 4 * 1024 * 1024;
/// 进度回调的步长：每发这么多字节报一次
const PROGRESS_STEP: u64 = 256 * 1024;
/// 背压等待上限：对端断网但 DataChannel 未触发 close 时，不能让 `wait_ready` 永远空转
const WAIT_TIMEOUT: Duration = Duration::from_secs(60);

/// 一个文件发完的结果
#[derive(Debug)]
pub enum SendOutcome {
    Ok,
    Cancelled,
    Failed(String),
}

/// 把 `path` 按 `size` 字节经 `dc` 发给控制端。`progress(sent)` 报已发字节数。
pub async fn send_file(
    dc: Arc<dyn DataChannel>,
    id: &str,
    name: &str,
    path: &Path,
    size: u64,
    paused: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
    progress: impl Fn(u64) + Send,
) -> SendOutcome {
    let start = json!({"t": "hfile-start", "id": id, "name": name, "size": size});
    if let Err(e) = dc.send_text(&start.to_string()).await {
        return SendOutcome::Failed(format!("发送失败：{e}"));
    }
    let path: PathBuf = path.to_path_buf();
    let mut off: u64 = 0;
    let mut last_report: u64 = 0;
    while off < size {
        if cancel.load(Ordering::SeqCst) {
            return cancel_send(&dc, id).await;
        }
        if let Err(e) = wait_ready(&dc, &paused, &cancel).await {
            return match e {
                WaitErr::Cancelled => cancel_send(&dc, id).await,
                WaitErr::Failed(m) => {
                    let _ = dc.send_text(&json!({"t": "file-cancel", "id": id}).to_string()).await;
                    SendOutcome::Failed(m)
                }
            };
        }
        let want = (size - off).min(READ_BLOCK as u64) as usize;
        let p = path.clone();
        let o = off;
        let block = match tokio::task::spawn_blocking(move || read_block(&p, o, want)).await {
            Ok(Ok(b)) => b,
            Ok(Err(e)) => {
                let _ = dc.send_text(&json!({"t": "file-cancel", "id": id}).to_string()).await;
                return SendOutcome::Failed(format!("读取文件失败：{e}"));
            }
            Err(e) => {
                let _ = dc.send_text(&json!({"t": "file-cancel", "id": id}).to_string()).await;
                return SendOutcome::Failed(format!("读取文件失败：{e}"));
            }
        };
        if block.is_empty() {
            let _ = dc.send_text(&json!({"t": "file-cancel", "id": id}).to_string()).await;
            return SendOutcome::Failed("文件在发送过程中变小了".into());
        }
        for piece in block.chunks(CHUNK_SIZE) {
            if cancel.load(Ordering::SeqCst) {
                return cancel_send(&dc, id).await;
            }
            if let Err(e) = wait_ready(&dc, &paused, &cancel).await {
                return match e {
                    WaitErr::Cancelled => cancel_send(&dc, id).await,
                    WaitErr::Failed(m) => {
                        let _ = dc.send_text(&json!({"t": "file-cancel", "id": id}).to_string()).await;
                        SendOutcome::Failed(m)
                    }
                };
            }
            if let Err(e) = dc.send(BytesMut::from(piece)).await {
                let _ = dc.send_text(&json!({"t": "file-cancel", "id": id}).to_string()).await;
                return SendOutcome::Failed(format!("发送失败：{e}"));
            }
            off += piece.len() as u64;
            if off - last_report >= PROGRESS_STEP || off == size {
                last_report = off;
                progress(off);
            }
        }
    }
    if let Err(e) = dc.send_text(&json!({"t": "hfile-end", "id": id}).to_string()).await {
        return SendOutcome::Failed(format!("发送失败：{e}"));
    }
    SendOutcome::Ok
}

async fn cancel_send(dc: &Arc<dyn DataChannel>, id: &str) -> SendOutcome {
    let _ = dc.send_text(&json!({"t": "file-cancel", "id": id}).to_string()).await;
    SendOutcome::Cancelled
}

enum WaitErr {
    Cancelled,
    Failed(String),
}

async fn wait_ready(dc: &Arc<dyn DataChannel>, paused: &AtomicBool, cancel: &AtomicBool) -> Result<(), WaitErr> {
    let deadline = std::time::Instant::now() + WAIT_TIMEOUT;
    loop {
        if cancel.load(Ordering::SeqCst) {
            return Err(WaitErr::Cancelled);
        }
        let buffered = dc
            .outstanding_bytes()
            .await
            .map_err(|e| WaitErr::Failed(format!("发送失败：{e}")))?;
        if !paused.load(Ordering::SeqCst) && buffered <= SEND_HIGH {
            return Ok(());
        }
        if std::time::Instant::now() >= deadline {
            return Err(WaitErr::Failed("等待对方接收超时".into()));
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// 从 `path` 的 `offset` 起读最多 `len` 字节（阻塞调用）
fn read_block(path: &Path, offset: u64, len: usize) -> std::io::Result<Vec<u8>> {
    let mut f = std::fs::File::open(path)?;
    f.seek(SeekFrom::Start(offset))?;
    let mut buf = vec![0u8; len];
    let mut n = 0;
    while n < len {
        let k = f.read(&mut buf[n..])?;
        if k == 0 {
            break;
        }
        n += k;
    }
    buf.truncate(n);
    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_block_reads_by_offset_and_tail() {
        let dir = std::env::temp_dir().join(format!("ppdesk-outgoing-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.bin");
        let data: Vec<u8> = (0..100u8).collect();
        std::fs::write(&path, &data).unwrap();
        assert_eq!(read_block(&path, 0, 10).unwrap(), data[..10]);
        assert_eq!(read_block(&path, 90, 100).unwrap(), data[90..]);
        assert!(read_block(&path, 1000, 10).unwrap().is_empty());
        assert!(read_block(&dir.join("missing"), 0, 10).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
