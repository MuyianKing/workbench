/*
 * PP远程 PPDesk — 控制端 / 被控端共用的 WebRTC 工具
 * 以 <script> 引入（渲染进程无 require），挂到 window.EDRtc。
 */
(function () {
  'use strict';

  // 界面文案翻译（见 common/i18n.js）。host.html 与 Electron 版没有语言信息时 i18n.js 一律返回中文原文；
  // 没加载 i18n.js 时（万一）退回到直接做占位符替换。
  var I = typeof window !== 'undefined' ? window.I18N : null;
  var t = I ? I.t : function (s, p) {
    return p ? s.replace(/\{(\w+)\}/g, function (m, k) { return p[k] != null ? String(p[k]) : m; }) : s;
  };

  var CHUNK_SIZE = 16 * 1024;             // 文件分片 16KB（SPEC 第 5 节）
  var HIGH_WATER = 1024 * 1024;           // bufferedAmount 超过 1MB 时等待
  var LOW_WATER = 256 * 1024;             // bufferedamountlow 阈值
  var READ_BLOCK = 1024 * 1024;           // 一次从磁盘读 1MB 再切片，减少 IO 次数
  // DataChannel 单条消息上限是 SCTP maxMessageSize（Chromium 为 256KB），
  // 剪贴板按 JSON 序列化后的 UTF-8 字节限制在 200KB，超出不同步并提示
  var CLIP_MAX = 200 * 1024;
  // 剪贴板图片（PNG）与文件（不含文件夹）的上限，与被控端 Rust 版 ppdesk-host clip.rs 一致
  var CLIP_IMG_MAX = 10 * 1024 * 1024;
  var CLIP_FILES_MAX = 100 * 1024 * 1024;
  var FILE_PAUSE_KEY = '__edFilePaused';
  // 背压等待上限：对端断网但 DataChannel 未触发 close 时，不能让发送永远停在 0%
  var WAIT_TIMEOUT = 60 * 1000;

  // 画质预设：smooth=2Mbps/30fps/≤1280 宽，balanced=5Mbps/60fps/≤1920 宽，hd=12Mbps/60fps/原始
  // label 是 getter：读取时按当前语言翻译（不在模块加载时固定），viewer 里 R.QUALITY[x].label 直接用即可
  var QUALITY = {
    smooth: { get label() { return t('流畅'); }, maxBitrate: 2000000, maxFramerate: 30, maxWidth: 1280 },
    balanced: { get label() { return t('均衡'); }, maxBitrate: 5000000, maxFramerate: 60, maxWidth: 1920 },
    hd: { get label() { return t('高清'); }, maxBitrate: 12000000, maxFramerate: 60, maxWidth: 0 }
  };

  function isQuality(level) {
    return level === 'smooth' || level === 'balanced' || level === 'hd';
  }

  // 传输清晰度（只影响编码尺寸，不改对方系统分辨率）：
  // auto = 跟随画质档（QUALITY.maxWidth，原有行为）；orig = 原画（不缩小）；1080 / 720 = 缩到 1920×1080 / 1280×720 框内。
  // 用户明确选了清晰度时以它为准（不再受画质档宽度上限限制），码率 / 帧率仍按画质档。
  // label 同 QUALITY，是读取时翻译的 getter
  var CLARITY = {
    auto: { get label() { return t('自动'); } },
    orig: { get label() { return t('原画'); } },
    '1080': { label: '1080p', w: 1920, h: 1080 },
    '720': { label: '720p', w: 1280, h: 720 }
  };

  function isClarity(v) {
    return v === 'auto' || v === 'orig' || v === '1080' || v === '720';
  }

  /** 源尺寸 w×h 在画质档 level、清晰度 clarity 下的 scaleResolutionDownBy（≥1） */
  function encodeScale(w, h, level, clarity) {
    if (!(w > 0) || !(h > 0)) return 1;
    if (clarity === 'orig') return 1;
    var c = CLARITY[clarity];
    if (c && c.w) {
      // 按长边 / 短边放进框里（竖屏也一样）
      return Math.max(1, Math.max(w, h) / c.w, Math.min(w, h) / c.h);
    }
    var q = QUALITY[level] || QUALITY.hd;
    return q.maxWidth && w > q.maxWidth ? w / q.maxWidth : 1;
  }

  /**
   * 「匹配本地窗口」：从对方支持的分辨率里选不超过 maxW×maxH、宽高比最接近的一档（比例差不多时取面积大的）。
   * 都放不下返回 null（调用方可改用本地屏幕尺寸再试）。modes: [{w, h}]
   */
  function pickMatch(modes, maxW, maxH) {
    if (!Array.isArray(modes) || !(maxW > 0) || !(maxH > 0)) return null;
    var want = maxW / maxH;
    var best = null;
    modes.forEach(function (m) {
      if (!m || !(m.w > 0) || !(m.h > 0) || m.w > maxW || m.h > maxH) return;
      var diff = Math.abs(Math.log((m.w / m.h) / want));
      if (!best || diff < best.diff - 0.01 || (Math.abs(diff - best.diff) <= 0.01 && m.w * m.h > best.m.w * best.m.h)) {
        best = { m: m, diff: diff };
      }
    });
    return best ? best.m : null;
  }

  /** '835948575' → '835 948 575' */
  function formatId(id) {
    var s = String(id == null ? '' : id).replace(/\D/g, '');
    if (!s) return '';
    return s.replace(/(\d{3})(?=\d)/g, '$1 ').trim();
  }

  function getQuery() {
    var out = {};
    try {
      var sp = new URLSearchParams(window.location.search);
      sp.forEach(function (v, k) { out[k] = v; });
    } catch (e) { /* ignore */ }
    return out;
  }

  function uuid() {
    if (window.crypto && typeof window.crypto.randomUUID === 'function') return window.crypto.randomUUID();
    var b = new Uint8Array(16);
    window.crypto.getRandomValues(b);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    var h = Array.prototype.map.call(b, function (x) { return (x + 256).toString(16).slice(1); }).join('');
    return h.slice(0, 8) + '-' + h.slice(8, 12) + '-' + h.slice(12, 16) + '-' + h.slice(16, 20) + '-' + h.slice(20);
  }

  /** 安全发送 JSON 文本；通道未打开时返回 false */
  function sendJson(dc, obj) {
    if (!dc || dc.readyState !== 'open') return false;
    try {
      dc.send(JSON.stringify(obj));
      return true;
    } catch (e) {
      console.warn('[EDRtc] send failed', e);
      return false;
    }
  }

  function parseJson(data) {
    if (typeof data !== 'string') return null;
    try {
      var o = JSON.parse(data);
      return o && typeof o === 'object' ? o : null;
    } catch (e) {
      return null;
    }
  }

  /** 把 {sdp} 字段（字符串或 RTCSessionDescriptionInit）统一成 RTCSessionDescriptionInit */
  function toDescription(type, sdp) {
    if (sdp && typeof sdp === 'object') {
      return { type: sdp.type || type, sdp: sdp.sdp };
    }
    return { type: type, sdp: String(sdp || '') };
  }

  /**
   * ICE 候选排队：远端 candidate 在 setRemoteDescription 之前到达时先缓存，
   * 设置远端描述后调用 flush()。
   */
  function createIceQueue(pc) {
    var pending = [];
    function apply(c) {
      return pc.addIceCandidate(c).catch(function (e) {
        console.warn('[EDRtc] addIceCandidate failed', e && e.message);
      });
    }
    return {
      add: function (candidate) {
        if (!candidate) return Promise.resolve();
        if (pc.remoteDescription && pc.remoteDescription.type) return apply(candidate);
        pending.push(candidate);
        return Promise.resolve();
      },
      flush: function () {
        var list = pending;
        pending = [];
        return Promise.all(list.map(apply));
      },
      get size() { return pending.length; }
    };
  }

  /** {t:'clip', text} 序列化后是否在单条消息上限内 */
  function clipFits(text) {
    if (typeof text !== 'string') return false;
    if (text.length > CLIP_MAX) return false;
    return byteLength(JSON.stringify({ t: 'clip', text: text })) <= CLIP_MAX;
  }

  /** 接收端写盘跟不上时会发 file-pause / file-resume，发送端据此暂停 */
  function setFilePaused(dc, paused) {
    if (!dc) return;
    dc[FILE_PAUSE_KEY] = !!paused;
    if (!paused && dc.__edResume) { var r = dc.__edResume; dc.__edResume = null; r(); }
  }

  function waitResumed(dc, isCancelled) {
    return new Promise(function (resolve, reject) {
      if (!dc[FILE_PAUSE_KEY]) { resolve(); return; }
      var timer = null;
      function cleanup() {
        dc.removeEventListener('close', fail);
        if (timer) { clearInterval(timer); timer = null; }
        if (dc.__edResume === onResume) dc.__edResume = null;
      }
      function onResume() { cleanup(); resolve(); }
      function fail() { cleanup(); reject(new Error(t('通道已关闭'))); }
      function cancel() { cleanup(); reject(new Error(t('已取消'))); }
      dc.__edResume = onResume;
      dc.addEventListener('close', fail);
      timer = setInterval(function () {
        if (isCancelled && isCancelled()) { cancel(); return; }
        if (dc.readyState !== 'open') fail();
        else if (!dc[FILE_PAUSE_KEY]) onResume();
      }, 100);
      setTimeout(function () {
        if (!dc.__edResume) return;
        cleanup();
        reject(new Error(t('等待对方恢复发送超时')));
      }, WAIT_TIMEOUT);
    });
  }

  /** 等待 DataChannel 缓冲降到阈值以下（可被取消） */
  function waitBufferedLow(dc, isCancelled) {
    return new Promise(function (resolve, reject) {
      if (dc.readyState !== 'open') { reject(new Error(t('通道已关闭'))); return; }
      if (dc.bufferedAmount <= dc.bufferedAmountLowThreshold) { resolve(); return; }
      var timer = null;
      function cleanup() {
        dc.removeEventListener('bufferedamountlow', done);
        dc.removeEventListener('close', fail);
        if (timer) { clearInterval(timer); timer = null; }
      }
      function done() { cleanup(); resolve(); }
      function fail() { cleanup(); reject(new Error(t('通道已关闭'))); }
      function cancel() { cleanup(); reject(new Error(t('已取消'))); }
      dc.addEventListener('bufferedamountlow', done);
      dc.addEventListener('close', fail);
      timer = setInterval(function () {
        if (isCancelled && isCancelled()) { cancel(); return; }
        if (dc.readyState !== 'open') fail();
        else if (dc.bufferedAmount <= dc.bufferedAmountLowThreshold) done();
      }, 100);
      setTimeout(function () {
        if (timer) { cleanup(); reject(new Error(t('发送缓冲等待超时'))); }
      }, WAIT_TIMEOUT);
    });
  }

  /**
   * 通过 file 通道发送一个文件：{t:'file-start'} → ArrayBuffer 分片(16KB) → {t:'file-end'}
   * opts: { id, extra（并入 file-start，如剪贴板同步的 clip 字段）, onProgress(sent, size), isCancelled() }
   */
  async function sendFile(dc, file, opts) {
    opts = opts || {};
    var id = opts.id || uuid();
    if (!dc || dc.readyState !== 'open') throw new Error(t('文件通道未就绪'));
    dc.bufferedAmountLowThreshold = LOW_WATER;
    var size = file.size;
    var cancelSent = false;
    function isCancelled() { return !!(opts.isCancelled && opts.isCancelled()); }
    function sendCancel() {
      if (cancelSent) return;
      cancelSent = true;
      sendJson(dc, { t: 'file-cancel', id: id });
    }
    function checkCancel() {
      if (!isCancelled()) return;
      sendCancel();
      throw new Error(t('已取消'));
    }
    var start = { t: 'file-start', id: id, name: file.name, size: size };
    if (opts.extra) Object.keys(opts.extra).forEach(function (k) { start[k] = opts.extra[k]; });
    if (!sendJson(dc, start)) {
      throw new Error(t('文件通道未就绪'));
    }
    var sent = 0;
    var lastReport = 0;
    try {
      while (sent < size) {
        checkCancel();
        var blockEnd = Math.min(size, sent + READ_BLOCK);
        var block = await file.slice(sent, blockEnd).arrayBuffer();
        checkCancel();
        // 读空（文件被截断 / 变了）时若继续 while 会原地打转，进展永远是 0
        if (!block || !block.byteLength) throw new Error(t('读取文件失败，文件可能已被修改'));
        for (var off = 0; off < block.byteLength; off += CHUNK_SIZE) {
          checkCancel();
          if (dc.readyState !== 'open') throw new Error(t('连接已断开'));
          if (dc[FILE_PAUSE_KEY]) { await waitResumed(dc, opts.isCancelled); checkCancel(); }
          if (dc.bufferedAmount > HIGH_WATER) { await waitBufferedLow(dc, opts.isCancelled); checkCancel(); }
          var piece = block.slice(off, Math.min(block.byteLength, off + CHUNK_SIZE));
          dc.send(piece);
          sent += piece.byteLength;
          var now = Date.now();
          if (opts.onProgress && (now - lastReport > 100 || sent === size)) {
            lastReport = now;
            opts.onProgress(sent, size);
          }
        }
        // 一块发完（同步循环通常不到 100ms，循环里只报过第一片）再报一次，进度条不停在旧值
        if (opts.onProgress) { lastReport = Date.now(); opts.onProgress(sent, size); }
      }
      checkCancel();
      if (opts.onProgress) opts.onProgress(sent, size);
      if (!sendJson(dc, { t: 'file-end', id: id })) throw new Error(t('连接已断开'));
      return id;
    } catch (e) {
      // 取消引发的等待被拒等退出路径统一补发 file-cancel，让被控端删掉半截文件
      if (isCancelled()) {
        sendCancel();
        throw new Error(t('已取消'));
      }
      throw e;
    }
  }

  /**
   * 视频编码格式：原生控制端把被控端选的编解码器写在 inbound-rtp.ppdeskNative.codec（H265 / H264）；
   * 浏览器回退时读 codec 统计的 mimeType（video/H264 等）。取不到返回空串。
   */
  function videoCodec(rtp, report) {
    if (!rtp) return '';
    var native = rtp.ppdeskNative;
    if (native && native.codec) return String(native.codec).toUpperCase();
    var mime = rtp.mimeType ? String(rtp.mimeType) : '';
    if (!mime && rtp.codecId && report && report.forEach) {
      report.forEach(function (s) {
        if (!mime && s.type === 'codec' && s.id === rtp.codecId && s.mimeType) mime = String(s.mimeType);
      });
    }
    return mime ? mime.replace(/^video\//i, '').toUpperCase() : '';
  }

  /**
   * 统计采样：每秒 getStats，计算码率/帧率/分辨率/RTT。
   * direction: 'inbound'（控制端）或 'outbound'（被控端）
   */
  function createStatsSampler(pc, direction, onSample, interval) {
    var prev = null;
    var timer = null;
    var running = false;

    async function tick() {
      if (!running || pc.connectionState === 'closed') return;
      var report;
      try {
        report = await pc.getStats();
      } catch (e) {
        return;
      }
      if (!running || pc.connectionState === 'closed') return;
      var rtpType = direction === 'outbound' ? 'outbound-rtp' : 'inbound-rtp';
      var rtp = null;
      report.forEach(function (s) {
        if (s.type === rtpType && (s.kind === 'video' || s.mediaType === 'video')) rtp = s;
      });
      var ice = summarizeIce(report);
      var pair = ice.pair;
      var now = performance.now();
      var bytes = rtp ? (direction === 'outbound' ? rtp.bytesSent : rtp.bytesReceived) || 0 : 0;
      var frames = rtp ? (direction === 'outbound' ? rtp.framesEncoded : rtp.framesDecoded) || 0 : 0;
      var sample = {
        bitrate: 0,
        fps: 0,
        width: rtp ? rtp.frameWidth || 0 : 0,
        height: rtp ? rtp.frameHeight || 0 : 0,
        rtt: pair && typeof pair.currentRoundTripTime === 'number' ? Math.round(pair.currentRoundTripTime * 1000) : null,
        relay: false,
        path: null,
        ice: ice,
        codec: videoCodec(rtp, report),
        frames: frames,
        packetsLost: rtp ? rtp.packetsLost || 0 : 0
      };
      if (pair) {
        sample.path = ice.path;
        sample.relay = !!(sample.path && sample.path.relay);
      }
      if (prev) {
        var dt = (now - prev.time) / 1000;
        if (dt > 0) {
          sample.bitrate = Math.max(0, ((bytes - prev.bytes) * 8) / dt);
          sample.fps = Math.max(0, Math.round((frames - prev.frames) / dt));
        }
      }
      if (rtp && typeof rtp.framesPerSecond === 'number' && rtp.framesPerSecond > 0) {
        sample.fps = Math.round(rtp.framesPerSecond);
      }
      prev = { time: now, bytes: bytes, frames: frames };
      try { onSample(sample); } catch (e) { console.error(e); }
    }

    return {
      start: function () {
        if (running) return;
        running = true;
        timer = setInterval(tick, interval || 1000);
        tick();
      },
      stop: function () {
        running = false;
        if (timer) clearInterval(timer);
        timer = null;
        prev = null;
      }
    };
  }

  /**
   * 根据选中 candidate-pair 的本地/远端候选判断连接类型。
   * 本地 host/srflx/prflx 为「直连」，本地 relay 为「中转」（relayProtocol 为到 TURN 的协议 udp/tcp/tls）；
   * 本地不是 relay 但对端是 relay 时也是经 TURN 中转（对端那一段的协议本端看不到）。
   * 返回 {relay, label, localType, remoteType, protocol, via:'local'|'remote'|null}，无候选信息返回 null。
   */
  function classifyPath(local, remote, relayAddrs) {
    if (!local && !remote) return null;
    var lt = (local && local.candidateType) || null;
    var rt = (remote && remote.candidateType) || null;
    // 对方的 prflx 地址正好是 TURN 服务器的地址：对方是经中转发过来的（它的 relay 候选还没到），也算中转（对方）
    var ra = remote && (remote.address || remote.ip);
    var remoteViaTurn = rt === 'prflx' && !!relayAddrs && !!ra && relayAddrs[String(ra).toLowerCase()] === 1;
    var via = lt === 'relay' ? 'local' : (rt === 'relay' || remoteViaTurn) ? 'remote' : null;
    var protocol = null;
    if (via === 'local') {
      protocol = String(local.relayProtocol || local.protocol || '').toLowerCase() || null;
    }
    return {
      relay: !!via,
      label: via ? t('中转') : t('直连'),
      localType: lt,
      remoteType: rt,
      protocol: protocol,
      via: via
    };
  }

  /** 连接类型的展示文字：'直连' / '中转 TLS' / '中转（对方）'（英文：Direct / Relay TLS / Relay (peer)） */
  function pathText(path) {
    if (!path) return '';
    if (!path.relay) return t('直连');
    if (path.protocol) return t('中转 {proto}', { proto: path.protocol.toUpperCase() });
    return path.via === 'remote' ? t('中转（对方）') : t('中转');
  }

  // ---------------------------------------------------------------- ICE 排障信息
  // 日志里只记地址的「类型」和掩码后的网段（192.168.1.*），不记完整 IP。

  function ipv4(addr) {
    var m = /^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$/.exec(String(addr || ''));
    if (!m) return null;
    var p = [Number(m[1]), Number(m[2]), Number(m[3]), Number(m[4])];
    return p.every(function (x) { return x <= 255; }) ? p : null;
  }

  /**
   * 地址类型：lan（私网）/ cgnat（100.64/10，运营商级 NAT 或 Tailscale 一类）/ proxy（198.18/15，
   * Clash 等代理软件 TUN 网卡常用）/ loopback / linklocal / mdns（*.local，浏览器隐藏的本机地址）/
   * public / ipv6-lan / ipv6 / unknown
   */
  function addrKind(addr) {
    var a = String(addr || '').toLowerCase();
    if (!a) return 'unknown';
    if (/\.local\.?$/.test(a)) return 'mdns';
    var p = ipv4(a);
    if (p) {
      if (p[0] === 10 || (p[0] === 172 && p[1] >= 16 && p[1] <= 31) || (p[0] === 192 && p[1] === 168)) return 'lan';
      if (p[0] === 100 && p[1] >= 64 && p[1] <= 127) return 'cgnat';
      if (p[0] === 198 && (p[1] === 18 || p[1] === 19)) return 'proxy';
      if (p[0] === 127) return 'loopback';
      if (p[0] === 169 && p[1] === 254) return 'linklocal';
      return 'public';
    }
    if (a.indexOf(':') >= 0) {
      if (a === '::1') return 'loopback';
      if (/^fe[89ab]/.test(a)) return 'linklocal';
      if (/^f[cd]/.test(a)) return 'ipv6-lan';
      return 'ipv6';
    }
    return 'unknown';
  }

  /** 192.168.1.23 → 192.168.1.*；IPv6 只留前两段；mDNS 名 → *.local */
  function maskAddr(addr) {
    var a = String(addr || '');
    if (!a) return '';
    if (/\.local\.?$/i.test(a)) return '*.local';
    var p = ipv4(a);
    if (p) return p[0] + '.' + p[1] + '.' + p[2] + '.*';
    if (a.indexOf(':') >= 0) return a.split(':').slice(0, 2).join(':') + ':*';
    return '?';
  }

  function candInfo(c) {
    if (!c) return null;
    var addr = c.address || c.ip || '';
    return {
      type: c.candidateType || '?',
      protocol: String(c.protocol || '').toLowerCase() || null,
      relayProtocol: c.relayProtocol ? String(c.relayProtocol).toLowerCase() : null,
      kind: addrKind(addr),
      net: maskAddr(addr),
      networkType: c.networkType || null,
      _subnet: (function () { var p = ipv4(addr); return p ? p[0] + '.' + p[1] + '.' + p[2] : null; })(),
      _addr: addr
    };
  }

  /** 解析 candidate 字符串（a=candidate:... typ host ...）→ {type, protocol, kind, net} */
  function describeCandidate(cand) {
    var s = cand && typeof cand === 'object' ? cand.candidate : cand;
    var parts = String(s || '').replace(/^a=/, '').split(/\s+/);
    if (parts.length < 8) return null;
    var typIdx = parts.indexOf('typ');
    var info = {
      type: typIdx >= 0 ? parts[typIdx + 1] : '?',
      protocol: String(parts[2] || '').toLowerCase(),
      kind: addrKind(parts[4]),
      net: maskAddr(parts[4])
    };
    var tcpIdx = parts.indexOf('tcptype');
    if (tcpIdx >= 0) info.tcptype = parts[tcpIdx + 1];
    return info;
  }

  function candText(c) {
    if (!c) return '?';
    var s = c.type + '/' + (c.relayProtocol ? c.relayProtocol : c.protocol || '?');
    return s + '(' + c.kind + (c.net && c.net !== '?' ? ' ' + c.net : '') + ')';
  }

  /** 候选对两端的传输协议对得上（有一端是 relay 时不判：到 TURN 的协议和到对端的不同；不知道的不判） */
  function pairConsistent(pair, localById, remoteById) {
    var lc = localById[pair.localCandidateId];
    var rc = remoteById[pair.remoteCandidateId];
    if (!lc || !rc) return false;
    if (lc.candidateType === 'relay' || rc.candidateType === 'relay') return true;
    var lp = String(lc.protocol || '').toLowerCase();
    var rp = String(rc.protocol || '').toLowerCase();
    return !lp || !rp || lp === rp;
  }

  /** 候选对最近有没有在收发：用于在多个「已提名」的候选对里挑真正在用的那个 */
  function pairActivity(p) {
    var ts = Math.max(Number(p.lastPacketReceivedTimestamp) || 0, Number(p.lastPacketSentTimestamp) || 0);
    var b = (Number(p.bytesReceived) || 0) + (Number(p.bytesSent) || 0);
    return [ts, b];
  }

  /**
   * 找当前真正在用的候选对：
   * 1. 有 selectedCandidatePairId 的 transport（可能有多个 transport，不能只看第一个），且该候选对两端都查得到、协议对得上；
   * 2. 否则（WebKit / 部分 Chromium 不给 selectedCandidatePairId）在 selected → 已提名且成功 → 成功 的候选对里，
   *    挑最近收发过数据的（以前取「第一个已提名且成功的」，有多个时会挑到早已不用的中转候选对，误显示「中转（对方）」）。
   */
  function pickSelectedPair(pairsById, transports, localById, remoteById) {
    for (var i = 0; i < transports.length; i++) {
      var id = transports[i].selectedCandidatePairId;
      var p = id ? pairsById[id] : null;
      if (p && pairConsistent(p, localById, remoteById)) return p;
    }
    var all = Object.keys(pairsById).map(function (k) { return pairsById[k]; })
      .filter(function (p) { return pairConsistent(p, localById, remoteById); });
    var tiers = [
      function (p) { return p.selected === true; },
      function (p) { return p.nominated && p.state === 'succeeded'; },
      function (p) { return p.state === 'succeeded'; }
    ];
    for (var k = 0; k < tiers.length; k++) {
      var best = null;
      var bestAct = null;
      all.forEach(function (p) {
        if (!tiers[k](p)) return;
        var a = pairActivity(p);
        if (!best || a[0] > bestAct[0] || (a[0] === bestAct[0] && a[1] > bestAct[1])) { best = p; bestAct = a; }
      });
      if (best) return best;
    }
    return null;
  }

  /** TURN 服务器的地址：任一端 relay 候选的 IP（对方经中转发来的连通性检查先到时，对方地址会记成这个 IP 的 prflx） */
  function relayServerAddrs(localById, remoteById) {
    var m = {};
    [localById, remoteById].forEach(function (byId) {
      Object.keys(byId).forEach(function (k) {
        var c = byId[k];
        var a = c && (c.address || c.ip);
        if (c && c.candidateType === 'relay' && a) m[String(a).toLowerCase()] = 1;
      });
    });
    return m;
  }

  /**
   * 从 getStats 报告里整理 ICE 状态：选中的候选对、双方候选的类型统计、候选对状态统计，
   * 以及「双方明明在同一局域网却走了中转」的判断。
   * 返回 {pair, path, selected:{local, remote, rtt, state}|null, local:[], remote:[], pairs:{state:n}, lan:{...}, lanHint}
   */
  function summarizeIce(report) {
    var pairsById = {};
    var transports = [];
    var localById = {};
    var remoteById = {};
    var locals = [];
    var remotes = [];
    report.forEach(function (s) {
      if (s.type === 'candidate-pair') pairsById[s.id] = s;
      else if (s.type === 'transport') transports.push(s);
      else if (s.type === 'local-candidate') { localById[s.id] = s; locals.push(candInfo(s)); }
      else if (s.type === 'remote-candidate') { remoteById[s.id] = s; remotes.push(candInfo(s)); }
    });
    var pair = pickSelectedPair(pairsById, transports, localById, remoteById);
    var pairs = {};
    Object.keys(pairsById).forEach(function (k) {
      var st = pairsById[k].state || '?';
      pairs[st] = (pairs[st] || 0) + 1;
    });
    var out = { pair: pair, path: null, selected: null, local: locals, remote: remotes, pairs: pairs, lan: null, lanHint: null };
    if (pair) {
      var lc = localById[pair.localCandidateId];
      var rc = remoteById[pair.remoteCandidateId];
      out.path = classifyPath(lc, rc, relayServerAddrs(localById, remoteById));
      out.selected = {
        local: candInfo(lc),
        remote: candInfo(rc),
        rtt: typeof pair.currentRoundTripTime === 'number' ? Math.round(pair.currentRoundTripTime * 1000) : null,
        state: pair.state || null
      };
    }
    out.lan = lanInfo(locals, remotes);
    if (out.path && out.path.relay && (out.lan.sameSubnet || out.lan.sameNat)) {
      out.lanHint = t('局域网直连失败');
      out.path.lanHint = out.lanHint;
    }
    if (out.path) out.path.proxy = out.lan.proxy;
    return out;
  }

  /**
   * IPv6 地址拆成 8 组 16 位整数；认不出来返回 null。
   * 支持压缩写法（`::`）、IPv4 结尾（`::ffff:192.168.1.1`）与 `%zone` 后缀。
   */
  function ipv6Groups(addr) {
    var s = String(addr || '').trim().toLowerCase().split('%')[0];
    if (!s || s.indexOf(':') < 0) return null;
    var halves = s.split('::');
    if (halves.length > 2) return null;

    function parsePart(part) {
      if (!part) return [];
      var items = part.split(':');
      var out = [];
      for (var i = 0; i < items.length; i++) {
        var item = items[i];
        if (!item) return null;
        if (item.indexOf('.') >= 0) {
          var p = ipv4(item);
          if (!p || i !== items.length - 1) return null;
          out.push((p[0] << 8) | p[1], (p[2] << 8) | p[3]);
        } else if (/^[0-9a-f]{1,4}$/.test(item)) {
          out.push(parseInt(item, 16));
        } else {
          return null;
        }
      }
      return out;
    }

    var head = parsePart(halves[0]);
    var tail = halves.length === 2 ? parsePart(halves[1]) : [];
    if (!head || !tail) return null;
    if (halves.length === 2) {
      // `::` 至少顶掉一组
      if (head.length + tail.length > 7) return null;
      var missing = 8 - head.length - tail.length;
      var gap = [];
      for (var n = 0; n < missing; n++) gap.push(0);
      return head.concat(gap, tail);
    }
    return head.length === 8 ? head : null;
  }

  /** 公网单播 IPv6（2000::/3）的前 64 位前缀；其它类型/认不出来返回 null */
  function globalIpv6Prefix64(addr) {
    var groups = ipv6Groups(addr);
    if (!groups || groups.length !== 8) return null;
    if ((groups[0] & 0xe000) !== 0x2000) return null;
    return groups.slice(0, 4)
      .map(function (n) { return ('0000' + n.toString(16)).slice(-4); })
      .join(':');
  }

  /**
   * 选中候选对的网络范围：'lan'（局域网）/ 'internet'（互联网）/ ''（还没选中候选对）。
   * 走中转一律算互联网；直连时只有两端都是 host 候选且地址都是本地可达类型（私网 IPv4 /
   * 私网或链路本地 IPv6 / mDNS / 回环 / 同一 /64 前缀的公网单播 IPv6）才算局域网，
   * 公网 IPv4、不同前缀的公网 IPv6、CGNAT、代理 TUN、任一端是 srflx/prflx 都算互联网。
   * 公网 IPv6 在同一个 WiFi 下很常见（路由器按 SLAAC 分配的 2409:… 等，两端共享一个 /64），
   * WebRTC 会优先选它直连，把它一律当成互联网会让同网段连接误报成「互联网」。
   */
  function netScope(sum) {
    var sel = sum && sum.selected;
    if (!sel || !sel.local || !sel.remote) return '';
    if (sum.path && sum.path.relay) return 'internet';
    var host = function (c) { return c && c.type === 'host'; };
    if (!host(sel.local) || !host(sel.remote)) return 'internet';
    var localKind = function (c) {
      return /^(lan|ipv6-lan|linklocal|mdns|loopback)$/.test(String(c.kind || ''));
    };
    if (localKind(sel.local) && localKind(sel.remote)) return 'lan';
    var lp = globalIpv6Prefix64(sel.local._addr);
    var rp = globalIpv6Prefix64(sel.remote._addr);
    if (lp && rp && lp === rp) return 'lan';
    return 'internet';
  }

  /**
   * 双方是否像在同一局域网：本地与对方的 host 候选在同一 /24 私网网段（sameSubnet），
   * 或双方 STUN 探到的公网出口地址相同（sameNat，host 地址被 mDNS 隐藏时靠它判断）。
   * proxy：本机有 198.18/15 的 host 候选（代理软件的 TUN 虚拟网卡）。
   */
  function lanInfo(locals, remotes) {
    var info = { sameSubnet: false, sameNat: false, proxy: false };
    var localNets = {};
    var localPub = {};
    locals.forEach(function (c) {
      if (c.type === 'host' && c.kind === 'lan' && c._subnet) localNets[c._subnet] = 1;
      if (c.type === 'host' && c.kind === 'proxy') info.proxy = true;
      if ((c.type === 'srflx' || c.type === 'prflx') && c.kind === 'public' && c._addr) localPub[c._addr] = 1;
    });
    remotes.forEach(function (c) {
      if (c.type === 'host' && c.kind === 'lan' && c._subnet && localNets[c._subnet]) info.sameSubnet = true;
      if (c.type === 'srflx' && c.kind === 'public' && c._addr && localPub[c._addr]) info.sameNat = true;
    });
    return info;
  }

  function countTypes(list) {
    var m = {};
    list.forEach(function (c) {
      var k = c.type + '/' + (c.relayProtocol || c.protocol || '?') + (c.kind && c.kind !== 'unknown' ? ':' + c.kind : '');
      m[k] = (m[k] || 0) + 1;
    });
    return Object.keys(m).map(function (k) { return k + (m[k] > 1 ? '×' + m[k] : ''); }).join(' ') || t('无');
  }

  /** 一行日志：选中候选对 + 双方候选统计 + 候选对状态 */
  function formatIceSummary(sum) {
    if (!sum) return t('无 ICE 统计');
    var parts = [];
    if (sum.selected) {
      parts.push(t('选中 {path}：本地 {local} ⇄ 对方 {remote}', {
        path: pathText(sum.path), local: candText(sum.selected.local), remote: candText(sum.selected.remote)
      }) + (sum.selected.rtt != null ? ' RTT ' + sum.selected.rtt + 'ms' : ''));
    } else {
      parts.push(t('尚无选中的候选对'));
    }
    parts.push(t('本地候选 {list}', { list: countTypes(sum.local) }));
    parts.push(t('对方候选 {list}', { list: countTypes(sum.remote) }));
    var pairText = Object.keys(sum.pairs).map(function (k) { return k + '×' + sum.pairs[k]; }).join(' ');
    parts.push(t('候选对 {list}', { list: pairText || t('无') }));
    if (sum.lan) {
      var flags = [];
      if (sum.lan.sameSubnet) flags.push(t('同一网段'));
      else if (sum.lan.sameNat) flags.push(t('同一公网出口'));
      if (sum.lan.proxy) flags.push(t('本机有代理 TUN 网卡'));
      if (flags.length) parts.push(flags.join(t('，')));
    }
    if (sum.lanHint) parts.push('⚠ ' + sum.lanHint);
    return parts.join(t('；'));
  }

  /** 选中候选对的指纹（变化时重新记日志） */
  /** 去掉 TURN（中转）服务器只留 STUN：服务器中转会话已满（relay-full）时这次连接只试直连 */
  function withoutTurn(list) {
    if (!Array.isArray(list)) return list;
    var isTurn = function (u) { return typeof u === 'string' && /^turns?:/i.test(u); };
    var out = [];
    list.forEach(function (s) {
      if (!s || typeof s !== 'object') return;
      var urls = Array.isArray(s.urls) ? s.urls.filter(function (u) { return !isTurn(u); }) : isTurn(s.urls) ? [] : s.urls;
      if (Array.isArray(urls) ? urls.length : urls) out.push({ urls: urls });
    });
    return out;
  }

  /** 选中的候选对是否经过中转（任一端是 relay 候选） */
  function usesRelay(sum) {
    var sel = sum && sum.selected;
    if (!sel) return false;
    return !!((sel.local && sel.local.type === 'relay') || (sel.remote && sel.remote.type === 'relay'));
  }

  function selectedKey(sum) {
    if (!sum || !sum.selected) return '';
    return candText(sum.selected.local) + '|' + candText(sum.selected.remote);
  }

  /**
   * 「局域网直连失败、改走中转」的可读原因。platform 为本机系统（'mac'/'win'/...）。
   */
  function lanHintDetail(path, platform) {
    if (!path || !path.lanHint) return '';
    // 只凭「网段相同 / 公网出口相同」判断，两台电脑可能其实不通（不同的 Wi-Fi 恰好都是 192.168.1.x、路由器隔离 Wi-Fi 和有线），放在第一条
    var reasons = [t('两台电脑其实不在同一个网络（例如连的是不同的 Wi-Fi，或路由器隔离了 Wi-Fi 和有线），只是地址段相同')];
    if (platform === 'mac') reasons.push(t('本机的 PP远程 没有「本地网络」权限（系统设置 › 隐私与安全性 › 本地网络，打开 PP远程 后重新连接）'));
    reasons.push(path.proxy ? t('本机开着代理软件的 TUN/增强模式（如 Clash），局域网流量被它接管') : t('代理软件（如 Clash 的 TUN/增强模式）接管了局域网流量'));
    reasons.push(t('对方电脑的防火墙拦截了 PP远程'));
    return t('双方地址在同一网段（像在同一局域网），但直连失败，已改走中转服务器（延迟更高、画质受限）。可能原因：') + '\n' +
      reasons.map(function (r, i) { return (i + 1) + '. ' + r; }).join('\n');
  }

  // ---------------------------------------------------------------- 弱网自适应码率

  var ABR = {
    INTERVAL: 2000,          // host 每 2s 采样一次
    LOSS_HIGH: 0.05,         // 丢包 > 5% 降码率
    LOSS_LOW: 0.01,          // 丢包 < 1% 持续一段时间后回升
    DOWN_FACTOR: 0.7,        // 每次降 30%
    RECOVER_AFTER: 10000,    // 好网络持续 10s 才开始回升
    UP_STEP: 0.1,            // 每次回升档位上限的 10%
    MIN_BITRATE: 300000,     // 下限 300 Kbps（且不低于档位上限的 10%）
    MIN_PACKETS: 20          // 采样周期内发出的包太少时不判断
  };

  /**
   * 两次 outbound-rtp / remote-inbound-rtp 采样之间的丢包率（0..1）。
   * prev/cur: {packetsSent, packetsLost}（packetsLost 来自 remote-inbound-rtp 的累计值）
   * 包太少或数据异常时返回 null（不据此调整）。
   */
  function computeLossRate(prev, cur, minPackets) {
    if (!prev || !cur) return null;
    var sent = Number(cur.packetsSent) - Number(prev.packetsSent);
    var lost = Number(cur.packetsLost) - Number(prev.packetsLost);
    if (!isFinite(sent) || !isFinite(lost)) return null;
    if (sent < (minPackets == null ? ABR.MIN_PACKETS : minPackets)) return null;
    if (lost < 0) lost = 0;
    return Math.min(1, lost / sent);
  }

  function abrFloor(ceiling) {
    return Math.min(ceiling, Math.max(ABR.MIN_BITRATE, Math.round(ceiling * 0.1)));
  }

  /** 新的自适应码率状态：从档位上限开始 */
  function createAbrState(ceiling) {
    return { ceiling: ceiling, bitrate: ceiling, goodSince: null };
  }

  /**
   * 工具栏显示的 ctrl 往返时延：取最近 3 次 ping/pong 的中位数。ctrl 通道是可靠有序的 SCTP，
   * 随机丢包时偶尔一次 ping 要等重传（约 0.5s），只看最新一次会让数字在 50ms 和 500ms 之间乱跳；
   * 连续两次都高（真的变慢了）中位数才会跟着涨。hist 原地更新。
   */
  function rttDisplay(hist, ms) {
    if (typeof ms === 'number' && isFinite(ms)) {
      hist.push(Math.max(0, Math.round(ms)));
      while (hist.length > 3) hist.shift();
    }
    if (!hist.length) return null;
    var s = hist.slice().sort(function (a, b) { return a - b; });
    return s[(s.length - 1) >> 1];
  }


  /**
   * 纯函数：根据一次采样更新自适应码率。
   * state: {ceiling, bitrate, goodSince}；sample: {loss: 0..1|null, rtt?: ms}；now: ms
   * 规则：丢包 > 5% 立即降 30%（不低于下限）；丢包 < 1% 持续 10s 后每次采样回升档位上限的 10%，直到上限；
   *       介于两者之间保持不变并重新计时。loss 为 null（样本不足）时不改变。
   * 返回 {state: 新状态, changed: 码率是否变化, action: 'down'|'up'|'hold'}
   */
  function abrStep(state, sample, now) {
    var next = { ceiling: state.ceiling, bitrate: state.bitrate, goodSince: state.goodSince };
    var loss = sample ? sample.loss : null;
    if (loss == null || !isFinite(loss)) return { state: next, changed: false, action: 'hold' };
    if (loss > ABR.LOSS_HIGH) {
      next.bitrate = Math.max(abrFloor(next.ceiling), Math.round(next.bitrate * ABR.DOWN_FACTOR));
      next.goodSince = null;
      return { state: next, changed: next.bitrate !== state.bitrate, action: next.bitrate !== state.bitrate ? 'down' : 'hold' };
    }
    if (loss < ABR.LOSS_LOW) {
      if (next.goodSince == null) next.goodSince = now;
      if (next.bitrate < next.ceiling && now - next.goodSince >= ABR.RECOVER_AFTER) {
        next.bitrate = Math.min(next.ceiling, Math.round(next.bitrate + next.ceiling * ABR.UP_STEP));
        return { state: next, changed: true, action: 'up' };
      }
      return { state: next, changed: false, action: 'hold' };
    }
    next.goodSince = null;
    return { state: next, changed: false, action: 'hold' };
  }

  // ---------------------------------------------------------------- 视频统计日志（每 10 秒一行，排查「卡」用）

  var VIDEO_LOG_INTERVAL = 10000;

  /**
   * 从 getStats 报告里取视频收发的累计计数。direction: 'outbound'（被控端）/ 'inbound'（控制端）。
   * 被控端额外取 media-source（采集源实际出了多少帧）——区分「抓屏不出帧」和「编码/网络跟不上」。
   */
  function pickVideoStats(report, direction) {
    var o = { ts: 0, has: false };
    var transport = null;
    var pairs = {};
    var sources = {};
    var srcId = null;
    report.forEach(function (s) {
      var video = s.kind === 'video' || s.mediaType === 'video';
      if (direction === 'outbound' && s.type === 'outbound-rtp' && video) {
        srcId = s.mediaSourceId || null;
        o.has = true;
        o.ts = s.timestamp;
        o.frames = s.framesEncoded || 0;
        o.bytes = s.bytesSent || 0;
        o.width = s.frameWidth || 0;
        o.height = s.frameHeight || 0;
        o.limit = s.qualityLimitationReason || '';
        o.limitDur = s.qualityLimitationDurations || null;
        o.target = s.targetBitrate || 0;
        o.impl = s.encoderImplementation || '';
        o.keyFrames = s.keyFramesEncoded || 0;
        o.pli = s.pliCount || 0;
      } else if (direction === 'outbound' && s.type === 'media-source' && video) {
        sources[s.id] = s;
      } else if (direction === 'inbound' && s.type === 'inbound-rtp' && video) {
        o.has = true;
        o.ts = s.timestamp;
        o.frames = s.framesDecoded || 0;
        o.recvFrames = s.framesReceived || 0;
        o.dropped = s.framesDropped || 0;
        o.pli = s.pliCount || 0;
        o.nack = s.nackCount || 0;
        o.fir = s.firCount || 0;
        o.keyFrames = s.keyFramesDecoded || 0;
        o.bytes = s.bytesReceived || 0;
        o.width = s.frameWidth || 0;
        o.height = s.frameHeight || 0;
        o.freezes = s.freezeCount || 0;
        o.freezeDur = s.totalFreezesDuration || 0;
        o.lost = s.packetsLost || 0;
        o.jitter = typeof s.jitter === 'number' ? Math.round(s.jitter * 1000) : null;
        o.impl = s.decoderImplementation || '';
      } else if (s.type === 'transport') {
        // 有多个 transport 时取有选中候选对的那个
        if (!transport || (!transport.selectedCandidatePairId && s.selectedCandidatePairId)) transport = s;
      } else if (s.type === 'candidate-pair') {
        pairs[s.id] = s;
      }
    });
    // 采集源：取发送端当前在用的那个（mediaSourceId）；replaceTrack（切换显示器 / 改分辨率后重新抓屏）后
    // 会换成新的 media-source，帧数从 0 重新累计，formatVideoLog 据 capId 判断换没换源
    var src = (srcId && sources[srcId]) || null;
    if (!src) Object.keys(sources).forEach(function (k) { src = sources[k]; });
    if (src) {
      o.capId = src.id || '';
      o.capFrames = src.frames || 0;
      o.capWidth = src.width || 0;
      o.capHeight = src.height || 0;
    }
    var pair = transport && transport.selectedCandidatePairId ? pairs[transport.selectedCandidatePairId] : null;
    if (pair && typeof pair.availableOutgoingBitrate === 'number') o.avail = pair.availableOutgoingBitrate;
    return o;
  }

  function perSec(cur, prev, key, dt) {
    var d = (Number(cur[key]) || 0) - (Number(prev[key]) || 0);
    return dt > 0 && d > 0 ? d / dt : 0;
  }

  /**
   * 两次 pickVideoStats 之间的一行日志。extra: {cursor: 次数}（这段时间收发的远端光标位置更新数）。
   * 例（被控端）：采集 30fps 编码 30fps 发送 1.2 Mbps 目标 4.8 Mbps 可用 5.6 Mbps 1920×1080 受限 none
   */
  function formatVideoLog(prev, cur, direction, extra) {
    if (!cur || !cur.has) return t('无视频统计');
    var dt = prev && prev.has && cur.ts > prev.ts ? (cur.ts - prev.ts) / 1000 : 0;
    var p = prev && prev.has ? prev : cur;
    var parts = [];
    var size = cur.width && cur.height ? cur.width + '×' + cur.height : '--';
    if (direction === 'outbound') {
      if (cur.capFrames != null) {
        var capSize = cur.capWidth ? '(' + cur.capWidth + '×' + cur.capHeight + ')' : '';
        if (p !== cur && p.capId !== cur.capId) {
          // 这段时间里重新抓过屏：新采集源的帧数从 0 算起，没法和上次相减，别记成「采集 0fps」误导排查
          parts.push(t('采集 --fps{cap}（期间重新抓屏）', { cap: capSize }));
        } else {
          parts.push(t('采集 {fps}fps{cap}', { fps: perSec(cur, p, 'capFrames', dt).toFixed(1), cap: capSize }));
        }
      }
      parts.push(t('编码 {fps}fps', { fps: perSec(cur, p, 'frames', dt).toFixed(1) }));
      parts.push(t('发送 {bps}', { bps: formatBitrate(perSec(cur, p, 'bytes', dt) * 8) }));
      if (cur.target) parts.push(t('目标 {bps}', { bps: formatBitrate(cur.target) }));
      if (cur.avail) parts.push(t('可用带宽 {bps}', { bps: formatBitrate(cur.avail) }));
      parts.push(size);
      var reason = cur.limit || '?';
      var busy = [];
      if (cur.limitDur && p.limitDur && dt) {
        busy = ['cpu', 'bandwidth', 'other'].map(function (k) {
          var d = (cur.limitDur[k] || 0) - (p.limitDur[k] || 0);
          return d > 0.05 ? k + ' ' + d.toFixed(1) + 's' : '';
        }).filter(Boolean);
      }
      parts.push(busy.length ? t('受限 {reason}（{busy}）', { reason: reason, busy: busy.join(' ') }) : t('受限 {reason}', { reason: reason }));
      var kf = (cur.keyFrames || 0) - (p.keyFrames || 0);
      var pli = (cur.pli || 0) - (p.pli || 0);
      if (kf > 0 || pli > 0) parts.push(t('关键帧 +{kf} PLI +{pli}', { kf: kf, pli: pli }));
    } else {
      parts.push(t('接收 {fps}fps', { fps: perSec(cur, p, 'recvFrames', dt).toFixed(1) }));
      parts.push(t('解码 {fps}fps', { fps: perSec(cur, p, 'frames', dt).toFixed(1) }));
      parts.push(t('码率 {bps}', { bps: formatBitrate(perSec(cur, p, 'bytes', dt) * 8) }));
      parts.push(size);
      var dropped = (cur.dropped || 0) - (p.dropped || 0);
      if (dropped > 0) parts.push(t('丢弃 {n} 帧', { n: dropped }));
      var fz = (cur.freezes || 0) - (p.freezes || 0);
      if (fz > 0) parts.push(t('卡顿 {n} 次 {sec}s', { n: fz, sec: Math.max(0, (cur.freezeDur || 0) - (p.freezeDur || 0)).toFixed(1) }));
      var lost = (cur.lost || 0) - (p.lost || 0);
      if (lost > 0) parts.push(t('丢包 {n}', { n: lost }));
      if (cur.jitter != null) parts.push(t('抖动 {ms}ms', { ms: cur.jitter }));
      // 本端解码不了时会不停向对方要关键帧（PLI/FIR），对方画面卡住时先看这里
      var ikf = (cur.keyFrames || 0) - (p.keyFrames || 0);
      var ipli = (cur.pli || 0) - (p.pli || 0) + (cur.fir || 0) - (p.fir || 0);
      var inack = (cur.nack || 0) - (p.nack || 0);
      if (ikf > 0 || ipli > 0 || inack > 0) parts.push(t('关键帧 +{kf} PLI +{pli} NACK +{nack}', { kf: ikf, pli: ipli, nack: inack }));
    }
    if (extra && typeof extra.cursor === 'number' && dt) parts.push(t('光标 {rate}次/s', { rate: (extra.cursor / dt).toFixed(1) }));
    if (cur.impl) parts.push(cur.impl);
    return parts.join(' ');
  }

  // ---------------------------------------------------------------- 远端光标

  /**
   * mapToVideo 的反向：远端显示器 0..1 坐标 → 相对 video 元素左上角的像素位置（object-fit: contain）。
   * rect 只用 width/height。无法换算时返回 null。
   */
  function videoToElement(x, y, rect, vw, vh) {
    if (!vw || !vh || !rect || !rect.width || !rect.height || !isFinite(x) || !isFinite(y)) return null;
    var scale = Math.min(rect.width / vw, rect.height / vh);
    var cw = vw * scale;
    var ch = vh * scale;
    return { left: (rect.width - cw) / 2 + x * cw, top: (rect.height - ch) / 2 + y * ch };
  }

  /** 光标位置是否明显变化（0..1 坐标，阈值约万分之五，2560 宽时约 1 像素） */
  function cursorMoved(a, b) {
    if (!a || !b) return a !== b;
    return Math.abs(a.x - b.x) > 0.0005 || Math.abs(a.y - b.y) > 0.0005;
  }

  // ---- 指针（光标） ----
  // 被控端抓屏画面里本来就带系统指针（Chromium 抓屏一定会把指针画进去，见 docs/field-notes.md），去不掉，
  // 所以控制端画面上隐藏本机指针、只看画面里对方的指针（一个指针，形状就是对方的真实形状，但要等画面回来才动）；
  // 被控端声明画面里没有指针（cur-caps inFrame:false）时才显示本机指针（形状跟随对方当前的指针形状）。
  // 被控端报的指针形状 → CSS cursor（未知形状按箭头）
  var CURSOR_CSS = {
    arrow: 'default', text: 'text', vtext: 'vertical-text', hand: 'pointer', wait: 'wait', progress: 'progress',
    crosshair: 'crosshair', move: 'move', 'ew-resize': 'ew-resize', 'ns-resize': 'ns-resize',
    'nwse-resize': 'nwse-resize', 'nesw-resize': 'nesw-resize', 'not-allowed': 'not-allowed', help: 'help', none: 'none'
  };
  function cursorCss(shape) {
    return (typeof shape === 'string' && Object.prototype.hasOwnProperty.call(CURSOR_CSS, shape)) ? CURSOR_CSS[shape] : 'default';
  }
  function isCursorShape(shape) {
    return typeof shape === 'string' && Object.prototype.hasOwnProperty.call(CURSOR_CSS, shape);
  }

  function formatBitrate(bps) {
    if (!bps || bps < 0) return '0 Kbps';
    if (bps >= 1000000) return (bps / 1000000).toFixed(bps >= 10000000 ? 0 : 1) + ' Mbps';
    return Math.round(bps / 1000) + ' Kbps';
  }

  function formatBytes(n) {
    n = Number(n) || 0;
    if (n < 1024) return n + ' B';
    if (n < 1024 * 1024) return (n / 1024).toFixed(1) + ' KB';
    if (n < 1024 * 1024 * 1024) return (n / 1024 / 1024).toFixed(1) + ' MB';
    return (n / 1024 / 1024 / 1024).toFixed(2) + ' GB';
  }

  /** 毫秒 → 00:12:34 */
  function formatDuration(ms) {
    var s = Math.max(0, Math.floor((Number(ms) || 0) / 1000));
    var h = Math.floor(s / 3600);
    var m = Math.floor((s % 3600) / 60);
    var sec = s % 60;
    function p(x) { return x < 10 ? '0' + x : String(x); }
    return p(h) + ':' + p(m) + ':' + p(sec);
  }

  function platformLabel(p) {
    if (p === 'mac') return 'macOS';
    if (p === 'win') return 'Windows';
    if (p === 'linux') return 'Linux';
    return t('未知系统');
  }

  /** 当前渲染进程所在系统（被控端 host 窗口没有 platform 字段时用） */
  /** 控制端是不是手机（手机 App 的 ED.platform 为 android / ios） */
  function isMobilePlatform(p) {
    return p === 'android' || p === 'ios';
  }
  // vdiag（控制端视频统计行，发给被控端记日志）的最大长度
  var VDIAG_MAX = 400;

  function detectPlatform() {
    var s = '';
    try {
      s = (navigator.userAgentData && navigator.userAgentData.platform) || navigator.platform || navigator.userAgent || '';
    } catch (e) { s = navigator.userAgent || ''; }
    s = String(s).toLowerCase();
    if (s.indexOf('mac') >= 0) return 'mac';
    if (s.indexOf('win') >= 0) return 'win';
    return 'linux';
  }

  function escapeHtml(str) {
    return String(str == null ? '' : str).replace(/[&<>"']/g, function (c) {
      return { '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c];
    });
  }

  /** 字符串的 UTF-8 字节数（剪贴板 1MB 限制用） */
  function byteLength(str) {
    try {
      return new TextEncoder().encode(String(str)).length;
    } catch (e) {
      return String(str).length * 3;
    }
  }

  /**
   * 视频画面坐标换算（object-fit: contain）：客户端坐标 → 远端显示器 0..1。
   * rect 为 video 元素的 {left, top, width, height}；vw/vh 为视频分辨率。
   * 返回 {x, y, inside}（inside 表示落在画面内、不在黑边上），无法换算时返回 null。
   */
  function mapToVideo(clientX, clientY, rect, vw, vh) {
    if (!vw || !vh || !rect || !rect.width || !rect.height) return null;
    var scale = Math.min(rect.width / vw, rect.height / vh);
    var cw = vw * scale;
    var ch = vh * scale;
    var left = rect.left + (rect.width - cw) / 2;
    var top = rect.top + (rect.height - ch) / 2;
    var x = (clientX - left) / cw;
    var y = (clientY - top) / ch;
    return { x: x, y: y, inside: x >= 0 && x <= 1 && y >= 0 && y <= 1 };
  }

  /** 一句话版本（弹出提示用，单行） */
  function lanHintShort(path, platform) {
    if (!path || !path.lanHint) return '';
    return t('双方地址在同一网段，但直连失败，已改走中转（延迟更高）。可能两台电脑不在同一个网络（如连了不同的 Wi-Fi）；') + (platform === 'mac' ?
      t('如果确实在同一网络，请在「系统设置 › 隐私与安全性 › 本地网络」里打开 PP远程，或关闭代理软件的 TUN 模式后重新连接') :
      t('如果确实在同一网络，可能是代理软件（TUN 模式）或防火墙拦截了局域网连接'));
  }

  /**
   * mac 上「同一局域网却走了中转」：最常见的原因是 macOS 的「本地网络」权限被关（重装 / 更新后系统重新询问时点了不允许），
   * 只在工具栏小字提示用户注意不到。返回要弹的提示框内容（标题、正文），不该弹时返回 null。
   */
  function localNetworkPrompt(path, platform, appName) {
    if (!path || !path.lanHint || platform !== 'mac') return null;
    var name = appName || t('PP远程');
    return {
      title: t('局域网直连失败，已改走中转'),
      message: t('你和对方的地址在同一网段（像在同一局域网），但本次连接走了中转服务器（延迟更高、画质受限）。') + '\n\n' +
        t('如果两台电脑连的其实不是同一个网络（例如不同的 Wi-Fi），走中转是正常的，可以忽略这条提示。') + '\n\n' +
        t('如果确实在同一网络，最常见的原因是 macOS 没有给「{name}」本地网络权限（重装或更新后系统会重新询问，点过「不允许」就会一直走中转）。', { name: name }) + '\n\n' +
        t('请在「系统设置 › 隐私与安全性 › 本地网络」里打开「{name}」，然后断开重新连接。', { name: name }) +
        (path.proxy ? '\n\n' + t('如果已经打开，可能是代理软件的 TUN / 增强模式（如 Clash）接管了局域网流量。') : '')
    };
  }

  var api = Object.freeze({
    mapToVideo: mapToVideo,
    videoToElement: videoToElement,
    cursorMoved: cursorMoved,
    cursorCss: cursorCss,
    isCursorShape: isCursorShape,
    VIDEO_LOG_INTERVAL: VIDEO_LOG_INTERVAL,
    pickVideoStats: pickVideoStats,
    formatVideoLog: formatVideoLog,
    CHUNK_SIZE: CHUNK_SIZE,
    HIGH_WATER: HIGH_WATER,
    LOW_WATER: LOW_WATER,
    CLIP_MAX: CLIP_MAX,
    CLIP_IMG_MAX: CLIP_IMG_MAX,
    CLIP_FILES_MAX: CLIP_FILES_MAX,
    clipFits: clipFits,
    setFilePaused: setFilePaused,
    QUALITY: QUALITY,
    isQuality: isQuality,
    CLARITY: CLARITY,
    isClarity: isClarity,
    encodeScale: encodeScale,
    pickMatch: pickMatch,
    formatId: formatId,
    getQuery: getQuery,
    uuid: uuid,
    sendJson: sendJson,
    parseJson: parseJson,
    toDescription: toDescription,
    createIceQueue: createIceQueue,
    waitBufferedLow: waitBufferedLow,
    sendFile: sendFile,
    createStatsSampler: createStatsSampler,
    classifyPath: classifyPath,
    pathText: pathText,
    addrKind: addrKind,
    maskAddr: maskAddr,
    describeCandidate: describeCandidate,
    summarizeIce: summarizeIce,
    netScope: netScope,
    formatIceSummary: formatIceSummary,
    selectedKey: selectedKey,
    withoutTurn: withoutTurn,
    usesRelay: usesRelay,
    lanHintDetail: lanHintDetail,
    lanHintShort: lanHintShort,
    localNetworkPrompt: localNetworkPrompt,
    ABR: ABR,
    computeLossRate: computeLossRate,
    createAbrState: createAbrState,
    abrStep: abrStep,
    rttDisplay: rttDisplay,
    formatBitrate: formatBitrate,
    formatBytes: formatBytes,
    formatDuration: formatDuration,
    platformLabel: platformLabel,
    detectPlatform: detectPlatform,
    isMobilePlatform: isMobilePlatform,
    VDIAG_MAX: VDIAG_MAX,
    escapeHtml: escapeHtml,
    byteLength: byteLength
  });
  if (typeof window !== 'undefined') window.EDRtc = api;
  // 供 Node 单元测试 require（渲染进程沙箱里没有 module，不影响）
  if (typeof module === 'object' && module && module.exports) module.exports = api;
})();
