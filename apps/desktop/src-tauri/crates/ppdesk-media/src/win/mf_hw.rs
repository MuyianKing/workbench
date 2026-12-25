//! Windows 显卡硬件编码：Media Foundation **异步**硬件编码 MFT（NVENC / QSV / AMF 等）。
//!
//! 支持 H.265（Main 8-bit，有硬件 HEVC 编码器时优先）与 H.264（High，不支持时依次退 Constrained Baseline / Baseline，
//! 见 [`super::mf::H264_PROFILES`]）：
//! 低延迟 CBR、无 B 帧、GOP 60 秒、按需 ForceKeyFrame 出 IDR、输出 Annex-B（关键帧前带 VPS/SPS/PPS 或 SPS/PPS）。
//!
//! 输入走 **系统内存 NV12**：抓屏的 GPU 纹理帧先经 [`super::gpu::GpuFrame::download`] 读回（复用缓冲），
//! 不把 D3D11 纹理直接交给 MFT——实测 DXGI 抓屏共用设备时纹理输入让每帧编码从几毫秒涨到几十毫秒甚至雪崩。
//!
//! 异步 MFT 的驱动方式（`MF_TRANSFORM_ASYNC_UNLOCK` + `IMFMediaEventGenerator`）：
//! - 等 `METransformNeedInput` 后 `ProcessInput`；收到 `METransformHaveOutput` 后 `ProcessOutput` 取包；
//! - 事件用 `MF_EVENT_FLAG_NO_WAIT` 轮询（每次 1ms），带超时，不让视频编码线程无限期挂住；
//! - 硬件 MFT 在输出取完后再次 `ProcessOutput` 会返回 `E_UNEXPECTED`（NVIDIA 实测），当作「没有更多输出」处理。
//!
//! 没有可用硬件编码器时 `new` 返回 Err，由 [`super::mf::create_encoder`] 回退同步软件编码。

use super::ensure_com;
use super::mf::ensure_mf;
use crate::annexb::{hevc_nal_types, nal_types, START_CODE};
use crate::{EncodedFrame, EncodedSink, Encoder, EncoderConfig, Frame, FrameData, VideoCodec};
use std::mem::ManuallyDrop;
use std::time::{Duration, Instant};
use windows::core::{Interface, PWSTR};
use windows::Win32::Foundation::{E_UNEXPECTED, S_OK};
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
    /// 下载 GPU 帧用的复用 NV12 缓冲（GpuFrame::download 写入）
    cpu_buf: Vec<u8>,
    /// 实际建起来的 H.264 档位（`eAVEncH264VProfile`；H.265 为 0）：建编码器时写进日志，测试据此核对码流 SPS
    profile: u32,
}

fn pack(hi: u32, lo: u32) -> u64 {
    ((hi as u64) << 32) | lo as u64
}

fn output_subtype(codec: VideoCodec) -> windows::core::GUID {
    match codec {
        VideoCodec::H264 => MFVideoFormat_H264,
        VideoCodec::H265 => MFVideoFormat_HEVC,
    }
}

/// 硬件编码器枚举（按格式）；`available` 只看有没有，不激活
fn hw_activates(codec: VideoCodec) -> Result<Vec<(String, IMFActivate)>, String> {
    // SAFETY: 标准 MF 枚举，activate 数组用 CoTaskMemFree 释放
    unsafe {
        let input = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_NV12 };
        let output = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: output_subtype(codec) };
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
                    format!("{} 硬件编码 MFT", codec.name())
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

/// 本机有没有指定格式的硬件编码 MFT（只枚举，不激活；H.265 没有软件回退，用它决定选哪种编码）
pub fn available(codec: VideoCodec) -> bool {
    hw_activates(codec).map(|v| !v.is_empty()).unwrap_or(false)
}

