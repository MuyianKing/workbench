//! webrtc-rs 连接的搭建（SPEC-RS §4.5）：按会话选定的格式注册 H.265（video/H265，RFC 7798）或 H.264（PT 102，High 档
//! 64001f，packetization-mode=1）；只 offer 一种编码（被控端只编这一种）。
//! NACK 响应（发送缓冲 [`NACK_BUFFER`] 包）、FlexFEC-03 修复流（[`FLEXFEC_PT`]，对方 answer 不带就不发）、RTCP 报告、TWCC 拦截器 + 把 PLI/FIR 交给应用的拦截器；ICE 服务器只用 stun: 和 UDP 的 turn:
//! （webrtc-rs 不支持 TURN over TCP/TLS）；本机所有网卡的 UDP 候选，mDNS 只查询（能解析浏览器的 .local 候选）。

use ppdesk_media::VideoCodec;
use rtc::interceptor::{
    Attribute, FlexFec03SendBuilder, Interceptor, NackResponderBuilder, Packet, Registry, Slot, StreamInfo, TaggedPacket,
};
use rtc::peer_connection::configuration::setting_engine::SctpMaxMessageSize;
use rtc::rtcp::payload_feedbacks::full_intra_request::FullIntraRequest;
use rtc::rtcp::payload_feedbacks::picture_loss_indication::PictureLossIndication;
use rtc::rtp_transceiver::rtp_sender::{RTCRtpCodec, RTCRtpCodecParameters, RtpCodecKind};
use rtc::sansio::Protocol;
use serde_json::Value;
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::mpsc;
use webrtc::peer_connection::{
    configure_rtcp_reports, configure_simulcast_extension_headers, configure_twcc_receiver_only, MediaEngine, PeerConnection,
    PeerConnectionBuilder, PeerConnectionEventHandler, RTCConfigurationBuilder, RTCPeerConnectionIceEvent, RTCPeerConnectionState,
    SettingEngineBuilder,
};

pub const H264_PT: u8 = 102;
/// H.265 也用 102：offer 里只注册一种编码（看被控端有没有硬件 HEVC 编码器）
pub const H265_PT: u8 = 102;
/// H.264 的 fmtp：High 档（profile_idc 100，约束位全 0）、level 3.1。High 比 Constrained Baseline 多 CABAC 与 8×8 变换，同码率更清晰。
/// 约束位必须全 0：浏览器 / WebView（libwebrtc）接收列表里 High 是 `64001f`，比对 profile_idc、约束字节与 packetization-mode
/// （level 可不对称），发 Constrained High 的 `640c1f` / `640c34` 会被整段拒掉（answer `m=video 0`，实测 Edge 159）。
/// 只发这一个档位，控制端必须能收 High（原生控制端按 offer 原样注册，浏览器与 WebView 都列了 `64001f`）；编码器不支持 High 时
/// 退回的 CBP / Baseline 流、以及 SPS 里自带约束位的 Constrained High 流，都是 High 的子集，照样能解。
/// level 只管协商，流内 SPS 仍是编码器给的值
pub const H264_FMTP: &str = "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=64001f";
/// H.265 的 fmtp：Main profile、8-bit、level 5.0、`tx-mode=SRST`。
/// 必须与 Chrome / Android WebView 应答里的 H.265 fmtp 完全一致：webrtc-rs 对非 H264 走 GenericFmtp
/// 精确匹配，Chrome 应答会把 level-id 规范成 150 再回写；fmtp 不一致时 H.265 落进 partial 匹配，
/// 而同一 offer 里的 FlexFEC 是 exact 匹配，negotiated video codecs 就只剩 FEC、视频 RTP 全被丢弃
/// （`unsupported codec type by this transceiver`）。解码端不按 SDP level 拒绝，流内 SPS 仍是硬件编码器给的值。
pub const H265_FMTP: &str = "level-id=150;profile-id=1;tier-flag=0;tx-mode=SRST";
pub use ppdesk_rtc::{ice_servers, sdp_summary, MAX_ICE_SERVERS, MAX_MESSAGE_SIZE};
/// NACK 响应的发送缓冲（包数，须为 2 的幂）：默认 1024 包在 12Mbps 时不到 1 秒，大 IDR 之后的 NACK 可能已找不到包；
/// 4096 包约 3 秒（SPEC-RS §18.6）
pub const NACK_BUFFER: u16 = 4096;

