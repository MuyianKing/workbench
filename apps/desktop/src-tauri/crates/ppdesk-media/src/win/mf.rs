//! Windows H.264 编码：Media Foundation 同步 H.264 编码 MFT（系统自带的 Microsoft H.264 Encoder，NV12 输入）。
//!
//! 只在没有硬件编码器时作为回退使用（硬件异步 MFT 见 [`super::mf_hw`]）。
//! - 低延迟模式（一进一出）、CBR、High（不支持时依次退 Constrained Baseline / Baseline，见 [`H264_PROFILES`]）、无 B 帧；GOP 设为 60 秒，
//!   IDR 主要靠 CODECAPI_AVEncVideoForceKeyFrame 按需产生。
//! - 输出是 Annex-B；关键帧前若没有 SPS/PPS，从输出类型的 MF_MT_MPEG_SEQUENCE_HEADER 补上。
//! - 码率可以随时改（CODECAPI_AVEncCommonMeanBitRate）；分辨率变化时重建编码器。
//! - 输入是系统内存 NV12：GPU 帧（`FrameData::Gpu`）先经 `download` 读回并复用缓冲。

use super::ensure_com;
use crate::annexb::{nal_types, START_CODE};
use crate::{EncodedFrame, EncodedSink, Encoder, EncoderConfig, Frame, FrameData};
use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Once;
use std::time::{Duration, Instant};
use windows::core::{Interface, PWSTR};
use windows::Win32::Media::MediaFoundation::{
    eAVEncCommonRateControlMode_CBR, eAVEncH264VProfile_Base, eAVEncH264VProfile_ConstrainedBase, eAVEncH264VProfile_High,
    eAVEncH264VProfile_Main, eAVEncVideoColorNominalRange_16_235, eAVEncVideoColorPrimaries_BT709, eAVEncVideoColorTransferFunction_22_709,
    eAVEncVideoColorTransferMatrix_BT709, CODECAPI_AVEncH264CABACEnable, CODECAPI_AVEncCommonMeanBitRate,
    CODECAPI_AVEncCommonQualityVsSpeed,
    CODECAPI_AVEncCommonRateControlMode, CODECAPI_AVEncMPVDefaultBPictureCount, CODECAPI_AVEncMPVGOPSize,
    CODECAPI_AVEncVideoForceKeyFrame, CODECAPI_AVEncVideoOutputColorNominalRange, CODECAPI_AVEncVideoOutputColorPrimaries,
    CODECAPI_AVEncVideoOutputColorTransferFunction, CODECAPI_AVEncVideoOutputColorTransferMatrix, CODECAPI_AVLowLatencyMode,
    ICodecAPI, IMFActivate, IMFMediaType, IMFSample, IMFTransform, MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample,
    MFMediaType_Video, MFStartup, MFTEnumEx, MFT_FRIENDLY_NAME_Attribute, MFVideoFormat_H264, MFVideoFormat_NV12,
    MFVideoInterlace_Progressive, MFVideoPrimaries_BT709, MFVideoTransFunc_709, MFVideoTransferMatrix_BT709,
    MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_MPEG2_PROFILE,
    MF_MT_MPEG_SEQUENCE_HEADER, MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE, MF_MT_TRANSFER_FUNCTION, MF_MT_VIDEO_NOMINAL_RANGE,
    MF_MT_VIDEO_PRIMARIES, MF_MT_YUV_MATRIX, MFNominalRange_16_235, MFSTARTUP_NOSOCKET, MFT_CATEGORY_VIDEO_ENCODER,
    MFT_ENUM_FLAG_LOCALMFT, MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_FLAG_SYNCMFT, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
    MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_OUTPUT_DATA_BUFFER, MFT_OUTPUT_STREAM_PROVIDES_SAMPLES, MFT_REGISTER_TYPE_INFO,
    MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE, MF_VERSION,
};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Variant::VARIANT;

static MF_INIT: Once = Once::new();
static MF_OK: AtomicBool = AtomicBool::new(false);

pub(crate) fn ensure_mf() -> Result<(), String> {
    ensure_com();
    MF_INIT.call_once(|| {
        // SAFETY: 进程内只调用一次
        let ok = unsafe { MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) }.is_ok();
        MF_OK.store(ok, Ordering::SeqCst);
    });
    if MF_OK.load(Ordering::SeqCst) {
        Ok(())
    } else {
        Err("Media Foundation 不可用（Windows Server 需安装「媒体基础」功能）".into())
    }
}

