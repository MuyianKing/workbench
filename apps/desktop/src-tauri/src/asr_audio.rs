//! 腾讯云 ASR 的麦克风采集（winmm 的 waveIn）。
//!
//! 触发时窗口可能在后台，浏览器 getUserMedia 用不了，所以采集放在 Rust：
//! 打开默认输入设备，16kHz / 16bit / mono，回调每 40ms（1280 字节）交一帧 PCM，
//! 经 mpsc 送给 asr.rs 的 WSS 会话。只用 windows-sys 的 Win32_Media_Audio feature，
//! 不新增 crate。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};

use windows_sys::Win32::Media::Audio::{
    waveInAddBuffer, waveInClose, waveInOpen, waveInPrepareHeader, waveInReset, waveInStart,
    waveInStop, waveInUnprepareHeader, CALLBACK_FUNCTION, HWAVEIN, WAVEHDR, WAVEFORMATEX,
    WAVE_FORMAT_PCM,
};
use windows_sys::Win32::Media::MM_WIM_DATA;

/// 16000Hz / 16bit / mono 的 40ms 一帧 = 1280 字节，正好是腾讯云建议的分片大小。
pub const FRAME_BYTES: usize = 1280;
const FRAME_COUNT: usize = 4;

/// waveInOpen 的 dwInstance：回调里靠它找到发送端。地址必须稳定且活得比设备久
/// （放在 Capture 的 Box 里，waveInClose 之后才释放）。
struct CallbackCtx {
    tx: Sender<Vec<u8>>,
    /// 收到 WIM_STOP 后置位：此后回调不再把缓冲 requeue（stop/reset 时 winmm 已经在
    /// 回收缓冲，此时再 AddBuffer 会竞争，甚至让 waveInClose 卡住）。
    closing: AtomicBool,
}

unsafe extern "system" fn wave_callback(
    hwi: HWAVEIN,
    msg: u32,
    instance: usize,
    dw1: usize,
    _dw2: usize,
) {
    let ctx = &*(instance as *const CallbackCtx);
    if msg == windows_sys::Win32::Media::MM_WIM_CLOSE {
        ctx.closing.store(true, Ordering::SeqCst);
        return;
    }
    if msg != MM_WIM_DATA {
        return;
    }
    if ctx.closing.load(Ordering::SeqCst) {
        return; // 收尾中：不 requeue、不发数据
    }
    let header = &mut *(dw1 as *mut WAVEHDR);
    let n = (header.dwBytesRecorded as usize).min(FRAME_BYTES);
    if n > 0 {
        let data = std::slice::from_raw_parts(header.lpData, n).to_vec();
        // 无界通道，send 不阻塞音频线程；接收端 gone 就丢弃这一帧。
        let _ = ctx.tx.send(data);
    }
    // 把填满了的缓冲还回去继续录 —— 这是 waveIn 回调的标准做法。
    waveInAddBuffer(hwi, header, std::mem::size_of::<WAVEHDR>() as u32);
}

/// 采集句柄。drop 时停采集、复位、关设备，异常退出也不留录音。
pub struct Capture {
    handle: HWAVEIN,
    /// winmm 持有指向 WAVEHDR 的指针，所以它们**必须在 prepare 之后地址稳定**：
    /// 用 Box<[WAVEHDR]> 固定住，绝不能像早先那样用循环里的栈变量（那样回调拿到的是
    /// 失效的栈地址，waveInAddBuffer 会直接把进程搞崩）。
    headers: Box<[WAVEHDR]>,
    /// 每个 header.lpData 指向这里的堆内存；Vec<u8> 被 move 时堆地址不变，仍有效。
    /// 字段名带下划线：只用来保活这些缓冲（winmm 持有它们的指针），Rust 侧不再读。
    _buffers: Box<[Vec<u8>]>,
    /// 回调依赖它的地址；Box 保活到 waveInClose 之后。
    _ctx: Box<CallbackCtx>,
}

// SAFETY: 裸指针只由 winmm 内部在音频回调线程上解引用（经 waveInOpen 注册的回调），
// Rust 侧对它们没有并发读写：Capture 创建后即从热键线程 move 到 ASR 会话线程，
// 全程只有一个所有者；回调写的是它自己拿到的 header/buffer，不碰 Vec 容器本身。
// WAVEHDR 数组已用 Box 固定，prepare 之后不再搬动。
unsafe impl Send for Capture {}

