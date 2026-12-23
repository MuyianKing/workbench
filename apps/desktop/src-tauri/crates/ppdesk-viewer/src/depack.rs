//! RTP 负载解包（SPEC-RS §18.5）：H.265/HEVC（RFC 7798：单 NAL、Aggregation Packet、Fragmentation Unit）→ Annex-B；
//! H.264（RFC 6184，packetization-mode=1：单 NAL、STAP-A、FU-A）→ Annex-B；
//! VP8（RFC 7741 负载描述符）→ 原始 VP8 帧。按「一帧的全部包、按序号排好」整体解包，每帧独立状态，前一帧残留的分片不会污染下一帧。
//! 另提供单个包的判定：是不是帧头、是不是关键帧的开头（组帧器重新同步时找关键帧用）。

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    H265,
    H264,
    Vp8,
}

impl Codec {
    pub fn name(self) -> &'static str {
        match self {
            Codec::H265 => "H265",
            Codec::H264 => "H264",
            Codec::Vp8 => "VP8",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum DepackError {
    Empty,
    /// 不支持的 NAL 类型（STAP-B / MTAP / FU-B，packetization-mode=1 不会出现）
    Unsupported(u8),
    Truncated,
    /// FU-A 分片缺头 / 缺尾
    BrokenFragment,
}

impl std::fmt::Display for DepackError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DepackError::Empty => write!(f, "空帧"),
            DepackError::Unsupported(t) => write!(f, "不支持的 NAL 类型 {t}"),
            DepackError::Truncated => write!(f, "负载截断"),
            DepackError::BrokenFragment => write!(f, "分片不完整"),
        }
    }
}

const START: [u8; 4] = [0, 0, 0, 1];
pub const NAL_IDR: u8 = 5;
pub const NAL_SEI: u8 = 6;
pub const NAL_SPS: u8 = 7;
pub const NAL_PPS: u8 = 8;
pub const NAL_AUD: u8 = 9;
const STAP_A: u8 = 24;
const FU_A: u8 = 28;

const H265_AP: u8 = 48;
const H265_FU: u8 = 49;
pub const H265_IDR_W_RADL: u8 = 19;
pub const H265_IDR_N_LP: u8 = 20;
pub const H265_VPS: u8 = 32;
pub const H265_SPS: u8 = 33;
pub const H265_PPS: u8 = 34;

/// 一帧 H.264 解包结果里的 NAL 类型统计
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct H264Info {
    pub idr: bool,
    pub sps: bool,
    pub pps: bool,
    pub slices: u32,
}

/// 一帧的全部 RTP 负载（按序号）→ Annex-B（每个 NAL 前 00 00 00 01）
pub fn h264_frame<'a>(payloads: impl IntoIterator<Item = &'a [u8]>) -> Result<(Vec<u8>, H264Info), DepackError> {
    let mut out = Vec::new();
    let mut info = H264Info::default();
    let mut in_fu = false;
    let note = |t: u8, info: &mut H264Info| match t {
        NAL_IDR => {
            info.idr = true;
            info.slices += 1;
        }
        1..=4 => info.slices += 1,
        NAL_SPS => info.sps = true,
        NAL_PPS => info.pps = true,
        _ => {}
    };
    for p in payloads {
        if p.is_empty() {
            continue; // 填充包
        }
        let t = p[0] & 0x1f;
        match t {
            1..=23 => {
                if in_fu {
                    return Err(DepackError::BrokenFragment);
                }
                out.extend_from_slice(&START);
                out.extend_from_slice(p);
                note(t, &mut info);
            }
            STAP_A => {
                if in_fu {
                    return Err(DepackError::BrokenFragment);
                }
                let mut i = 1;
                while i < p.len() {
                    if i + 2 > p.len() {
                        return Err(DepackError::Truncated);
                    }
                    let n = u16::from_be_bytes([p[i], p[i + 1]]) as usize;
                    i += 2;
                    if n == 0 || i + n > p.len() {
                        return Err(DepackError::Truncated);
                    }
                    out.extend_from_slice(&START);
                    out.extend_from_slice(&p[i..i + n]);
                    note(p[i] & 0x1f, &mut info);
                    i += n;
                }
            }
            FU_A => {
                if p.len() < 2 {
                    return Err(DepackError::Truncated);
                }
                let (s, e, inner) = (p[1] & 0x80 != 0, p[1] & 0x40 != 0, p[1] & 0x1f);
                if s {
                    if in_fu {
                        return Err(DepackError::BrokenFragment);
                    }
                    out.extend_from_slice(&START);
                    out.push((p[0] & 0xe0) | inner);
                    note(inner, &mut info);
                    in_fu = true;
                } else if !in_fu {
                    return Err(DepackError::BrokenFragment);
                }
                out.extend_from_slice(&p[2..]);
                if e {
                    in_fu = false;
                }
            }
            0 | 30 | 31 => {} // 保留类型：忽略
            t => return Err(DepackError::Unsupported(t)),
        }
    }
    if in_fu {
        return Err(DepackError::BrokenFragment);
    }
    if out.is_empty() {
        return Err(DepackError::Empty);
    }
    Ok((out, info))
}

