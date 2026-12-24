//! 局域网直连信令（不经过公网信令服务器）。
//!
//! - 发现：被控端在「允许他人远程协助」打开时监听固定 UDP 端口，收到同网段的探测包就单播回自己的
//!   设备 ID / 名称 / 平台 / 局域网 TCP 信令端口；控制端按本机各 IPv4 网卡（外加回环）周期性发探测。
//! - 信令：控制端在发现目标后连上被控端的 TCP 端口，先发一条 `lan-hello`，之后双向传的帧与公网信令
//!   服务器转发的 `{"type":"signal"|"bye","connId":...}` 同形，直接喂进同一个 [`crate::session::SessionManager`]。
//!   认证（SPAKE2 + 验证码）、`fmac`、DTLS 指纹核对、失败计数与锁定全部原样复用，不新增任何简化路径。
//! - 会话的媒体面仍走 WebRTC：局域网会话下 `iceServers` 给空数组（只收集 host 候选），不需要 STUN/TURN。
//! - 公网信令服务器仍是常驻连接；只是能走局域网时这次连接的信令走本机。

use crate::store::{is_device_id, js_slice};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::OwnedWriteHalf;
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::runtime::Handle;
use tokio::sync::{mpsc, watch};
use tokio::time::{timeout, Instant as TokioInstant};

/// 局域网发现用的固定 UDP 端口（被控端监听；控制端发给它）
pub const DISCOVERY_PORT: u16 = 43789;
/// 发现包与链接帧的版本与标识
const PROTO_TAG: &str = "ppdesk-lan";
const PROTO_VERSION: u32 = 1;
/// 单条信令帧上限（与公网信令一致，60KB 的 signal + 少量外层字段）
const MAX_FRAME_BYTES: usize = 64 * 1024;
/// 发现结果有效期：超过这个时间没再收到宣告就不再当作局域网可达
const PEER_TTL: Duration = Duration::from_secs(12);
/// 探测间隔（同时是单轮收包的等待窗口）
const PROBE_INTERVAL: Duration = Duration::from_secs(1);
/// 局域网 TCP 建连 / 握手超时
const LINK_CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
/// 同时允许的局域网信令链接上限（含被控 / 控制两侧）
const MAX_LINKS: usize = 32;
/// 局域网 TCP 心跳：空闲时双方定期发 ping 帧，静默掉网（无 FIN/RST）也能及时检测
const LINK_PING_INTERVAL: Duration = Duration::from_secs(10);
/// 超过这个时间没收到任何帧（含 pong）就判定链接已断
const LINK_IDLE_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LanIdentity {
    pub device_id: String,
    pub device_name: String,
    pub platform: String,
    pub allow_remote: bool,
}

#[derive(Clone, Debug)]
struct LanPeer {
    sock: SocketAddr,
    name: String,
    platform: String,
    seen: Instant,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum LinkRole {
    Host,
    Viewer,
}

#[derive(Clone)]
struct LanLink {
    id: u64,
    role: LinkRole,
    tx: mpsc::UnboundedSender<LinkOut>,
}

enum LinkOut {
    Frame(String),
    Close,
}

/// 网络任务投递给运行时的事件
#[derive(Debug)]
pub enum LanEvent {
    /// 与公网信令服务器消息同形（incoming / signal / bye），交给 `SessionManager::on_server_message`
    Message(Value),
    /// 控制端局域网 TCP 建连失败：由会话状态机决定回退公网信令还是报错
    ConnectFailed { conn_id: String },
}

/// 传输层发给消息的落点
#[derive(Debug, PartialEq, Eq)]
pub enum Route {
    Sent,
    Failed,
    NotLan,
}

struct LanInner {
    identity: Mutex<LanIdentity>,
    peers: Mutex<HashMap<String, LanPeer>>,
    links: Mutex<HashMap<String, LanLink>>,
    events: mpsc::UnboundedSender<LanEvent>,
    seq: AtomicU64,
    rt: Handle,
}

#[derive(Clone)]
pub struct Lan {
    inner: Arc<LanInner>,
}

impl Lan {
    pub fn new(identity: LanIdentity, rt: Handle) -> (Lan, mpsc::UnboundedReceiver<LanEvent>) {
        let (tx, rx) = mpsc::unbounded_channel();
        (Lan { inner: Arc::new(LanInner { identity: Mutex::new(identity), peers: Mutex::new(HashMap::new()), links: Mutex::new(HashMap::new()), events: tx, seq: AtomicU64::new(1), rt }) }, rx)
    }

    /// 启动发现与（按开关启停的）被控端监听。调用方需已在 tokio 运行时内（或经由存储的 Handle）
    pub fn start(&self) {
        let rt = self.inner.rt.clone();
        let inner = self.inner.clone();
        rt.spawn(async move { probe_sockets(inner).await });
        let rt = self.inner.rt.clone();
        let inner = self.inner.clone();
        rt.spawn(async move { host_manager(inner).await });
    }

    pub fn update_identity(&self, identity: LanIdentity) {
        *self.inner.identity.lock().unwrap_or_else(|e| e.into_inner()) = identity;
    }

