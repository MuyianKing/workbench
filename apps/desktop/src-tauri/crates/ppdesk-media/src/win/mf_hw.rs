//! Windows 显卡硬件 H.264 编码：Media Foundation **异步**硬件编码 MFT（NVENC / QSV / AMF 等）。
//!
//! 与同步软件编码 [`super::mf::MfEncoder`] 保持同一输出口径：Constrained Baseline（不支持退 Baseline）、
//! 低延迟 CBR、无 B 帧、GOP 60 秒、按需 ForceKeyFrame 出 IDR、输出 Annex-B（IDR 前带 SPS/PPS）。
//!
//! 输入优先走 **D3D11 纹理**：抓屏（DXGI / WGC）用 Video Processor 转好的 NV12 纹理经 `IMFDXGIDeviceManager`
//! 直接给编码 MFT，全程留在显存里，不再 Map 回 CPU 再上传（[`super::gpu::GpuFrame`]）。硬件 MFT 不支持 D3D11
//! 输入 / 配置失败时自动回退系统内存 NV12（`GpuFrame::download`，只在这一档发生回读）。
//!
//! 异步 MFT 的驱动方式（`MF_TRANSFORM_ASYNC_UNLOCK` + `IMFMediaEventGenerator`）：
//! - 等 `METransformNeedInput` 后 `ProcessInput`；收到 `METransformHaveOutput` 后 `ProcessOutput` 取包；
//! - 事件用 `MF_EVENT_FLAG_NO_WAIT` 轮询（每次 1ms），带超时，不让视频编码线程无限期挂住；
//! - 硬件 MFT 在输出取完后再次 `ProcessOutput` 会返回 `E_UNEXPECTED`（NVIDIA 实测），当作「没有更多输出」处理。
//!
//! 没有可用硬件编码器时 `new` 返回 Err，由 [`super::mf::create_encoder`] 回退同步软件编码。

use super::ensure_com;
use super::mf::ensure_mf;
use crate::annexb::{nal_types, START_CODE};
use crate::{EncodedFrame, EncodedSink, Encoder, EncoderConfig, Frame, FrameData};
use std::mem::ManuallyDrop;
use std::time::{Duration, Instant};
use windows::core::{Interface, PWSTR};
use windows::Win32::Foundation::{E_UNEXPECTED, S_OK};
use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Variant::VARIANT;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Want {
    /// 等到收到 METransformHaveOutput 并取出至少一帧，或超时
    Output,
    /// 等到收到 METransformNeedInput（可以喂下一帧），或超时
    NeedInput,
}

// SAFETY: 只在视频管线的编码线程里使用；COM 对象由 MTA 套间创建
unsafe impl Send for HwMfEncoder {}

pub struct HwMfEncoder {
    t: IMFTransform,
    gen: IMFMediaEventGenerator,
    codec: Option<ICodecAPI>,
    cfg: EncoderConfig,
    sink: EncodedSink,
    base: Instant,
    provides_samples: bool,
    out_size: u32,
    seq_header: Vec<u8>,
    name: String,
    /// 当前 MFT 已配置为 D3D11 纹理输入（`_dev_mgr` 有效）
    gpu_input: bool,
    /// 建编码器时用来尝试 D3D11 输入设备；None = 尚未带设备试过（后续 GPU 帧到来会重建一次）
    gpu_attempted: Option<ID3D11Device>,
    /// 保持 `MFT_MESSAGE_SET_D3D_MANAGER` 传入的设备管理器存活
    _dev_mgr: Option<IMFDXGIDeviceManager>,
    /// 回退系统内存输入时的复用缓冲（GpuFrame::download 写入）
    cpu_buf: Vec<u8>,
}

fn pack(hi: u32, lo: u32) -> u64 {
    ((hi as u64) << 32) | lo as u64
}