/// 一帧 H.265 解包结果里的 NAL 类型统计
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct H265Info {
    pub idr: bool,
    pub vps: bool,
    pub sps: bool,
    pub pps: bool,
    pub slices: u32,
}

fn h265_note(t: u8, info: &mut H265Info) {
    match t {
        H265_VPS => info.vps = true,
        H265_SPS => info.sps = true,
        H265_PPS => info.pps = true,
        // IRAP 画面（BLA/IDR/CRA）：16–21
        16..=21 => {
            info.idr = true;
            info.slices += 1;
        }
        0..=31 => info.slices += 1,
        _ => {}
    }
}

/// 一帧的全部 RTP 负载（按序号）→ Annex-B（每个 NAL 前 00 00 00 01）；H.265 NAL 头 2 字节
pub fn h265_frame<'a>(payloads: impl IntoIterator<Item = &'a [u8]>) -> Result<(Vec<u8>, H265Info), DepackError> {
    let mut out = Vec::new();
    let mut info = H265Info::default();
    let mut in_fu = false;
    for p in payloads {
        if p.is_empty() {
            continue;
        }
        let t = (p[0] >> 1) & 0x3f;
        match t {
            0..=47 => {
                if in_fu {
                    return Err(DepackError::BrokenFragment);
                }
                out.extend_from_slice(&START);
                out.extend_from_slice(p);
                h265_note(t, &mut info);
            }
            H265_AP => {
                if in_fu {
                    return Err(DepackError::BrokenFragment);
                }
                if p.len() < 2 {
                    return Err(DepackError::Truncated);
                }
                let mut i = 2;
                while i < p.len() {
                    if i + 2 > p.len() {
                        return Err(DepackError::Truncated);
                    }
                    let n = u16::from_be_bytes([p[i], p[i + 1]]) as usize;
                    i += 2;
                    if n < 2 || i + n > p.len() {
                        return Err(DepackError::Truncated);
                    }
                    out.extend_from_slice(&START);
                    out.extend_from_slice(&p[i..i + n]);
                    h265_note((p[i] >> 1) & 0x3f, &mut info);
                    i += n;
                }
            }
            H265_FU => {
                if p.len() < 3 {
                    return Err(DepackError::Truncated);
                }
                let fu = p[2];
                let (s, e, inner) = (fu & 0x80 != 0, fu & 0x40 != 0, fu & 0x3f);
                if s {
                    if in_fu {
                        return Err(DepackError::BrokenFragment);
                    }
                    out.extend_from_slice(&START);
                    // 还原两字节 NAL 头：保留 F / LayerId / TID，只把类型换成 FU 头里的原类型
                    out.push((p[0] & 0x81) | ((inner & 0x3f) << 1));
                    out.push(p[1]);
                    h265_note(inner, &mut info);
                    in_fu = true;
                } else if !in_fu {
                    return Err(DepackError::BrokenFragment);
                }
                out.extend_from_slice(&p[3..]);
                if e {
                    in_fu = false;
                }
            }
            _ => return Err(DepackError::Unsupported(t)),
        }
    }
    if in_fu {
        return Err(DepackError::BrokenFragment);
    }
    if out.is_empty() {
        return Err(DepackError::Empty);
    }
    Ok((out, info))
}