    pub fn identity(&self) -> LanIdentity {
        self.inner.identity.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// 目标设备是否刚在局域网里宣告过（且本机已有可用设备 ID、不是连自己）
    pub fn has_target(&self, target_id: &str) -> bool {
        let me = self.identity();
        if !is_device_id(&me.device_id) || !is_device_id(target_id) || me.device_id == target_id {
            return false;
        }
        self.lookup(target_id).is_some()
    }

    fn lookup(&self, target_id: &str) -> Option<LanPeer> {
        let mut peers = self.inner.peers.lock().unwrap_or_else(|e| e.into_inner());
        let fresh = peers.get(target_id).filter(|p| p.seen.elapsed() <= PEER_TTL).cloned();
        if fresh.is_none() {
            peers.remove(target_id);
        }
        fresh
    }

    /// 控制端：向目标发起局域网 TCP 信令连接（不阻塞；结果经 [`LanEvent`] 回来）。
    pub fn start_viewer_connect(&self, conn_id: &str, target_id: &str) -> bool {
        let Some(peer) = self.lookup(target_id) else { return false };
        let identity = self.identity();
        if !is_device_id(&identity.device_id) {
            return false;
        }
        log::info!("[lan] 发现局域网设备 {}（{}，{}），准备直连 {conn_id}", target_id, peer.name, peer.platform);
        let Some((link_id, (link_tx, rx))) = self.register_link(conn_id, LinkRole::Viewer) else { return false };
        let rt = self.inner.rt.clone();
        let inner = self.inner.clone();
        let conn_id = conn_id.to_string();
        rt.spawn(async move {
            run_viewer_link(inner, conn_id, peer, identity, link_id, link_tx, rx).await;
        });
        true
    }

    /// 把 `signal` / `bye` / `session-*` 消息路由到已建立的局域网链接。
    pub fn route(&self, msg: &Value) -> Route {
        let ty = msg.get("type").and_then(Value::as_str).unwrap_or("");
        let conn_id = msg.get("connId").and_then(Value::as_str).unwrap_or("");
        if ty == "session-active" || ty == "session-relay" {
            let links = self.inner.links.lock().unwrap_or_else(|e| e.into_inner());
            return if links.contains_key(conn_id) { Route::Sent } else { Route::NotLan };
        }
        if ty != "signal" && ty != "bye" {
            return Route::NotLan;
        }
        let Ok(line) = serde_json::to_string(msg) else { return Route::Failed };
        let mut links = self.inner.links.lock().unwrap_or_else(|e| e.into_inner());
        let Some(link) = links.get(conn_id).cloned() else { return Route::NotLan };
        let ok = link.tx.send(LinkOut::Frame(line)).is_ok();
        if ty == "bye" {
            let _ = link.tx.send(LinkOut::Close);
            links.remove(conn_id);
        }
        if ok {
            Route::Sent
        } else {
            Route::Failed
        }
    }

    fn register_link(&self, conn_id: &str, role: LinkRole) -> Option<(u64, (mpsc::UnboundedSender<LinkOut>, mpsc::UnboundedReceiver<LinkOut>))> {
        if conn_id.is_empty() || conn_id.len() > 128 {
            return None;
        }
        let mut links = self.inner.links.lock().unwrap_or_else(|e| e.into_inner());
        if links.len() >= MAX_LINKS || links.contains_key(conn_id) {
            return None;
        }
        let id = self.inner.seq.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = mpsc::unbounded_channel();
        links.insert(conn_id.to_string(), LanLink { id, role, tx: tx.clone() });
        Some((id, (tx, rx)))
    }

}

impl LanInner {
    fn identity(&self) -> LanIdentity {
        self.identity.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn events(&self, ev: LanEvent) {
        let _ = self.events.send(ev);
    }

    fn remove_link(&self, conn_id: &str, id: u64) {
        let mut links = self.links.lock().unwrap_or_else(|e| e.into_inner());
        if links.get(conn_id).is_some_and(|l| l.id == id) {
            links.remove(conn_id);
        }
    }

    fn close_links(&self, role: LinkRole) {
        let mut links = self.links.lock().unwrap_or_else(|e| e.into_inner());
        let ids: Vec<String> = links.iter().filter(|(_, l)| l.role == role).map(|(k, _)| k.clone()).collect();
        for id in ids {
            if let Some(l) = links.remove(&id) {
                let _ = l.tx.send(LinkOut::Close);
            }
        }
    }
}

// ---------------------------------------------------------------- 发现包

/// 宣告里除了来源地址以外的内容
#[derive(Clone, Debug, PartialEq, Eq)]
struct Announce {
    device_id: String,
    device_name: String,
    platform: String,
    port: u16,
    ip: IpAddr,
}

fn probe_packet() -> String {
    json!({"ppdesk": PROTO_TAG, "v": PROTO_VERSION, "type": "probe"}).to_string()
}

fn is_probe(data: &[u8]) -> bool {
    let Ok(v) = serde_json::from_slice::<Value>(data) else { return false };
    v.get("ppdesk").and_then(Value::as_str) == Some(PROTO_TAG)
        && v.get("v").and_then(Value::as_u64) == Some(PROTO_VERSION as u64)
        && v.get("type").and_then(Value::as_str) == Some("probe")
}

fn announce_packet(identity: &LanIdentity, tcp_port: u16) -> Option<String> {
    if !identity.allow_remote || !is_device_id(&identity.device_id) || tcp_port == 0 {
        return None;
    }
    Some(
        json!({
            "ppdesk": PROTO_TAG,
            "v": PROTO_VERSION,
            "type": "announce",
            "deviceId": identity.device_id,
            "deviceName": identity.device_name,
            "platform": identity.platform,
            "port": tcp_port,
        })
        .to_string(),
    )
}

fn parse_announce(data: &[u8], src: SocketAddr) -> Option<Announce> {
    let v: Value = serde_json::from_slice(data).ok()?;
    if v.get("ppdesk").and_then(Value::as_str) != Some(PROTO_TAG)
        || v.get("v").and_then(Value::as_u64) != Some(PROTO_VERSION as u64)
        || v.get("type").and_then(Value::as_str) != Some("announce")
    {
        return None;
    }
    let device_id = v.get("deviceId").and_then(Value::as_str).filter(|s| is_device_id(s))?.to_string();
    let port = v.get("port").and_then(Value::as_u64).and_then(|p| u16::try_from(p).ok()).filter(|p| *p != 0)?;
    let device_name = v.get("deviceName").and_then(Value::as_str).map(|s| js_slice(s, 64)).unwrap_or_default();
    let platform = match v.get("platform").and_then(Value::as_str) {
        Some(p @ ("mac" | "win" | "linux" | "android" | "ios")) => p.to_string(),
        _ => String::new(),
    };
    if !src.ip().is_ipv4() {
        return None;
    }
    Some(Announce { device_id, device_name, platform, port, ip: src.ip() })
}

// ---------------------------------------------------------------- 发现任务

async fn probe_sockets(inner: Arc<LanInner>) {
    let mut started: HashSet<Ipv4Addr> = HashSet::new();
    loop {
        let mut targets: Vec<(Ipv4Addr, SocketAddr)> = local_v4_addrs()
            .into_iter()
            .map(|ip| (ip, SocketAddr::new(IpAddr::V4(Ipv4Addr::BROADCAST), DISCOVERY_PORT)))
            .collect();
        // 同机多实例调试用：回环也发一份
        targets.push((Ipv4Addr::LOCALHOST, SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), DISCOVERY_PORT)));
        for (ip, dst) in targets {
            if !started.insert(ip) {
                continue;
            }
            let std_sock = match std::net::UdpSocket::bind((ip, 0)) {
                Ok(s) => s,
                Err(e) => {
                    log::debug!("[lan] 绑定发现套接字 {ip} 失败：{e}");
                    started.remove(&ip);
                    continue;
                }
            };
            if let Err(e) = std_sock.set_broadcast(true) {
                log::debug!("[lan] 打开广播 {ip} 失败：{e}");
            }
            let _ = std_sock.set_nonblocking(true);
            let rt = inner.rt.clone();
            let inner = inner.clone();
            rt.spawn(async move {
                let Ok(sock) = UdpSocket::from_std(std_sock) else { return };
                probe_loop(inner, sock, dst).await;
            });
        }
        // 换网卡 / 新 Wi-Fi 地址出现后补上探测套接字
        tokio::time::sleep(Duration::from_secs(15)).await;
    }
}

async fn probe_loop(inner: Arc<LanInner>, sock: UdpSocket, dst: SocketAddr) {
    let probe = probe_packet();
    let mut buf = [0u8; 2048];
    loop {
        let _ = sock.send_to(probe.as_bytes(), dst).await;
        let deadline = TokioInstant::now() + PROBE_INTERVAL;
        loop {
            tokio::select! {
                _ = tokio::time::sleep_until(deadline) => break,
                r = sock.recv_from(&mut buf) => match r {
                    Ok((n, src)) => {
                        if let Some(a) = parse_announce(&buf[..n], src) {
                            let mut peers = inner.peers.lock().unwrap_or_else(|e| e.into_inner());
                            peers.insert(a.device_id, LanPeer {
                                sock: SocketAddr::new(a.ip, a.port),
                                name: a.device_name,
                                platform: a.platform,
                                seen: Instant::now(),
                            });
                        }
                    }
                    Err(_) => break,
                },
            }
        }
        // 只退出单轮等待，端口仍有效；偶发 recv 错误（切网时 WSAENETDOWN）不该让发现永久停摆
        if sock.send_to(probe.as_bytes(), dst).await.is_err() {
            tokio::time::sleep(PROBE_INTERVAL).await;
        }
    }
}

// ---------------------------------------------------------------- 被控端监听

async fn host_manager(inner: Arc<LanInner>) {
    let mut service: Option<tokio::task::JoinHandle<Result<(), String>>> = None;
    loop {
        let want = {
            let id = inner.identity();
            id.allow_remote && is_device_id(&id.device_id)
        };
        if want && service.is_none() {
            let i2 = inner.clone();
            let rt = inner.rt.clone();
            service = Some(rt.spawn(host_service(i2)));
        } else if !want && service.is_some() {
            if let Some(h) = service.take() {
                h.abort();
            }
            inner.close_links(LinkRole::Host);
            log::info!("[lan] 局域网监听已关闭");
        }
        if let Some(h) = &service {
            if h.is_finished() {
                service = None;
                inner.close_links(LinkRole::Host);
                log::warn!("[lan] 局域网监听已退出，稍后重试");
                tokio::time::sleep(Duration::from_secs(3)).await;
            }
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

async fn host_service(inner: Arc<LanInner>) -> Result<(), String> {
    let udp = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, DISCOVERY_PORT)).await.map_err(|e| {
        log::warn!("[lan] 绑定局域网发现端口 {DISCOVERY_PORT} 失败：{e}");
        e.to_string()
    })?;
    let tcp = TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0)).await.map_err(|e| {
        log::warn!("[lan] 绑定局域网信令端口失败：{e}");
        e.to_string()
    })?;
    let tcp_port = tcp.local_addr().map_err(|e| format!("读取局域网信令端口失败：{e}"))?.port();
    log::info!("[lan] 局域网发现与信令已开启：UDP {DISCOVERY_PORT} / TCP {tcp_port}");
    let mut buf = [0u8; 2048];
    loop {
        tokio::select! {
            r = udp.recv_from(&mut buf) => {
                if let Ok((n, src)) = r {
                    if is_probe(&buf[..n]) {
                        if let Some(reply) = announce_packet(&inner.identity(), tcp_port) {
                            let _ = udp.send_to(reply.as_bytes(), src).await;
                        }
                    }
                }
            }
            r = tcp.accept() => match r {
                Ok((stream, _addr)) => {
                    let i2 = inner.clone();
                    let rt = inner.rt.clone();
                    rt.spawn(async move { host_connection(i2, stream).await });
                }
                Err(e) => {
                    log::warn!("[lan] 接受局域网连接失败：{e}");
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
            },
        }
    }
}

async fn host_connection(inner: Arc<LanInner>, stream: TcpStream) {
    let (mut rd, wr) = stream.into_split();
    let mut buf = Vec::new();
    let hello = match timeout(Duration::from_secs(5), read_frame(&mut rd, &mut buf)).await {
        Ok(Ok(Some(line))) => line,
        _ => return,
    };
    let Some(h) = parse_hello(&hello) else { return };
    let me = inner.identity();
    if !me.allow_remote || !is_device_id(&me.device_id) || h.viewer_id == me.device_id {
        return;
    }
    let (link_id, (link_tx, rx)) = {
        let mut links = inner.links.lock().unwrap_or_else(|e| e.into_inner());
        if links.len() >= MAX_LINKS || links.contains_key(&h.conn_id) {
            return;
        }
        let id = inner.seq.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = mpsc::unbounded_channel();
        links.insert(h.conn_id.clone(), LanLink { id, role: LinkRole::Host, tx: tx.clone() });
        (id, (tx, rx))
    };
    let (closed_tx, mut closed_rx) = watch::channel(false);
    let rt = inner.rt.clone();
    let writer = rt.spawn(run_writer(wr, rx, closed_tx));
    log::info!("[lan] 收到局域网连接请求 {} 来自 {}", h.conn_id, crate::session::fmt_id(&h.viewer_id));
    inner.events(LanEvent::Message(json!({
        "type": "incoming",
        "connId": h.conn_id,
        "from": h.viewer_id,
        "fromName": h.viewer_name,
        "fromPlatform": h.viewer_platform,
        "lan": true,
    })));
    let mut got_bye = false;
    let mut last_recv = Instant::now();
    let mut ping = tokio::time::interval(LINK_PING_INTERVAL);
    ping.tick().await;
    loop {
        let frame = tokio::select! {
            biased;
            _ = closed_rx.changed() => break,
            _ = ping.tick() => {
                if last_recv.elapsed() > LINK_IDLE_TIMEOUT {
                    log::warn!("[lan] 局域网连接空闲超时 {} {}", h.conn_id, crate::session::fmt_id(&h.viewer_id));
                    break;
                }
                if link_tx.send(LinkOut::Frame(json!({"ppdesk": PROTO_TAG, "v": PROTO_VERSION, "type": "ping", "connId": h.conn_id}).to_string())).is_err() {
                    break;
                }
                continue;
            }
            r = read_frame(&mut rd, &mut buf) => r,
        };
        match frame {
            Ok(Some(line)) => {
                last_recv = Instant::now();
                let Some(msg) = parse_link_frame(&line, &h.conn_id) else { break };
                let ty = msg.get("type").and_then(Value::as_str).unwrap_or("");
                if ty == "bye" {
                    let reason = msg.get("reason").and_then(Value::as_str).unwrap_or("peer-closed");
                    inner.events(LanEvent::Message(json!({
                        "type": "bye", "connId": h.conn_id, "from": h.viewer_id, "reason": reason
                    })));
                    got_bye = true;
                    break;
                }
                if ty == "signal" {
                    let data = msg.get("data").cloned().unwrap_or(Value::Null);
                    inner.events(LanEvent::Message(json!({
                        "type": "signal", "connId": h.conn_id, "from": h.viewer_id, "data": data
                    })));
                }
            }
            _ => break,
        }
    }
    if !got_bye {
        inner.events(LanEvent::Message(json!({"type": "bye", "connId": h.conn_id, "reason": "peer-closed"})));
    }
    writer.abort();
    inner.remove_link(&h.conn_id, link_id);
}

// ---------------------------------------------------------------- 控制端链接

async fn run_viewer_link(
    inner: Arc<LanInner>,
    conn_id: String,
    peer: LanPeer,
    identity: LanIdentity,
    link_id: u64,
    link_tx: mpsc::UnboundedSender<LinkOut>,
    rx: mpsc::UnboundedReceiver<LinkOut>,
) {
    let fail = |inner: &Arc<LanInner>, conn_id: &str, link_id: u64, why: String| {
        log::warn!("[lan] 连接局域网设备失败（{why}），{conn_id}");
        inner.remove_link(conn_id, link_id);
        inner.events(LanEvent::ConnectFailed { conn_id: conn_id.to_string() });
    };
    let stream = match timeout(LINK_CONNECT_TIMEOUT, TcpStream::connect(peer.sock)).await {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => return fail(&inner, &conn_id, link_id, format!("{} 拒绝或不可达：{e}", peer.sock)),
        Err(_) => return fail(&inner, &conn_id, link_id, format!("连接 {} 超时", peer.sock)),
    };
    let (mut rd, mut wr) = stream.into_split();
    let hello = json!({
        "ppdesk": PROTO_TAG,
        "v": PROTO_VERSION,
        "type": "lan-hello",
        "connId": conn_id,
        "viewerId": identity.device_id,
        "viewerName": identity.device_name,
        "viewerPlatform": identity.platform,
    })
    .to_string();
    let sent = timeout(Duration::from_secs(3), async {
        wr.write_all(hello.as_bytes()).await?;
        wr.write_all(b"\n").await?;
        wr.flush().await
    })
    .await;
    if !matches!(sent, Ok(Ok(()))) {
        return fail(&inner, &conn_id, link_id, "发送握手失败".into());
    }
    log::info!("[lan] 局域网信令通道已建立 {conn_id} → {}", peer.sock);
    let (closed_tx, mut closed_rx) = watch::channel(false);
    let rt = inner.rt.clone();
    let writer = rt.spawn(run_writer(wr, rx, closed_tx));
    let mut buf = Vec::new();
    let mut got_bye = false;
    let mut got_frame = false;
    let mut last_recv = Instant::now();
    let mut ping = tokio::time::interval(LINK_PING_INTERVAL);
    ping.tick().await;
    loop {
        let frame = tokio::select! {
            biased;
            _ = closed_rx.changed() => break,
            _ = ping.tick() => {
                if last_recv.elapsed() > LINK_IDLE_TIMEOUT {
                    log::warn!("[lan] 局域网连接空闲超时 {conn_id}");
                    break;
                }
                if link_tx.send(LinkOut::Frame(json!({"ppdesk": PROTO_TAG, "v": PROTO_VERSION, "type": "ping", "connId": conn_id}).to_string())).is_err() {
                    break;
                }
                continue;
            }
            r = read_frame(&mut rd, &mut buf) => r,
        };
        match frame {
            Ok(Some(line)) => {
                last_recv = Instant::now();
                let Some(msg) = parse_link_frame(&line, &conn_id) else { break };
                got_frame = true;
                let ty = msg.get("type").and_then(Value::as_str).unwrap_or("");
                if ty == "bye" {
                    inner.events(LanEvent::Message(json!({
                        "type": "bye", "connId": conn_id, "reason": msg.get("reason").cloned().unwrap_or(json!("peer-closed"))
                    })));
                    got_bye = true;
                    break;
                }
                if ty == "signal" {
                    let data = msg.get("data").cloned().unwrap_or(Value::Null);
                    inner.events(LanEvent::Message(json!({"type": "signal", "connId": conn_id, "data": data})));
                }
            }
            _ => break,
        }
    }
    if !got_bye {
        if got_frame {
            inner.events(LanEvent::Message(json!({"type": "bye", "connId": conn_id, "reason": "peer-closed"})));
        } else {
            // 握手后没收到任何帧就断了（对端不接受这个局域网连接）：按建连失败处理，可回退公网信令
            inner.events(LanEvent::ConnectFailed { conn_id: conn_id.clone() });
        }
    }
    writer.abort();
    inner.remove_link(&conn_id, link_id);
}

// ---------------------------------------------------------------- 帧读写

async fn read_frame<R: AsyncRead + Unpin>(rd: &mut R, buf: &mut Vec<u8>) -> std::io::Result<Option<String>> {
    loop {
        if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            let mut line: Vec<u8> = buf.drain(..=pos).collect();
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            return String::from_utf8(line)
                .map(Some)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e));
        }
        if buf.len() >= MAX_FRAME_BYTES {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "frame too large"));
        }
        let mut chunk = [0u8; 4096];
        let n = rd.read(&mut chunk).await?;
        if n == 0 {
            if buf.is_empty() {
                return Ok(None);
            }
            let line = std::mem::take(buf);
            return String::from_utf8(line)
                .map(Some)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e));
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