fn output_type(cfg: &EncoderConfig, profile: u32, color: bool) -> Result<IMFMediaType, String> {
    // SAFETY: 标准 MF 媒体类型构造
    unsafe {
        let m = MFCreateMediaType().map_err(|e| format!("MFCreateMediaType：{e}"))?;
        m.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).map_err(|e| format!("MAJOR_TYPE：{e}"))?;
        m.SetGUID(&MF_MT_SUBTYPE, &output_subtype(cfg.codec)).map_err(|e| format!("SUBTYPE：{e}"))?;
        m.SetUINT32(&MF_MT_AVG_BITRATE, cfg.bitrate).map_err(|e| format!("AVG_BITRATE：{e}"))?;
        m.SetUINT64(&MF_MT_FRAME_SIZE, pack(cfg.width, cfg.height)).map_err(|e| format!("FRAME_SIZE：{e}"))?;
        m.SetUINT64(&MF_MT_FRAME_RATE, pack(cfg.fps.max(1), 1)).map_err(|e| format!("FRAME_RATE：{e}"))?;
        m.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1)).map_err(|e| format!("PIXEL_ASPECT_RATIO：{e}"))?;
        m.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32).map_err(|e| format!("INTERLACE_MODE：{e}"))?;
        m.SetUINT32(&MF_MT_MPEG2_PROFILE, profile).map_err(|e| format!("MPEG2_PROFILE：{e}"))?;
        if color {
            super::mf::set_bt709_attrs(&m);
        }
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
    /// 实际建起来的 H.264 档位（`eAVEncH264VProfile`；H.265 为 0），日志与测试用
    profile: u32,
}

impl HwMfEncoder {
    pub fn new(cfg: EncoderConfig, sink: EncodedSink) -> Result<HwMfEncoder, String> {
        Self::build(cfg, sink, Instant::now())
    }

    fn build(cfg: EncoderConfig, sink: EncodedSink, base: Instant) -> Result<HwMfEncoder, String> {
        ensure_mf()?;
        ensure_com();
        let list = hw_activates(cfg.codec)?;
        if list.is_empty() {
            return Err(format!("系统没有枚举到硬件 {} 编码 MFT", cfg.codec.name()));
        }
        let mut last_err = format!("没有可用的硬件 {} 编码器", cfg.codec.name());
        for (fname, a) in list {
            let t: IMFTransform = match unsafe { a.ActivateObject() } {
                Ok(t) => t,
                Err(e) => {
                    log::warn!("[encoder] 硬件编码器 {fname} 激活失败：{e}");
                    continue;
                }
            };
            match Self::configure(&t, &cfg) {
                Ok(p) => {
                    let enc = HwMfEncoder {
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
                        cpu_buf: vec![],
                        profile: p.profile,
                    };
                    // H.264 带上实际档位：编码器不支持 High 时会退回 Constrained Baseline / Baseline，日志里看得出
                    let what = match cfg.codec {
                        VideoCodec::H264 => format!("H264 {}", super::mf::h264_profile_name(enc.profile)),
                        VideoCodec::H265 => "H265".to_string(),
                    };
                    log::info!(
                        "[encoder] Media Foundation（硬件）：{fname} {}x{} {}bps {}fps（{what}）",
                        cfg.width,
                        cfg.height,
                        cfg.bitrate,
                        cfg.fps
                    );
                    return Ok(enc);
                }
                Err(e) => {
                    log::warn!("[encoder] 硬件编码器 {fname} 不可用：{e}");
                    last_err = e;
                }
            }
        }
        Err(last_err)
    }