/// 单个包的第一个 NAL：(类型, 是否为该 NAL 的开头, VCL slice 数据的第一个字节)
fn h265_first_nal(p: &[u8]) -> Option<(u8, bool, Option<u8>)> {
    let t = (*p.first()? >> 1) & 0x3f;
    match t {
        0..=47 => Some((t, true, if t < 32 { p.get(2).copied() } else { None })),
        H265_AP => {
            let n = u16::from_be_bytes([*p.get(2)?, *p.get(3)?]) as usize;
            let nalu = p.get(4..4 + n)?;
            let nt = (*nalu.first()? >> 1) & 0x3f;
            Some((nt, true, if nt < 32 { nalu.get(2).copied() } else { None }))
        }
        H265_FU => {
            let fu = *p.get(2)?;
            let inner = fu & 0x3f;
            Some((inner, fu & 0x80 != 0, if inner < 32 { p.get(3).copied() } else { None }))
        }
        _ => None,
    }
}

/// VCL 的 first_slice_segment_in_pic_flag 是 slice 数据的第一位（H.265 是 1 bit，H.264 是 ue(v)）
fn first_slice_bit(b: Option<u8>) -> bool {
    b.is_some_and(|x| x & 0x80 != 0)
}

/// 这个包是不是一帧的第一个包：VPS/SPS/PPS/AUD/SEI 开头，或 first_slice_segment_in_pic_flag=1 的 slice 开头
pub fn h265_is_frame_start(p: &[u8]) -> bool {
    match h265_first_nal(p) {
        Some((32..=39, true, _)) => true,
        Some((0..=31, true, b)) => first_slice_bit(b),
        _ => false,
    }
}

/// 这个包是不是关键帧的第一个包：VPS/SPS/PPS 开头，或 first_slice=1 的 IRAP（IDR/CRA/BLA）slice 开头
pub fn h265_is_key_start(p: &[u8]) -> bool {
    fn key_nal(t: u8, slice: Option<u8>) -> bool {
        matches!(t, H265_VPS | H265_SPS | H265_PPS) || (matches!(t, 16..=21) && first_slice_bit(slice))
    }
    let Some(&b0) = p.first() else { return false };
    match (b0 >> 1) & 0x3f {
        0..=47 => key_nal((b0 >> 1) & 0x3f, p.get(2).copied()),
        H265_AP => {
            // 聚合包里的 NAL 可能先是 AUD/SEI（如 NVENC 输出 AUD,VPS,SPS,PPS,IDR 聚在一个 AP 里）：扫完所有 NAL
            let mut i = 2;
            while i + 2 <= p.len() {
                let n = u16::from_be_bytes([p[i], p[i + 1]]) as usize;
                i += 2;
                if n < 2 || i + n > p.len() {
                    return false;
                }
                let t = (p[i] >> 1) & 0x3f;
                let slice = if t < 32 { p.get(i + 2).copied() } else { None };
                if key_nal(t, slice) {
                    return true;
                }
                i += n;
            }
            false
        }
        H265_FU => {
            let Some(&fu) = p.get(2) else { return false };
            let inner = fu & 0x3f;
            fu & 0x80 != 0 && key_nal(inner, p.get(3).copied())
        }
        _ => false,
    }
}

/// HEVC 码流的位读取器（去掉防竞争字节 00 00 03，按 bit 读 u / ue）
struct H265Bits {
    data: Vec<u8>,
    bit: usize,
}