async fn run_writer(mut wr: OwnedWriteHalf, mut rx: mpsc::UnboundedReceiver<LinkOut>, closed: watch::Sender<bool>) {
    while let Some(item) = rx.recv().await {
        match item {
            LinkOut::Frame(s) => {
                if wr.write_all(s.as_bytes()).await.is_err()
                    || wr.write_all(b"\n").await.is_err()
                    || wr.flush().await.is_err()
                {
                    break;
                }
            }
            LinkOut::Close => break,
        }
    }
    let _ = wr.shutdown().await;
    let _ = closed.send(true);
}

struct Hello {
    conn_id: String,
    viewer_id: String,
    viewer_name: String,
    viewer_platform: String,
}

fn parse_hello(line: &str) -> Option<Hello> {
    let v: Value = serde_json::from_str(line).ok()?;
    if v.get("ppdesk").and_then(Value::as_str) != Some(PROTO_TAG)
        || v.get("v").and_then(Value::as_u64) != Some(PROTO_VERSION as u64)
        || v.get("type").and_then(Value::as_str) != Some("lan-hello")
    {
        return None;
    }
    let conn_id = v.get("connId").and_then(Value::as_str).filter(|s| !s.is_empty() && s.len() <= 128)?.to_string();
    let viewer_id = v.get("viewerId").and_then(Value::as_str).filter(|s| is_device_id(s))?.to_string();
    let viewer_name = v.get("viewerName").and_then(Value::as_str).map(|s| js_slice(s, 64)).unwrap_or_default();
    let viewer_platform = match v.get("viewerPlatform").and_then(Value::as_str) {
        Some(p @ ("mac" | "win" | "linux" | "android" | "ios")) => p.to_string(),
        _ => String::new(),
    };
    Some(Hello { conn_id, viewer_id, viewer_name, viewer_platform })
}