/// 抓屏转换输出是 BT.709 limited：在输出媒体类型和编码器参数里都写清楚，让码流 VUI 带上色彩信息，
/// 解码端不会按 BT.601 或全范围去还原（不支持的 MFT 会忽略）
pub(super) unsafe fn set_bt709_attrs(m: &IMFMediaType) {
    let _ = m.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32);
    let _ = m.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32);
    let _ = m.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32);
    let _ = m.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32);
}

/// 同上，走 ICodecAPI 设置（硬件 MFT 多半只认这条路径；不支持的 MFT 忽略错误）
pub(super) unsafe fn set_bt709_codec(c: &ICodecAPI) {
    let _ = c.SetValue(&CODECAPI_AVEncVideoOutputColorTransferMatrix, &VARIANT::from(eAVEncVideoColorTransferMatrix_BT709.0 as u32));
    let _ = c.SetValue(&CODECAPI_AVEncVideoOutputColorPrimaries, &VARIANT::from(eAVEncVideoColorPrimaries_BT709.0 as u32));
    let _ =
        c.SetValue(&CODECAPI_AVEncVideoOutputColorTransferFunction, &VARIANT::from(eAVEncVideoColorTransferFunction_22_709.0 as u32));
    let _ = c.SetValue(&CODECAPI_AVEncVideoOutputColorNominalRange, &VARIANT::from(eAVEncVideoColorNominalRange_16_235.0 as u32));
}

/// H.264 编码档位，依次尝试（硬件 / 软件编码器共用）。High 有 CABAC 与 8×8 变换，同码率下比 Constrained Baseline 清晰；
/// offer 里固定声明 High、约束位全 0（ppdesk-host 的 `H264_FMTP`）：不支持 High 的编码器退回的 Baseline / CBP 流、
/// 以及 SPS 自带约束位的 Constrained High 流都是 High 的子集，控制端按 High 选的解码器照样能解，
/// 反过来（声明 Baseline、发 High 流）才可能解不了。mac 版 VideoToolbox 仍是 CBP
pub(super) const H264_PROFILES: [u32; 3] =
    [eAVEncH264VProfile_High.0 as u32, eAVEncH264VProfile_ConstrainedBase.0 as u32, eAVEncH264VProfile_Base.0 as u32];

/// H.264 档位名（日志用）
pub(super) fn h264_profile_name(profile: u32) -> &'static str {
    match profile {
        x if x == eAVEncH264VProfile_High.0 as u32 => "High",
        x if x == eAVEncH264VProfile_ConstrainedBase.0 as u32 => "Constrained Baseline",
        x if x == eAVEncH264VProfile_Base.0 as u32 => "Baseline",
        x if x == eAVEncH264VProfile_Main.0 as u32 => "Main",
        _ => "未知",
    }
}

/// High / Main 档位开 CABAC（上下文自适应的熵编码，比 CAVLC 省码率；Baseline 档位不支持，MFT 会忽略）。
/// 静态编码参数：要在开始流（`MFT_MESSAGE_NOTIFY_BEGIN_STREAMING`）之前设
pub(super) unsafe fn set_cabac(c: &ICodecAPI) {
    let _ = c.SetValue(&CODECAPI_AVEncH264CABACEnable, &VARIANT::from(true));
}

fn pack(hi: u32, lo: u32) -> u64 {
    ((hi as u64) << 32) | lo as u64
}

pub struct MfEncoder {
    t: IMFTransform,
    codec: Option<ICodecAPI>,
    cfg: EncoderConfig,
    sink: EncodedSink,
    base: Instant,
    provides_samples: bool,
    out_size: u32,
    seq_header: Vec<u8>,
    name: String,
    /// 下载 GPU 帧用的复用 NV12 缓冲
    cpu_buf: Vec<u8>,
}

// SAFETY: MfEncoder 只在一个线程（视频管线的编码线程）里使用；COM 对象是 MTA 自由线程的
unsafe impl Send for MfEncoder {}

/// 创建 Windows 视频编码器：H.265 只有硬件异步 MFT（没有软件 HEVC 编码器，失败即返回 Err）；
/// H.264 优先硬件异步 MFT，失败回退同步软件 MFT
pub fn create_encoder(cfg: EncoderConfig, sink: EncodedSink) -> Result<Box<dyn Encoder>, String> {
    match cfg.codec {
        crate::VideoCodec::H265 => super::mf_hw::HwMfEncoder::new(cfg, sink)
            .map(|e| Box::new(e) as Box<dyn Encoder>)
            .map_err(|e| format!("没有可用的硬件 H.265 编码器：{e}")),
        crate::VideoCodec::H264 => match super::mf_hw::HwMfEncoder::new(cfg, sink.clone()) {
            Ok(e) => Ok(Box::new(e)),
            Err(e) => {
                log::warn!("[encoder] 没有可用的硬件 H.264 编码器（{e}），回退软件编码");
                MfEncoder::new(cfg, sink).map(|e| Box::new(e) as Box<dyn Encoder>)
            }
        },
    }
}