impl H265Bits {
    fn new(nal: &[u8]) -> H265Bits {
        let mut data = Vec::with_capacity(nal.len());
        let mut zeros = 0;
        for &b in nal {
            if zeros >= 2 && b == 3 {
                zeros = 0;
                continue;
            }
            if b == 0 {
                zeros += 1;
            } else {
                zeros = 0;
            }
            data.push(b);
        }
        H265Bits { data, bit: 0 }
    }
    fn u(&mut self, n: u32) -> Option<u32> {
        let mut v = 0u32;
        for _ in 0..n {
            let byte = *self.data.get(self.bit / 8)?;
            v = (v << 1) | ((byte >> (7 - (self.bit % 8))) & 1) as u32;
            self.bit += 1;
        }
        Some(v)
    }
    fn skip(&mut self, n: usize) -> Option<()> {
        self.bit = self.bit.checked_add(n)?;
        (self.bit <= self.data.len() * 8).then_some(())
    }
    fn ue(&mut self) -> Option<u32> {
        let mut lz = 0u32;
        while self.u(1)? == 0 {
            lz += 1;
            if lz > 31 {
                return None;
            }
        }
        let rest = if lz > 0 { self.u(lz)? } else { 0 };
        Some((((1u64 << lz) - 1) + rest as u64) as u32)
    }
}

/// 一帧 H.265 Annex-B 的 SPS 里的显示尺寸（扣除 conformance window）；没有 SPS 或解析失败返回 None。
/// HEVC 解码 MFT 建的时候要先把尺寸写进输入媒体类型，所以解码器建之前要先从这里拿到尺寸
pub fn h265_sps_size(data: &[u8]) -> Option<(u32, u32)> {
    let nals = annexb_nals(data);
    let sps = nals.iter().find(|n| n.len() >= 2 && (n[0] >> 1) & 0x3f == H265_SPS)?;
    let mut r = H265Bits::new(sps);
    r.skip(16)?; // 2 字节 NAL 头
    r.skip(4)?; // sps_video_parameter_set_id
    let max_sub = r.u(3)? as usize;
    r.skip(1)?; // sps_temporal_id_nesting_flag
    // profile_tier_level(1, max_sub_layers_minus1)：profile_space+tier+profile_idc+compat(40) + 约束标志与保留位(48) + level(8)
    r.skip(2 + 1 + 5 + 32 + 48 + 8)?;
    let mut prof_flags = [false; 8];
    let mut lvl_flags = [false; 8];
    for i in 0..max_sub {
        prof_flags[i] = r.u(1)? != 0;
        lvl_flags[i] = r.u(1)? != 0;
    }
    if max_sub > 0 {
        r.skip((8 - max_sub) * 2)?; // reserved_zero_2bits
    }
    for i in 0..max_sub {
        if prof_flags[i] {
            r.skip(88)?;
        }
        if lvl_flags[i] {
            r.skip(8)?;
        }
    }
    r.ue()?; // sps_seq_parameter_set_id
    let chroma = r.ue()?;
    if chroma == 3 {
        r.skip(1)?; // separate_colour_plane_flag
    }
    let w = r.ue()?;
    let h = r.ue()?;
    let (sub_w, sub_h) = match chroma {
        1 => (2, 2), // 4:2:0
        2 => (2, 1), // 4:2:2
        _ => (1, 1), // 4:4:4 / 单色
    };
    let (mut w, mut h) = (w as i64, h as i64);
    if r.u(1)? != 0 {
        let left = r.ue()? as i64;
        let right = r.ue()? as i64;
        let top = r.ue()? as i64;
        let bottom = r.ue()? as i64;
        w -= sub_w * (left + right);
        h -= sub_h * (top + bottom);
    }
    (w > 0 && h > 0).then_some((w as u32, h as u32))
}

// ---------------------------------------------------------------- 帧头 / 关键帧判定、Annex-B 拆分

/// slice header 第一个字段 first_mb_in_slice 为 0（ue(v) 的 0 编码为单个 1 比特）
fn first_mb_zero(slice_data_first_byte: Option<&u8>) -> bool {
    slice_data_first_byte.is_some_and(|b| b & 0x80 != 0)
}

/// 单个包的第一个 NAL：(类型, 是否为该 NAL 的开头, slice 数据的第一个字节)
fn h264_first_nal(p: &[u8]) -> Option<(u8, bool, Option<&u8>)> {
    let t = *p.first()? & 0x1f;
    match t {
        1..=23 => Some((t, true, p.get(1))),
        STAP_A => {
            let n = u16::from_be_bytes([*p.get(1)?, *p.get(2)?]) as usize;
            let nal = p.get(3..3 + n)?;
            Some((nal.first()? & 0x1f, true, nal.get(1)))
        }
        FU_A => {
            let h = *p.get(1)?;
            Some((h & 0x1f, h & 0x80 != 0, p.get(2)))
        }
        _ => None,
    }
}