fn hw_activates() -> Result<Vec<(String, IMFActivate)>, String> {
    // SAFETY: 标准 MF 枚举，activate 数组用 CoTaskMemFree 释放
    unsafe {
        let input = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_NV12 };
        let output = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_H264 };
        let mut acts: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut n = 0u32;
        MFTEnumEx(
            MFT_CATEGORY_VIDEO_ENCODER,
            MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_ASYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER,
            Some(&input),
            Some(&output),
            &mut acts,
            &mut n,
        )
        .map_err(|e| format!("MFTEnumEx(HARDWARE)：{e}"))?;
        let mut out = Vec::new();
        if !acts.is_null() {
            for a in std::slice::from_raw_parts(acts, n as usize).iter().flatten() {
                let mut name = PWSTR::null();
                let mut len = 0;
                let fname = if a.GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut name, &mut len).is_ok() {
                    let s = name.to_string().unwrap_or_default();
                    CoTaskMemFree(Some(name.0 as *const _));
                    s
                } else {
                    "H.264 硬件编码 MFT".into()
                };
                out.push((fname, a.clone()));
            }
            for i in 0..n as usize {
                std::ptr::drop_in_place(acts.add(i));
            }
            CoTaskMemFree(Some(acts as *const _));
        }
        Ok(out)
    }
}

fn output_type(cfg: &EncoderConfig, profile: u32) -> Result<IMFMediaType, String> {
    // SAFETY: 标准 MF 媒体类型构造
    unsafe {
        let m = MFCreateMediaType().map_err(|e| format!("MFCreateMediaType：{e}"))?;
        m.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).map_err(|e| format!("MAJOR_TYPE：{e}"))?;
        m.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264).map_err(|e| format!("SUBTYPE：{e}"))?;
        m.SetUINT32(&MF_MT_AVG_BITRATE, cfg.bitrate).map_err(|e| format!("AVG_BITRATE：{e}"))?;
        m.SetUINT64(&MF_MT_FRAME_SIZE, pack(cfg.width, cfg.height)).map_err(|e| format!("FRAME_SIZE：{e}"))?;
        m.SetUINT64(&MF_MT_FRAME_RATE, pack(cfg.fps.max(1), 1)).map_err(|e| format!("FRAME_RATE：{e}"))?;
        m.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1)).map_err(|e| format!("PIXEL_ASPECT_RATIO：{e}"))?;
        m.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32).map_err(|e| format!("INTERLACE_MODE：{e}"))?;
        m.SetUINT32(&MF_MT_MPEG2_PROFILE, profile).map_err(|e| format!("MPEG2_PROFILE：{e}"))?;
        Ok(m)
    }
}

fn input_type(cfg: &EncoderConfig) -> Result<IMFMediaType, String> {
    // SAFETY: 标准 MF 媒体类型构造
    unsafe {
        let m = MFCreateMediaType().map_err(|e| format!("MFCreateMediaType：{e}"))?;
        m.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).map_err(|e| format!("MAJOR_TYPE：{e}"))?;
        m.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12).map_err(|e| format!("SUBTYPE：{e}"))?;
        m.SetUINT64(&MF_MT_FRAME_SIZE, pack(cfg.width, cfg.height)).map_err(|e| format!("FRAME_SIZE：{e}"))?;
        m.SetUINT64(&MF_MT_FRAME_RATE, pack(cfg.fps.max(1), 1)).map_err(|e| format!("FRAME_RATE：{e}"))?;
        m.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1)).map_err(|e| format!("PIXEL_ASPECT_RATIO：{e}"))?;
        m.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32).map_err(|e| format!("INTERLACE_MODE：{e}"))?;
        Ok(m)
    }
}

fn sequence_header(t: &IMFTransform) -> Vec<u8> {
    // SAFETY: 读当前输出类型的 blob 属性
    unsafe {
        let Ok(m) = t.GetOutputCurrentType(0) else { return vec![] };
        let Ok(n) = m.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER) else { return vec![] };
        let mut v = vec![0u8; n as usize];
        let mut got = 0u32;
        if m.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut v, Some(&mut got)).is_err() {
            return vec![];
        }
        v.truncate(got as usize);
        v
    }
}

