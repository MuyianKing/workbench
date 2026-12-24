/* 原生控制端垫片（移植自 PPDesk feat/rust 的 ppdesk-bridge.js，AGPL-3.0-only）。
 * 上游脚本原样复用，只有命令名/事件名按 Workbench 的 remote_* 通道口径对齐；eslint 排除。
 */
  // 原生控制端垫片：收到 {kind:'offer', native:true} 时把 window.RTCPeerConnection 换成 NativePeer。
// 画面由 Rust 收流 + H.264 硬解 + D3D11 画在透明 WebView2 下面；#video 只占位（尺寸/事件），页面报布局给 Rust。
  // 收到 {kind:'offer', native:true} 时（Rust 已用 webrtc-rs 建好连接、发了 answer），把 window.RTCPeerConnection 换成 NativePeer：
  // viewer.js 不用改，它照常 new RTCPeerConnection、设描述、绑定 DataChannel；画面由 Rust 用 Metal 画在透明 WebView 下面，
  // #video 元素只负责占位（尺寸、事件），页面按它的位置报告布局。没有 WebView 回退：普通 SDP offer 不再出现。
/**
 * @param {object} deps
 * @param {(cmd: string, args?: object) => Promise<any>} deps.call
 * @param {(cmd: string, args?: object) => void} deps.fire
 * @param {(event: string, cb: Function, onReady?: Function) => Function} deps.subscribe
 * @param {(msg: string, e?: any) => void} deps.error
 * @param {string} deps.platform
 */