/// FlexFEC-03 修复流的 PT（offer 里 H.264 之后；对方不支持时 answer 里没有它，就只靠 NACK）
pub const FLEXFEC_PT: u8 = 118;
/// 每块媒体包数 / 修复包数：5+2（带宽多 40%）。win188↔gwin 各档速率都有约 12% 与速率无关的随机丢包，
/// 只靠 NACK 时每丢一个包整帧要多等一个 RTT（~85ms），快滚每 10 秒卡 2–3 秒；5+2 时一块 7 包里丢 ≤2 都能当场恢复
/// （12% 丢包下约 96% 的块），剩下的再由 NACK 补。环境变量 PPDESK_FLEXFEC=0 关闭，`媒体包数,修复包数` 自定。
pub const FLEXFEC_DEFAULT: (u32, u32) = (5, 2);

/// 解析 PPDESK_FLEXFEC：None = 关闭
pub fn flexfec_config(v: Option<&str>) -> Option<(u32, u32)> {
    let Some(v) = v.map(str::trim).filter(|v| !v.is_empty()) else { return Some(FLEXFEC_DEFAULT) };
    if v == "0" || v.eq_ignore_ascii_case("off") {
        return None;
    }
    let (m, n) = v.split_once(',')?;
    let (m, n) = (m.trim().parse::<u32>().ok()?, n.trim().parse::<u32>().ok()?);
    // 掩码最多描述 48 个媒体包；修复包至少 1 个、不多于媒体包
    ((1..=48).contains(&m) && (1..=m).contains(&n)).then_some((m, n))
}

pub fn flexfec_codec() -> RTCRtpCodec {
    RTCRtpCodec {
        mime_type: "video/flexfec-03".to_owned(),
        clock_rate: 90000,
        channels: 0,
        sdp_fmtp_line: "repair-window=10000000".to_owned(),
        rtcp_feedback: vec![],
    }
}

pub fn h264_codec() -> RTCRtpCodec {
    RTCRtpCodec {
        mime_type: "video/H264".to_owned(),
        clock_rate: 90000,
        channels: 0,
        sdp_fmtp_line: H264_FMTP.to_owned(),
        rtcp_feedback: vec![],
    }
}

pub fn h265_codec() -> RTCRtpCodec {
    RTCRtpCodec {
        mime_type: "video/H265".to_owned(),
        clock_rate: 90000,
        channels: 0,
        sdp_fmtp_line: H265_FMTP.to_owned(),
        rtcp_feedback: vec![],
    }
}

/// 编码格式 → (RTP 编码描述, PT)
pub fn codec_for(codec: VideoCodec) -> (RTCRtpCodec, u8) {
    match codec {
        VideoCodec::H265 => (h265_codec(), H265_PT),
        VideoCodec::H264 => (h264_codec(), H264_PT),
    }
}

/// 连接事件（PC 回调 → 会话 actor）
pub enum PcEvent {
    State(RTCPeerConnectionState),
    Candidate(Value),
}

struct Handler(mpsc::UnboundedSender<PcEvent>);

#[async_trait::async_trait]
impl PeerConnectionEventHandler for Handler {
    async fn on_ice_candidate(&self, ev: RTCPeerConnectionIceEvent) {
        if let Some(c) = ppdesk_rtc::candidate_json(&ev) {
            let _ = self.0.send(PcEvent::Candidate(c));
        }
    }

    async fn on_connection_state_change(&self, s: RTCPeerConnectionState) {
        let _ = self.0.send(PcEvent::State(s));
    }
}

/// 把入站 RTCP 里的关键帧请求（PLI、FIR）交给应用（其余 RTCP 由前面的拦截器消化）。
/// 思路参照 webrtc-rs 的 rtcp-processing 示例（MIT/Apache-2.0）。
#[derive(Default)]
pub struct KeyframeRequestInterceptor {
    read_q: VecDeque<TaggedPacket>,
    write_q: VecDeque<TaggedPacket>,
}

