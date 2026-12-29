/* Chalk native bridge for Tauri 2 (macOS + iPhone).
 *
 * The UI is the same single-page client the web app uses. This file only teaches it to
 * speak to the native core: every /api request goes through Rust (bearer session, no
 * CORS, streaming over an IPC channel), sign-in uses Vortice + the chalkmac:// / chalk://
 * callback, and the few platform extras (share sheet, APNs, Build Pro helper, Call Chalk)
 * are wired up here. No framework, no build step, no extra RAM. */
(() => {
  'use strict';
  const T = window.__TAURI__;
  const invoke = T && T.core && T.core.invoke;
  if (!invoke) return;
  const Channel = T.core.Channel;
  const listen = T.event && T.event.listen;
  const emit = T.event && T.event.emit;
  const emitTo = T.event && T.event.emitTo;
  const nativeFetch = window.fetch.bind(window);

  const N = {
    info: null,
    ready: null,
    platform: 'mac',
    pushRequested: false,
    authBusy: false,
  };
  window.__CHALK_NATIVE__ = N;

  // ───────────────────────── base64 + fetch shim ─────────────────────────
  function b64Encode(bytes) {
    let s = '';
    const chunk = 0x8000;
    for (let i = 0; i < bytes.length; i += chunk) {
      s += String.fromCharCode.apply(null, bytes.subarray(i, i + chunk));
    }
    return btoa(s);
  }
  function b64Decode(str) {
    const bin = atob(str);
    const len = bin.length;
    const out = new Uint8Array(len);
    for (let i = 0; i < len; i++) out[i] = bin.charCodeAt(i);
    return out;
  }
  function humanError(e) {
    if (!e) return 'Something went wrong.';
    if (typeof e === 'string') return e;
    return e.message || 'Something went wrong.';
  }

  const encoder = new TextEncoder();

  async function streamFetch(path, headers, signal) {
    const channel = new Channel();
    const meta = await invoke('stream_open', { path, headers, onLine: channel });
    if (meta.status < 200 || meta.status >= 300) {
      return new Response(meta.bodyText || '', {
        status: meta.status,
        headers: { 'Content-Type': meta.contentType || 'application/json' },
      });
    }
    let ctrlRef = null;
    const stream = new ReadableStream({
      start(ctrl) {
        ctrlRef = ctrl;
        channel.onmessage = (line) => {
          if (line === '\0end') {
            try { ctrl.close(); } catch { /* already closed */ }
            return;
          }
          if (typeof line === 'string' && line.startsWith('\0error:')) {
            try { ctrl.error(new Error(line.slice(7))); } catch { /* ignore */ }
            return;
          }
          try { ctrl.enqueue(encoder.encode(line + '\n')); } catch { /* closed */ }
        };
      },
      cancel() {
        invoke('stream_close', { id: meta.id }).catch(() => {});
      },
    });
    const abort = () => {
      invoke('stream_close', { id: meta.id }).catch(() => {});
      try { ctrlRef?.error(new DOMException('Aborted', 'AbortError')); } catch { /* ignore */ }
    };
    if (signal) {
      if (signal.aborted) {
        abort();
        throw new DOMException('Aborted', 'AbortError');
      }
      signal.addEventListener('abort', abort, { once: true });
    }
    return new Response(stream, {
      status: meta.status,
      headers: { 'Content-Type': meta.contentType || 'application/x-ndjson' },
    });
  }

  window.fetch = async function chalkFetch(input, init = {}) {
    const raw = typeof input === 'string' ? input : (input && input.url) || '';
    let url;
    try { url = new URL(raw, location.href); } catch { return nativeFetch(input, init); }
    const isApi = url.pathname.startsWith('/api/') && (
      url.origin === location.origin
      || (N.info && url.origin === N.info.server)
      || url.hostname === 'chalk.vortice.app'
    );
    if (!isApi) return nativeFetch(input, init);

    const path = url.pathname + url.search;
    const method = String(init.method || (input && input.method) || 'GET').toUpperCase();
    const headerMap = {};
    try {
      new Headers(init.headers || (input && input.headers) || {}).forEach((value, key) => {
        headerMap[key] = value;
      });
    } catch { /* ignore malformed headers */ }
    if (!headerMap['X-Chalk-TZ-Offset'] && !headerMap['x-chalk-tz-offset']) {
      try { headerMap['X-Chalk-TZ-Offset'] = String(-new Date().getTimezoneOffset()); } catch { /* ignore */ }
    }

    if (method === 'GET' && (path.startsWith('/api/chat/turn/') || /^\/api\/buildpro\/tasks\/[^/]+\/events/.test(path))) {
      try {
        return await streamFetch(path, headerMap, init.signal);
      } catch (e) {
        if (e && e.name === 'AbortError') throw e;
        throw new Error(humanError(e));
      }
    }

    let bodyText;
    let bodyB64;
    let body = init.body;
    if (body !== undefined && body !== null) {
      try {
        if (typeof body === 'string') bodyText = body;
        else if (typeof URLSearchParams !== 'undefined' && body instanceof URLSearchParams) bodyText = body.toString();
        else if (typeof Blob !== 'undefined' && body instanceof Blob) bodyB64 = b64Encode(new Uint8Array(await body.arrayBuffer()));
        else if (body instanceof ArrayBuffer) bodyB64 = b64Encode(new Uint8Array(body));
        else if (ArrayBuffer.isView(body)) bodyB64 = b64Encode(new Uint8Array(body.buffer, body.byteOffset, body.byteLength));
        else bodyText = String(body);
      } catch (e) {
        throw new Error(humanError(e));
      }
    }

    let res;
    try {
      res = await invoke('api_request', {
        req: { method, path, headers: headerMap, bodyText, bodyB64 },
      });
    } catch (e) {
      throw new Error(humanError(e));
    }
    let payload;
    if (res.status === 204 || res.status === 205 || res.status === 304) payload = null;
    else if (res.bodyB64 != null) payload = b64Decode(res.bodyB64);
    else payload = res.bodyText == null ? '' : res.bodyText;
    return new Response(payload, {
      status: res.status,
      headers: { 'Content-Type': res.contentType || 'application/json' },
    });
  };

  // ───────────────────────── small toast for native-only messages ─────────────────────────
  function toast(message, kind = 'info', ms = 3600) {
    if (window.ChalkShell && typeof window.ChalkShell.toast === 'function') {
      window.ChalkShell.toast(message, kind, ms);
      return;
    }
    const root = document.getElementById('toasts');
    if (!root) return;
    const node = document.createElement('div');
    node.className = `toast ${kind === 'error' ? 'error' : kind === 'success' ? 'success' : ''}`;
    node.textContent = message;
    root.appendChild(node);
    try { if (root.showPopover && !root.matches(':popover-open')) root.showPopover(); } catch { /* ignore */ }
    setTimeout(() => {
      node.style.opacity = '0';
      node.style.transition = 'opacity .25s';
      setTimeout(() => {
        node.remove();
        if (!root.children.length) {
          try { if (root.hidePopover && root.matches(':popover-open')) root.hidePopover(); } catch { /* ignore */ }
        }
      }, 260);
    }, ms);
  }

  // WKWebView has no built-in window.confirm panel, so the shared UI uses this small dialog.
  function uiConfirm(message, { confirmLabel = 'Confirm', cancelLabel = 'Cancel', danger = false } = {}) {
    return new Promise((resolve) => {
      const dlg = document.createElement('dialog');
      dlg.className = 'taui-confirm';
      dlg.setAttribute('aria-label', 'Confirm');
      const form = document.createElement('form');
      form.method = 'dialog';
      form.className = 'taui-confirm-inner';
      const msg = document.createElement('p');
      msg.className = 'taui-confirm-msg';
      msg.textContent = String(message || '');
      const actions = document.createElement('div');
      actions.className = 'taui-confirm-actions';
      const cancel = document.createElement('button');
      cancel.type = 'submit';
      cancel.value = 'cancel';
      cancel.className = 'btn ghost';
      cancel.textContent = cancelLabel;
      const ok = document.createElement('button');
      ok.type = 'submit';
      ok.value = 'ok';
      ok.className = `btn ${danger ? 'danger' : 'primary'}`;
      ok.textContent = confirmLabel;
      actions.append(cancel, ok);
      form.append(msg, actions);
      dlg.append(form);
      dlg.addEventListener('click', (event) => { if (event.target === dlg) dlg.close('cancel'); });
      dlg.addEventListener('close', () => {
        const accepted = dlg.returnValue === 'ok';
        dlg.remove();
        resolve(accepted);
      });
      document.body.appendChild(dlg);
      try { dlg.showModal(); } catch { dlg.setAttribute('open', ''); }
      setTimeout(() => { try { (danger ? cancel : ok).focus(); } catch { /* ignore */ } }, 0);
    });
  }
  window.uiConfirm = uiConfirm;

  // ───────────────────────── external links, exports, lightbox ─────────────────────────
  function filenameFor(path) {
    if (path.startsWith('/api/calendar/export.ics')) return 'chalk-calendar.ics';
    if (path === '/api/export' || path.startsWith('/api/export?')) return 'chalk-export.json';
    const last = path.split('?')[0].split('/').filter(Boolean).pop() || 'chalk-export';
    try { return decodeURIComponent(last); } catch { return last; }
  }

  async function saveExport(path) {
    try {
      const res = await invoke('save_export', { path, filename: filenameFor(path) });
      toast(res.shared ? `Prepared ${res.name}` : `Saved to Downloads/${res.name}`, 'success');
    } catch (e) {
      toast(humanError(e), 'error');
    }
  }

  function showLightbox(src) {
    if (!/^data:image\//.test(src) && !/^https?:\/\//.test(src)) return;
    const old = document.querySelector('.chalk-lightbox');
    if (old) old.remove();
    const box = document.createElement('div');
    box.className = 'chalk-lightbox';
    box.innerHTML = '<img alt="">';
    box.querySelector('img').src = src;
    box.addEventListener('click', () => box.remove());
    document.body.appendChild(box);
  }

  window.open = function chalkOpen(url) {
    const value = String(url || '');
    if (value.startsWith('data:image/')) { showLightbox(value); return null; }
    if (/^https?:\/\//i.test(value)) {
      invoke('open_external', { url: value }).catch(() => {});
      return null;
    }
    if (value && value !== 'about:blank') window.location.href = value;
    return null;
  };

  document.addEventListener('click', (event) => {
    const target = event.target instanceof Element ? event.target : null;
    if (!target) return;
    const anchor = target.closest('a[href]');
    if (!anchor) return;
    const href = anchor.getAttribute('href') || '';
    if (href.startsWith('/api/')) {
      event.preventDefault();
      saveExport(href);
      return;
    }
    if (/^https?:\/\//i.test(href)) {
      event.preventDefault();
      invoke('open_external', { url: href }).catch(() => {});
    }
  }, true);

  // ───────────────────────── auth ─────────────────────────
  function handleAuthResult(result, cold) {
    if (!result) return;
    if (result.ok) {
      window.__CHALK_AUTH_BUSY__ = false;
      window.__CHALK_AUTH_NOTICE__ = '';
      if (!cold) location.reload();
      return;
    }
    const message = result.error || 'Sign-in was cancelled.';
    window.__CHALK_AUTH_BUSY__ = false;
    if (cold) {
      window.__CHALK_AUTH_NOTICE__ = message;
    } else {
      window.dispatchEvent(new CustomEvent('chalk-auth-error', { detail: message }));
    }
  }

  N.signIn = async () => {
    try {
      await invoke('auth_start');
    } catch (e) {
      throw new Error(humanError(e));
    }
  };
  N.clearSession = async () => {
    try { await invoke('clear_session'); } catch { /* ignore */ }
  };
  N.openExternal = (url) => invoke('open_external', { url }).catch(() => {});
  N.requestPush = () => invoke('push_request').catch(() => {});
  N.info = null;

  // ───────────────────────── push ─────────────────────────
  async function registerPush(token) {
    if (!token || !token.trim()) return;
    try {
      const info = N.info || {};
      const res = await window.fetch('/api/push/register', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({
          token: token.trim(),
          environment: info.debug ? 'sandbox' : 'production',
          bundleId: 'app.chalk.ios',
          deviceName: info.deviceName || 'iPhone',
        }),
      });
      if (res.ok) {
        window.dispatchEvent(new CustomEvent('chalk-push-updated'));
      }
      try { await invoke('push_forget'); } catch { /* ignore */ }
    } catch { /* keep going; next launch tries again */ }
  }

  async function maybeRequestPush() {
    if (!N.info || N.info.platform !== 'ios' || N.info.skipNotifications || N.pushRequested) return;
    const app = document.getElementById('app');
    if (!app || app.hidden) return;
    N.pushRequested = true;
    try { await invoke('push_request'); } catch { /* ignore */ }
  }

  // ───────────────────────── local helper (Mac) ─────────────────────────
  N.localAgent = {
    status: () => invoke('local_agent_status'),
    install: () => invoke('local_agent_install'),
    pickFolder: () => invoke('local_agent_pick_folder'),
    pair: (code, server) => invoke('local_agent_pair', { code, server: server || '' }),
    addFolder: (path) => invoke('local_agent_add_folder', { path }),
    installService: () => invoke('local_agent_install_service'),
    restartService: () => invoke('local_agent_restart_service'),
    refreshIfNeeded: () => invoke('local_agent_refresh_if_needed'),
    installDevTools: () => invoke('local_agent_install_dev_tools'),
  };

  // ───────────────────────── the model on this Mac (offline.rs) ─────────────────────────
  const plain = (promise) => promise.catch((e) => { throw new Error(humanError(e)); });
  let chatId = 0;
  N.offline = {
    status: (scan) => plain(invoke('offline_status', { scan: !!scan })),
    select: (path) => plain(invoke('offline_select', { path })),
    pick: () => plain(invoke('offline_pick')),
    start: () => plain(invoke('offline_start')),
    stop: () => plain(invoke('offline_stop')),
    /** Resolves when the answer is complete; rejects with AbortError when stopped. */
    async chat(messages, { onText, signal } = {}) {
      const id = `chat_${chatId += 1}`;
      const onEvent = new Channel();
      onEvent.onmessage = (ev) => { if (ev && ev.text && !signal?.aborted) onText?.(ev.text); };
      const cancel = () => { invoke('offline_cancel', { id }).catch(() => {}); };
      signal?.addEventListener('abort', cancel, { once: true });
      try { await plain(invoke('offline_chat', { id, messages, onEvent })); } finally { signal?.removeEventListener('abort', cancel); }
      if (signal?.aborted) throw new DOMException('Stopped', 'AbortError');
    },
  };

  // ───────────────────────── Call Chalk ─────────────────────────
  const ICON_MIC = '<svg viewBox="0 0 24 24" width="21" height="21" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect x="9" y="3" width="6" height="11" rx="3"/><path d="M5 11a7 7 0 0 0 14 0M12 18v3M8.5 21h7"/></svg>';
  const ICON_MIC_OFF = '<svg viewBox="0 0 24 24" width="21" height="21" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M9 9v2a3 3 0 0 0 5.1 2.1M15 10V6a3 3 0 0 0-5.7-1.3"/><path d="M5 11a7 7 0 0 0 11.5 5.3M19 11a7 7 0 0 1-.4 2.3M12 18v3M8.5 21h7M4 4l16 16"/></svg>';
  const ICON_PHONE_DOWN = '<svg viewBox="0 0 24 24" width="27" height="27" fill="currentColor" aria-hidden="true"><path d="M12 9.5c-2.6 0-5 .7-7 1.9-.9.6-1.3 1.6-1 2.7l.5 1.8c.3 1.1 1.4 1.8 2.5 1.6l2.6-.5c.9-.2 1.6-.9 1.7-1.8l.2-1.6c.2-.1.4 0 .5 0l.1 1.6c.1.9.8 1.6 1.7 1.8l2.6.5c1.1.2 2.2-.5 2.5-1.6l.5-1.8c.3-1.1-.1-2.1-1-2.7-2-1.2-4.4-1.9-7-1.9z"/></svg>';
  const ICON_SPEAKER = '<svg viewBox="0 0 24 24" width="21" height="21" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M11 5 6.5 9H3v6h3.5L11 19z"/><path d="M15.5 9.5a4 4 0 0 1 0 5M18 7a7.5 7.5 0 0 1 0 10"/></svg>';
  const ICON_SPEAKER_OFF = '<svg viewBox="0 0 24 24" width="21" height="21" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M11 5 6.5 9H3v6h3.5L11 19z"/><path d="m16 9.5 5 5M21 9.5l-5 5"/></svg>';

  class SpeechChunker {
    constructor() { this.buffer = ''; }
    reset() { this.buffer = ''; }
    push(text) {
      this.buffer += text;
      const out = [];
      for (;;) {
        const cut = this.nextCut();
        if (cut < 0) break;
        const head = this.buffer.slice(0, cut);
        this.buffer = this.buffer.slice(cut);
        const clean = spokenText(head);
        if (clean) out.push(clean);
      }
      return out;
    }
    flush() {
      const clean = spokenText(this.buffer);
      this.buffer = '';
      return clean || null;
    }
    nextCut() {
      const b = this.buffer;
      let count = 0;
      let lastSoft = -1;
      for (let i = 0; i < b.length; i++) {
        const ch = b[i];
        const next = i + 1;
        count += 1;
        if (ch === '\n' && count > 1) return next;
        if ('.!?…'.includes(ch) && count >= 14 && next < b.length && (/\s/.test(b[next]) || b[next] === '"' || b[next] === '”')) return next;
        if (',;:'.includes(ch) && count >= 90 && next < b.length) lastSoft = next;
      }
      if (count > 230 && lastSoft >= 0) return lastSoft;
      return -1;
    }
  }

  function spokenText(raw) {
    let s = String(raw || '');
    s = s.replace(/<ui[\s\S]*?(<\/ui>|$)/g, ' ');
    s = s.replace(/\[([^\]]+)\]\([^)]*\)/g, '$1');
    s = s.replace(/https?:\/\/\S+/g, ' ');
    s = s.replace(/^\s{0,3}(#{1,6}|>|[-*•])\s+/gm, '');
    s = s.replace(/[*_`#~|]/g, '');
    try { s = s.replace(/\p{Extended_Pictographic}\uFE0F?/gu, ''); } catch { /* older JS engine */ }
    s = s.replace(/\s+/g, ' ').trim();
    return s;
  }

  function looksLikeEcho(heard, spoken) {
    const words = (text) => String(text || '').toLowerCase().split(/[^a-z0-9]+/i).filter(Boolean);
    const h = words(heard);
    if (!h.length) return true;
    const known = new Set(words(spoken));
    const hits = h.filter((word) => known.has(word)).length;
    return hits / h.length >= 0.8;
  }

  function callClock(seconds) {
    return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, '0')}`;
  }

  const C = {
    active: false, phase: 'connecting', seconds: 0, thread: 'general', title: 'Chalk',
    caption: '', reply: '', muted: false, speakerOn: true, notice: '', level: 0,
    recognition: null, wantRecognition: false, restartTimer: null, endpointTimer: null,
    clockTimer: null, fillerTimer: null, chunker: new SpeechChunker(),
    accepting: false, turnDone: false, queued: 0, spokeReply: false, fillerQueued: false,
    recentSpoken: '', root: null, els: null, voices: [], fallback: false, recognitionFailures: 0,
    open: false, starting: false,
    // On-device voice (Whisper hears, Kokoro speaks) on Apple-silicon Macs; see voice/ in src-tauri.
    native: false, callId: 0, prepPct: null, wantListen: false, sentListen: false, listenPump: null,
    speakEpoch: 0, synthChain: Promise.resolve(), playChain: Promise.resolve(), sources: new Set(),
    audioCtx: null, gain: null,
  };

  let voiceSupport = null;
  function voiceSupported() {
    if (!voiceSupport) {
      voiceSupport = (N.platform === 'mac' && invoke)
        ? Promise.resolve(invoke('voice_available')).then((ok) => !!ok, () => false)
        : Promise.resolve(false);
    }
    return voiceSupport;
  }

  /** Creates (and wakes) the call's AudioContext; call it inside the click that starts a call. */
  function callAudio() {
    if (!C.audioCtx) {
      const AC = window.AudioContext || window.webkitAudioContext;
      if (!AC) return null;
      try {
        C.audioCtx = new AC();
        C.gain = C.audioCtx.createGain();
        C.gain.connect(C.audioCtx.destination);
      } catch { C.audioCtx = null; return null; }
    }
    if (C.audioCtx.state === 'suspended') C.audioCtx.resume().catch(() => {});
    return C.audioCtx;
  }

  function callApplyVolume() {
    if (C.gain) C.gain.gain.value = C.speakerOn ? 1 : 0.35;
  }

  /** Asks Rust to hear or stop hearing. Requests go one at a time and only the latest wish
   * is sent, so a quick pause-then-resume can never land out of order. */
  function voiceListen(on) {
    C.wantListen = !!on;
    if (C.listenPump) return C.listenPump;
    C.listenPump = (async () => {
      while (C.sentListen !== C.wantListen) {
        const target = C.wantListen;
        try {
          await invoke('voice_listen', { on: target });
        } catch (e) {
          if (target && C.active && C.native) {
            C.wantListen = false;
            callFallback(`${humanError(e)} — type what you would say below, and Chalk will still answer out loud.`);
          }
        }
        C.sentListen = target;
      }
      C.listenPump = null;
    })();
    return C.listenPump;
  }

  /** Plays a WAV from Kokoro; resolves when it ends or is cut off. */
  async function callPlayWav(bytes, epoch) {
    const ctx = callAudio();
    if (!ctx) return;
    const buffer = bytes instanceof ArrayBuffer ? bytes : new Uint8Array(bytes).buffer;
    let audio;
    try { audio = await ctx.decodeAudioData(buffer); } catch (e) { console.warn('[call] could not decode speech', e); return; }
    if (epoch !== C.speakEpoch || !C.active) return;
    if (ctx.state === 'suspended') { try { await ctx.resume(); } catch { /* ignore */ } }
    callApplyVolume();
    await new Promise((resolve) => {
      const src = ctx.createBufferSource();
      src.buffer = audio;
      src.connect(C.gain);
      let guard = null;
      const done = () => { clearTimeout(guard); C.sources.delete(src); resolve(); };
      src.onended = done;
      src._done = done;
      C.sources.add(src);
      guard = setTimeout(done, audio.duration * 1000 + 1500);
      src.start();
    });
  }

  /** The WebView's own voice, for a sentence Kokoro could not say. */
  function callSpeakWeb(text) {
    return new Promise((resolve) => {
      let synth = null;
      try { synth = window.speechSynthesis; } catch { /* ignore */ }
      if (!synth || typeof SpeechSynthesisUtterance === 'undefined') { resolve(); return; }
      try {
        const u = new SpeechSynthesisUtterance(text);
        const voice = callBestVoice();
        if (voice) u.voice = voice;
        u.volume = C.speakerOn ? 1 : 0.35;
        u.onend = () => resolve();
        u.onerror = () => resolve();
        synth.speak(u);
      } catch { resolve(); }
    });
  }

  /** Kokoro says `text` after everything queued before it. Synthesis of the next sentence
   * overlaps playback of the current one. */
  function callSayNative(text) {
    const epoch = C.speakEpoch;
    const synth = C.synthChain.then(() => (epoch === C.speakEpoch && C.active ? invoke('voice_speak', { text }) : null));
    C.synthChain = synth.then(() => {}, () => {});
    C.playChain = C.playChain
      .then(async () => {
        let bytes = null;
        try { bytes = await synth; } catch (e) { console.warn('[call] Kokoro could not speak', e); }
        if (epoch !== C.speakEpoch || !C.active) return;
        if (bytes) await callPlayWav(bytes, epoch);
        else await callSpeakWeb(text);
      })
      .catch(() => {})
      .then(() => { if (epoch === C.speakEpoch) callUtteranceDone(); });
  }

  function usesCallWindow() {
    return N.platform === 'mac';
  }

  function callBuildUi() {
    if (C.root) return;
    const root = document.createElement('div');
    root.id = 'chalk-call';
    root.className = 'chalk-call';
    root.dataset.phase = 'idle';
    root.dataset.open = 'false';
    root.innerHTML = `
      <section class="call-panel" role="group" aria-label="Call Chalk controls">
        <header class="call-head">
          <div class="call-id">
            <span class="call-avatar" aria-hidden="true"><img src="/logo-mark.svg" alt=""><span class="call-avatar-live"></span></span>
            <span class="call-meta">
              <span class="call-name">Chalk</span>
              <span class="call-status-line"><span class="call-status-dot" aria-hidden="true"></span><span class="call-status" role="status" aria-live="polite">Call Chalk</span></span>
            </span>
          </div>
          <span class="call-clock" hidden></span>
        </header>
        <div class="call-wave" aria-hidden="true"><i></i><i></i><i></i><i></i><i></i><i></i><i></i><i></i><i></i></div>
        <div class="call-transcript-wrap" hidden>
          <span class="call-who"></span>
          <div class="call-transcript" aria-live="polite"></div>
        </div>
        <p class="call-hint">Just start talking — Chalk is listening.</p>
        <form class="call-type" hidden>
          <input type="text" placeholder="Type what you'd say…" aria-label="Type what you'd say" autocomplete="off">
          <button class="call-send" type="submit" aria-label="Send"><svg viewBox="0 0 24 24" width="17" height="17" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M5 12h14M13 6l6 6-6 6"/></svg></button>
        </form>
        <div class="call-controls">
          <div class="call-ctl">
            <button type="button" class="call-btn call-mute" aria-label="Mute">${ICON_MIC}</button>
            <span class="call-ctl-label call-mute-label">Mute</span>
          </div>
          <div class="call-ctl">
            <button type="button" class="call-btn call-end" aria-label="End call">${ICON_PHONE_DOWN}</button>
            <span class="call-ctl-label">End</span>
          </div>
          <div class="call-ctl">
            <button type="button" class="call-btn call-speaker" aria-label="Speaker on">${ICON_SPEAKER}</button>
            <span class="call-ctl-label call-speaker-label">Speaker</span>
          </div>
        </div>
      </section>
      <button type="button" class="call-fab" aria-label="Call Chalk" aria-expanded="false" title="Call Chalk">
        <span class="call-fab-ring r1" aria-hidden="true"></span>
        <span class="call-fab-ring r2" aria-hidden="true"></span>
        <span class="call-fab-core"><img src="/logo-mark.svg" alt=""></span>
        <span class="call-fab-dot" aria-hidden="true"></span>
      </button>`;
    document.body.appendChild(root);
    const q = (sel) => root.querySelector(sel);
    C.root = root;
    C.els = {
      clock: q('.call-clock'), status: q('.call-status'), title: q('.call-name'),
      transcriptWrap: q('.call-transcript-wrap'), who: q('.call-who'),
      transcript: q('.call-transcript'), hint: q('.call-hint'), type: q('.call-type'),
      input: q('.call-type input'), mute: q('.call-mute'), muteLabel: q('.call-mute-label'),
      end: q('.call-end'), speaker: q('.call-speaker'), speakerLabel: q('.call-speaker-label'),
      fab: q('.call-fab'),
    };
    C.els.fab.addEventListener('click', () => {
      if (!C.active) { callStart(); return; }
      C.open = !C.open;
      callPaint();
    });
    root.addEventListener('keydown', (event) => {
      if (event.key === 'Escape' && C.active && C.open) {
        C.open = false;
        callPaint();
        C.els.fab.focus();
      }
    });
    C.els.mute.addEventListener('click', () => callToggleMute());
    C.els.end.addEventListener('click', () => callHangUp());
    C.els.speaker.addEventListener('click', () => callToggleSpeaker());
    C.els.type.addEventListener('submit', (event) => {
      event.preventDefault();
      const text = C.els.input.value.trim();
      if (!text || !C.active || C.phase !== 'denied') return;
      C.els.input.value = '';
      callCommit(text);
    });
  }

  function callToggleMute() {
    if (!C.active) return;
    C.muted = !C.muted;
    if (C.muted) stopRecognition();
    else if (C.phase === 'listening' || C.phase === 'denied') startRecognition();
    callPaint();
  }

  function callToggleSpeaker() {
    if (!C.active) return;
    C.speakerOn = !C.speakerOn;
    callApplyVolume();
    callPaint();
  }

  function callRefreshVoices() {
    try {
      const list = window.speechSynthesis ? window.speechSynthesis.getVoices() : [];
      if (list && list.length) C.voices = list;
    } catch { /* ignore */ }
  }

  function callBestVoice() {
    if (!C.voices.length) callRefreshVoices();
    const lang = (navigator.language || 'en-US').replace('_', '-');
    const prefix = lang.slice(0, 2).toLowerCase();
    const candidates = C.voices.filter((v) => (v.lang || '').toLowerCase().startsWith(prefix));
    const exact = candidates.find((v) => (v.lang || '').toLowerCase() === lang.toLowerCase());
    return exact || candidates[0] || null;
  }

  function callStatePayload() {
    const active = C.active;
    const status = !active ? 'Call Chalk' : ({
      connecting: 'Calling Chalk…',
      listening: C.muted ? "You're muted" : (C.caption ? 'Go on…' : 'Listening'),
      thinking: 'Thinking…',
      speaking: 'Speaking',
      denied: "Can't listen",
    }[C.phase] || '');
    const replying = active && (C.phase === 'speaking' || (C.phase === 'thinking' && !!C.reply));
    const text = !active || C.phase === 'denied'
      ? (active ? C.notice : '')
      : (replying ? C.reply : C.caption);
    let hint = '';
    if (active) {
      if (C.phase === 'connecting') {
        hint = C.prepPct != null ? 'Downloading the voice — only needed once.' : 'Waking up Chalk…';
      } else if (C.phase === 'listening' && !text) {
        hint = C.muted ? 'You’re muted. Tap the mic to talk again.' : 'Just start talking — Chalk is listening.';
      }
    }
    return {
      active,
      phase: active ? C.phase : 'idle',
      title: C.title || 'Chalk',
      status,
      clockHidden: !active,
      clock: !active ? '' : C.phase === 'connecting'
        ? (C.prepPct != null ? `${C.prepPct}%` : 'Connecting…')
        : callClock(C.seconds),
      transcript: text || '',
      who: text && C.phase !== 'denied' ? (replying ? 'Chalk' : 'You') : '',
      hint,
      transcriptHidden: !text,
      typeHidden: !active || C.phase !== 'denied',
      controlsDisabled: C.phase === 'denied',
      muted: C.muted,
      speakerOn: C.speakerOn,
    };
  }

  function callPaint() {
    const active = C.active;
    const payload = callStatePayload();
    const button = document.getElementById('call-btn');
    if (button) {
      button.classList.toggle('active', active);
      button.setAttribute('aria-pressed', active ? 'true' : 'false');
      button.setAttribute('aria-label', active ? 'Call Chalk controls' : 'Call Chalk');
      button.title = active ? `${C.title} · Call Chalk` : 'Call Chalk';
    }
    if (usesCallWindow()) {
      if (emitTo) {
        try { Promise.resolve(emitTo('call', 'call-state', payload)).catch(() => {}); } catch { /* ignore */ }
      }
      return;
    }
    if (!C.els || !C.root) return;
    C.root.dataset.phase = payload.phase;
    C.root.dataset.open = C.open ? 'true' : 'false';
    C.els.fab.classList.toggle('active', active);
    C.els.fab.setAttribute('aria-label', active ? 'Call Chalk controls' : 'Call Chalk');
    C.els.fab.setAttribute('aria-expanded', active && C.open ? 'true' : 'false');
    C.els.fab.title = active ? `${C.title} · Call Chalk` : 'Call Chalk';
    C.els.title.textContent = payload.title;
    C.els.clock.hidden = !active;
    C.els.clock.textContent = payload.clock;
    C.els.status.textContent = payload.status;
    C.els.transcriptWrap.hidden = !payload.transcript;
    C.els.transcriptWrap.dataset.who = payload.who;
    C.els.who.textContent = payload.who;
    C.els.transcript.textContent = payload.transcript;
    C.els.hint.textContent = payload.hint;
    C.els.hint.hidden = !payload.hint;
    C.els.type.hidden = payload.typeHidden;
    C.els.mute.disabled = payload.controlsDisabled;
    C.els.speaker.disabled = payload.controlsDisabled;
    C.els.mute.innerHTML = C.muted ? ICON_MIC_OFF : ICON_MIC;
    C.els.mute.classList.toggle('on', C.muted);
    C.els.mute.setAttribute('aria-label', C.muted ? 'Unmute' : 'Mute');
    C.els.muteLabel.textContent = C.muted ? 'Unmute' : 'Mute';
    C.els.speaker.innerHTML = C.speakerOn ? ICON_SPEAKER : ICON_SPEAKER_OFF;
    C.els.speaker.classList.toggle('on', !C.speakerOn);
    C.els.speaker.setAttribute('aria-label', C.speakerOn ? 'Speaker on' : 'Speaker quiet');
    C.els.speakerLabel.textContent = C.speakerOn ? 'Speaker' : 'Quiet';
  }

  function callUtteranceDone() {
    if (!C.active) return;
    C.queued = Math.max(0, C.queued - 1);
    if (C.queued === 0) {
      if (C.turnDone) callBackToListening();
      else if (C.fillerQueued && !C.spokeReply) C.fillerQueued = false;
      else if (C.native && C.phase === 'listening' && !C.muted) startRecognition();
    }
  }

  function callSay(text, isReply) {
    if (!C.active || !text) return;
    if (isReply) {
      C.spokeReply = true;
      if (C.fillerTimer) { clearTimeout(C.fillerTimer); C.fillerTimer = null; }
      C.phase = 'speaking';
      C.reply = C.reply ? `${C.reply} ${text}` : text;
    }
    C.recentSpoken = (C.recentSpoken + ' ' + text).slice(-600);
    C.queued += 1;
    callPaint();
    if (C.native) {
      // Never hear Chalk's own voice: stop listening while it talks.
      if (C.phase === 'listening') voiceListen(false);
      callSayNative(text);
      return;
    }
    let synth = null;
    try { synth = window.speechSynthesis; } catch { /* ignore */ }
    if (synth && typeof SpeechSynthesisUtterance !== 'undefined') {
      try {
        const u = new SpeechSynthesisUtterance(text);
        const voice = callBestVoice();
        if (voice) u.voice = voice;
        u.lang = (voice && voice.lang) || navigator.language || 'en-US';
        u.rate = 1;
        u.volume = C.speakerOn ? 1 : 0.35;
        u.onend = () => callUtteranceDone();
        u.onerror = () => callUtteranceDone();
        synth.speak(u);
        return;
      } catch { /* fall through to timer */ }
    }
    setTimeout(() => callUtteranceDone(), Math.min(9000, 900 + text.length * 45));
  }

  function callStopSpeaking() {
    try { if (window.speechSynthesis) window.speechSynthesis.cancel(); } catch { /* ignore */ }
    C.speakEpoch += 1;
    C.synthChain = Promise.resolve();
    C.playChain = Promise.resolve();
    for (const src of C.sources) {
      try { src.onended = null; src.stop(); } catch { /* ignore */ }
      if (src._done) src._done();
    }
    C.sources.clear();
    C.queued = 0;
  }

  function callBackToListening() {
    if (!C.active) return;
    C.accepting = false;
    C.reply = '';
    C.caption = '';
    if (C.fallback) {
      // No microphone/speech recognition here: keep the type-to-talk box open.
      C.phase = 'denied';
      callPaint();
      if (C.els) {
        C.open = true;
        callPaint();
        C.els.input.focus();
      }
      return;
    }
    C.phase = 'listening';
    callPaint();
    if (!C.muted) startRecognition();
  }

  function callFallback(notice) {
    C.fallback = true;
    C.notice = notice;
    C.phase = 'denied';
    C.open = true;
    stopRecognition();
    callPaint();
    if (C.els) C.els.input.focus();
  }

  function stopRecognition() {
    if (C.native) voiceListen(false);
    C.wantRecognition = false;
    if (C.restartTimer) { clearTimeout(C.restartTimer); C.restartTimer = null; }
    const r = C.recognition;
    C.recognition = null;
    if (r) {
      r.onresult = null; r.onerror = null; r.onend = null;
      try { r.stop(); } catch { /* ignore */ }
      try { r.abort(); } catch { /* ignore */ }
    }
  }

  function startRecognition() {
    if (!C.active || C.muted || C.phase !== 'listening') return;
    if (C.native) {
      if (C.queued === 0) voiceListen(true);
      return;
    }
    const SR = window.SpeechRecognition || window.webkitSpeechRecognition;
    if (!SR) {
      callFallback('Voice input is not available here — type what you would say below, and Chalk will still answer out loud.');
      return;
    }
    stopRecognition();
    C.wantRecognition = true;
    let rec;
    try { rec = new SR(); } catch {
      callFallback('Voice input is not available here — type what you would say below.');
      return;
    }
    rec.continuous = true;
    rec.interimResults = true;
    rec.lang = navigator.language || 'en-US';
    let finalText = '';
    rec.onresult = (event) => {
      C.recognitionFailures = 0;
      let interim = '';
      for (let i = event.resultIndex; i < event.results.length; i++) {
        const result = event.results[i];
        const piece = result[0] ? result[0].transcript : '';
        if (result.isFinal) finalText += piece;
        else interim += piece;
      }
      const text = (finalText + interim).trim();
      if (text) callHeard(text, /\S/.test(finalText) && !interim.trim());
    };
    rec.onerror = (event) => {
      const code = event && event.error;
      if (code === 'not-allowed' || code === 'service-not-allowed') {
        callFallback('Microphone or speech recognition is not allowed — type what you would say below, and Chalk will still answer out loud.');
      } else if (code !== 'aborted' && code !== 'no-speech') {
        C.recognitionFailures += 1;
        if (C.recognitionFailures >= 2) {
          callFallback('Voice input isn’t available here — type what you would say below, and Chalk will still answer out loud.');
        } else {
          callRestartRecognition(400);
        }
      }
    };
    rec.onend = () => {
      if (C.active && C.wantRecognition && C.phase === 'listening' && !C.muted) callRestartRecognition(300);
    };
    C.recognition = rec;
    try { rec.start(); } catch { callRestartRecognition(500); }
  }

  function callRestartRecognition(delay) {
    if (C.restartTimer) clearTimeout(C.restartTimer);
    C.restartTimer = setTimeout(() => {
      C.restartTimer = null;
      if (C.active && C.phase === 'listening' && !C.muted) startRecognition();
    }, delay);
  }

  function callHeard(text, final, native = false) {
    if (!C.active) return;
    if (C.phase === 'speaking' || C.phase === 'thinking') {
      const words = text.split(/\s+/).filter(Boolean).length;
      if (words < 2 || looksLikeEcho(text, C.recentSpoken)) return;
      callInterrupt();
    }
    if (C.phase !== 'listening') return;
    C.caption = text;
    callPaint();
    if (C.endpointTimer) clearTimeout(C.endpointTimer);
    if (final) { callCommit(text); return; }
    if (native) return; // Rust's endpointer sends the final text when the person stops.
    const snapshot = text;
    C.endpointTimer = setTimeout(() => {
      if (C.active && C.caption === snapshot && C.phase === 'listening') callCommit(snapshot);
    }, 950);
  }

  function callCommit(text) {
    if (!C.active) return;
    const clean = String(text || '').trim();
    if (!clean) return;
    if (C.phase !== 'listening' && C.phase !== 'denied') return;
    if (C.endpointTimer) { clearTimeout(C.endpointTimer); C.endpointTimer = null; }
    if (C.phase === 'listening') stopRecognition();
    C.caption = clean;
    C.phase = 'thinking';
    C.reply = '';
    C.accepting = true;
    C.turnDone = false;
    C.spokeReply = false;
    C.fillerQueued = false;
    C.chunker.reset();
    callPaint();
    if (C.fillerTimer) clearTimeout(C.fillerTimer);
    C.fillerTimer = setTimeout(() => {
      if (C.active && C.phase === 'thinking' && !C.spokeReply) {
        C.fillerQueued = true;
        callSay('One sec.', false);
      }
    }, 3600);
    const thread = C.thread;
    (async () => {
      let tries = 0;
      while (window.__chalk && window.__chalk.busy && tries < 25) {
        await new Promise((r) => setTimeout(r, 160));
        tries += 1;
      }
      try {
        await window.ChalkShell.callSend(clean);
      } catch (e) {
        if (C.active && !C.spokeReply) {
          callSay("Sorry, I couldn't get that through.", true);
          C.turnDone = true;
        }
      }
      if (C.active && C.phase === 'thinking' && !C.spokeReply && window.__chalk && !window.__chalk.busy) {
        setTimeout(() => {
          if (C.active && C.phase === 'thinking' && !C.spokeReply && !window.__chalk.busy) {
            callSay("Sorry, I couldn't get that through.", true);
            C.turnDone = true;
          }
        }, 1800);
      }
      if (thread !== C.thread) return;
    })();
  }

  function callInterrupt() {
    C.accepting = false;
    if (C.fillerTimer) { clearTimeout(C.fillerTimer); C.fillerTimer = null; }
    C.chunker.reset();
    callStopSpeaking();
    C.reply = '';
    C.turnDone = false;
    C.phase = 'listening';
    callPaint();
    if (window.__chalk && window.__chalk.busy && window.ChalkShell?.callStop) {
      try { window.ChalkShell.callStop(); } catch { /* ignore */ }
    }
    callRestartRecognition(200);
  }

  function onCallContent(event) {
    if (!C.active || !C.accepting || !event.detail || event.detail.thread !== C.thread) return;
    for (const sentence of C.chunker.push(event.detail.text || '')) callSay(sentence, true);
  }

  function onCallFinished(event) {
    if (!C.active || !C.accepting || !event.detail || event.detail.thread !== C.thread) return;
    const rest = C.chunker.flush();
    if (rest) callSay(rest, true);
    if (!C.spokeReply) {
      const messages = (window.__chalk && window.__chalk.messages) || [];
      const last = [...messages].reverse().find((m) => m.role && m.role !== 'user' && m.role !== 'divider');
      if (last) {
        const text = spokenText(last.content || '');
        if (text) callSay(text.slice(0, 400), true);
      }
    }
    C.turnDone = true;
    if (C.queued === 0) callBackToListening();
  }

  async function callHangUp() {
    if (!C.active) return;
    C.active = false;
    C.accepting = false;
    const thread = C.thread;
    const length = C.seconds;
    const wasBusy = !!(window.__chalk && window.__chalk.busy);
    if (C.clockTimer) { clearInterval(C.clockTimer); C.clockTimer = null; }
    if (C.endpointTimer) { clearTimeout(C.endpointTimer); C.endpointTimer = null; }
    if (C.fillerTimer) { clearTimeout(C.fillerTimer); C.fillerTimer = null; }
    stopRecognition();
    callStopSpeaking();
    if (C.native) {
      C.native = false;
      const pump = voiceListen(false);
      Promise.resolve(pump).then(() => invoke('voice_hang_up')).catch(() => {});
    }
    C.prepPct = null;
    C.callId += 1;
    C.open = false;
    callPaint();
    if (usesCallWindow()) {
      try { await invoke('close_call_window'); } catch { /* ignore */ }
    } else if (C.root) {
      C.root.remove();
      C.root = null;
      C.els = null;
    }
    if (wasBusy && window.ChalkShell?.callStop) { try { window.ChalkShell.callStop(); } catch { /* ignore */ } }
    try { await window.ChalkShell?.callEnd?.(thread, length); } catch { /* ignore */ }
  }

  function callStart() {
    if (C.active) return;
    if (!usesCallWindow()) callBuildUi();
    callRefreshVoices();
    try { window.speechSynthesis && window.speechSynthesis.addEventListener('voiceschanged', callRefreshVoices); } catch { /* ignore */ }
    const state = window.__chalk || {};
    C.thread = state.activeThread || 'general';
    const thread = (state.threads || []).find((t) => t.id === C.thread);
    C.title = thread ? (thread.title || (thread.main ? 'Chalk' : 'Untitled')) : 'Chalk';
    C.active = true;
    C.phase = 'connecting';
    C.seconds = 0;
    C.caption = '';
    C.reply = '';
    C.notice = '';
    C.fallback = false;
    C.recognitionFailures = 0;
    C.muted = false;
    C.speakerOn = true;
    C.accepting = false;
    C.turnDone = false;
    C.queued = 0;
    C.spokeReply = false;
    C.fillerQueued = false;
    C.recentSpoken = '';
    C.chunker.reset();
    C.open = !usesCallWindow();
    C.native = false;
    C.prepPct = null;
    C.wantListen = false;
    C.sentListen = false;
    C.callId += 1;
    const callId = C.callId;
    callPaint();
    C.clockTimer = setInterval(() => {
      if (!C.active) return;
      C.seconds += 1;
      if (C.phase !== 'connecting') callPaint();
    }, 1000);
    const minWait = new Promise((r) => setTimeout(r, 350));
    (async () => {
      // Whisper + Kokoro when this Mac can run them; the first call downloads them.
      let native = false;
      if (await voiceSupported()) {
        try {
          await invoke('voice_prepare');
          native = true;
        } catch (e) {
          console.warn('[call] on-device voice unavailable; using the WebView voice', e);
        }
      }
      await minWait;
      if (!C.active || callId !== C.callId) return;
      C.native = native;
      C.prepPct = null;
      if (C.phase === 'connecting') {
        C.phase = 'listening';
        C.notice = '';
        callPaint();
        if (native) {
          callSay("Hey. What's on your mind?", false);
          if (!C.muted) startRecognition();
          return;
        }
        if (!C.muted) startRecognition();
      }
      callSay("Hey. What's on your mind?", false);
    })();
  }

  function installVoiceEvents() {
    if (!listen) return;
    listen('voice-heard', (event) => {
      const p = (event && event.payload) || {};
      if (!C.active || !C.native || !p.text) return;
      callHeard(String(p.text), !!p.final, true);
    }).catch(() => {});
    listen('voice-error', (event) => {
      const p = (event && event.payload) || {};
      if (!C.active || !C.native || C.fallback) return;
      callFallback(`${p.message || 'Chalk can’t hear the microphone.'} Type what you would say below, and Chalk will still answer out loud.`);
    }).catch(() => {});
    listen('voice-models', (event) => {
      const p = (event && event.payload) || {};
      if (!C.active || C.phase !== 'connecting') return;
      const total = Number(p.total) || 0;
      const done = Number(p.done) || 0;
      C.prepPct = total && done < total ? Math.floor((done * 100) / total) : null;
      callPaint();
    }).catch(() => {});
  }

  window.addEventListener('chalk-stream-content', onCallContent);
  window.addEventListener('chalk-turn-finished', onCallFinished);
  window.addEventListener('chalk-auth-error', () => { /* handled by app.js */ });

  function installCallBridge() {
    if (!listen) return;
    listen('call-control', (event) => {
      const payload = (event && event.payload) || {};
      if (payload.action === 'mute') callToggleMute();
      else if (payload.action === 'speaker') callToggleSpeaker();
      else if (payload.action === 'end') callHangUp();
      else if (payload.action === 'say' && C.active && C.phase === 'denied') {
        callCommit(String(payload.text || ''));
      }
    }).catch(() => {});
    listen('call-ui-ready', () => {
      if (C.active) callPaint();
    }).catch(() => {});
    listen('call-window-closed', () => {
      if (C.active) callHangUp();
    }).catch(() => {});
  }

  function installCallButton() {
    const button = document.getElementById('call-btn');
    if (!button) return;
    button.hidden = false;
    button.addEventListener('click', async () => {
      if (C.active) {
        if (usesCallWindow()) {
          try { await invoke('open_call_window'); } catch { /* ignore */ }
          if (emitTo) {
            try { await emitTo('call', 'call-reveal', {}); } catch { /* ignore */ }
          }
        } else if (C.root) {
          C.open = !C.open;
          callPaint();
        }
        return;
      }
      if (C.starting) return;
      C.starting = true;
      if (N.platform === 'mac') callAudio();
      try {
        if (usesCallWindow()) await invoke('open_call_window');
        callStart();
      } catch (e) {
        toast(humanError(e), 'error');
      } finally {
        C.starting = false;
      }
    });
  }

  // ───────────────────────── boot ─────────────────────────
  N.ready = (async () => {
    try {
      N.info = await invoke('native_info');
      N.platform = N.info.platform || 'mac';
      document.documentElement.classList.add(`taui-${N.platform}`);
      document.documentElement.dataset.platform = N.platform;
      if (N.info.debugBuild) document.documentElement.classList.add('taui-debug');
      window.__CHALK_NATIVE_DEBUG__ = (N.info.startTab || N.info.startThread || N.info.settingsSection || N.info.devSend) ? {
        startTab: N.info.startTab,
        startThread: N.info.startThread,
        settingsSection: N.info.settingsSection,
        devSend: N.info.devSend,
      } : null;
    } catch (e) {
      console.warn('native info failed', e);
    }
    try {
      const pending = await invoke('auth_take_result');
      if (pending) handleAuthResult(pending, true);
    } catch { /* ignore */ }
    if (listen) {
      listen('auth-done', (event) => handleAuthResult(event.payload, false)).catch(() => {});
      listen('push-token', (event) => {
        const token = event.payload && event.payload.token;
        if (token) registerPush(token);
      }).catch(() => {});
      listen('push-failed', () => { /* the next launch tries again */ }).catch(() => {});
    }
    try {
      const push = await invoke('push_state');
      if (push && push.token) registerPush(push.token);
    } catch { /* ignore */ }
    return N.info;
  })();

  document.addEventListener('DOMContentLoaded', () => {
    installCallButton();
    installCallBridge();
    installVoiceEvents();
    N.ready.then(async (info) => {
      const app = document.getElementById('app');
      if (app) {
        const check = () => { maybeRequestPush(); };
        new MutationObserver(check).observe(app, { attributes: true, attributeFilter: ['hidden'] });
        check();
      }
      if (info && info.platform === 'mac' && info.localAgent && info.localAgent.available) {
        try { await invoke('local_agent_refresh_if_needed'); } catch { /* ignore */ }
      }
    }).catch(() => {});
  });
})();