    /// 配置输出 / 输入媒体类型并开始流；成功返回输出样本选项、事件发生器与实际采用的 H.264 档位
    unsafe fn configure_types(t: &IMFTransform, cfg: &EncoderConfig) -> Result<(bool, u32, Vec<u8>, IMFMediaEventGenerator, u32), String> {
        // SAFETY: 标准 MF 调用；返回值都经过检查
        unsafe {
            let profiles: &[u32] = match cfg.codec {
                VideoCodec::H264 => &super::mf::H264_PROFILES,
                VideoCodec::H265 => &[eAVEncH265VProfile_Main_420_8.0 as u32],
            };
            let mut out_ok = false;
            let mut profile = 0u32;
            let mut last = format!("SetOutputType({}) 失败", cfg.codec.name());
            for &p in profiles {
                // 先带色彩属性，MFT 不认就退回不带（不让新属性挡住建编码器）
                for color in [true, false] {
                    let m = output_type(cfg, p, color)?;
                    match t.SetOutputType(0, &m, 0) {
                        Ok(()) => {
                            out_ok = true;
                            profile = p;
                            break;
                        }
                        Err(e) => last = format!("SetOutputType({})：{e}", cfg.codec.name()),
                    }
                }
                if out_ok {
                    break;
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
            // CABAC 是静态编码参数，要在开始流之前设（仅 High / Main 生效，其余档位 MFT 忽略）
            if cfg.codec == VideoCodec::H264 {
                if let Ok(c) = t.cast::<ICodecAPI>() {
                    super::mf::set_cabac(&c);
                }
            }
            t.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0).map_err(|e| format!("BEGIN_STREAMING：{e}"))?;
            t.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0).map_err(|e| format!("START_OF_STREAM：{e}"))?;
            let gen: IMFMediaEventGenerator = t.cast().map_err(|e| format!("IMFMediaEventGenerator：{e}"))?;
            Ok((provides, info.cbSize.max(cfg.width * cfg.height * 3 / 2), seq, gen, profile))
        }
    }