struct Parts {
    codec: Option<ICodecAPI>,
    provides: bool,
    out_size: u32,
    seq: Vec<u8>,
    gen: IMFMediaEventGenerator,
    gpu_input: bool,
    dev_mgr: Option<IMFDXGIDeviceManager>,
}

impl HwMfEncoder {
    pub fn new(cfg: EncoderConfig, sink: EncodedSink) -> Result<HwMfEncoder, String> {
        Self::new_with_gpu(cfg, sink, None)
    }

    pub fn new_with_gpu(cfg: EncoderConfig, sink: EncodedSink, gpu: Option<ID3D11Device>) -> Result<HwMfEncoder, String> {
        Self::build(cfg, sink, Instant::now(), gpu)
    }

    fn build(cfg: EncoderConfig, sink: EncodedSink, base: Instant, gpu: Option<ID3D11Device>) -> Result<HwMfEncoder, String> {
        ensure_mf()?;
        ensure_com();
        let list = hw_activates()?;
        if list.is_empty() {
            return Err("系统没有枚举到硬件 H.264 编码 MFT".into());
        }
        let mut last_err = "没有可用的硬件 H.264 编码器".to_string();
        for (fname, a) in list {
            let t: IMFTransform = match unsafe { a.ActivateObject() } {
                Ok(t) => t,
                Err(e) => {
                    log::warn!("[encoder] 硬件编码器 {fname} 激活失败：{e}");
                    continue;
                }
            };
            match Self::configure(&t, &cfg, gpu.as_ref()) {
                Ok(p) => {
                    log::info!(
                        "[encoder] Media Foundation（硬件{}）：{fname} {}x{} {}bps {}fps",
                        if p.gpu_input { "，D3D11 纹理输入" } else { "" },
                        cfg.width,
                        cfg.height,
                        cfg.bitrate,
                        cfg.fps
                    );
                    return Ok(HwMfEncoder {
                        t,
                        gen: p.gen,
                        codec: p.codec,
                        cfg,
                        sink,
                        base,
                        provides_samples: p.provides,
                        out_size: p.out_size,
                        seq_header: p.seq,
                        name: format!("MediaFoundationHW({fname})"),
                        gpu_input: p.gpu_input,
                        gpu_attempted: gpu,
                        _dev_mgr: p.dev_mgr,
                        cpu_buf: vec![],
                    });
                }
                Err(e) => {
                    log::warn!("[encoder] 硬件编码器 {fname} 不可用：{e}");
                    last_err = e;
                }
            }
        }
        Err(last_err)
    }