/// 这个包是不是一帧的第一个包：第一个 NAL 是 SPS/PPS/AUD/SEI，或 first_mb_in_slice == 0 的 slice 开头
pub fn h264_is_frame_start(p: &[u8]) -> bool {
    match h264_first_nal(p) {
        Some((NAL_SPS | NAL_PPS | NAL_AUD | NAL_SEI, true, _)) => true,
        Some((1..=5, true, b)) => first_mb_zero(b),
        _ => false,
    }
}

/// 这个包是不是关键帧的第一个包：以 SPS 开头（Chromium、Rust 被控端都在 IDR 前带 SPS/PPS），或 first_mb == 0 的 IDR slice 开头
pub fn h264_is_key_start(p: &[u8]) -> bool {
    match h264_first_nal(p) {
        Some((NAL_SPS, true, _)) => true,
        Some((NAL_IDR, true, b)) => first_mb_zero(b),
        _ => false,
    }
}

/// VP8 负载描述符：(描述符长度, S 位, 分区号 PID)
fn vp8_descriptor(p: &[u8]) -> Option<(usize, bool, u8)> {
    let b0 = *p.first()?;
    let (s, pid) = (b0 & 0x10 != 0, b0 & 0x07);
    let mut i = 1;
    if b0 & 0x80 != 0 {
        let x = *p.get(i)?;
        i += 1;
        if x & 0x80 != 0 {
            // PictureID：M 位为 1 时 15 位（2 字节）
            let m = *p.get(i)?;
            i += if m & 0x80 != 0 { 2 } else { 1 };
        }
        if x & 0x40 != 0 {
            i += 1; // TL0PICIDX
        }
        if x & 0x30 != 0 {
            i += 1; // TID / Y / KEYIDX
        }
    }
    (i <= p.len()).then_some((i, s, pid))
}

/// 一帧的全部 RTP 负载（按序号）→ VP8 帧（去掉负载描述符）；返回 (数据, 是否关键帧)
pub fn vp8_frame<'a>(payloads: impl IntoIterator<Item = &'a [u8]>) -> Result<(Vec<u8>, bool), DepackError> {
    let mut out = Vec::new();
    let mut key = None;
    for p in payloads {
        if p.is_empty() {
            continue;
        }
        let (n, s, pid) = vp8_descriptor(p).ok_or(DepackError::Truncated)?;
        let body = &p[n..];
        if key.is_none() {
            if !(s && pid == 0) {
                return Err(DepackError::BrokenFragment);
            }
            key = Some(body.first().ok_or(DepackError::Truncated)? & 0x01 == 0);
        }
        out.extend_from_slice(body);
    }
    match key {
        Some(k) if !out.is_empty() => Ok((out, k)),
        _ => Err(DepackError::Empty),
    }
}

pub fn vp8_is_frame_start(p: &[u8]) -> bool {
    matches!(vp8_descriptor(p), Some((_, true, 0)))
}

pub fn vp8_is_key_start(p: &[u8]) -> bool {
    match vp8_descriptor(p) {
        Some((n, true, 0)) => p.get(n).is_some_and(|b| b & 0x01 == 0),
        _ => false,
    }
}

pub fn is_frame_start(c: Codec, p: &[u8]) -> bool {
    match c {
        Codec::H265 => h265_is_frame_start(p),
        Codec::H264 => h264_is_frame_start(p),
        Codec::Vp8 => vp8_is_frame_start(p),
    }
}

/// VP8 关键帧头里的画面尺寸（组好的帧，已去掉负载描述符）：帧标记 3 字节（第 0 位为 0 表示关键帧）、
/// 起始码 9d 01 2a、宽高各 2 字节（低 14 位是尺寸，高 2 位是缩放）。不是关键帧或格式不对返回 None
pub fn vp8_key_size(frame: &[u8]) -> Option<(u32, u32)> {
    if frame.len() < 10 || frame[0] & 1 != 0 || frame[3..6] != [0x9d, 0x01, 0x2a] {
        return None;
    }
    let w = u16::from_le_bytes([frame[6], frame[7]]) & 0x3fff;
    let h = u16::from_le_bytes([frame[8], frame[9]]) & 0x3fff;
    Some((w as u32, h as u32))
}

