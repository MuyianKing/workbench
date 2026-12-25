//! 被控端日志增量读取：把 `data/remote/logs/ppdesk.log` 里本次会话新追加的行经 ctrl 通道
//! 实时同步到控制端（`{t:'host-log'}`），控制端写进它本机的 ppdesk.log，排查时不用再去被控端拷日志。
//!
//! - 从会话开始时文件末尾开始（不重发历史）；半行留到下一轮；
//! - 单次最多读 [`MAX_READ`] 字节、[`MAX_LINES`] 行，行内控制字符去掉、每行最多 [`MAX_LINE_CHARS`] 字符；
//!   一轮吐满行数上限后剩下的完整行下一轮接着吐，不等文件再增长。

use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;

pub const MAX_READ: u64 = 64 * 1024;
pub const MAX_LINES: usize = 80;
pub const MAX_LINE_CHARS: usize = 400;

pub struct LogTail {
    path: PathBuf,
    offset: u64,
    pending: String,
}

impl LogTail {
    /// 从文件当前末尾开始（文件还不存在时从 0 开始，创建后自然读到）
    pub fn new(path: impl Into<PathBuf>) -> LogTail {
        let path = path.into();
        let offset = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        LogTail { path, offset, pending: String::new() }
    }

    /// 读新追加的完整行；没有新行返回空。
    /// 上一轮吐满 [`MAX_LINES`] 行后剩下的完整行，这一轮即使文件没有新增也接着吐（不然一批超过上限的行要等日志再增长才被同步）
    pub fn poll(&mut self) -> Vec<String> {
        self.read_more();
        self.take_lines()
    }

    /// 把文件里还没读过的新内容（单次最多 [`MAX_READ`] 字节）接进 `pending`；文件没长、打不开或读到一半出错就不读
    fn read_more(&mut self) {
        let Ok(mut f) = std::fs::File::open(&self.path) else { return };
        let len = f.metadata().map(|m| m.len()).unwrap_or(0);
        if len < self.offset {
            // 日志被截断 / 轮转：从头再读
            self.offset = 0;
            self.pending.clear();
        }
        if len <= self.offset {
            return;
        }
        let want = (len - self.offset).min(MAX_READ) as usize;
        if f.seek(SeekFrom::Start(self.offset)).is_err() {
            return;
        }
        let mut buf = vec![0u8; want];
        let Ok(n) = f.read(&mut buf) else { return };
        if n == 0 {
            return;
        }
        self.offset += n as u64;
        self.pending.push_str(&String::from_utf8_lossy(&buf[..n]));
        if self.pending.len() > MAX_READ as usize * 2 {
            // 一直没有换行（异常长行）：丢掉前面的，只留尾部
            let cut = self.pending.len() - MAX_READ as usize;
            let cut = (cut..self.pending.len()).find(|i| self.pending.is_char_boundary(*i)).unwrap_or(self.pending.len());
            self.pending.drain(..cut);
        }
    }

    /// 从 `pending` 里取走完整行（单次最多 [`MAX_LINES`] 行），没写完的半行留着
    fn take_lines(&mut self) -> Vec<String> {
        let mut out = Vec::new();
        while out.len() < MAX_LINES {
            let Some(i) = self.pending.find('\n') else { break };
            let line: String = self.pending.drain(..=i).collect();
            let line = line.trim_end_matches(['\r', '\n']).trim();
            if !line.is_empty() {
                let line: String = line.chars().filter(|c| !c.is_control()).take(MAX_LINE_CHARS).collect();
                out.push(line);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ppdesk-logtail-{}-{name}", std::process::id()));
        let _ = std::fs::create_dir_all(&d);
        d.join("ppdesk.log")
    }

    #[test]
    fn polls_only_new_complete_lines() {
        let p = tmp("basic");
        let _ = std::fs::remove_file(&p);
        std::fs::write(&p, "old line\n").unwrap();
        let mut t = LogTail::new(&p);
        assert!(t.poll().is_empty(), "会话开始前的不重发");
        let mut f = std::fs::OpenOptions::new().append(true).open(&p).unwrap();
        write!(f, "line 1\nline 2\npart").unwrap();
        assert_eq!(t.poll(), vec!["line 1", "line 2"]);
        write!(f, "ial\n").unwrap();
        assert_eq!(t.poll(), vec!["partial"]);
        assert!(t.poll().is_empty());
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }

    #[test]
    fn truncates_long_lines_and_limits_batch() {
        let p = tmp("limits");
        let _ = std::fs::remove_file(&p);
        std::fs::write(&p, "").unwrap();
        let mut t = LogTail::new(&p);
        let mut s = String::new();
        s.push_str(&format!("{}\n", "a".repeat(MAX_LINE_CHARS + 50)));
        for i in 0..(MAX_LINES + 5) {
            s.push_str(&format!("l{i}\n"));
        }
        std::fs::write(&p, &s).unwrap();
        let first = t.poll();
        assert_eq!(first.len(), MAX_LINES, "单次最多 MAX_LINES 行（截短的长行也占一行）");
        assert_eq!(first[0].chars().count(), MAX_LINE_CHARS);
        assert_eq!(first[1], "l0");
        // 第一轮吐了长行加 79 条短行；剩下的 6 行下一轮接着吐，不等文件再增长
        let rest = t.poll();
        let want: Vec<String> = (79..MAX_LINES + 5).map(|i| format!("l{i}")).collect();
        assert_eq!(rest, want);
        assert!(t.poll().is_empty(), "吐完之后再读应为空");
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }
}