impl MfEncoder {
    pub fn new(cfg: EncoderConfig, sink: EncodedSink) -> Result<MfEncoder, String> {
        if cfg.codec != crate::VideoCodec::H264 {
            return Err("Windows 没有内置的软件 H.265 编码器".into());
        }
        Self::build(cfg, sink, Instant::now())
    }

    fn build(cfg: EncoderConfig, sink: EncodedSink, base: Instant) -> Result<MfEncoder, String> {
        ensure_mf()?;
        // SAFETY: 标准 MF 调用，返回值都经过检查；activate 数组用 CoTaskMemFree 释放
        unsafe {
            let input = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_NV12 };
            let output = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_H264 };
            let mut acts: *mut Option<IMFActivate> = std::ptr::null_mut();
            let mut n = 0u32;
            MFTEnumEx(
                MFT_CATEGORY_VIDEO_ENCODER,
                MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_LOCALMFT | MFT_ENUM_FLAG_SORTANDFILTER,
                Some(&input),
                Some(&output),
                &mut acts,
                &mut n,
            )
            .map_err(|e| format!("MFTEnumEx：{e}"))?;
            let list: Vec<IMFActivate> =
                if acts.is_null() { vec![] } else { std::slice::from_raw_parts(acts, n as usize).iter().flatten().cloned().collect() };
            if !acts.is_null() {
                for i in 0..n as usize {
                    std::ptr::drop_in_place(acts.add(i));
                }
                CoTaskMemFree(Some(acts as *const _));
            }
            let mut last_err = "没有可用的 H.264 编码器（MFT）".to_string();
            for a in list {
                let mut name = PWSTR::null();
                let mut len = 0;
                let fname = if a.GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut name, &mut len).is_ok() {
                    let s = name.to_string().unwrap_or_default();
                    CoTaskMemFree(Some(name.0 as *const _));
                    s
                } else {
                    "H.264 MFT".into()
                };
                match a.ActivateObject::<IMFTransform>().map_err(|e| e.to_string()).and_then(|t| Self::configure(t, cfg, &fname)) {
                    Ok((t, codec, provides_samples, out_size, seq_header, profile)) => {
                        log::info!(
                            "[encoder] Media Foundation（软件）：{fname} {}x{} {}bps {}fps（H264 {}）",
                            cfg.width,
                            cfg.height,
                            cfg.bitrate,
                            cfg.fps,
                            h264_profile_name(profile)
                        );
                        return Ok(MfEncoder {
                            t,
                            codec,
                            cfg,
                            sink,
                            base,
                            provides_samples,
                            out_size,
                            seq_header,
                            name: format!("MediaFoundation({fname})"),
                            cpu_buf: vec![],
                        });
                    }
                    Err(e) => {
                        log::warn!("[encoder] {fname} 不可用：{e}");
                        last_err = e;
                    }
                }
            }
            Err(last_err)
        }
    }

    #[allow(clippy::type_complexity)]
    unsafe fn configure(
        t: IMFTransform,
        cfg: EncoderConfig,
        _name: &str,
    ) -> Result<(IMFTransform, Option<ICodecAPI>, bool, u32, Vec<u8>, u32), String> {
        let e = |what: &str| {
            let what = what.to_string();
            move |err: windows::core::Error| format!("{what}：{err}")
        };
        // SAFETY: 调用方保证在 unsafe 上下文；所有对象都是刚创建的
        unsafe {
            let codec: Option<ICodecAPI> = t.cast().ok();
            if let Some(c) = codec.as_ref() {
                // 码控模式要在设置媒体类型之前设
                let _ = c.SetValue(&CODECAPI_AVEncCommonRateControlMode, &VARIANT::from(eAVEncCommonRateControlMode_CBR.0 as u32));
                let _ = c.SetValue(&CODECAPI_AVLowLatencyMode, &VARIANT::from(true));
                let _ = c.SetValue(&CODECAPI_AVEncMPVDefaultBPictureCount, &VARIANT::from(0u32));
                let _ = c.SetValue(&CODECAPI_AVEncMPVGOPSize, &VARIANT::from(cfg.fps.max(1) * 60));
                let _ = c.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &VARIANT::from(cfg.bitrate));
                // 与硬件路径一致：质量/速度权衡调到高质量端（不支持的 MFT 会忽略）
                let _ = c.SetValue(&CODECAPI_AVEncCommonQualityVsSpeed, &VARIANT::from(80u32));
                set_bt709_codec(c);
            }
            let out_type = |profile: u32, color: bool| -> Result<IMFMediaType, String> {
                let m = MFCreateMediaType().map_err(e("MFCreateMediaType"))?;
                m.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).map_err(e("MAJOR_TYPE"))?;
                m.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264).map_err(e("SUBTYPE"))?;
                m.SetUINT32(&MF_MT_AVG_BITRATE, cfg.bitrate).map_err(e("AVG_BITRATE"))?;
                m.SetUINT64(&MF_MT_FRAME_SIZE, pack(cfg.width, cfg.height)).map_err(e("FRAME_SIZE"))?;
                m.SetUINT64(&MF_MT_FRAME_RATE, pack(cfg.fps.max(1), 1)).map_err(e("FRAME_RATE"))?;
                m.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1)).map_err(e("PIXEL_ASPECT_RATIO"))?;
                m.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32).map_err(e("INTERLACE_MODE"))?;
                m.SetUINT32(&MF_MT_MPEG2_PROFILE, profile).map_err(e("MPEG2_PROFILE"))?;
                if color {
                    set_bt709_attrs(&m);
                }
                Ok(m)
            };
            let mut set_ok = false;
            let mut last_err = String::new();
            let mut profile = 0u32;
            'profiles: for p in H264_PROFILES {
                // 先带色彩属性，MFT 不认就退回不带（不让新属性挡住建编码器）
                for color in [true, false] {
                    let m = out_type(p, color)?;
                    match t.SetOutputType(0, &m, 0) {
                        Ok(()) => {
                            set_ok = true;
                            profile = p;
                            break 'profiles;
                        }
                        Err(e) => last_err = e.to_string(),
                    }
                }
            }
            if !set_ok {
                return Err(format!("SetOutputType：{last_err}"));
            }
            let it = MFCreateMediaType().map_err(e("MFCreateMediaType"))?;
            it.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).map_err(e("MAJOR_TYPE"))?;
            it.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12).map_err(e("SUBTYPE"))?;
            it.SetUINT64(&MF_MT_FRAME_SIZE, pack(cfg.width, cfg.height)).map_err(e("FRAME_SIZE"))?;
            it.SetUINT64(&MF_MT_FRAME_RATE, pack(cfg.fps.max(1), 1)).map_err(e("FRAME_RATE"))?;
            it.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1)).map_err(e("PIXEL_ASPECT_RATIO"))?;
            it.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32).map_err(e("INTERLACE_MODE"))?;
            t.SetInputType(0, &it, 0).map_err(e("SetInputType"))?;
            let info = t.GetOutputStreamInfo(0).map_err(e("GetOutputStreamInfo"))?;
            let provides = info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 != 0;
            let seq = Self::sequence_header(&t);
            if let Some(c) = codec.as_ref() {
                set_cabac(c);
            }
            t.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0).map_err(e("BEGIN_STREAMING"))?;
            t.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0).map_err(e("START_OF_STREAM"))?;
            Ok((t, codec, provides, info.cbSize.max(cfg.width * cfg.height * 3 / 2), seq, profile))
        }
    }

    /// 输出类型里的 SPS/PPS（Annex-B）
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

    fn make_sample(&self, data: &[u8], ts: Instant) -> Result<IMFSample, String> {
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
            let t100 = ts.saturating_duration_since(self.base).as_nanos() as i64 / 100;
            let _ = s.SetSampleTime(t100);
            let _ = s.SetSampleDuration(10_000_000 / self.cfg.fps.max(1) as i64);
            Ok(s)
        }
    }

    fn drain(&mut self) -> Result<(), String> {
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
                    }
                }
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(()),
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    // 输出格式变化：重新选输出类型
                    // SAFETY: 标准 MF 调用
                    unsafe {
                        let m = self.t.GetOutputAvailableType(0, 0).map_err(|e| format!("GetOutputAvailableType：{e}"))?;
                        self.t.SetOutputType(0, &m, 0).map_err(|e| format!("SetOutputType：{e}"))?;
                        self.seq_header = Self::sequence_header(&self.t);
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
        // SAFETY: 读输出样本的连续缓冲区；Lock/Unlock 配对，只拷贝一次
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
        (self.sink)(EncodedFrame { data, key, ts, width: self.cfg.width, height: self.cfg.height });
        Ok(())
    }
}