fn parse_link_frame(line: &str, conn_id: &str) -> Option<Value> {
    let v: Value = serde_json::from_str(line).ok()?;
    let ty = v.get("type").and_then(Value::as_str)?;
    if v.get("connId").and_then(Value::as_str) != Some(conn_id) {
        return None;
    }
    if ty != "signal" && ty != "bye" && ty != "ping" {
        return None;
    }
    Some(v)
}

// ---------------------------------------------------------------- 本机 IPv4 地址

fn usable_lan_v4(ip: Ipv4Addr) -> bool {
    !(ip.is_loopback()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_broadcast()
        || ip.is_multicast()
        || (ip.octets()[0] == 198 && (ip.octets()[1] & 0xfe) == 18))
}

#[cfg(windows)]
fn local_v4_addrs() -> Vec<Ipv4Addr> {
    use windows::Win32::NetworkManagement::IpHelper::{
        GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST, GetAdaptersAddresses, IP_ADAPTER_ADDRESSES_LH,
    };
    use windows::Win32::Networking::WinSock::{AF_INET, SOCKADDR_IN};
    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    let mut size: u32 = 16 * 1024;
    let mut buf: Vec<u64> = Vec::new();
    let mut ok = false;
    for _ in 0..3 {
        buf = vec![0u64; (size as usize).div_ceil(8)];
        // SAFETY: buf 至少 size 字节且按 8 字节对齐；GetAdaptersAddresses 写入链表节点
        let r = unsafe {
            GetAdaptersAddresses(AF_INET.0 as u32, flags, None, Some(buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH), &mut size)
        };
        if r == 0 {
            ok = true;
            break;
        }
        if r != 111 {
            return Vec::new();
        }
    }
    if !ok {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut cur = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
    while !cur.is_null() {
        // SAFETY: 链表节点都在 buf 里
        let a = unsafe { &*cur };
        let mut u = a.FirstUnicastAddress;
        while !u.is_null() {
            // SAFETY: 同上
            let ua = unsafe { &*u };
            let sa = ua.Address.lpSockaddr;
            if !sa.is_null() {
                // SAFETY: 按地址族转成对应结构
                let addr = unsafe {
                    match (*sa).sa_family {
                        f if f == AF_INET => {
                            let s = &*(sa as *const SOCKADDR_IN);
                            Some(Ipv4Addr::from(u32::from_be(s.sin_addr.S_un.S_addr)))
                        }
                        _ => None,
                    }
                };
                if let Some(ip) = addr {
                    if usable_lan_v4(ip) && !out.contains(&ip) {
                        out.push(ip);
                    }
                }
            }
            u = ua.Next;
        }
        cur = a.Next;
    }
    out
}

#[cfg(not(windows))]
fn local_v4_addrs() -> Vec<Ipv4Addr> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id() -> LanIdentity {
        LanIdentity { device_id: "123456789".into(), device_name: "测试机".into(), platform: "win".into(), allow_remote: true }
    }

    #[test]
    fn probe_and_announce_roundtrip() {
        assert!(is_probe(probe_packet().as_bytes()));
        assert!(!is_probe(b"not json"));
        let wire = announce_packet(&id(), 51000).expect("应生成宣告");
        let src: SocketAddr = "192.168.1.20:43789".parse().unwrap();
        let a = parse_announce(wire.as_bytes(), src).expect("应解析宣告");
        assert_eq!(a.device_id, "123456789");
        assert_eq!(a.device_name, "测试机");
        assert_eq!(a.platform, "win");
        assert_eq!(a.port, 51000);
        assert_eq!(a.ip, src.ip());
    }

    #[test]
    fn announce_requires_remote_enabled_and_valid_id() {
        let mut off = id();
        off.allow_remote = false;
        assert!(announce_packet(&off, 51000).is_none());
        let mut bad = id();
        bad.device_id = "12345".into();
        assert!(announce_packet(&bad, 51000).is_none());
        // 解析侧同样拒绝坏字段
        let wire = json!({"ppdesk": PROTO_TAG, "v": 1, "type": "announce", "deviceId": "12", "port": 5000}).to_string();
        assert!(parse_announce(wire.as_bytes(), "192.168.1.2:1".parse().unwrap()).is_none());
    }

    #[tokio::test]
    async fn viewer_link_handshake_and_frames() {
        let rt = tokio::runtime::Handle::current();
        let (lan, mut rx) = Lan::new(id(), rt);
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        lan.inner.peers.lock().unwrap().insert(
            "222222222".into(),
            LanPeer {
                sock: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port),
                name: "B".into(),
                platform: "win".into(),
                seen: Instant::now(),
            },
        );
        let peer = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let (mut rd, mut wr) = stream.into_split();
            let mut buf = Vec::new();
            let hello = read_frame(&mut rd, &mut buf).await.unwrap().unwrap();
            let h = parse_hello(&hello).expect("握手应合法");
            assert_eq!(h.conn_id, "c1");
            assert_eq!(h.viewer_id, "123456789");
            assert_eq!(h.viewer_name, "测试机");
            wr.write_all(br#"{"type":"signal","connId":"c1","data":{"kind":"challenge"}}"#).await.unwrap();
            wr.write_all(b"
").await.unwrap();
            wr.flush().await.unwrap();
            let line = read_frame(&mut rd, &mut buf).await.unwrap().unwrap();
            let v: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(v["type"], "signal");
            assert_eq!(v["connId"], "c1");
            assert_eq!(v["data"]["kind"], "auth");
            let line = read_frame(&mut rd, &mut buf).await.unwrap().unwrap();
            let v: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(v["type"], "bye");
            assert_eq!(v["reason"], "closed");
            wr.shutdown().await.unwrap();
        });
        assert!(lan.start_viewer_connect("c1", "222222222"));
        let ev = timeout(Duration::from_secs(3), rx.recv()).await.unwrap().unwrap();
        match ev {
            LanEvent::Message(m) => assert_eq!(m["data"]["kind"], "challenge"),
            other => panic!("应收到 challenge 消息：{other:?}"),
        }
        assert_eq!(lan.route(&json!({"type": "signal", "connId": "c1", "data": {"kind": "auth"}})), Route::Sent);
        assert_eq!(lan.route(&json!({"type": "bye", "connId": "c1", "reason": "closed"})), Route::Sent);
        timeout(Duration::from_secs(3), peer).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn host_link_accepts_hello_and_forwards_frames() {
        let rt = tokio::runtime::Handle::current();
        let (lan, mut rx) = Lan::new(id(), rt);
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let client = tokio::spawn(async move {
            let stream = TcpStream::connect(addr).await.unwrap();
            let (mut rd, mut wr) = stream.into_split();
            let hello = json!({
                "ppdesk": PROTO_TAG, "v": 1, "type": "lan-hello", "connId": "c2",
                "viewerId": "222222222", "viewerName": "B", "viewerPlatform": "win",
            })
            .to_string();
            wr.write_all(hello.as_bytes()).await.unwrap();
            wr.write_all(b"
").await.unwrap();
            wr.flush().await.unwrap();
            let mut buf = Vec::new();
            let line = read_frame(&mut rd, &mut buf).await.unwrap().unwrap();
            let v: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(v["type"], "signal");
            assert_eq!(v["connId"], "c2");
            assert_eq!(v["data"]["kind"], "challenge");
            wr.write_all(br#"{"type":"signal","connId":"c2","data":{"kind":"auth"}}"#).await.unwrap();
            wr.write_all(b"
").await.unwrap();
            wr.flush().await.unwrap();
            let line = read_frame(&mut rd, &mut buf).await.unwrap().unwrap();
            let v: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(v["type"], "bye");
        });
        let (stream, _) = listener.accept().await.unwrap();
        let inner = lan.inner.clone();
        let host = tokio::spawn(async move { host_connection(inner, stream).await });
        let ev = timeout(Duration::from_secs(3), rx.recv()).await.unwrap().unwrap();
        match ev {
            LanEvent::Message(m) => {
                assert_eq!(m["type"], "incoming");
                assert_eq!(m["connId"], "c2");
                assert_eq!(m["from"], "222222222");
                assert_eq!(m["fromName"], "B");
                assert_eq!(m["lan"], true);
            }
            other => panic!("应收到 incoming 消息：{other:?}"),
        }
        assert_eq!(lan.route(&json!({"type": "signal", "connId": "c2", "data": {"kind": "challenge"}})), Route::Sent);
        let ev = timeout(Duration::from_secs(3), rx.recv()).await.unwrap().unwrap();
        match ev {
            LanEvent::Message(m) => {
                assert_eq!(m["type"], "signal");
                assert_eq!(m["connId"], "c2");
                assert_eq!(m["from"], "222222222");
                assert_eq!(m["data"]["kind"], "auth");
            }
            other => panic!("应收到 auth 消息：{other:?}"),
        }
        assert_eq!(lan.route(&json!({"type": "bye", "connId": "c2", "reason": "closed"})), Route::Sent);
        timeout(Duration::from_secs(3), client).await.unwrap().unwrap();
        let _ = timeout(Duration::from_secs(3), host).await;
    }

    struct TestTransport {
        lan: Lan,
    }

    impl crate::session::Transport for TestTransport {
        fn send(&self, msg: &Value) -> bool {
            let ty = msg.get("type").and_then(Value::as_str).unwrap_or("");
            let conn_id = msg.get("connId").and_then(Value::as_str).unwrap_or("");
            if ty == "connect" {
                let target = msg.get("targetId").and_then(Value::as_str).unwrap_or("");
                if self.lan.has_target(target) {
                    return self.lan.start_viewer_connect(conn_id, target);
                }
            } else if ty == "signal" || ty == "bye" || ty == "session-active" || ty == "session-relay" {
                match self.lan.route(msg) {
                    Route::Sent => return true,
                    Route::Failed => return false,
                    Route::NotLan => {}
                }
            }
            false
        }
        fn online(&self) -> bool {
            false
        }
        fn ice_servers(&self) -> Value {
            Value::Array(vec![])
        }
        fn has_lan_target(&self, target_id: &str) -> bool {
            self.lan.has_target(target_id)
        }
    }

    fn test_store(id: &str, name: &str) -> (crate::store::Store, std::path::PathBuf) {
        static N: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "ppdesk-lan-e2e-{}-{}-{}",
            std::process::id(),
            id,
            N.fetch_add(1, Ordering::SeqCst)
        ));
        let mut store = crate::store::Store::open(&dir);
        store.data.device_id = Some(id.into());
        store.data.device_name = name.into();
        store.data.allow_remote = true;
        store.data.temp_code = "LR7BWUPQ".into();
        (store, dir)
    }

    fn pump_one(sm: &mut crate::session::SessionManager, ev: LanEvent) {
        match ev {
            LanEvent::Message(m) => sm.on_server_message(&m),
            LanEvent::ConnectFailed { conn_id } => sm.on_lan_connect_failed(&conn_id),
        }
    }

    fn pump_now(
        v_rx: &mut mpsc::UnboundedReceiver<LanEvent>,
        v_sm: &mut crate::session::SessionManager,
        h_rx: &mut mpsc::UnboundedReceiver<LanEvent>,
        h_sm: &mut crate::session::SessionManager,
    ) {
        loop {
            let mut moved = false;
            while let Ok(ev) = v_rx.try_recv() {
                pump_one(v_sm, ev);
                moved = true;
            }
            while let Ok(ev) = h_rx.try_recv() {
                pump_one(h_sm, ev);
                moved = true;
            }
            if !moved {
                break;
            }
        }
    }

    async fn pump_until(
        v_rx: &mut mpsc::UnboundedReceiver<LanEvent>,
        v_sm: &mut crate::session::SessionManager,
        h_rx: &mut mpsc::UnboundedReceiver<LanEvent>,
        h_sm: &mut crate::session::SessionManager,
        cond: impl Fn(&crate::session::SessionManager, &crate::session::SessionManager) -> bool,
    ) {
        for _ in 0..400 {
            pump_now(v_rx, v_sm, h_rx, h_sm);
            if cond(v_sm, h_sm) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("等待局域网信令事件超时");
    }

    #[tokio::test]
    async fn session_manager_auth_and_offer_over_lan_without_server() {
        use crate::session::{Effect, Options, SessionManager, SystemClock};
        let clock = Arc::new(SystemClock) as Arc<dyn crate::session::Clock>;
        let rt = tokio::runtime::Handle::current();
        let host_ident = id();
        let viewer_ident = LanIdentity {
            device_id: "222222222".into(),
            device_name: "控制端".into(),
            platform: "win".into(),
            allow_remote: false,
        };
        let (host_lan, mut host_rx) = Lan::new(host_ident.clone(), rt.clone());
        let (view_lan, mut view_rx) = Lan::new(viewer_ident.clone(), rt.clone());
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let host_inner = host_lan.inner.clone();
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else { break };
                let inner = host_inner.clone();
                tokio::spawn(async move { host_connection(inner, stream).await });
            }
        });
        view_lan.inner.peers.lock().unwrap().insert(
            host_ident.device_id.clone(),
            LanPeer {
                sock: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port),
                name: host_ident.device_name.clone(),
                platform: host_ident.platform.clone(),
                seen: Instant::now(),
            },
        );
        let (host_store, host_dir) = test_store(&host_ident.device_id, "被控端");
        let (view_store, view_dir) = test_store(&viewer_ident.device_id, "控制端");
        let host_tr = Arc::new(TestTransport { lan: host_lan.clone() });
        let view_tr = Arc::new(TestTransport { lan: view_lan.clone() });
        let mut host_sm = SessionManager::new(host_store, host_tr, clock.clone(), Options { platform: "win".into(), auto_accept: false });
        let mut view_sm = SessionManager::new(view_store, view_tr, clock, Options { platform: "win".into(), auto_accept: false });

        let r = view_sm.connect(&host_ident.device_id);
        assert_eq!(r["ok"], true, "公网信令离线时局域网目标也应可连：{r}");
        let fx = view_sm.take_effects();
        let (label, conn_id) = fx
            .iter()
            .find_map(|e| match e {
                Effect::OpenViewer { label, conn_id, .. } => Some((label.clone(), conn_id.clone())),
                _ => None,
            })
            .expect("应打开 viewer 窗口");
        view_sm.viewer_page_load_started(&label);
        view_sm.viewer_page_loaded(&label);
        view_sm.viewer_subscribe(&label);
        pump_until(&mut view_rx, &mut view_sm, &mut host_rx, &mut host_sm, |_, h| h.host(&conn_id).is_some()).await;

        // 等控制端收到 challenge（状态进入 Auth）后提交验证码；重复提交在非 Auth 状态下无效
        let mut authed = false;
        for _ in 0..200 {
            pump_now(&mut view_rx, &mut view_sm, &mut host_rx, &mut host_sm);
            view_sm.viewer_submit_code(&label, "LR7BWUPQ", false);
            pump_now(&mut view_rx, &mut view_sm, &mut host_rx, &mut host_sm);
            if h_active(&host_sm) && v_active(&view_sm) {
                authed = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(authed, "局域网信令下 SPAKE2 认证应通过");
        let host_fx = host_sm.take_effects();
        let host_ice = host_fx.iter().find_map(|e| match e {
            Effect::HostStart { conn_id: c, ice_servers, .. } if *c == conn_id => Some(ice_servers.clone()),
            _ => None,
        });
        assert_eq!(host_ice, Some(json!([])), "局域网会话 HostStart 的 iceServers 为空");

        // 被控端发 offer（fmac 照常），控制端校验后交给原生控制端，iceServers 同样为空
        let sdp = "v=0\r\na=fingerprint:sha-256 AA:BB:CC\r\nm=video 9 UDP/TLS/RTP/SAVPF 102\r\n";
        host_sm.host_send_signal(&conn_id, &json!({"kind": "offer", "sdp": sdp}));
        let mut v_fx = Vec::new();
        for _ in 0..200 {
            pump_now(&mut view_rx, &mut view_sm, &mut host_rx, &mut host_sm);
            v_fx.extend(view_sm.take_effects());
            if v_fx.iter().any(|e| matches!(e, Effect::NativeOffer { .. })) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let offer_ice = v_fx.iter().find_map(|e| match e {
            Effect::NativeOffer { conn_id: c, sdp: s, ice_servers, .. } if *c == conn_id => {
                Some((s.clone(), ice_servers.clone()))
            }
            _ => None,
        });
        assert_eq!(offer_ice, Some((sdp.to_string(), json!([]))), "控制端应经局域网收到 offer 且不带 ICE 服务器");
        let _ = (host_dir, view_dir);
    }

    fn h_active(sm: &crate::session::SessionManager) -> bool {
        sm.get_active_sessions().iter().any(|s| s["role"] == "host")
    }

    fn v_active(sm: &crate::session::SessionManager) -> bool {
        sm.get_active_sessions().iter().any(|s| s["role"] == "controller")
    }

    #[test]
    fn hello_and_frame_validation() {
        let hello = json!({
            "ppdesk": PROTO_TAG, "v": 1, "type": "lan-hello", "connId": "c1",
            "viewerId": "222222222", "viewerName": "A", "viewerPlatform": "win",
        })
        .to_string();
        let h = parse_hello(&hello).expect("握手应合法");
        assert_eq!(h.conn_id, "c1");
        assert_eq!(h.viewer_id, "222222222");
        let bad = json!({"ppdesk": PROTO_TAG, "v": 1, "type": "lan-hello", "connId": "c1", "viewerId": "bad"}).to_string();
        assert!(parse_hello(&bad).is_none());
        assert!(parse_link_frame(r#"{"type":"signal","connId":"c1","data":{"kind":"x"}}"#, "c1").is_some());
        assert!(parse_link_frame(r#"{"type":"signal","connId":"other","data":{"kind":"x"}}"#, "c1").is_none());
        assert!(parse_link_frame(r#"{"type":"connect","connId":"c1"}"#, "c1").is_none());
    }
}
