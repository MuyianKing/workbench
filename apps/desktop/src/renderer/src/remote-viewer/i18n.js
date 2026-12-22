/*
 * 界面多语言（简体中文 / English）。普通脚本，挂 window.I18N；在页面脚本之前、locales/en.js 之后加载。
 *
 * - 以中文原文为 key：t('本设备')、t('共 {n} 台', { n: 3 })。中文不需要词典，原样返回；
 *   英文查 window.__PPDESK_LOCALES__.en，查不到回落中文（console.warn 一次）。
 * - 英文复数：词条值写成 { one, other }，按 params.n 选。
 * - 同一中文在不同地方要不同英文时用 tc('语境', '原文')，词典 key 写成「语境::原文」。
 * - 语言来源：Rust 版注入的 window.__PPDESK_BOOT__.lang（已解析成 zh-CN / en）；
 *   Electron 版没有这个字段，一律中文。浏览器预览可用 ?lang=en。
 * - 页面里写死在 HTML 的文字：加载时 applyDom(document.body) 记下原文并翻译（文本节点、title、placeholder、aria-label），
 *   切换语言时按记下的原文重新翻译；动态生成的内容由页面脚本用 t() 重新渲染。
 */
(function () {
  'use strict';
  var LOCALES = window.__PPDESK_LOCALES__ || {};
  var boot = window.__PPDESK_BOOT__ || {};
  var CJK = /[㐀-鿿]/;
  var ATTRS = ['title', 'placeholder', 'aria-label'];

  function norm(l) { return /^en/i.test(String(l || '')) ? 'en' : 'zh-CN'; }
  function previewLang() {
    if (boot.kind) return '';
    try { return new URLSearchParams(location.search).get('lang') || ''; } catch (e) { return ''; }
  }

  var lang = norm(boot.lang || previewLang());
  var listeners = [];
  var warned = Object.create(null);
  /** applyDom 记下的原文：文本节点 → 原文；元素 → { 属性名: 原文 } */
  var textOrig = new Map();
  var attrOrig = new Map();

  function fill(s, p) {
    if (!p) return s;
    return s.replace(/\{(\w+)\}/g, function (m, k) { return p[k] !== undefined && p[k] !== null ? String(p[k]) : m; });
  }

  function lookup(key, fallback, p) {
    if (lang !== 'en') return fill(fallback, p);
    var dict = LOCALES.en || {};
    var v = dict[key];
    if (v === undefined) {
      if (!warned[key]) { warned[key] = true; console.warn('[i18n] 缺少英文：' + key); }
      return fill(fallback, p);
    }
    if (typeof v === 'object') {
      var n = p && typeof p.n === 'number' ? p.n : 0;
      v = (n === 1 ? v.one : v.other) || v.other || v.one || fallback;
    }
    return fill(v, p);
  }

  /** 翻译：key 就是中文原文 */
  function t(text, params) { return lookup(text, text, params); }
  /** 带语境的翻译：词典 key 为「语境::原文」，中文仍显示原文 */
  function tc(ctx, text, params) { return lookup(ctx + '::' + text, text, params); }

  function trimmedKey(s) {
    var m = /^(\s*)([\s\S]*?)(\s*)$/.exec(s);
    return m;
  }

  function translateText(node) {
    var orig = textOrig.get(node);
    var m = trimmedKey(orig);
    if (!m[2]) return;
    node.nodeValue = m[1] + t(m[2]) + m[3];
  }

  function translateAttrs(el) {
    var o = attrOrig.get(el);
    for (var a in o) el.setAttribute(a, t(o[a]));
  }

  /** 翻译 root 下写死在 HTML 里的中文（第一次调用时记下原文） */
  function applyDom(root) {
    if (!root) return;
    var w = document.createTreeWalker(root, NodeFilter.SHOW_TEXT, {
      acceptNode: function (n) {
        var p = n.parentNode;
        if (p && (p.nodeName === 'SCRIPT' || p.nodeName === 'STYLE')) return NodeFilter.FILTER_REJECT;
        return CJK.test(n.nodeValue) || textOrig.has(n) ? NodeFilter.FILTER_ACCEPT : NodeFilter.FILTER_SKIP;
      }
    });
    var n;
    while ((n = w.nextNode())) {
      if (!textOrig.has(n)) textOrig.set(n, n.nodeValue);
      translateText(n);
    }
    var els = root.querySelectorAll ? root.querySelectorAll('[title],[placeholder],[aria-label]') : [];
    for (var i = 0; i < els.length; i++) {
      var el = els[i];
      var o = attrOrig.get(el);
      if (!o) {
        o = {};
        for (var j = 0; j < ATTRS.length; j++) {
          var v = el.getAttribute(ATTRS[j]);
          if (v && CJK.test(v)) o[ATTRS[j]] = v;
        }
        attrOrig.set(el, o);
      }
      translateAttrs(el);
    }
  }

  /** 切换语言：重新翻译记下原文的静态文字，再通知页面重新渲染动态内容 */
  function setLang(l) {
    var next = norm(l);
    if (next === lang) return false;
    lang = next;
    document.documentElement.lang = lang;
    textOrig.forEach(function (_v, node) { if (node.isConnected) translateText(node); else textOrig.delete(node); });
    attrOrig.forEach(function (_v, el) { if (el.isConnected) translateAttrs(el); else attrOrig.delete(el); });
    for (var i = 0; i < listeners.length; i++) {
      try { listeners[i](lang); } catch (e) { console.error('[i18n] 切换语言回调出错', e); }
    }
    return true;
  }

  function onChange(cb) { if (typeof cb === 'function') listeners.push(cb); }
  /** 英文词典里有没有这个 key（例如对端发来的提示代码 peer::xxx） */
  function has(key) { return Object.prototype.hasOwnProperty.call(LOCALES.en || {}, key); }

  document.documentElement.lang = lang;
  if (document.body) applyDom(document.body);

  window.I18N = Object.freeze({
    t: t,
    tc: tc,
    applyDom: applyDom,
    setLang: setLang,
    onChange: onChange,
    has: has,
    get lang() { return lang; },
    get isEn() { return lang === 'en'; }
  });
})();