impl Protocol<TaggedPacket, TaggedPacket, ()> for KeyframeRequestInterceptor {
    type Rout = TaggedPacket;
    type Wout = TaggedPacket;
    type Eout = ();
    type Error = rtc::shared::error::Error;
    type Time = Instant;

    fn handle_read(&mut self, mut msg: TaggedPacket) -> Result<(), Self::Error> {
        if let Packet::Rtcp(pkts) = &msg.message.packet {
            let reqs: Vec<Box<dyn rtc::rtcp::Packet>> =
                pkts.iter().filter(|p| p.as_any().is::<PictureLossIndication>() || p.as_any().is::<FullIntraRequest>()).cloned().collect();
            if reqs.is_empty() {
                return Ok(());
            }
            msg.message.packet = Packet::Rtcp(reqs);
            msg.message.add(Attribute::DeliverToApplication);
        }
        self.read_q.push_back(msg);
        Ok(())
    }

    fn poll_read(&mut self) -> Option<Self::Rout> {
        self.read_q.pop_front()
    }

    fn handle_write(&mut self, msg: TaggedPacket) -> Result<(), Self::Error> {
        self.write_q.push_back(msg);
        Ok(())
    }

    fn poll_write(&mut self) -> Option<Self::Wout> {
        self.write_q.pop_front()
    }
}

impl Interceptor for KeyframeRequestInterceptor {
    fn bind_local_stream(&mut self, _info: &StreamInfo) {}
    fn unbind_local_stream(&mut self, _info: &StreamInfo) {}
    fn bind_remote_stream(&mut self, _info: &StreamInfo) {}
    fn unbind_remote_stream(&mut self, _info: &StreamInfo) {}
}

/// 测试用的「网络丢包」：在最靠近网络的位置（NACK 响应缓冲之后）随机丢弃发出的 RTP，
/// 原包已进 NACK 缓冲，控制端的 NACK 能把它要回来（重传包同样可能再被丢），与真实网络丢包一致。
/// 与 [`crate::HostConfig::fake_loss`]（打包后直接丢、不可重传，测自适应码率）不同。
pub struct NetLossInterceptor {
    permille: u64,
    rng: u64,
    read_q: VecDeque<TaggedPacket>,
    write_q: VecDeque<TaggedPacket>,
}

impl NetLossInterceptor {
    pub fn new(loss: f64) -> NetLossInterceptor {
        NetLossInterceptor {
            permille: (loss.clamp(0.0, 0.5) * 1000.0).round() as u64,
            rng: (std::process::id() as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1,
            read_q: VecDeque::new(),
            write_q: VecDeque::new(),
        }
    }
}

impl Protocol<TaggedPacket, TaggedPacket, ()> for NetLossInterceptor {
    type Rout = TaggedPacket;
    type Wout = TaggedPacket;
    type Eout = ();
    type Error = rtc::shared::error::Error;
    type Time = Instant;

    fn handle_read(&mut self, msg: TaggedPacket) -> Result<(), Self::Error> {
        self.read_q.push_back(msg);
        Ok(())
    }

    fn poll_read(&mut self) -> Option<Self::Rout> {
        self.read_q.pop_front()
    }

    fn handle_write(&mut self, msg: TaggedPacket) -> Result<(), Self::Error> {
        if matches!(msg.message.packet, Packet::Rtp(_)) && self.permille > 0 {
            self.rng ^= self.rng << 13;
            self.rng ^= self.rng >> 7;
            self.rng ^= self.rng << 17;
            if self.rng % 1000 < self.permille {
                return Ok(());
            }
        }
        self.write_q.push_back(msg);
        Ok(())
    }