pub fn is_key_start(c: Codec, p: &[u8]) -> bool {
    match c {
        Codec::H265 => h265_is_key_start(p),
        Codec::H264 => h264_is_key_start(p),
        Codec::Vp8 => vp8_is_key_start(p),
    }
}

/// Annex-B → NAL 列表（不含起始码）；解码器用
pub fn annexb_nals(data: &[u8]) -> Vec<&[u8]> {
    let mut out = vec![];
    let mut i = 0;
    let mut start = None;
    while i + 3 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            if let Some(s) = start {
                let mut e = i;
                while e > s && data[e - 1] == 0 {
                    e -= 1;
                }
                out.push(&data[s..e]);
            }
            i += 3;
            start = Some(i);
        } else {
            i += 1;
        }
    }
    if let Some(s) = start {
        if s < data.len() {
            out.push(&data[s..]);
        }
    }
    out.into_iter().filter(|n| !n.is_empty()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fu(nal: &[u8], mtu: usize) -> Vec<Vec<u8>> {
        let ind = (nal[0] & 0xe0) | FU_A;
        let t = nal[0] & 0x1f;
        let body = &nal[1..];
        let chunks: Vec<&[u8]> = body.chunks(mtu).collect();
        chunks
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let mut h = t;
                if i == 0 {
                    h |= 0x80;
                }
                if i == chunks.len() - 1 {
                    h |= 0x40;
                }
                let mut v = vec![ind, h];
                v.extend_from_slice(c);
                v
            })
            .collect()
    }

    #[test]
    fn h264_stap_and_fu() {
        let sps = vec![0x67, 0x42, 0xe0, 0x1f, 0xaa];
        let pps = vec![0x68, 0xce, 0x3c, 0x80];
        let idr: Vec<u8> = std::iter::once(0x65).chain(std::iter::once(0x88)).chain((0..3000).map(|i| (i % 251) as u8)).collect();
        let mut stap = vec![STAP_A];
        for n in [&sps, &pps] {
            stap.extend_from_slice(&(n.len() as u16).to_be_bytes());
            stap.extend_from_slice(n);
        }
        let mut pkts = vec![stap.clone()];
        pkts.extend(fu(&idr, 1000));
        assert!(h264_is_frame_start(&pkts[0]));
        assert!(h264_is_key_start(&pkts[0]));
        assert!(h264_is_key_start(&pkts[1]), "FU-A 开头的 IDR（first_mb=0）");
        assert!(!h264_is_frame_start(&pkts[2]), "FU-A 中间片");
        let (data, info) = h264_frame(pkts.iter().map(|p| p.as_slice())).unwrap();
        assert!(info.idr && info.sps && info.pps);
        let nals = annexb_nals(&data);
        assert_eq!(nals.len(), 3);
        assert_eq!(nals[0], &sps[..]);
        assert_eq!(nals[1], &pps[..]);
        assert_eq!(nals[2], &idr[..]);
        // 缺中间片
        let broken: Vec<&[u8]> = vec![&pkts[0], &pkts[1], pkts.last().unwrap()];
        assert!(h264_frame(broken.iter().copied()).is_ok(), "缺中间片无法从负载本身发现（由组帧器按序号保证），这里只检查头尾");
        let no_tail: Vec<&[u8]> = vec![&pkts[0], &pkts[1]];
        assert_eq!(h264_frame(no_tail.iter().copied()), Err(DepackError::BrokenFragment));
        let no_head: Vec<&[u8]> = vec![&pkts[2], &pkts[3]];
        assert_eq!(h264_frame(no_head.iter().copied()), Err(DepackError::BrokenFragment));
        // P 帧单 NAL，first_mb != 0 的第二个 slice 不是帧头
        assert!(h264_is_frame_start(&[0x41, 0x9a, 0x00]));
        assert!(!h264_is_frame_start(&[0x41, 0x1a, 0x00]));
        assert!(!h264_is_key_start(&[0x41, 0x9a, 0x00]));
        assert_eq!(h264_frame([&[0x3a_u8, 0, 0][..]]), Err(DepackError::Unsupported(26)));
    }

    #[test]
    fn vp8_descriptors() {
        // X=1, I=1（15 位 PictureID），S=1 PID=0，关键帧（P=0）
        let key = [0x90, 0x80, 0x81, 0x23, 0x10, 0x02, 0x00, 0x9d, 0x01, 0x2a];
        assert!(vp8_is_frame_start(&key));
        assert!(vp8_is_key_start(&key));
        let cont = [0x80, 0x80, 0x81, 0x23, 0xaa, 0xbb];
        assert!(!vp8_is_frame_start(&cont));
        let (data, k) = vp8_frame([&key[..], &cont[..]]).unwrap();
        assert!(k);
        assert_eq!(data, vec![0x10, 0x02, 0x00, 0x9d, 0x01, 0x2a, 0xaa, 0xbb]);
        // 7 位 PictureID、带 TL0PICIDX 和 TID，非关键帧
        let delta = [0x90, 0xe0, 0x05, 0x07, 0x40, 0x31, 0x00];
        assert!(vp8_is_frame_start(&delta) && !vp8_is_key_start(&delta));
        let (d, k) = vp8_frame([&delta[..]]).unwrap();
        assert!(!k);
        assert_eq!(d, vec![0x31, 0x00]);
        // 没有扩展字段的最简描述符
        assert!(vp8_is_key_start(&[0x10, 0x00, 0x00]));
        assert_eq!(vp8_frame([&cont[..]]), Err(DepackError::BrokenFragment));
        assert_eq!(vp8_frame([&[0x90_u8, 0x80][..]]), Err(DepackError::Truncated));
    }

    #[test]
    fn annexb_split() {
        let d = [0, 0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x68, 3, 0, 0, 0, 1, 0x65, 4, 5];
        let n = annexb_nals(&d);
        assert_eq!(n, vec![&[0x67, 1, 2][..], &[0x68, 3][..], &[0x65, 4, 5][..]]);
    }

    #[test]
    fn vp8_key_size_from_header() {
        // 关键帧：标记 3 字节（第 0 位 0）+ 9d 01 2a + 宽 1920 + 高 1080（高 2 位缩放不算尺寸）
        let mut f = vec![0x10, 0x02, 0x00, 0x9d, 0x01, 0x2a];
        f.extend_from_slice(&(1920u16 | 0x4000).to_le_bytes());
        f.extend_from_slice(&1080u16.to_le_bytes());
        f.extend_from_slice(&[0; 8]);
        assert_eq!(vp8_key_size(&f), Some((1920, 1080)));
        let mut big = f.clone();
        big[6..10].copy_from_slice(&[0xff, 0x3f, 0xff, 0x3f]);
        assert_eq!(vp8_key_size(&big), Some((16383, 16383)));
        assert!(!crate::decode::size_ok(16383, 16383));
        assert!(crate::decode::size_ok(7680, 4320) && crate::decode::size_ok(1920, 1080));
        assert!(!crate::decode::size_ok(8192, 8192), "面积超限");
        // P 帧、截断、起始码不对
        let mut p = f.clone();
        p[0] |= 1;
        assert_eq!(vp8_key_size(&p), None);
        assert_eq!(vp8_key_size(&f[..9]), None);
        let mut bad = f.clone();
        bad[4] = 0;
        assert_eq!(vp8_key_size(&bad), None);
    }

    fn h265_fu(nal: &[u8], mtu: usize) -> Vec<Vec<u8>> {
        let t = (nal[0] >> 1) & 0x3f;
        let chunks: Vec<&[u8]> = nal[2..].chunks(mtu).collect();
        chunks
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let mut h = t;
                if i == 0 {
                    h |= 0x80;
                }
                if i == chunks.len() - 1 {
                    h |= 0x40;
                }
                let mut v = vec![(nal[0] & 0x81) | (H265_FU << 1), nal[1], h];
                v.extend_from_slice(c);
                v
            })
            .collect()
    }

    #[test]
    fn h265_ap_fu_and_frame_start() {
        let vps = vec![0x40, 0x01, 0xaa];
        let sps = vec![0x42, 0x01, 0xbb];
        let pps = vec![0x44, 0x01, 0xcc];
        let aud = vec![0x46, 0x01, 0x50]; // AUD（类型 35）
        let idr: Vec<u8> = vec![0x26, 0x01, 0x80].into_iter().chain((0..3000).map(|i| (i % 251) as u8)).collect();
        // 真实 NVENC 关键帧是 AUD,VPS,SPS,PPS,IDR：AUD 打头的聚合包也算关键帧开头
        let mut ap_aud = vec![0x60, 0x01];
        for n in [&aud, &vps, &sps, &pps] {
            ap_aud.extend_from_slice(&(n.len() as u16).to_be_bytes());
            ap_aud.extend_from_slice(n);
        }
        assert!(h265_is_key_start(&ap_aud), "AUD 开头的聚合包里有 VPS/SPS/PPS");
        assert!(h265_is_frame_start(&ap_aud));
        let mut ap = vec![0x60, 0x01];
        for n in [&vps, &sps, &pps] {
            ap.extend_from_slice(&(n.len() as u16).to_be_bytes());
            ap.extend_from_slice(n);
        }
        let mut pkts = vec![ap.clone()];
        pkts.extend(h265_fu(&idr, 1000));
        assert!(h265_is_frame_start(&pkts[0]));
        assert!(h265_is_key_start(&pkts[0]));
        assert!(h265_is_key_start(&pkts[1]), "FU 开头的 IDR（first_slice=1）");
        assert!(!h265_is_frame_start(&pkts[2]), "FU 中间片");
        let (data, info) = h265_frame(pkts.iter().map(|p| p.as_slice())).unwrap();
        assert!(info.idr && info.vps && info.sps && info.pps && info.slices == 1);
        let nals = annexb_nals(&data);
        assert_eq!(nals.len(), 4);
        assert_eq!(nals[0], &vps[..]);
        assert_eq!(nals[1], &sps[..]);
        assert_eq!(nals[2], &pps[..]);
        assert_eq!(nals[3], &idr[..]);
        // 缺中间片 / 缺尾
        let no_tail: Vec<&[u8]> = vec![&pkts[0], &pkts[1]];
        assert_eq!(h265_frame(no_tail.iter().copied()), Err(DepackError::BrokenFragment));
        let no_head: Vec<&[u8]> = vec![&pkts[2], &pkts.last().unwrap()];
        assert_eq!(h265_frame(no_head.iter().copied()), Err(DepackError::BrokenFragment));
        // P 帧单 NAL：first_slice=1 是帧头但不是关键帧
        assert!(h265_is_frame_start(&[0x02, 0x01, 0x80]));
        assert!(!h265_is_key_start(&[0x02, 0x01, 0x80]));
        assert!(!h265_is_frame_start(&[0x02, 0x01, 0x00]));
        // 截断的 AP
        assert_eq!(h265_frame([&[0x60, 0x01, 0, 9, 0x40][..]]), Err(DepackError::Truncated));
    }

    #[test]
    fn h265_sps_size_from_real_encoder_sps() {
        // NVENC 编的 640×360 Main profile SPS（44 字节，含防竞争字节）
        let sps: [u8; 44] = [
            66, 1, 1, 1, 64, 0, 0, 3, 0, 144, 0, 0, 3, 0, 0, 3, 0, 63, 160, 5, 2, 1, 129, 241, 185, 107, 185, 8, 70, 75, 140, 4, 4, 0, 0, 3,
            0, 4, 0, 0, 3, 0, 120, 32,
        ];
        let mut frame = vec![0, 0, 0, 1];
        frame.extend_from_slice(&sps);
        assert_eq!(h265_sps_size(&frame), Some((640, 360)));
        assert_eq!(h265_sps_size(&[0, 0, 0, 1, 0x02, 0x01, 0x80]), None, "没有 SPS");
        assert_eq!(h265_sps_size(&frame[..10]), None, "截断");
    }
}