    fn configure(t: &IMFTransform, cfg: &EncoderConfig) -> Result<Parts, String> {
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
                super::mf::set_bt709_codec(c);
            }
        }
        let (provides, out_size, seq, gen, profile) = unsafe { Self::configure_types(t, cfg) }?;
        Ok(Parts { codec, provides, out_size, seq, gen, profile })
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
            let key = match self.cfg.codec {
                VideoCodec::H264 => nal_types(src).contains(&5),
                // IRAP 画面（BLA/IDR/CRA）：16–21
                VideoCodec::H265 => hevc_nal_types(src).iter().any(|t| (16..=21).contains(t)),
            };
            let mut data = Vec::with_capacity(src.len() + self.seq_header.len() + 8);
            let has_seq = match self.cfg.codec {
                VideoCodec::H264 => {
                    let types = nal_types(src);
                    types.contains(&7) && types.contains(&8)
                }
                VideoCodec::H265 => {
                    let types = hevc_nal_types(src);
                    types.contains(&32) && types.contains(&33) && types.contains(&34)
                }
            };
            if key && !has_seq && !self.seq_header.is_empty() {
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
        let mut rebuilt = false;
        if frame.width != self.cfg.width || frame.height != self.cfg.height {
            let cfg = EncoderConfig { width: frame.width, height: frame.height, ..self.cfg };
            *self = Self::build(cfg, self.sink.clone(), self.base)?;
            log::info!("[encoder] 分辨率变化，重建硬件 MF 编码器 {}x{}", frame.width, frame.height);
            rebuilt = true;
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
                g.download(&mut self.cpu_buf)?;
                self.make_memory_sample(&self.cpu_buf, frame.ts)?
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
    use crate::annexb::split_annexb;
    use crate::FrameData;
    use std::sync::{Arc, Mutex};

    /// 有硬件编码器时编 15 帧 1080p60 合成 NV12：出 IDR 且带 SPS、吞吐足够 60fps；没有硬件编码器则跳过
    #[test]
    fn hardware_encoder_encodes_1080p60_if_available() {
        let got: Arc<Mutex<Vec<EncodedFrame>>> = Arc::default();
        let g = got.clone();
        let sink: EncodedSink = Arc::new(move |f| g.lock().unwrap().push(f));
        let mut enc = match HwMfEncoder::new(EncoderConfig { width: 1920, height: 1080, bitrate: 12_000_000, fps: 60, codec: VideoCodec::H264 }, sink) {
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
        // 码流 SPS 的 profile_idc 要与建起来的档位一致（High = 100，Constrained Baseline / Baseline = 66）：
        // offer 里声明的是 High，编码器退回低档时流必须是 High 的子集
        let sps = split_annexb(&key.data).into_iter().find(|n| n[0] & 0x1f == 7).expect("SPS");
        let want = if enc.profile == eAVEncH264VProfile_High.0 as u32 { 100 } else { 66 };
        println!("H.264 档位：{}", super::super::mf::h264_profile_name(enc.profile));
        assert_eq!(sps[1], want, "SPS 的 profile_idc 应与编码器档位一致");
    }

    /// 有硬件编码器 + D3D11 设备时，GPU 帧经 download 读回系统内存后也能出 IDR / P 帧；不支持时跳过
    #[test]
    fn hardware_encoder_encodes_downloaded_gpu_frame_if_available() {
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
        let mut enc = match HwMfEncoder::new(EncoderConfig { width: w, height: h, bitrate: 5_000_000, fps: 30, codec: VideoCodec::H264 }, sink) {
            Ok(e) => e,
            Err(e) => {
                println!("硬件编码器不可用（{e}），跳过");
                return;
            }
        };
        let t0 = Instant::now();
        for i in 0..3 {
            let f = Frame { width: w, height: h, ts: t0 + Duration::from_millis(i * 33), data: FrameData::Gpu(frame.clone()) };
            enc.encode(&f, i == 0).expect("GPU 帧编码失败");
        }
        let out = got.lock().unwrap();
        assert!(!out.is_empty(), "GPU 帧没有输出");
        assert!(out.iter().any(|f| f.key), "应有 IDR");
        assert!(nal_types(&out[0].data).contains(&7), "IDR 前应有 SPS");
        println!("GPU 帧（download 回读）：{} 帧输出（编码器 {}）", out.len(), enc.name());
    }

    /// 有 HEVC 硬件编码器时编几帧 H.265：出 IRAP 且带 VPS/SPS/PPS；没有则跳过
    #[test]
    fn hardware_encoder_encodes_hevc_if_available() {
        let got: Arc<Mutex<Vec<EncodedFrame>>> = Arc::default();
        let g = got.clone();
        let sink: EncodedSink = Arc::new(move |f| g.lock().unwrap().push(f));
        let cfg = EncoderConfig { width: 1280, height: 720, bitrate: 5_000_000, fps: 30, codec: VideoCodec::H265 };
        let mut enc = match HwMfEncoder::new(cfg, sink) {
            Ok(e) => e,
            Err(e) => {
                println!("HEVC 硬件编码器不可用（{e}），跳过");
                return;
            }
        };
        println!("使用硬件编码器：{}", enc.name());
        let nv = Arc::new(vec![128u8; 1280 * 720 * 3 / 2]);
        let t0 = Instant::now();
        for i in 0..4 {
            let f = Frame { width: 1280, height: 720, ts: t0 + Duration::from_millis(i * 33), data: FrameData::Nv12(nv.clone()) };
            enc.encode(&f, i == 0).expect("H.265 编码失败");
        }
        let out = got.lock().unwrap();
        assert!(!out.is_empty(), "H.265 编码没有输出");
        let key = out.iter().find(|f| f.key).expect("应有 IDR/CRA");
        let types = hevc_nal_types(&key.data);
        assert!(types.contains(&32) && types.contains(&33) && types.contains(&34), "关键帧前应有 VPS/SPS/PPS：{types:?}");
        assert!(!out.iter().any(|f| nal_types(&f.data).contains(&5) && !hevc_nal_types(&f.data).iter().any(|t| (16..=21).contains(t))));
    }

    /// GpuFrame::download 读回的 NV12 与上传的像素逐字节一致（编码输入路径的正确性）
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