    fn poll_write(&mut self) -> Option<Self::Wout> {
        self.write_q.pop_front()
    }
}

impl Interceptor for NetLossInterceptor {
    fn bind_local_stream(&mut self, _info: &StreamInfo) {}
    fn unbind_local_stream(&mut self, _info: &StreamInfo) {}
    fn bind_remote_stream(&mut self, _info: &StreamInfo) {}
    fn unbind_remote_stream(&mut self, _info: &StreamInfo) {}
}

/// 与 webrtc-rs 的 register_default_interceptors 相同，只是 NACK 响应缓冲加大到 [`NACK_BUFFER`]；
/// 被控端只发不收视频，不需要 NACK 生成器
fn interceptors(me: &mut MediaEngine) -> Result<Registry, String> {
    for parameter in ["", "pli"] {
        me.register_feedback(
            rtc::rtp_transceiver::rtp_sender::RTCPFeedback { typ: "nack".into(), parameter: parameter.into() },
            RtpCodecKind::Video,
        );
    }
    let reg = Registry::new().with(Slot::NackResponder, NackResponderBuilder::new().with_size(NACK_BUFFER).build());
    configure_simulcast_extension_headers(me).map_err(|e| format!("注册头扩展失败：{e}"))?;
    let reg = configure_twcc_receiver_only(reg, me).map_err(|e| format!("注册 TWCC 失败：{e}"))?;
    Ok(configure_rtcp_reports(reg))
}

/// 判断 RTCP 包列表里有没有关键帧请求
pub fn has_keyframe_request(pkts: &[Box<dyn rtc::rtcp::Packet>]) -> bool {
    pkts.iter().any(|p| p.as_any().is::<PictureLossIndication>() || p.as_any().is::<FullIntraRequest>())
}

pub async fn build(
    ice: &Value,
    net_loss: f64,
    codec: VideoCodec,
    events: mpsc::UnboundedSender<PcEvent>,
) -> Result<Arc<dyn PeerConnection>, String> {
    let mut me = MediaEngine::default();
    let (rtp_codec, pt) = codec_for(codec);
    me.register_codec(RTCRtpCodecParameters { rtp_codec, payload_type: pt }, RtpCodecKind::Video)
        .map_err(|e| format!("注册 {} 失败：{e}", codec.name()))?;
    // 浏览器只有在 SDP 里看到 ccm fir / nack pli 时才会发关键帧请求
    me.register_feedback(
        rtc::rtp_transceiver::rtp_sender::RTCPFeedback { typ: "ccm".into(), parameter: "fir".into() },
        RtpCodecKind::Video,
    );
    let reg = interceptors(&mut me)?;
    let reg = match flexfec_config(std::env::var("PPDESK_FLEXFEC").ok().as_deref()) {
        Some((m, n)) => {
            me.register_codec(RTCRtpCodecParameters { rtp_codec: flexfec_codec(), payload_type: FLEXFEC_PT }, RtpCodecKind::Video)
                .map_err(|e| format!("注册 FlexFEC 失败：{e}"))?;
            reg.with(Slot::FecEncoder, FlexFec03SendBuilder::new().with_num_media_packets(m).with_num_fec_packets(n).build())
        }
        None => reg,
    };
    let reg = reg.with(Slot::from(14_000), KeyframeRequestInterceptor::default());
    // 比所有内置拦截器都靠近网络（发送方向最后经过）
    let reg = if net_loss > 0.0 { reg.with(Slot::from(500), NetLossInterceptor::new(net_loss)) } else { reg };
    let servers = ice_servers(ice);
    let cfg = RTCConfigurationBuilder::new().with_ice_servers(servers).build();
    // SCTP 单条消息上限与 Chrome 相同（256KB），剪贴板消息最大 200KB；webrtc-rs 默认只有 64KB
    let se = SettingEngineBuilder::new()
        .with_sctp_max_message_size(SctpMaxMessageSize::Bounded(MAX_MESSAGE_SIZE))
        // 中转候选晚 1.5 秒再接受：给端口预测打洞留时间（ppdesk_rtc::portpredict，控制端发完 answer 立刻发第一轮、
        // 0.5 秒后第二轮），否则中转先通就直接选中了。直连（IPv6 / 普通打洞）通了会立刻选中，不受影响。
        // 等太久只能走中转时启动就慢（原来 3 秒）；中转连上后还会定时试切回直连
        .with_relay_acceptance_min_wait(Some(std::time::Duration::from_millis(1500)))
        .with_ice_connection_attempts(None, Some(40))
        .build();
    let pc = PeerConnectionBuilder::new()
        .with_configuration(cfg)
        .with_setting_engine(se)
        .with_media_engine(me)
        .with_interceptor_registry(reg)
        .with_handler(Arc::new(Handler(events)))
        // 套接字固定走各自的网卡，绕开代理软件的 TUN（否则 STUN 探到的是代理服务器地址、无法打洞）
        .with_runtime(ppdesk_rtc::ifbind::runtime())
        // IPv4 + IPv6 都收集：两边都有公网 IPv6 时不经过 NAT 直接连通（同城家宽常见），不用打洞也不绕中转
        .with_udp_addrs(vec!["0.0.0.0:0".to_string(), "[::]:0".to_string()])
        .build()
        .await
        .map_err(|e| format!("创建 PeerConnection 失败：{e}"))?;
    Ok(Arc::new(pc))
}

/// answer 里 webrtc-rs 实际会用的 DTLS 指纹必须全部在 fmac 覆盖的集合里（见 [`ppdesk_rtc::check_fingerprints`]）
pub fn check_answer_fingerprints(desc: &rtc::peer_connection::sdp::RTCSessionDescription) -> Result<(), String> {
    ppdesk_rtc::check_fingerprints(desc)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flexfec_env() {
        assert_eq!(flexfec_config(None), Some(FLEXFEC_DEFAULT));
        assert_eq!(flexfec_config(Some("")), Some(FLEXFEC_DEFAULT));
        assert_eq!(flexfec_config(Some("0")), None);
        assert_eq!(flexfec_config(Some("off")), None);
        assert_eq!(flexfec_config(Some("10, 2")), Some((10, 2)));
        assert_eq!(flexfec_config(Some("2,3")), None);
        assert_eq!(flexfec_config(Some("49,1")), None);
        assert_eq!(flexfec_config(Some("x")), None);
    }

    #[tokio::test]
    async fn offer_advertises_selected_codec_only() {
        use rtc::media_stream::{MediaStreamId, MediaStreamTrack, MediaStreamTrackId};
        use rtc::rtp_transceiver::rtp_sender::{RTCRtpCodingParameters, RTCRtpEncodingParameters};
        use rtc::rtp_transceiver::{RTCRtpTransceiverDirection, RTCRtpTransceiverInit};
        use webrtc::media_stream::track_local::static_rtp::TrackLocalStaticRTP;
        use webrtc::media_stream::track_local::TrackLocal;
        for (codec, want, not) in [
            (VideoCodec::H265, vec!["H265/90000", "level-id=150", "profile-id=1", "tx-mode=SRST"], "H264/90000"),
            (VideoCodec::H264, vec!["H264/90000", "level-asymmetry-allowed=1", "profile-level-id=64001f"], "H265/90000"),
        ] {
            let (tx, _rx) = mpsc::unbounded_channel();
            let pc = build(&serde_json::json!([]), 0.0, codec, tx).await.expect("建连接");
            let (video_codec, _pt) = codec_for(codec);
            let track = Arc::new(TrackLocalStaticRTP::new(MediaStreamTrack::new(
                MediaStreamId::from(format!("ppdesk-{}", uuid::Uuid::new_v4().simple())),
                MediaStreamTrackId::from(format!("screen-{}", uuid::Uuid::new_v4().simple())),
                "screen".into(),
                RtpCodecKind::Video,
                vec![RTCRtpEncodingParameters {
                    rtp_coding_parameters: RTCRtpCodingParameters { ssrc: Some(1), ..Default::default() },
                    codec: video_codec,
                    ..Default::default()
                }],
            )));
            pc.add_transceiver_from_track(
                track as Arc<dyn TrackLocal>,
                Some(RTCRtpTransceiverInit { direction: RTCRtpTransceiverDirection::Sendonly, streams: vec![], send_encodings: vec![] }),
            )
            .await
            .expect("加视频轨");
            let offer = pc.create_offer(None).await.expect("createOffer");
            let sdp = offer.sdp;
            for w in want {
                assert!(sdp.contains(w), "{} offer 里应有 {w}：{sdp}", codec.name());
            }
            assert!(!sdp.contains(not), "{} offer 里不应有 {not}", codec.name());
        }
    }
}