impl Encoder for MfEncoder {
    fn encode(&mut self, frame: &Frame, force_idr: bool) -> Result<(), String> {
        if frame.width != self.cfg.width || frame.height != self.cfg.height {
            let cfg = EncoderConfig { width: frame.width, height: frame.height, ..self.cfg };
            *self = Self::build(cfg, self.sink.clone(), self.base)?;
            log::info!("[encoder] 分辨率变化，重建 MF 编码器 {}x{}", frame.width, frame.height);
        }
        if force_idr {
            if let Some(c) = self.codec.as_ref() {
                // SAFETY: 设置编码参数
                let _ = unsafe { c.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &VARIANT::from(1u32)) };
            }
        }
        let s = match &frame.data {
            FrameData::Nv12(d) => self.make_sample(d, frame.ts)?,
            FrameData::Gpu(g) => {
                g.download(&mut self.cpu_buf)?;
                self.make_sample(&self.cpu_buf, frame.ts)?
            }
        };
        // SAFETY: 同步 MFT：ProcessInput 后把输出取干净
        match unsafe { self.t.ProcessInput(0, &s, 0) } {
            Ok(()) => {}
            Err(e) => {
                // 输入满了：先取输出再试一次
                self.drain()?;
                unsafe { self.t.ProcessInput(0, &s, 0) }.map_err(|_| format!("ProcessInput：{e}"))?;
            }
        }
        self.drain()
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
    use std::sync::{Arc, Mutex};