export function createNativeShim(deps) {
  var call = deps.call, fire = deps.fire, subscribe = deps.subscribe, origError = deps.error, platform = deps.platform;
    var T = window.__TAURI__;
  var OrigPC = window.RTCPeerConnection;
    var mode = false;
    var current = null;
    var CHUNK_FLUSH = 256 * 1024;
    var EVENTS = ['native:state', 'native:ice', 'native:dc-open', 'native:dc-msg', 'native:dc-close', 'native:video', 'native:first-frame', 'native:net-changed'];

    var style = document.createElement('style');
    style.textContent =
      'html.ppdesk-native:has(body.state-streaming),' +
      'html.ppdesk-native body.state-streaming,' +
      'html.ppdesk-native body.state-streaming #stage,' +
      'html.ppdesk-native body.state-streaming #video{background:transparent!important}';
    (document.head || document.documentElement).appendChild(style);

    function b64ToBuf(b64) {
      var bin = atob(b64);
      var u = new Uint8Array(bin.length);
      for (var i = 0; i < bin.length; i++) u[i] = bin.charCodeAt(i);
      return u.buffer;
    }
    function fireHandler(target, name, ev) {
      try { target.dispatchEvent(ev); } catch (e) { origError('[native] 事件处理出错', e); }
      var h = target['on' + name];
      if (typeof h === 'function') {
        try { h.call(target, ev); } catch (e) { origError('[native] on' + name + ' 出错', e); }
      }
    }

    class NativeDataChannel extends EventTarget {
      constructor(peer, info) {
        super();
        this._peer = peer;
        this.label = String(info.label || '');
        this.id = info.id;
        this.ordered = info.ordered !== false;
        this.maxRetransmits = info.maxRetransmits == null ? null : info.maxRetransmits;
        this.maxPacketLifeTime = null;
        this.protocol = '';
        this.negotiated = false;
        this.readyState = 'connecting';
        this.binaryType = 'arraybuffer';
        this.bufferedAmountLowThreshold = 0;
        this.onopen = this.onmessage = this.onclose = this.onerror = this.onbufferedamountlow = null;
        this._chain = Promise.resolve();
        this._inflight = 0;      // 已交给 Rust、还没返回的字节
        this._rust = 0;          // Rust 侧（SCTP）报告的缓冲字节
        this._bin = [];
        this._binBytes = 0;
        this._binTimer = 0;
        this._lowTimer = 0;
      }
      get bufferedAmount() { return this._inflight + this._rust + this._binBytes; }
      _open() {
        if (this.readyState !== 'connecting') return;
        this.readyState = 'open';
        fireHandler(this, 'open', new Event('open'));
        // 页面晚接上时，dc-open 与随后的消息一起排队交来：open 在下一轮事件循环才触发，之间的消息先攒着，这里按序补发
        var pend = this._pending || [];
        this._pending = null;
        for (var i = 0; i < pend.length && this.readyState === 'open'; i++) this._message(pend[i]);
      }
      _closed() {
        if (this.readyState === 'closed') return;
        this.readyState = 'closed';
        this._bin = [];
        this._binBytes = 0;
        clearTimeout(this._binTimer);
        this._binTimer = 0;
        clearInterval(this._lowTimer);
        this._lowTimer = 0;
        if (this.__edResume) { var r = this.__edResume; this.__edResume = null; r(); }
        fireHandler(this, 'close', new Event('close'));
      }
      _message(d) {
        if (this.readyState === 'connecting') { (this._pending = this._pending || []).push(d); return; }
        if (this.readyState !== 'open') return;
        var data = typeof d.text === 'string' ? d.text : b64ToBuf(d.b64 || '');
        fireHandler(this, 'message', new MessageEvent('message', { data: data }));
      }
      _queue(bytes, fn) {
        var ch = this;
        ch._inflight += bytes;
        ch._noteHigh();
        // ctrl / file 有序可靠：一个接一个交给 Rust，保证顺序；input 无序不可靠，直接发
        var run = function () {
          return fn().then(function (n) {
            ch._inflight -= bytes;
            if (typeof n === 'number') ch._rust = n;
            ch._checkLow();
          }, function (e) {
            ch._inflight -= bytes;
            if (ch.readyState === 'open') console.warn('[native] 通道 ' + ch.label + ' 发送失败', e && e.message ? e.message : e);
            ch._checkLow();
          });
        };
        if (!this.ordered) { run(); return; }
        this._chain = this._chain.then(run);
      }
      _flushBin() {
        clearTimeout(this._binTimer);
        this._binTimer = 0;
        if (!this._binBytes) return;
        var total = this._binBytes;
        var out = new Uint8Array(total);
        var off = 0;
        this._bin.forEach(function (b) { out.set(new Uint8Array(b), off); off += b.byteLength; });
        this._bin = [];
        this._binBytes = 0;
        var label = this.label;
        this._queue(total, function () {
          return T.core.invoke('native_dc_send_bin', out, { headers: { 'ppdesk-ch': label } });
        });
      }
      send(data) {
        if (this.readyState !== 'open') throw new DOMException('RTCDataChannel.readyState is not \'open\'', 'InvalidStateError');
        var label = this.label;
        if (typeof data === 'string') {
          this._flushBin();
          this._queue(data.length, function () { return T.core.invoke('native_dc_send', { ch: label, text: data }); });
          return;
        }
        var buf = null;
        if (data instanceof ArrayBuffer) buf = data;
        else if (ArrayBuffer.isView(data)) buf = data.buffer.slice(data.byteOffset, data.byteOffset + data.byteLength);
        if (!buf) throw new TypeError('NativeDataChannel 只支持字符串和 ArrayBuffer');
        this._bin.push(buf);
        this._binBytes += buf.byteLength;
        this._noteHigh();
        if (this._binBytes >= CHUNK_FLUSH) this._flushBin();
        else if (!this._binTimer) {
          var ch = this;
          this._binTimer = setTimeout(function () { ch._binTimer = 0; ch._flushBin(); }, 0);
        }
      }
      close() { this._closed(); }
      /**
       * 缓冲超过阈值后记下高水位并开轮询，保证之后即使没有新的发送完成回调，
       * 也能发现缓冲降下来并发 bufferedamountlow（否则 waitBufferedLow 会一直等不到）
       */
      _noteHigh() {
        if (this.bufferedAmount > this.bufferedAmountLowThreshold) {
          this._wasHigh = true;
          this._startLowPoll();
        }
      }
      _startLowPoll() {
        var ch = this;
        if (ch._lowTimer || ch.readyState !== 'open') return;
        ch._lowFails = 0;
        ch._lowTimer = setInterval(function () {
          if (ch.readyState !== 'open') { clearInterval(ch._lowTimer); ch._lowTimer = 0; return; }
          T.core.invoke('native_dc_buffered', { ch: ch.label }).then(function (n) {
            ch._lowFails = 0;
            ch._rust = n;
            ch._checkLow();
          }).catch(function () {
            // 原生会话已销毁时 native_dc_buffered 会持续失败：主动关闭通道，让 waitBufferedLow 等等待醒来
            if (++ch._lowFails >= 5) ch._closed();
          });
        }, 30);
      }
      /** 缓冲降到阈值以下时发 bufferedamountlow（Rust 侧的缓冲靠轮询更新） */
      _checkLow() {
        var ch = this;
        if (ch.bufferedAmount <= ch.bufferedAmountLowThreshold) {
          clearInterval(ch._lowTimer);
          ch._lowTimer = 0;
          if (ch._wasHigh) {
            ch._wasHigh = false;
            fireHandler(ch, 'bufferedamountlow', new Event('bufferedamountlow'));
          }
          return;
        }
        ch._wasHigh = true;
        ch._startLowPoll();
      }
    }

    class NativePeer extends EventTarget {
      constructor() {
        super();
        var self = this;
        current = this;
        this.connectionState = 'new';
        this.iceConnectionState = 'new';
        this.iceGatheringState = 'complete';
        this.signalingState = 'stable';
        this.localDescription = null;
        this.remoteDescription = null;
        this.onconnectionstatechange = this.oniceconnectionstatechange = this.onicegatheringstatechange = null;
        this.onicecandidate = this.onicecandidateerror = this.ondatachannel = this.ontrack = null;
        this._channels = {};
        this._closedFlag = false;
        this._attached = false;
        this._early = [];
        this._size = null;
        this._stats = null;
        this._video = document.getElementById('video');
        this._layoutKey = '';
        var ready = EVENTS.map(function (ev) {
          return new Promise(function (resolve) {
            self._unsubs = self._unsubs || [];
            self._unsubs.push(subscribe(ev, function (d) { self._live(ev, d); }, resolve));
          });
        });
        Promise.all(ready).then(function () { return call('native_attach'); }).then(function (queued) {
          if (self._closedFlag) return;
          (queued || []).forEach(function (q) { self._handle(q.e, q.d); });
          self._attached = true;
          var early = self._early;
          self._early = [];
          early.forEach(function (x) { self._handle(x[0], x[1]); });
        }).catch(function (e) {
          console.error('[native] 接入原生会话失败', e && e.message ? e.message : e);
          // 原生会话已不存在：转入 closed，让页面结束会话并清掉定时器 / 挂起的传输等待
          if (self._closedFlag) return;
          self.connectionState = 'closed';
          self.iceConnectionState = 'closed';
          fireHandler(self, 'connectionstatechange', new Event('connectionstatechange'));
        });
        this._startLayout();
      }
      _live(ev, d) {
        if (this._closedFlag) return;
        if (!this._attached) { this._early.push([ev, d]); return; }
        this._handle(ev, d);
      }
      _handle(ev, d) {
        if (this._closedFlag) return;
        var self = this;
        d = d || {};
        if (ev === 'native:state') {
          this.connectionState = String(d.connectionState || this.connectionState);
          fireHandler(this, 'connectionstatechange', new Event('connectionstatechange'));
        } else if (ev === 'native:ice') {
          this.iceConnectionState = String(d.iceConnectionState || this.iceConnectionState);
          fireHandler(this, 'iceconnectionstatechange', new Event('iceconnectionstatechange'));
        } else if (ev === 'native:dc-open') {
          if (this._channels[d.label]) return;
          var ch = new NativeDataChannel(this, d);
          this._channels[ch.label] = ch;
          var e = new Event('datachannel');
          e.channel = ch;
          fireHandler(this, 'datachannel', e);
          setTimeout(function () { if (!self._closedFlag) ch._open(); }, 0);
        } else if (ev === 'native:dc-msg') {
          var c = this._channels[d.label];
          if (c) c._message(d);
        } else if (ev === 'native:dc-close') {
          var c2 = this._channels[d.label];
          if (c2) { delete this._channels[d.label]; c2._closed(); }
        } else if (ev === 'native:video') {
          this._setVideoSize(d.width | 0, d.height | 0);
        } else if (ev === 'native:net-changed') {
          // 本机换了网络：原生侧已请被控端重新协商，页面据此显示「本机网络已切换，正在重新连接…」
          window.dispatchEvent(new CustomEvent('ppdesk-net-changed', { detail: d }));
        }
      }
      _setVideoSize(w, h) {
        var v = this._video;
        if (!v || !w || !h) return;
        var first = !this._size;
        this._size = { w: w, h: h };
        if (first) {
          var self = this;
          Object.defineProperty(v, 'videoWidth', { configurable: true, get: function () { return self._size ? self._size.w : 0; } });
          Object.defineProperty(v, 'videoHeight', { configurable: true, get: function () { return self._size ? self._size.h : 0; } });
          Object.defineProperty(v, 'getVideoPlaybackQuality', {
            configurable: true,
            value: function () {
              var s = self._stats || {};
              return { totalVideoFrames: s.framesDecoded || 0, droppedVideoFrames: s.framesDropped || 0, corruptedVideoFrames: 0, creationTime: performance.now() };
            },
          });
          ['loadedmetadata', 'loadeddata', 'playing'].forEach(function (n) { v.dispatchEvent(new Event(n)); });
        }
        v.dispatchEvent(new Event('resize'));
        this._scheduleLayout();
      }
      _restoreVideo() {
        var v = this._video;
        if (!v) return;
        delete v.videoWidth;
        delete v.videoHeight;
        delete v.getVideoPlaybackQuality;
      }
      // ---- 布局：#video 的位置交给 Rust（画面按 object-fit: contain 画在这个框里） ----
      _startLayout() {
        var self = this;
        var v = this._video;
        if (!v) return;
        this._ro = new ResizeObserver(function () { self._scheduleLayout(); });
        this._ro.observe(v);
        this._ro.observe(document.documentElement);
        this._mo = new MutationObserver(function () { self._scheduleLayout(); });
        this._mo.observe(document.body, { attributes: true, attributeFilter: ['class'] });
        var stage = document.getElementById('stage');
        if (stage) this._mo.observe(stage, { attributes: true, attributeFilter: ['class', 'style'] });
        this._mo.observe(v, { attributes: true, attributeFilter: ['style', 'class'] });
        this._onScroll = function () { self._scheduleLayout(); };
        document.addEventListener('scroll', this._onScroll, true);
        window.addEventListener('resize', this._onScroll);
        this._layoutTimer = setInterval(function () { self._sendLayout(); }, 500);
        this._scheduleLayout();
      }
      _scheduleLayout() {
        var self = this;
        if (this._raf || this._closedFlag) return;
        this._raf = requestAnimationFrame(function () { self._raf = 0; self._sendLayout(); });
        // 窗口在后台时 rAF 不跑：兜底
        setTimeout(function () { if (self._raf) { cancelAnimationFrame(self._raf); self._raf = 0; self._sendLayout(); } }, 100);
      }
      _sendLayout() {
        if (this._closedFlag || !this._video) return;
        var r = this._video.getBoundingClientRect();
        var stage = document.getElementById('stage');
        var l = {
          x: r.left, y: r.top, w: r.width, h: r.height,
          vw: window.innerWidth, vh: window.innerHeight, dpr: window.devicePixelRatio || 1,
          visible: document.body.classList.contains('state-streaming') && !!this._size,
          original: !!(stage && stage.classList.contains('original')),
        };
        var key = JSON.stringify(l);
        if (key === this._layoutKey) return;
        this._layoutKey = key;
        T.core.invoke('native_layout', { v: l }).catch(function () { /* 会话已结束 */ });
      }
      _stopLayout() {
        if (this._ro) this._ro.disconnect();
        if (this._mo) this._mo.disconnect();
        if (this._onScroll) {
          document.removeEventListener('scroll', this._onScroll, true);
          window.removeEventListener('resize', this._onScroll);
        }
        clearInterval(this._layoutTimer);
        if (this._raf) cancelAnimationFrame(this._raf);
      }
      // ---- RTCPeerConnection 接口（SDP 和 ICE 由 Rust 处理，这里都是空操作） ----
      setRemoteDescription(d) { this.remoteDescription = { type: (d && d.type) || 'offer', sdp: '' }; return Promise.resolve(); }
      createAnswer() { return Promise.resolve({ type: 'answer', sdp: '' }); }
      setLocalDescription() { this.localDescription = { type: 'answer', sdp: '' }; return Promise.resolve(); }
      addIceCandidate() { return Promise.resolve(); }
      getReceivers() { return []; }
      getSenders() { return []; }
      getTransceivers() { return []; }
      getStats() {
        var self = this;
        return call('native_stats').then(function (list) {
          var m = new Map();
          (list || []).forEach(function (s) {
            if (s && s.id) m.set(s.id, s);
            if (s && s.type === 'inbound-rtp') self._stats = s;
          });
          return m;
        });
      }
      close() {
        if (this._closedFlag) return;
        this._closedFlag = true;
        this.connectionState = 'closed';
        this.iceConnectionState = 'closed';
        (this._unsubs || []).forEach(function (u) { try { u(); } catch (e) { /* ignore */ } });
        this._stopLayout();
        var chs = this._channels;
        this._channels = {};
        Object.keys(chs).forEach(function (k) { chs[k]._closed(); });
        this._restoreVideo();
        if (current === this) current = null;
        fire('native_close');
      }
    }

    return {
      /** 收到 offer 时选择模式：native=true 用垫片，否则恢复浏览器实现 */
      select: function (on) {
        mode = !!on;
        if (OrigPC) window.RTCPeerConnection = mode ? NativePeer : OrigPC;
        document.documentElement.classList.toggle('ppdesk-native', mode);
        console.log('[native] 控制端画面：' + (mode ? '原生（Rust 收流 + ' + (platform === 'win' ? 'D3D11' : 'Metal') + '）' : 'WebView 播放'));
      },
      active: function () { return mode; },
    };
  }