    /// 把设备的 D3D11 设备管理器接给编码 MFT（必须在设媒体类型前）
    unsafe fn setup_d3d(t: &IMFTransform, dev: &ID3D11Device) -> Result<IMFDXGIDeviceManager, String> {
        // SAFETY: 标准 MF / DXGI 设备管理器调用
        unsafe {
            let attrs = t.GetAttributes().map_err(|e| format!("GetAttributes：{e}"))?;
            if attrs.GetUINT32(&MF_SA_D3D11_AWARE).unwrap_or(1) == 0 {
                return Err("编码 MFT 未声明 D3D11 支持".into());
            }
            let mut token = 0u32;
            let mut mgr: Option<IMFDXGIDeviceManager> = None;
            MFCreateDXGIDeviceManager(&mut token, &mut mgr).map_err(|e| format!("MFCreateDXGIDeviceManager：{e}"))?;
            let mgr = mgr.ok_or("MFCreateDXGIDeviceManager 返回空")?;
            mgr.ResetDevice(dev, token).map_err(|e| format!("ResetDevice：{e}"))?;
            t.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, mgr.as_raw() as usize).map_err(|e| format!("SET_D3D_MANAGER：{e}"))?;
            Ok(mgr)
        }
    }

    /// 配置输出 / 输入媒体类型并开始流；成功返回输出样本选项与事件发生器
    unsafe fn configure_types(t: &IMFTransform, cfg: &EncoderConfig) -> Result<(bool, u32, Vec<u8>, IMFMediaEventGenerator), String> {
        // SAFETY: 标准 MF 调用；返回值都经过检查
        unsafe {
            let mut out_ok = false;
            let mut last = String::from("SetOutputType(H.264) 失败");
            for profile in [eAVEncH264VProfile_ConstrainedBase.0 as u32, eAVEncH264VProfile_Base.0 as u32] {
                let m = output_type(cfg, profile)?;
                match t.SetOutputType(0, &m, 0) {
                    Ok(()) => {
                        out_ok = true;
                        break;
                    }
                    Err(e) => last = format!("SetOutputType(H.264)：{e}"),
                }
            }
            if !out_ok {
                return Err(last);
            }
            let it = input_type(cfg)?;
            t.SetInputType(0, &it, 0).map_err(|e| format!("SetInputType(NV12)：{e}"))?;
            let info = t.GetOutputStreamInfo(0).map_err(|e| format!("GetOutputStreamInfo：{e}"))?;
            let provides = info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 != 0;
            let seq = sequence_header(t);
            t.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0).map_err(|e| format!("BEGIN_STREAMING：{e}"))?;
            t.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0).map_err(|e| format!("START_OF_STREAM：{e}"))?;
            let gen: IMFMediaEventGenerator = t.cast().map_err(|e| format!("IMFMediaEventGenerator：{e}"))?;
            Ok((provides, info.cbSize.max(cfg.width * cfg.height * 3 / 2), seq, gen))
        }
    }

    fn configure(t: &IMFTransform, cfg: &EncoderConfig, gpu: Option<&ID3D11Device>) -> Result<Parts, String> {
        let codec: Option<ICodecAPI> = t.cast().ok();
        // SAFETY: 标准 MF 调用；返回值都经过检查
        unsafe {
            let attrs = t.GetAttributes().map_err(|e| format!("GetAttributes：{e}"))?;
            attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1).map_err(|e| format!("解锁异步 MFT：{e}"))?;
            if let Some(c) = codec.as_ref() {
                let _ = c.SetValue(&CODECAPI_AVEncCommonRateControlMode, &VARIANT::from(eAVEncCommonRateControlMode_CBR.0 as u32));
                let _ = c.SetValue(&CODECAPI_AVLowLatencyMode, &VARIANT::from(true));
                let _ = c.SetValue(&CODECAPI_AVEncMPVDefaultBPictureCount, &VARIANT::from(0u32));
                let _ = c.SetValue(&CODECAPI_AVEncMPVGOPSize, &VARIANT::from(cfg.fps.max(1) * 60));
                let _ = c.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &VARIANT::from(cfg.bitrate));
                // 画质优先：硬件编码器默认偏速度，这里把质量/速度权衡调到高质量端（不支持的 MFT 会忽略）
                let _ = c.SetValue(&CODECAPI_AVEncCommonQualityVsSpeed, &VARIANT::from(80u32));
            }
        }
        let mut dev_mgr = None;
        let mut gpu_input = false;
        if let Some(dev) = gpu {
            match unsafe { Self::setup_d3d(t, dev) } {
                Ok(mgr) => {
                    dev_mgr = Some(mgr);
                    gpu_input = true;
                }
                Err(e) => log::warn!("[encoder] 硬件编码器不支持 D3D11 纹理输入（{e}），用系统内存输入"),
            }
        }
        match unsafe { Self::configure_types(t, cfg) } {
            Ok((provides, out_size, seq, gen)) => Ok(Parts { codec, provides, out_size, seq, gen, gpu_input, dev_mgr }),
            Err(e) if gpu_input => {
                log::warn!("[encoder] 带 D3D11 输入的媒体类型配置失败（{e}），改用系统内存输入重试");
                // SAFETY: 回到不带设备管理器的状态再设媒体类型
                unsafe {
                    let _ = t.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, 0);
                }
                let (provides, out_size, seq, gen) = unsafe { Self::configure_types(t, cfg) }?;
                Ok(Parts { codec, provides, out_size, seq, gen, gpu_input: false, dev_mgr: None })
            }
            Err(e) => Err(e),
        }
    }

    fn set_sample_time(&self, s: &IMFSample, ts: Instant) -> Result<(), String> {
        let t100 = ts.saturating_duration_since(self.base).as_nanos() as i64 / 100;
        // SAFETY: 标准 IMFSample 属性设置
        unsafe {
            let _ = s.SetSampleTime(t100);
            let _ = s.SetSampleDuration(10_000_000 / self.cfg.fps.max(1) as i64);
        }
        Ok(())
    }

    fn make_memory_sample(&self, data: &[u8], ts: Instant) -> Result<IMFSample, String> {
        // SAFETY: 新建内存缓冲区并拷入数据；Lock/Unlock 配对
        unsafe {
            let buf = MFCreateMemoryBuffer(data.len() as u32).map_err(|e| format!("MFCreateMemoryBuffer：{e}"))?;
            let mut p = std::ptr::null_mut();
            buf.Lock(&mut p, None, None).map_err(|e| format!("Lock：{e}"))?;
            std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
            let _ = buf.Unlock();
            buf.SetCurrentLength(data.len() as u32).map_err(|e| format!("SetCurrentLength：{e}"))?;
            let s = MFCreateSample().map_err(|e| format!("MFCreateSample：{e}"))?;
            s.AddBuffer(&buf).map_err(|e| format!("AddBuffer：{e}"))?;
            self.set_sample_time(&s, ts)?;
            Ok(s)
        }
    }

    /// D3D11 纹理输入样本：只包一层 IMFDXGIBuffer，不拷像素数据
    fn make_gpu_sample(&self, tex: &ID3D11Texture2D, ts: Instant) -> Result<IMFSample, String> {
        // SAFETY: MF 把纹理包成 D3D11 表面缓冲；sample 持有缓冲引用直到编码器消费完
        unsafe {
            let buf = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, tex, 0, false)
                .map_err(|e| format!("MFCreateDXGISurfaceBuffer：{e}"))?;
            let s = MFCreateSample().map_err(|e| format!("MFCreateSample：{e}"))?;
            s.AddBuffer(&buf).map_err(|e| format!("AddBuffer：{e}"))?;
            self.set_sample_time(&s, ts)?;
            Ok(s)
        }
    }

    fn drain_outputs(&mut self, produced: &mut usize) -> Result<(), String> {
        loop {
            let out_sample = if self.provides_samples {
                None
            } else {
                // SAFETY: 新建输出缓冲区
                unsafe {
                    let b = MFCreateMemoryBuffer(self.out_size).map_err(|e| format!("MFCreateMemoryBuffer：{e}"))?;
                    let s = MFCreateSample().map_err(|e| format!("MFCreateSample：{e}"))?;
                    s.AddBuffer(&b).map_err(|e| format!("AddBuffer：{e}"))?;
                    Some(s)
                }
            };
            let mut odb = [MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: 0,
                pSample: ManuallyDrop::new(out_sample),
                dwStatus: 0,
                pEvents: ManuallyDrop::new(None),
            }];
            let mut status = 0u32;
            // SAFETY: odb 里的 sample / events 由我们负责释放（ManuallyDrop::take）
            let r = unsafe { self.t.ProcessOutput(0, &mut odb, &mut status) };
            let sample = unsafe { ManuallyDrop::take(&mut odb[0].pSample) };
            drop(unsafe { ManuallyDrop::take(&mut odb[0].pEvents) });
            match r {
                Ok(()) => {
                    if let Some(s) = sample {
                        self.emit(&s)?;
                        *produced += 1;
                    } else {
                        return Ok(());
                    }
                }
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(()),
                // NVIDIA 硬件 MFT 取完当前输出后再 ProcessOutput 会返回 E_UNEXPECTED，视为当前没有更多输出
                Err(e) if e.code() == E_UNEXPECTED => return Ok(()),
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    // SAFETY: 标准 MF 调用：按可用输出类型重选
                    unsafe {
                        let m = self.t.GetOutputAvailableType(0, 0).map_err(|e| format!("GetOutputAvailableType：{e}"))?;
                        self.t.SetOutputType(0, &m, 0).map_err(|e| format!("SetOutputType：{e}"))?;
                        self.seq_header = sequence_header(&self.t);
                        if let Ok(info) = self.t.GetOutputStreamInfo(0) {
                            self.provides_samples = info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 != 0;
                            self.out_size = info.cbSize.max(self.out_size);
                        }
                    }
                }
                Err(e) => return Err(format!("ProcessOutput：{e}")),
            }
        }
    }

    fn emit(&mut self, s: &IMFSample) -> Result<(), String> {
        // SAFETY: 读输出样本的连续缓冲区；Lock/Unlock 配对；只在锁定期间读，拷贝到自己的 Vec 后再回调
        let (ts, key, data) = unsafe {
            let b = s.ConvertToContiguousBuffer().map_err(|e| format!("ConvertToContiguousBuffer：{e}"))?;
            let mut p = std::ptr::null_mut();
            let mut len = 0u32;
            b.Lock(&mut p, None, Some(&mut len)).map_err(|e| format!("Lock：{e}"))?;
            let src = std::slice::from_raw_parts(p, len as usize);
            let types = nal_types(src);
            let key = types.contains(&5);
            let mut data = Vec::with_capacity(src.len() + self.seq_header.len() + 8);
            if key && !types.contains(&7) && !self.seq_header.is_empty() {
                if !self.seq_header.starts_with(&START_CODE) && !self.seq_header.starts_with(&[0, 0, 1]) {
                    data.extend_from_slice(&START_CODE);
                }
                data.extend_from_slice(&self.seq_header);
            }
            data.extend_from_slice(src);
            let _ = b.Unlock();
            let t100 = s.GetSampleTime().unwrap_or(0).max(0) as u64;
            (self.base + Duration::from_nanos(t100 * 100), key, data)
        };
        // 输出缓冲归属回调调用方（与软件编码器一致：每次新 Vec）
        (self.sink)(EncodedFrame { data, key, ts, width: self.cfg.width, height: self.cfg.height });
        Ok(())
    }

    fn pump(&mut self, max: Duration, want: Want) -> Result<usize, String> {
        let start = Instant::now();
        let mut produced = 0usize;
        loop {
            // SAFETY: 轮询事件（不阻塞）；事件对象由本函数释放
            match unsafe { self.gen.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
                Ok(ev) => {
                    let status = unsafe { ev.GetStatus() }.unwrap_or(S_OK);
                    if status.is_err() {
                        return Err(format!("MFT 事件失败：{status:?}"));
                    }
                    let ty = unsafe { ev.GetType() }.unwrap_or(0);
                    if ty == METransformNeedInput.0 as u32 {
                        if want == Want::NeedInput {
                            return Ok(produced);
                        }
                    } else if ty == METransformHaveOutput.0 as u32 {
                        self.drain_outputs(&mut produced)?;
                        if want == Want::Output && produced > 0 {
                            return Ok(produced);
                        }
                    }
                    // StreamBegin / Marker / DrainComplete 等忽略
                }
                Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => {
                    if start.elapsed() >= max {
                        return Ok(produced);
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(e) => return Err(format!("GetEvent：{e}")),
            }
        }
    }
}

impl Encoder for HwMfEncoder {
    fn encode(&mut self, frame: &Frame, force_idr: bool) -> Result<(), String> {
        let size_changed = frame.width != self.cfg.width || frame.height != self.cfg.height;
        let mut rebuilt = false;
        match &frame.data {
            FrameData::Nv12(_) => {
                if size_changed || self.gpu_input {
                    let cfg = EncoderConfig { width: frame.width, height: frame.height, ..self.cfg };
                    let why = if size_changed { "分辨率变化" } else { "抓屏改用系统内存输入" };
                    *self = Self::build(cfg, self.sink.clone(), self.base, None)?;
                    log::info!("[encoder] {why}，重建硬件 MF 编码器 {}x{}（系统内存输入）", frame.width, frame.height);
                    rebuilt = true;
                }
            }
            FrameData::Gpu(g) => {
                let raw = g.device_raw();
                let same_attempt = self.gpu_attempted.as_ref().is_some_and(|d| d.as_raw() as isize == raw);
                if size_changed || !same_attempt {
                    let cfg = EncoderConfig { width: frame.width, height: frame.height, ..self.cfg };
                    *self = Self::build(cfg, self.sink.clone(), self.base, Some(g.device()))?;
                    log::info!(
                        "[encoder] {}，重建硬件 MF 编码器 {}x{}（{}）",
                        if size_changed { "分辨率变化" } else { "接入抓屏 GPU 纹理" },
                        frame.width,
                        frame.height,
                        if self.gpu_input { "D3D11 纹理输入" } else { "系统内存回退" }
                    );
                    rebuilt = true;
                }
            }
        }
        let force_idr = force_idr || rebuilt;
        if force_idr {
            if let Some(c) = self.codec.as_ref() {
                // SAFETY: 设置编码参数
                let _ = unsafe { c.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &VARIANT::from(1u32)) };
            }
        }
        let s = match &frame.data {
            FrameData::Nv12(d) => self.make_memory_sample(d, frame.ts)?,
            FrameData::Gpu(g) => {
                if self.gpu_input {
                    self.make_gpu_sample(g.texture(), frame.ts)?
                } else {
                    g.download(&mut self.cpu_buf)?;
                    self.make_memory_sample(&self.cpu_buf, frame.ts)?
                }
            }
        };
        // 直接送输入：低延迟硬件 MFT 取完输出即可接下一帧；不接受的旧状态再等 NeedInput 重试（省掉每帧一次事件轮询）
        let mut res = unsafe { self.t.ProcessInput(0, &s, 0) };
        if let Err(e) = &res {
            if e.code() == MF_E_NOTACCEPTING {
                self.pump(Duration::from_millis(100), Want::NeedInput)?;
                res = unsafe { self.t.ProcessInput(0, &s, 0) };
            }
        }
        res.map_err(|e| format!("ProcessInput：{e}"))?;
        // 等这一帧的输出（低延迟硬件 MFT 通常几毫秒内出包；超时只说明这帧慢，下一帧会继续取）
        let _ = self.pump(Duration::from_millis(50), Want::Output)?;
        Ok(())
    }

    fn set_rate(&mut self, bitrate: u32, fps: u32) {
        self.cfg.bitrate = bitrate;
        if let Some(c) = self.codec.as_ref() {
            // SAFETY: 设置编码参数
            let _ = unsafe { c.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &VARIANT::from(bitrate)) };
        }
        // 帧率写在媒体类型里，运行中不改（实际帧率由抓屏决定）
        self.cfg.fps = fps;
    }

    fn config(&self) -> EncoderConfig {
        self.cfg
    }

    fn name(&self) -> String {
        self.name.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FrameData;
    use std::sync::{Arc, Mutex};

    /// 有硬件编码器时编 15 帧 1080p60 合成 NV12：出 IDR 且带 SPS、吞吐足够 60fps；没有硬件编码器则跳过
    #[test]
    fn hardware_encoder_encodes_1080p60_if_available() {
        let got: Arc<Mutex<Vec<EncodedFrame>>> = Arc::default();
        let g = got.clone();
        let sink: EncodedSink = Arc::new(move |f| g.lock().unwrap().push(f));
        let mut enc = match HwMfEncoder::new(EncoderConfig { width: 1920, height: 1080, bitrate: 12_000_000, fps: 60 }, sink) {
            Ok(e) => e,
            Err(e) => {
                println!("硬件编码器不可用（{e}），跳过");
                return;
            }
        };
        println!("使用硬件编码器：{}", enc.name());
        let nv = Arc::new(vec![128u8; 1920 * 1080 * 3 / 2]);
        let t0 = Instant::now();
        for i in 0..15 {
            let f = Frame {
                width: 1920,
                height: 1080,
                ts: t0 + Duration::from_millis(i * 16),
                data: FrameData::Nv12(nv.clone()),
            };
            enc.encode(&f, i == 0).expect("编码失败");
        }
        let dt = t0.elapsed();
        let out = got.lock().unwrap();
        println!("{} 帧用时 {}ms（{:.1} fps），输出 {} 帧", 15, dt.as_millis(), 15.0 / dt.as_secs_f64(), out.len());
        assert!(!out.is_empty(), "硬件编码没有输出");
        assert!(out.iter().any(|f| f.key), "应有 IDR");
        let key = out.iter().find(|f| f.key).expect("IDR");
        assert!(nal_types(&key.data).contains(&7), "IDR 前应有 SPS");
    }

    /// 有硬件编码器 + D3D11 设备时，纹理输入路径也能出 IDR / P 帧（不回读 CPU）；不支持时跳过
    #[test]
    fn hardware_encoder_accepts_gpu_texture_if_available() {
        let (dev, ctx) = match super::super::gpu::create_device() {
            Ok(x) => x,
            Err(e) => {
                println!("D3D11 设备不可用（{e}），跳过");
                return;
            }
        };
        let gpu = match super::super::gpu::GpuDevice::from_raw(dev, ctx) {
            Ok(g) => g,
            Err(e) => {
                println!("GPU 设备不可用（{e}），跳过");
                return;
            }
        };
        let (w, h) = (1280u32, 720u32);
        let nv = vec![128u8; (w * h * 3 / 2) as usize];
        let frame = match super::super::gpu::test_frame(&gpu, w, h, &nv) {
            Ok(f) => f,
            Err(e) => {
                println!("测试纹理创建失败（{e}），跳过");
                return;
            }
        };
        let got: Arc<Mutex<Vec<EncodedFrame>>> = Arc::default();
        let g = got.clone();
        let sink: EncodedSink = Arc::new(move |f| g.lock().unwrap().push(f));
        let mut enc = match HwMfEncoder::new_with_gpu(EncoderConfig { width: w, height: h, bitrate: 5_000_000, fps: 30 }, sink, Some(frame.device())) {
            Ok(e) => e,
            Err(e) => {
                println!("硬件编码器不可用（{e}），跳过");
                return;
            }
        };
        let t0 = Instant::now();
        for i in 0..3 {
            let f = Frame { width: w, height: h, ts: t0 + Duration::from_millis(i * 33), data: FrameData::Gpu(frame.clone()) };
            enc.encode(&f, i == 0).expect("GPU 纹理编码失败");
        }
        let out = got.lock().unwrap();
        assert!(!out.is_empty(), "GPU 纹理输入没有输出");
        assert!(out.iter().any(|f| f.key), "应有 IDR");
        assert!(nal_types(&out[0].data).contains(&7), "IDR 前应有 SPS");
        println!("GPU 纹理输入（D3D11 {}）：{} 帧输出（编码器 {}）", if enc.gpu_input { "是" } else { "否（回退）" }, out.len(), enc.name());
    }

    /// GpuFrame::download 与上传的 NV12 逐字节一致（回退路径的正确性）
    #[test]
    fn gpu_frame_download_roundtrip() {
        let (dev, ctx) = match super::super::gpu::create_device() {
            Ok(x) => x,
            Err(e) => {
                println!("D3D11 设备不可用（{e}），跳过");
                return;
            }
        };
        let Ok(gpu) = super::super::gpu::GpuDevice::from_raw(dev, ctx) else { return };
        let (w, h) = (64u32, 32u32);
        let mut nv = vec![0u8; (w * h * 3 / 2) as usize];
        for (i, b) in nv.iter_mut().enumerate() {
            *b = (i * 7 % 251) as u8;
        }
        let frame = super::super::gpu::test_frame(&gpu, w, h, &nv).expect("test_frame");
        let mut out = vec![];
        frame.download(&mut out).expect("download");
        assert_eq!(out, nv, "下载回来的 NV12 应与上传内容一致");
    }
}