    #[test]
    fn encodes_fake_screen_if_available() {
        // Windows Server（CI）上可能没装媒体基础：编码器不可用时只打印原因
        let got: Arc<Mutex<Vec<EncodedFrame>>> = Arc::default();
        let g = got.clone();
        let sink: EncodedSink = Arc::new(move |f| g.lock().unwrap().push(f));
        let mut enc = match MfEncoder::new(EncoderConfig { width: 1280, height: 720, bitrate: 2_000_000, fps: 30, codec: crate::VideoCodec::H264 }, sink) {
            Ok(e) => e,
            Err(e) => {
                println!("MF 编码器不可用：{e}");
                return;
            }
        };
        let frames: Arc<Mutex<Vec<Frame>>> = Arc::default();
        let f2 = frames.clone();
        let fake = crate::fake::FakeScreen::start(
            &crate::fake::fake_display(),
            crate::CaptureParams { max_width: 0, fps: 30 },
            Arc::new(move |f| f2.lock().unwrap().push(f)),
        );
        let t = Instant::now();
        while frames.lock().unwrap().len() < 15 && t.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(50));
        }
        drop(fake);
        let fs: Vec<Frame> = frames.lock().unwrap().drain(..).collect();
        for (i, f) in fs.iter().enumerate() {
            enc.encode(f, i == 0 || i == 10).unwrap();
        }
        let out = got.lock().unwrap();
        println!("{}：输入 {} 帧，输出 {} 帧", enc.name(), fs.len(), out.len());
        assert!(!out.is_empty());
        assert!(out[0].key, "第一帧应为 IDR");
        assert!(nal_types(&out[0].data).contains(&7), "IDR 前应有 SPS");
        assert!(out.iter().filter(|f| f.key).count() >= 2, "请求的第二个 IDR");
        // 软件编码器同样先试 High：SPS 的 profile_idc 是 100（High）或 66（这台机器的 MFT 不支持 High，退回了 CBP / Baseline）
        let sps = split_annexb(&out[0].data).into_iter().find(|n| n[0] & 0x1f == 7).expect("SPS");
        println!("软件编码器 SPS profile_idc {}", sps[1]);
        assert!(sps[1] == 100 || sps[1] == 66, "profile_idc {}", sps[1]);
    }

    #[test]
    fn h264_profile_order_prefers_high() {
        // High 排第一（CABAC + 8×8 变换），之后才是兼容面最大的 Constrained Baseline、Baseline
        assert_eq!(H264_PROFILES, [100, 256, 66]);
        assert_eq!(h264_profile_name(100), "High");
        assert_eq!(h264_profile_name(256), "Constrained Baseline");
        assert_eq!(h264_profile_name(66), "Baseline");
        assert_eq!(h264_profile_name(0), "未知");
    }
}