impl Capture {
    /// 收尾：先通知回调别再 requeue，再停设备。必须在 drop 之前显式调用，
    /// 否则 reset/close 期间回调还在往设备塞缓冲，下一次开麦会卡。
    pub fn stop(&self) {
        self._ctx.closing.store(true, Ordering::SeqCst);
        unsafe {
            waveInStop(self.handle);
            waveInReset(self.handle);
        }
    }

    /// 打开默认输入设备并开始采集。receiver 每 40ms 收到一帧 PCM（16bit LE）。
    pub fn start() -> Result<(Self, Receiver<Vec<u8>>), String> {
        let format = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: 1,
            nSamplesPerSec: 16000,
            nAvgBytesPerSec: 16000 * 2,
            nBlockAlign: 2,
            wBitsPerSample: 16,
            cbSize: 0,
        };

        let (tx, rx): (Sender<Vec<u8>>, Receiver<Vec<u8>>) = mpsc::channel();
        let ctx = Box::new(CallbackCtx {
            tx,
            closing: AtomicBool::new(false),
        });
        let ctx_ptr = (&*ctx) as *const CallbackCtx as usize;

        let mut handle: HWAVEIN = std::ptr::null_mut();
        let rc = unsafe {
            waveInOpen(
                &mut handle,
                0, // WAVE_MAPPER：默认输入设备
                &format,
                // 先转成函数指针再转整数：直接把 fn item 转成 usize 会触发 clippy 的
                // fn_to_numeric_cast_any（CI 里 -D warnings 会拦）。
                (wave_callback as *const ()) as usize, // dwCallback：回调函数的地址
                ctx_ptr,                               // dwInstance：回调里拿到的上下文
                CALLBACK_FUNCTION,
            )
        };
        if rc != 0 {
            return Err(format!("打开麦克风失败（winmm 错误码 {rc}）"));
        }

        // 先把缓冲与 header 都建好并 Box 住，再 prepare —— 顺序很关键：
        // prepare 之后 winmm 就记住了 header 的地址，此后绝不能搬动它们。
        let mut buffers: Vec<Vec<u8>> = (0..FRAME_COUNT)
            .map(|_| vec![0u8; FRAME_BYTES])
            .collect();
        let headers: Vec<WAVEHDR> = buffers
            .iter_mut()
            .map(|buf| WAVEHDR {
                lpData: buf.as_mut_ptr(),
                dwBufferLength: FRAME_BYTES as u32,
                ..Default::default()
            })
            .collect();
        let mut headers: Box<[WAVEHDR]> = headers.into_boxed_slice();
        let buffers: Box<[Vec<u8>]> = buffers.into_boxed_slice();

        for header in headers.iter_mut() {
            let rc = unsafe {
                waveInPrepareHeader(handle, header, std::mem::size_of::<WAVEHDR>() as u32)
            };
            if rc != 0 {
                return Err(format!("准备音频缓冲失败（winmm 错误码 {rc}）"));
            }
            let rc = unsafe {
                waveInAddBuffer(handle, header, std::mem::size_of::<WAVEHDR>() as u32)
            };
            if rc != 0 {
                return Err(format!("提交音频缓冲失败（winmm 错误码 {rc}）"));
            }
        }

        let cap = Capture {
            handle,
            headers,
            _buffers: buffers,
            _ctx: ctx,
        };
        let rc = unsafe { waveInStart(handle) };
        if rc != 0 {
            return Err(format!("开始录音失败（winmm 错误码 {rc}）"));
        }
        Ok((cap, rx))
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        // 先告诉回调"收尾了"：此后回调不再 requeue 缓冲，避免与 stop/reset/close 竞争
        // （否则第二次打开麦克风时旧回调还在往设备里塞缓冲，会卡死）。
        self._ctx.closing.store(true, Ordering::SeqCst);
        unsafe {
            waveInStop(self.handle);
            waveInReset(self.handle);
            for header in self.headers.iter_mut() {
                waveInUnprepareHeader(self.handle, header, std::mem::size_of::<WAVEHDR>() as u32);
            }
            waveInClose(self.handle);
        }
    }
}
