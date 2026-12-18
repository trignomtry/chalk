/* Chalk — a calm place for your days. No framework, no build step. */
(() => {
  'use strict';

  // ───────────────────────── helpers ─────────────────────────
  const $ = (id) => document.getElementById(id);
  const $$ = (sel, root = document) => Array.from(root.querySelectorAll(sel));
  const clamp = (n, a, b) => Math.max(a, Math.min(b, n));
  const esc = (v) => String(v ?? '')
    .replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;').replace(/'/g, '&#39;');
  const readText = (v) => String(v ?? '').trim();
  const titleCase = (s) => String(s || '').replace(/[-_]/g, ' ').replace(/\b\w/g, (c) => c.toUpperCase());

  const el = (html) => {
    const t = document.createElement('template');
    t.innerHTML = html.trim();
    return t.content.firstElementChild;
  };

  function toast(message, kind = 'info', ms = 3600) {
    const root = $('toasts');
    if (!root) return;
    const node = el(`<div class="toast ${kind === 'error' ? 'error' : kind === 'success' ? 'success' : ''}"></div>`);
    node.textContent = message;
    root.appendChild(node);
    try {
      if (root.showPopover && !root.matches(':popover-open')) root.showPopover();
    } catch { /* older browsers keep the fixed-position fallback */ }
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

  const isoDate = (d = new Date()) => {
    const x = new Date(d);
    return `${x.getFullYear()}-${String(x.getMonth() + 1).padStart(2, '0')}-${String(x.getDate()).padStart(2, '0')}`;
  };
  function parseISO(str) {
    if (!str) return null;
    const d = new Date(`${String(str).slice(0, 10)}T12:00:00`);
    return Number.isNaN(d.getTime()) ? null : d;
  }
  const todayISO = () => isoDate(new Date());
  function fmtDateLong(str) {
    const d = parseISO(str);
    return d ? d.toLocaleDateString(undefined, { weekday: 'long', month: 'long', day: 'numeric' }) : '';
  }
  function fmtClock(time) {
    if (!time) return 'All day';
    const [h, m] = String(time).split(':').map(Number);
    if (Number.isNaN(h)) return time;
    const d = new Date();
    d.setHours(h, m || 0, 0, 0);
    return d.toLocaleTimeString(undefined, { hour: 'numeric', minute: '2-digit' });
  }
  function fmtTimeShort(time) {
    if (!time) return '';
    const d = new Date(Number(time) * 1000);
    if (Number.isNaN(d.getTime())) return '';
    return d.toLocaleTimeString(undefined, { hour: 'numeric', minute: '2-digit' });
  }
  function fmtMessageTime(at) {
    if (!at) return '';
    const d = new Date(Number(at) * 1000);
    if (Number.isNaN(d.getTime())) return '';
    const sameDay = isoDate(d) === todayISO();
    return sameDay
      ? d.toLocaleTimeString(undefined, { hour: 'numeric', minute: '2-digit' })
      : d.toLocaleDateString(undefined, { month: 'short', day: 'numeric' });
  }
  function ago(ts) {
    if (!ts) return 'never';
    const sec = Math.max(0, Math.floor(Date.now() / 1000 - Number(ts)));
    if (sec < 45) return 'just now';
    if (sec < 3600) return `${Math.floor(sec / 60)}m ago`;
    if (sec < 86400) return `${Math.floor(sec / 3600)}h ago`;
    return `${Math.floor(sec / 86400)}d ago`;
  }
  function safeUrl(raw) {
    try {
      const url = new URL(String(raw || ''));
      return url.protocol === 'http:' || url.protocol === 'https:' ? url.href : '';
    } catch { return ''; }
  }
  function hostOf(raw) {
    try { return new URL(raw).hostname.replace(/^www\./, ''); } catch { return ''; }
  }
  function greeting() {
    const hour = new Date().getHours();
    const part = hour < 12 ? 'morning' : hour < 18 ? 'afternoon' : 'evening';
    const name = S.user?.name || '';
    return `Good ${part}${name && name !== 'there' ? `, ${name.split(/\s+/)[0]}` : ''}.`;
  }
  function scrollBehavior() {
    return window.matchMedia?.('(prefers-reduced-motion: reduce)').matches ? 'auto' : 'smooth';
  }

  async function api(path, { method = 'GET', body, headers = {}, ...rest } = {}) {
    const opts = { method, headers: { ...headers }, credentials: 'same-origin', cache: 'no-store', ...rest };
    // The server often runs in UTC; tell it the person's clock so prompts and calendar maths
    // use their local time, not the host's.
    try { opts.headers['X-Chalk-TZ-Offset'] = String(-new Date().getTimezoneOffset()); } catch { /* ignore */ }
    if (body !== undefined) {
      opts.headers['Content-Type'] = 'application/json';
      opts.body = JSON.stringify(body);
    }
    const res = await fetch(path, opts);
    const text = await res.text();
    let data = null;
    try { data = text ? JSON.parse(text) : null; } catch { /* not JSON */ }
    if (!res.ok) {
      const err = new Error(data?.error || (text.length < 200 ? text : '') || `Request failed (${res.status}).`);
      err.status = res.status;
      err.body = data;
      if (res.status === 401) showAuth();
      throw err;
    }
    return data;
  }

  // ───────────────────────── icons ─────────────────────────
  const ICON = {
    search: '<circle cx="11" cy="11" r="7"/><path d="m20 20-4-4"/>',
    calendar: '<rect x="3" y="5" width="18" height="16" rx="3"/><path d="M8 3v4M16 3v4M3 10h18"/>',
    check: '<path d="m5 12 4 4L19 6"/>',
    spark: '<path d="M12 3v4M12 17v4M3 12h4M17 12h4M5.6 5.6l2.8 2.8M15.6 15.6l2.8 2.8M18.4 5.6l-2.8 2.8M8.4 15.6l-2.8 2.8"/>',
    clock: '<circle cx="12" cy="12" r="9"/><path d="M12 7v5l3 2"/>',
    globe: '<circle cx="12" cy="12" r="9"/><path d="M3 12h18M12 3c2.5 2.4 4 5.7 4 9s-1.5 6.6-4 9c-2.5-2.4-4-5.7-4-9s1.5-6.6 4-9z"/>',
    memory: '<path d="M6 3h9l4 4v14H6z"/><path d="M9 12h7M9 16h5"/>',
    alert: '<path d="M12 8v5M12 17h.01"/><path d="M10.3 3.9 2.5 18a2 2 0 0 0 1.8 3h15.4a2 2 0 0 0 1.8-3L13.7 3.9a2 2 0 0 0-3.4 0z"/>',
    plus: '<path d="M12 5v14M5 12h14"/>',
    arrow: '<path d="M5 12h14M13 6l6 6-6 6"/>',
    external: '<path d="M14 4h6v6"/><path d="M20 4 10 14"/><path d="M18 14v5a1 1 0 0 1-1 1H5a1 1 0 0 1-1-1V7a1 1 0 0 1 1-1h5"/>',
    x: '<path d="M6 6l12 12M18 6 6 18"/>',
    refresh: '<path d="M20 11a8 8 0 1 0-2.3 5.7"/><path d="M20 4v7h-7"/>',
    branch: '<path d="M5 5v6a3 3 0 0 0 3 3h11"/><path d="m15 10 4 4-4 4"/>',
    more: '<circle cx="5" cy="12" r="1.2" fill="currentColor" stroke="none"/><circle cx="12" cy="12" r="1.2" fill="currentColor" stroke="none"/><circle cx="19" cy="12" r="1.2" fill="currentColor" stroke="none"/>',
    sun: '<circle cx="12" cy="12" r="4.3"/><path d="M19.50 12.00L21.70 12.00M17.30 17.30L18.86 18.86M12.00 19.50L12.00 21.70M6.70 17.30L5.14 18.86M4.50 12.00L2.30 12.00M6.70 6.70L5.14 5.14M12.00 4.50L12.00 2.30M17.30 6.70L18.86 5.14"/>',
    focus: '<path d="M12 3v4M12 17v4M3 12h4M17 12h4"/><circle cx="12" cy="12" r="3.2"/>',
    tasks: '<rect x="4" y="4" width="16" height="16" rx="4"/><path d="m8 12 2.5 2.5L16 9"/>',
    note: '<path d="M5 4h14v16H5z"/><path d="M8 8h8M8 12h8M8 16h5"/>',
    stat: '<path d="M4 20V10M10 20V4M16 20v-7M22 20H2"/>',
    links: '<path d="M10 13a5 5 0 0 0 7.5.5l2-2a5 5 0 0 0-7-7l-1.1 1.1"/><path d="M14 11a5 5 0 0 0-7.5-.5l-2 2a5 5 0 0 0 7 7l1.1-1.1"/>',
    idea: '<path d="M9 18h6M10 21h4"/><path d="M8.5 14.5a6 6 0 1 1 7 0c-.9.7-1.5 1.5-1.5 2.5h-4c0-1-.6-1.8-1.5-2.5z"/>',
    routine: '<path d="M4 8a8 8 0 0 1 14-2l2 2"/><path d="M20 4v4h-4"/><path d="M20 16a8 8 0 0 1-14 2l-2-2"/><path d="M4 20v-4h4"/>',
    inbox: '<path d="M4 5h16v14H4z"/><path d="M4 13h4l2 3h4l2-3h4"/>',
    cpu: '<rect x="7" y="7" width="10" height="10" rx="2"/><path d="M9 2v3M15 2v3M9 19v3M15 19v3M2 9h3M2 15h3M19 9h3M19 15h3"/>',
    download: '<path d="M12 3v12"/><path d="m7 10 5 5 5-5"/><path d="M4 21h16"/>',
    close: '<path d="M6 6l12 12M18 6 6 18"/>',
    chevronLeft: '<path d="m15 5-7 7 7 7"/>',
    thumbUp: '<path d="M7 10v12"/><path d="M15 5.88 14 10h5.83a2 2 0 0 1 1.92 2.56l-2.33 8A2 2 0 0 1 17.5 22H4a2 2 0 0 1-2-2v-8a2 2 0 0 1 2-2h2.76a2 2 0 0 0 1.79-1.11L12 2a3.13 3.13 0 0 1 3 3.88Z"/>',
    thumbUpFill: '<path d="M7 10v12"/><path d="M15 5.88 14 10h5.83a2 2 0 0 1 1.92 2.56l-2.33 8A2 2 0 0 1 17.5 22H4a2 2 0 0 1-2-2v-8a2 2 0 0 1 2-2h2.76a2 2 0 0 0 1.79-1.11L12 2a3.13 3.13 0 0 1 3 3.88Z" fill="currentColor" fill-opacity=".3"/>',
    thumbDown: '<path d="M17 14V2"/><path d="M9 18.12 10 14H4.17a2 2 0 0 1-1.92-2.56l2.33-8A2 2 0 0 1 6.5 2H20a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2h-2.76a2 2 0 0 0-1.79 1.11L12 22a3.13 3.13 0 0 1-3-3.88Z"/>',
    bits: '<path d="M8.19 4.42 L17.1 11.37 L17.23 13.64 L14.91 13.85 L15.11 16.03 L13.32 16.54 L4.25 9.46 Q2.52 8.1 3.87 6.37 L5.11 4.79 Q6.46 3.06 8.19 4.42 Z"/><path d="M20.31 17.73 L18.47 18.31 L17.69 17.07 L19.53 16.49 Z" fill="currentColor" stroke-width="1"/><path d="M16.32 20.89 L14.92 20.59 L14.88 19.51 L16.28 19.81 Z" fill="currentColor" stroke-width="1"/>',
  };
  function icon(name, size = 14) {
    return `<svg viewBox="0 0 24 24" width="${size}" height="${size}" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">${ICON[name] || ICON.spark}</svg>`;
  }
  function widgetIcon(kind) {
    const map = { agenda: 'clock', focus: 'focus', tasks: 'tasks', memory: 'note', note: 'note', stat: 'stat', links: 'links', idea: 'idea', routine: 'routine' };
    return icon(map[kind] || 'spark', 17);
  }

  // ───────────────────────── state ─────────────────────────
  const S = {
    user: null, settings: {}, life: {}, model: {}, canvas: { connected: false },
    view: 'chat', todayOpen: false, todayOpener: null,

    today: null, todayLoadedAt: 0, todayRefreshing: false, todayPoll: null,
    feed: null, feedLoadedAt: 0, feedRefreshing: false, feedTopic: 'all', feedPoll: null, reader: null, feedScroll: 0,
    feedInterests: [],

    threads: [], activeThread: 'general', threadLoaded: false,
    messages: [], lastMessageId: '', threadStart: 0, threadHasMore: false,

    busy: false, activity: null, serverTurnId: null, streamTurnId: null, streamThread: null, streamAbort: null,
    attachments: [],

    notifications: [], unread: 0,

    interestDraft: [], settingsSection: 'chat', memoryThread: 'general', memoryLoadToken: 0,
    modelListing: null, modelLoading: false, modelTimer: null,
    opencode: null, pushStatus: null,
  };
  // Small debug hatch for local troubleshooting; harmless in a single-user local app.
  window.__chalk = S;
  // The small surface other scripts (canvas.js, apps.js) are allowed to use.
  window.ChalkShell = {
    api: (...a) => api(...a),
    toast: (...a) => toast(...a),
    isOwner: () => !!S.isOwner,
    switchView: (...a) => switchView(...a),
    openSettings: (...a) => openSettings(...a),
    askChalk: (...a) => askChalkMain(...a),
    openBuild: (...a) => openBuild(...a),
    activeThread: () => S.activeThread,
    buildProject: () => buildMeta()?.project || '',
    setBuildProject: (...a) => setBuildProject(...a),
    renderRows: (...a) => renderRows(...a),
    widgetIcon: (...a) => widgetIcon(...a),
    reloadToday: () => loadToday({ quiet: true }),
    refreshToday: () => refreshToday(),
    rerenderToday: () => { if (S.todayOpen) renderToday(); },
    callSend: (text) => sendMessage(text, { viaComposer: false, voice: true }),
    callStop: () => stopStreaming(),
    callEnd: async (thread, seconds) => {
      try { await api('/api/call/end', { method: 'POST', body: { thread, seconds } }); } catch { /* ignore */ }
      if (S.activeThread === thread) await loadThread(thread, { force: true }).catch(() => {});
    },
  };

  // ───────────────────────── markdown ─────────────────────────
  function renderMarkdown(text) {
    let t = String(text || '').replace(/\r/g, '');
    if (!t.trim()) return '';
    const holds = [];
    const hold = (html) => { holds.push(html); return `\u0000${holds.length - 1}\u0000`; };
    t = t.replace(/`([^`\n]+)`/g, (_, code) => hold(`<code>${esc(code)}</code>`));
    t = t.replace(/\[([^\]]+)\]\((https?:\/\/[^\s)]+)\)/g, (_, label, url) => {
      const safe = url.replace(/&amp;/g, '&');
      if (!/^https?:\/\//i.test(safe)) return esc(label);
      return hold(`<a href="${esc(safe)}" target="_blank" rel="noopener noreferrer">${esc(label)}</a>`);
    });
    t = t.replace(/(^|[\s(])((?:https?:\/\/)[^\s<)"]+)/g, (_, lead, url) => {
      return `${lead}${hold(`<a href="${esc(url)}" target="_blank" rel="noopener noreferrer">${esc(url)}</a>`)}`;
    });
    t = esc(t);
    t = t.replace(/\*\*([^*\n]+)\*\*/g, '<strong>$1</strong>');
    t = t.replace(/(^|[^*])\*([^*\n]+)\*/g, '$1<em>$2</em>');
    const lines = t.split('\n');
    const out = [];
    let list = null;
    const closeList = () => { if (list) { out.push(`</${list}>`); list = null; } };
    for (const raw of lines) {
      const line = raw.trim();
      if (!line) { closeList(); out.push('</p><p>'); continue; }
      const ul = line.match(/^[-•]\s+(.*)$/);
      const ol = line.match(/^\d+[.)]\s+(.*)$/);
      if (ul || ol) {
        const kind = ul ? 'ul' : 'ol';
        if (list !== kind) { closeList(); out.push(`<${kind}>`); list = kind; }
        out.push(`<li>${ul ? ul[1] : ol[1]}</li>`);
        continue;
      }
      closeList();
      out.push(`${line}<br>`);
    }
    closeList();
    let html = out.join('').replace(/<br><\/p>/g, '</p>').replace(/<p><\/p>/g, '');
    html = `<p>${html}</p>`;
    html = html.replace(/\u0000(\d+)\u0000/g, (_, i) => holds[Number(i)] || '');
    return html;
  }

  // ───────────────────────── status / composer ─────────────────────────
  function setStatus(text, mode = 'idle') {
    const node = $('status-text');
    if (node) node.textContent = text || 'Ready';
    const brand = document.querySelector('.topbar .brand');
    if (brand) brand.classList.toggle('busy', mode === 'busy');
  }

  function setActivity(label, phase = 'thinking') {
    S.activity = { label: label || 'Thinking', phase };
    renderActivity();
  }

  function renderActivity() {
    const row = $('activity');
    if (!row) return;
    const busy = !!S.busy || !!S.serverTurnId;
    row.hidden = !busy;
    if (!busy) {
      setStatus('Ready', 'idle');
      return;
    }
    $('activity-text').textContent = S.activity?.label || 'Thinking';
    setStatus(S.activity?.label || 'Thinking', 'busy');
  }

  function setBusy(busy) {
    S.busy = busy;
    const send = $('send-btn');
    const stop = $('stop-btn');
    if (send) send.hidden = busy;
    if (stop) stop.hidden = !busy;
    updateComposer();
    renderActivity();
  }

  function autosize(node) {
    if (!node) return;
    node.style.height = 'auto';
    node.style.height = `${Math.min(168, node.scrollHeight)}px`;
  }

  function updateComposer() {
    const input = $('composer-input');
    const text = readText(input?.value);
    const send = $('send-btn');
    if (send) send.disabled = S.busy || (!text && !S.attachments.length);
  }

  function syncVision() {
    const attach = $('composer-attach');
    if (attach) attach.hidden = !S.model?.vision;
    if (!S.model?.vision && S.attachments.length) {
      S.attachments = [];
      renderAttachments();
    }
    updateComposer();
  }

  function renderAttachments() {
    const box = $('attachments');
    if (!box) return;
    box.hidden = !S.attachments.length;
    box.innerHTML = S.attachments.map((a, i) => `
      <div class="attach-chip" title="${esc(a.name || 'Image')}">
        <img src="${a.preview}" alt="${esc(a.name || 'Attached image')}">
        <button type="button" class="attach-remove" data-remove-image="${i}" aria-label="Remove ${esc(a.name || 'image')}">${icon('x', 11)}</button>
      </div>`).join('');
    box.querySelectorAll('[data-remove-image]').forEach((button) => {
      button.onclick = () => {
        S.attachments.splice(Number(button.dataset.removeImage), 1);
        renderAttachments();
        updateComposer();
      };
    });
  }

  const IMAGE_MAX_EDGE = 1600;

  async function prepareImage(file) {
    if (!file.type.startsWith('image/')) throw new Error('That file is not an image.');
    const url = URL.createObjectURL(file);
    let img;
    try {
      img = await new Promise((resolve, reject) => {
        const node = new Image();
        node.onload = () => resolve(node);
        node.onerror = () => reject(new Error('That image could not be read. Try a JPEG or PNG.'));
        node.src = url;
      });
    } finally {
      URL.revokeObjectURL(url);
    }
    let width = img.naturalWidth || img.width;
    let height = img.naturalHeight || img.height;
    if (!width || !height) throw new Error('That image is empty.');
    const scale = Math.min(1, IMAGE_MAX_EDGE / Math.max(width, height));
    width = Math.max(1, Math.round(width * scale));
    height = Math.max(1, Math.round(height * scale));
    const canvas = document.createElement('canvas');
    canvas.width = width;
    canvas.height = height;
    const ctx = canvas.getContext('2d');
    ctx.fillStyle = '#ffffff';
    ctx.fillRect(0, 0, width, height);
    ctx.drawImage(img, 0, 0, width, height);
    const dataUrl = canvas.toDataURL('image/jpeg', 0.86);
    const comma = dataUrl.indexOf(',');
    if (comma < 0) throw new Error('That image could not be prepared.');
    return {
      mime: 'image/jpeg',
      data: dataUrl.slice(comma + 1),
      name: (file.name || 'image').replace(/\.[^.]+$/, '') || 'Image',
      preview: dataUrl,
    };
  }

  async function addImages(files) {
    if (!S.model?.vision) {
      toast('This model can’t see images. Pick a model with image support in Settings → Model.', 'error');
      return;
    }
    const images = Array.from(files || []).filter((f) => f && f.type && f.type.startsWith('image/'));
    if (!images.length) {
      if (files && files.length) toast('Drop an image file, not that.', 'error');
      return;
    }
    const room = 4 - S.attachments.length;
    if (room <= 0) { toast('You can attach up to 4 images to one message.', 'info'); return; }
    let added = 0;
    for (const file of images.slice(0, room)) {
      try {
        const prepared = await prepareImage(file);
        if (prepared.data.length > 3_900_000) {
          toast(`“${prepared.name}” is still too large after resizing.`, 'error');
          continue;
        }
        S.attachments.push(prepared);
        added += 1;
      } catch (e) {
        toast(e.message, 'error');
      }
    }
    if (added) {
      renderAttachments();
      updateComposer();
      $('composer-input')?.focus();
    }
  }

  function renderSuggestions() {
    const box = $('suggestions');
    if (!box) return;
    if (S.busy || S.activeThread === 'build' || S.messages.some((m) => m.role !== 'divider')) { box.innerHTML = ''; return; }
    const items = [
      ['Plan my day', 'Plan my day'],
      ['What’s on this week?', 'What’s on this week?'],
      ['Remind me to…', 'Remind me to '],
      ['Remember that…', 'Remember that '],
      ['Look something up', 'Search the web for '],
    ];
    box.innerHTML = items.map(([label, value]) => `<button type="button" class="suggestion" data-suggest="${esc(value)}">${esc(label)}</button>`).join('');
  }

  function renderImageStrip(images) {
    if (!Array.isArray(images) || !images.length) return '';
    const single = images.length === 1 ? ' single' : '';
    return `<div class="bubble-images${single}">${images.map((image) => {
      if (!image?.data) return '';
      const src = `data:${esc(image.mime || 'image/jpeg')};base64,${esc(image.data)}`;
      return `<img src="${src}" alt="${esc(image.name || 'Attached image')}" loading="lazy">`;
    }).join('')}</div>`;
  }

  // ───────────────────────── threads + navigation ─────────────────────────
  function abortStream() {
    if (S.streamAbort) {
      try { S.streamAbort.abort(); } catch { /* ignore */ }
    }
    S.streamAbort = null;
    S.streamTurnId = null;
    S.streamThread = null;
  }

  function currentThreadMeta() {
    return S.threads.find((t) => t.id === S.activeThread) || { id: S.activeThread, title: 'Chalk', main: S.activeThread === 'general', color: 'mint' };
  }

  async function loadThreads() {
    try {
      const data = await api('/api/threads');
      S.threads = Array.isArray(data?.threads) ? data.threads : [];
      if (!S.threads.some((t) => t.id === S.activeThread)) {
        S.activeThread = 'general';
        S.threadLoaded = false;
      }
      renderThreadBar();
    } catch { /* the rail keeps working with what it has */ }
  }

  function threadChip(thread) {
    const active = thread.id === S.activeThread;
    const color = ['mint', 'coral', 'lilac', 'sun'].includes(thread.color) ? thread.color : 'mint';
    const title = thread.title || (thread.main ? 'Chalk' : 'Untitled');
    const build = thread.kind === 'build';
    return `<div class="thread-chip-wrap${active ? ' active' : ''}${build ? ' build' : ''}">
      <button type="button" class="thread-select" aria-pressed="${active}" data-select-thread="${esc(thread.id)}" title="${esc(thread.purpose || title)}">
        <span class="thread-dot ${color}" aria-hidden="true"></span>
        <span class="thread-name">${esc(title)}</span>
      </button>
      <button type="button" class="thread-more" data-thread-menu="${esc(thread.id)}" aria-label="Options for ${esc(title)}" aria-haspopup="menu">${icon('more', 15)}</button>
    </div>`;
  }

  function renderThreadBar() {
    const box = $('thread-chips');
    if (!box) return;
    const threads = S.threads.length ? S.threads : [{ id: 'general', title: 'Chalk', main: true, color: 'mint' }];
    box.innerHTML = threads.map(threadChip).join('');
    const active = box.querySelector('.thread-chip-wrap.active');
    if (active) active.scrollIntoView({ block: 'nearest', inline: 'nearest' });
    const build = S.activeThread === 'build';
    $('view-chat')?.classList.toggle('is-build', build);
    const input = $('composer-input');
    if (input) {
      input.placeholder = build ? 'Message Build' : 'Message Chalk';
      input.setAttribute('aria-label', input.placeholder);
    }
    window.ChalkBuildPro?.renderBar();
  }

  const buildMeta = () => S.threads.find((t) => t.id === 'build');

  async function setBuildProject(id) {
    try {
      const data = await api('/api/threads/build', { method: 'PATCH', body: { project: id || '' } });
      const meta = buildMeta();
      if (meta && data?.thread) Object.assign(meta, data.thread);
      window.ChalkBuildPro?.renderBar();
    } catch (e) {
      toast(e.message, 'error');
    }
  }

  /** Opens the Build thread in chat, optionally on a project, optionally with a message typed for the person. */
  async function openBuild({ project = '', prefill = '' } = {}) {
    switchView('chat');
    if (!buildMeta()) await loadThreads();
    if (!buildMeta()) { toast('Build isn’t on your account.', 'info'); return; }
    if (S.activeThread !== 'build') await selectThread('build');
    if (project) await setBuildProject(project);
    const input = $('composer-input');
    if (input && prefill) {
      input.value = prefill;
      input.dispatchEvent(new Event('input', { bubbles: true }));
    }
    input?.focus();
  }

  async function selectThread(id) {
    if (!id || id === S.activeThread) return;
    abortStream();
    S.activeThread = id;
    S.threadLoaded = false;
    S.messages = [];
    S.serverTurnId = null;
    S.busy = false;
    S.activity = null;
    setBusy(false);
    renderThreadBar();
    renderSuggestions();
    const feed = $('feed');
    if (feed) feed.innerHTML = '<div class="chat-loading"><span class="mini-spinner"></span> Opening the conversation…</div>';
    $('view-chat')?.classList.add('is-empty');
    try {
      await ensureThreadLoaded(id);
    } catch (e) {
      toast(e.message || 'Could not open that conversation.', 'error');
    }
    $('composer-input')?.focus();
  }

  function emptyWelcome() {
    const thread = currentThreadMeta();
    if (thread.kind === 'build') {
      return el(`<div class="empty-welcome"><h2>Build</h2><p>Say what to change. I’ll hand it to the build agent on your computer.</p></div>`);
    }
    if (thread.main) {
      return el(`<div class="empty-welcome"><h2>What’s on your mind?</h2></div>`);
    }
    return el(`<div class="empty-welcome"><h2>${esc(thread.title || 'New thread')}</h2>${thread.purpose ? `<p>${esc(thread.purpose)}</p>` : ''}</div>`);
  }

  async function deleteThread(thread) {
    if (!thread || thread.main) return;
    if (!(await window.uiConfirm(`Archive “${thread.title || 'this thread'}”? Its history is kept, but it leaves the switcher.`, { confirmLabel: 'Archive', danger: true }))) return;
    api(`/api/threads/${encodeURIComponent(thread.id)}`, { method: 'DELETE' }).then(async () => {
      toast('Thread archived');
      if (S.activeThread === thread.id) {
        S.activeThread = 'general';
        abortStream();
        S.threadLoaded = false;
      }
      await loadThreads();
      if (S.activeThread === 'general') await loadThread('general', { preserve: false });
      else renderThreadBar();
    }).catch((e) => toast(e.message, 'error'));
  }

  function openThreadEditor(threadId = null) {
    const editing = threadId ? S.threads.find((t) => t.id === threadId) : null;
    const dialog = $('thread-dialog');
    dialog.setAttribute('aria-label', editing ? 'Edit conversation' : 'New conversation');
    const body = $('thread-body');
    const colors = ['mint', 'coral', 'lilac', 'sun'];
    const color = editing?.color || 'mint';
    body.innerHTML = `<div class="dlg-head"><div><h2>${editing ? 'Edit thread' : 'New thread'}</h2></div><button class="dlg-close" type="button" data-close aria-label="Close">${icon('close', 15)}</button></div>
      <form id="thread-form" class="thread-form">
        <label class="field"><span>Name</span><input name="title" maxlength="60" required value="${esc(editing?.title || '')}" placeholder="Kitchen renovation"></label>
        <label class="field"><span>Description</span><textarea name="purpose" rows="3" maxlength="500" placeholder="Optional">${esc(editing?.purpose || '')}</textarea></label>
        <fieldset class="color-field"><legend>Accent</legend><div class="color-swatches">${colors.map((c) => `<label class="color-swatch ${c}"><input type="radio" name="color" value="${c}" ${color === c ? 'checked' : ''}><span aria-hidden="true"></span><em>${titleCase(c)}</em></label>`).join('')}</div></fieldset>
        <div class="dlg-actions">${editing ? '<button type="button" class="btn danger" id="thread-archive">Archive</button>' : ''}<span class="actions-spacer"></span><button type="button" class="btn ghost" data-close>Cancel</button><button type="submit" class="btn primary">${editing ? 'Save thread' : 'Create thread'}</button></div>
      </form>`;
    body.querySelectorAll('[data-close]').forEach((b) => { b.onclick = () => $('thread-dialog').close(); });
    const archive = body.querySelector('#thread-archive');
    if (archive) archive.onclick = () => { $('thread-dialog').close(); deleteThread(editing); };
    body.querySelector('#thread-form').onsubmit = async (event) => {
      event.preventDefault();
      const fd = new FormData(event.target);
      const payload = {
        title: readText(fd.get('title')),
        purpose: readText(fd.get('purpose')),
        emoji: '',
        color: fd.get('color') || 'mint',
      };
      if (!payload.title) { toast('Give the thread a name first.', 'error'); return; }
      const submit = event.target.querySelector('[type="submit"]');
      submit.disabled = true;
      try {
        const data = editing
          ? await api(`/api/threads/${encodeURIComponent(editing.id)}`, { method: 'PATCH', body: payload })
          : await api('/api/threads', { method: 'POST', body: payload });
        $('thread-dialog').close();
        await loadThreads();
        toast(editing ? 'Saved' : 'Thread created', 'success');
        if (!editing && data?.thread?.id) await selectThread(data.thread.id);
      } catch (e) {
        toast(e.message, 'error');
        submit.disabled = false;
      }
    };
    if (!$('thread-dialog').open) $('thread-dialog').showModal();
    setTimeout(() => body.querySelector('[name="title"]')?.focus(), 40);
  }

  async function newTopic(threadId = S.activeThread) {
    if (S.busy) { toast('Let Chalk finish this reply first.', 'info'); return; }
    const target = threadId || S.activeThread;
    try {
      const data = await api('/api/thread/context', { method: 'POST', body: { thread: target, title: 'New topic' } });
      const title = data?.title || 'New topic';
      if (S.activeThread === target) {
        addTopicDivider(title);
        S.messages.push({ id: `local_divider_${Date.now()}`, role: 'divider', content: title, at: Math.floor(Date.now() / 1000) });
        toast('Fresh context started', 'success');
        $('composer-input')?.focus();
      } else {
        await selectThread(target);
        toast('Fresh context started', 'success');
      }
    } catch (e) {
      toast(e.message, 'error');
    }
  }

  // ───────────────────────── views ─────────────────────────
  // Chat is where Chalk starts. Today is the custom day Chalk made, shown as a popup over
  // whatever you are looking at; the card Chalk posts in chat (and the sun in the top bar) open it.
  function openToday() {
    const modal = $('today-modal');
    if (!modal) return;
    if (!S.todayOpen) S.todayOpener = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    S.todayOpen = true;
    modal.hidden = false;
    document.body.classList.add('today-is-open');
    if (S.today) renderToday();
    else loadToday().catch(() => {});
    if (S.todayLoadedAt && Date.now() - S.todayLoadedAt > 120000) loadToday({ quiet: true }).catch(() => {});
    requestAnimationFrame(() => $('today-modal')?.querySelector('.today-close')?.focus({ preventScroll: true }));
  }

  function closeToday() {
    if (!S.todayOpen) return;
    S.todayOpen = false;
    const modal = $('today-modal');
    if (modal) modal.hidden = true;
    document.body.classList.remove('today-is-open');
    const back = S.todayOpener;
    S.todayOpener = null;
    if (back && document.contains(back)) back.focus({ preventScroll: true });
  }

  function switchView(view, { focus = false } = {}) {
    if (view === 'today') { openToday(); return; }
    if (!['chat', 'feed', 'apps', 'build'].includes(view)) return;
    closeToday();
    if (view !== 'build') window.ChalkBuildPro?.hide();
    S.view = view;
    $$('.view').forEach((node) => { node.hidden = node.dataset.view !== view; });
    $$('.rail-btn[data-go-view]').forEach((btn) => {
      const active = btn.dataset.goView === view;
      btn.classList.toggle('active', active);
      if (active) btn.setAttribute('aria-current', 'page');
      else btn.removeAttribute('aria-current');
    });
    if (view === 'apps') {
      window.ChalkApps?.show();
      if (!S.busy) setStatus('Ready', 'idle');
    } else if (view === 'build') {
      window.ChalkBuildPro?.show();
      if (!S.busy) setStatus('Ready', 'idle');
    } else if (view === 'feed') {
      if (S.feed) renderFeedView();
      else loadFeed().catch(() => {});
      if (S.feedLoadedAt && Date.now() - S.feedLoadedAt > 120000) loadFeed({ quiet: true }).catch(() => {});
      if (!S.busy) setStatus('Ready', 'idle');
    } else if (view === 'chat') {
      if (!S.threadLoaded) ensureThreadLoaded(S.activeThread).catch(() => {});
      renderActivity();
      requestAnimationFrame(() => { if (S.threadLoaded) scrollFeed(true); });
      setTimeout(() => {
        if (S.threadLoaded) scrollFeed(true);
        if (focus) $('composer-input')?.focus();
      }, 40);
    }
  }

  function openTodayAtAgenda() {
    switchView('today');
    const scroll = () => {
      const target = $('today-agenda') || document.querySelector('.today-grid');
      if (!target) return;
      target.scrollIntoView({ behavior: scrollBehavior(), block: 'start' });
      target.classList.add('is-highlighted');
      setTimeout(() => target.classList.remove('is-highlighted'), 1400);
    };
    if (!S.today) loadToday().then(() => requestAnimationFrame(scroll)).catch(() => {});
    else requestAnimationFrame(scroll);
  }

  async function askChalkMain(prompt) {
    const text = readText(prompt);
    if (!text) return;
    switchView('chat');
    if (S.activeThread !== 'general') {
      await selectThread('general');
    } else if (!S.threadLoaded) {
      await ensureThreadLoaded('general').catch(() => {});
    }
    if (S.busy) { toast('Chalk is still working on the last message.', 'info'); return; }
    sendMessage(text, { viaComposer: false });
  }

  // ───────────────────────── shared row renderer ─────────────────────────
  function normalizeAccent(value) {
    return ['mint', 'coral', 'lilac', 'sun'].includes(value) ? value : 'mint';
  }

  function renderRows(rows, { compact = false } = {}) {
    const list = Array.isArray(rows) ? rows : [];
    if (!list.length) return '';
    return `<div class="row-list${compact ? ' compact' : ''}">${list.map((row) => {
      if (!row) return '';
      const kind = row.kind || 'bullet';
      const text = row.text || '';
      if (kind === 'check') {
        return `<div class="panel-row row-check${row.done ? ' done' : ''}"><span class="row-check-mark" aria-hidden="true">${row.done ? icon('check', 11) : ''}</span><span class="row-text">${esc(text)}</span></div>`;
      }
      if (kind === 'bullet') {
        return `<div class="panel-row row-bullet"><span class="row-bullet-dot" aria-hidden="true"></span><span class="row-text">${esc(text)}</span></div>`;
      }
      if (kind === 'agenda') {
        return `<div class="panel-row row-agenda"><span class="row-time">${esc(row.value || 'All day')}</span><span class="row-agenda-main"><span class="row-text">${esc(text)}</span>${row.detail ? `<span class="row-detail">${esc(row.detail)}</span>` : ''}</span></div>`;
      }
      if (kind === 'stat') {
        return `<div class="panel-row row-stat"><span class="row-text">${esc(text)}</span><span class="row-value">${esc(row.value || '')}</span></div>`;
      }
      if (kind === 'progress') {
        const pct = clamp(Math.round(Number(row.progress || 0) * 100), 0, 100);
        return `<div class="panel-row row-progress"><span class="row-progress-head"><span class="row-text">${esc(text)}</span><span class="row-value">${pct}%</span></span><span class="progress-track" aria-hidden="true"><span style="width:${pct}%"></span></span></div>`;
      }
      if (kind === 'link') {
        const href = safeUrl(row.url);
        if (!href) return `<div class="panel-row row-bullet"><span class="row-bullet-dot" aria-hidden="true"></span><span class="row-text">${esc(text)}</span></div>`;
        const host = hostOf(href);
        return `<a class="panel-row row-link" href="${esc(href)}" target="_blank" rel="noopener noreferrer"><span class="row-link-main"><span class="row-text">${esc(text)}</span>${host ? `<span class="row-detail">${esc(host)}</span>` : ''}</span>${icon('external', 13)}</a>`;
      }
      if (kind === 'note') {
        return `<blockquote class="panel-row row-note">${esc(text)}</blockquote>`;
      }
      if (kind === 'heading') {
        return `<div class="row-heading">${esc(text)}</div>`;
      }
      if (kind === 'action') {
        return `<button type="button" class="panel-row row-action" data-row-action="${esc(row.action || '')}"><span>${esc(text || row.action || 'Ask Chalk')}</span>${icon('arrow', 13)}</button>`;
      }
      if (kind === 'divider') {
        return '<div class="row-divider" role="separator"></div>';
      }
      return `<div class="panel-row row-bullet"><span class="row-bullet-dot" aria-hidden="true"></span><span class="row-text">${esc(text)}</span></div>`;
    }).join('')}</div>`;
  }

  function renderPanel(panel, { compact = true } = {}) {
    const node = el(`<section class="panel-card accent-${normalizeAccent(panel?.accent)}${compact ? ' compact' : ''}"><header class="panel-head"><span class="panel-mark" aria-hidden="true"></span><div><h3></h3><p></p></div></header><div class="panel-rows"></div></section>`);
    node.querySelector('h3').textContent = panel?.title || titleCase(panel?.kind || 'A note');
    const sub = node.querySelector('.panel-head p');
    if (panel?.subtitle) sub.textContent = panel.subtitle;
    else sub.remove();
    node.querySelector('.panel-rows').innerHTML = renderRows(panel?.rows || [], { compact });
    return node;
  }

  function addTopicDivider(title) {
    hideEmpty();
    const feed = $('feed');
    if (!feed) return;
    const node = el(`<div class="topic-divider" role="separator"><span class="td-line"></span><span class="td-label"></span><span class="td-line"></span></div>`);
    node.querySelector('.td-label').textContent = title || 'New topic';
    feed.appendChild(node);
    scrollFeed(true);
  }

  // ───────────────────────── chat rendering ─────────────────────────
  function hideEmpty() {
    $('view-chat')?.classList.remove('is-empty');
    const box = $('suggestions');
    if (box) box.innerHTML = '';
    $$('.empty-welcome').forEach((n) => n.remove());
  }

  function scrollFeed(force = false) {
    const sc = $('feed-wrap');
    if (!sc) return;
    if (force || (sc.scrollHeight - sc.scrollTop - sc.clientHeight < 180)) {
      sc.scrollTop = sc.scrollHeight;
    }
  }

  function assistantRow() {
    const row = el(`<div class="msg-row assistant"><span class="msg-avatar" aria-hidden="true"><img src="/logo-mark.svg" alt=""></span><div class="msg-main"><div class="msg-head"><span class="msg-author">Chalk</span><span class="msg-time"></span></div><div class="bubble"><div class="activity"></div><div class="segments"></div><div class="artifacts"></div><div class="sources"></div><div class="ask-slot"></div><div class="msg-error" hidden></div></div></div></div>`);
    return row;
  }

  function makeStreamCtx(threadId) {
    return {
      thread: threadId || S.activeThread,
      row: null,
      bubble: null,
      segments: null,
      textEl: null,
      segmentRaw: '',
      raw: '',
      activity: null,
      artifacts: null,
      sources: null,
      askEl: null,
      errorEl: null,
      steps: new Map(),
      lastWasPanel: false,
      active: true,
    };
  }

  function ensureStreamCtx(ctx) {
    if (!ctx) return null;
    if (ctx.row) return ctx;
    hideEmpty();
    const feed = $('feed');
    const row = assistantRow();
    row.querySelector('.msg-time').textContent = fmtTimeShort(Math.floor(Date.now() / 1000));
    feed.appendChild(row);
    ctx.row = row;
    ctx.bubble = row.querySelector('.bubble');
    ctx.segments = row.querySelector('.segments');
    ctx.activity = row.querySelector('.activity');
    ctx.artifacts = row.querySelector('.artifacts');
    ctx.sources = row.querySelector('.sources');
    ctx.askEl = row.querySelector('.ask-slot');
    ctx.errorEl = row.querySelector('.msg-error');
    scrollFeed(true);
    return ctx;
  }

  function appendTextSegment(ctx) {
    if (!ctx?.segments) return null;
    const div = el(`<div class="bubble-text${ctx.lastWasPanel ? ' after-panel' : ''}"></div>`);
    ctx.segments.appendChild(div);
    ctx.textEl = div;
    ctx.segmentRaw = '';
    ctx.lastWasPanel = false;
    return div;
  }

  function paintStreamText(ctx) {
    if (!ctx?.textEl) return;
    ctx.textEl.innerHTML = renderMarkdown(ctx.segmentRaw);
    scrollFeed();
  }

  function actIcon(name, state) {
    if (state === 'error') return icon('alert', 13);
    if (['web_search', 'open_website'].includes(name)) return icon('globe', 13);
    if (['create_calendar_event', 'update_calendar_event', 'delete_calendar_event', 'list_calendar', 'get_today'].includes(name)) return icon('calendar', 13);
    if (['remember', 'forget_memory', 'search_memory', 'read_memory', 'promote_memory'].includes(name)) return icon('memory', 13);
    if (['search_conversation'].includes(name)) return icon('search', 13);
    if (['set_heartbeat', 'schedule_followup', 'list_followups', 'cancel_followup', 'pause_assistant', 'resume_assistant'].includes(name)) return icon('spark', 13);
    return icon('check', 13);
  }

  function handleTool(ctx, ev) {
    ensureStreamCtx(ctx);
    const state = ev.state === 'running' ? 'running' : ev.state === 'error' ? 'error' : 'done';
    let row = ctx.steps.get(ev.id || ev.name);
    if (!row) {
      row = el(`<div class="act-row"><span class="act-ic"></span><span class="act-main"><span class="act-label"></span><span class="act-detail" hidden></span></span></div>`);
      ctx.steps.set(ev.id || ev.name, row);
      ctx.activity.appendChild(row);
      ctx.activity.classList.add('has-steps');
    }
    row.className = `act-row ${state}`;
    row.querySelector('.act-ic').innerHTML = state === 'running' ? '<span class="spin"></span>' : actIcon(ev.name, state);
    row.querySelector('.act-label').textContent = ev.label || titleCase(ev.name || 'Working');
    const detail = row.querySelector('.act-detail');
    detail.textContent = state === 'error' ? (ev.detail || '') : '';
    detail.hidden = !detail.textContent;
    if (state === 'running') setActivity(ev.label || 'Working', 'working');
    else if (state === 'error') setActivity('Trying another way', 'thinking');
    else setActivity('Thinking', 'thinking');
    scrollFeed();
  }

  function addBubbleError(ctx, message) {
    if (!ctx?.errorEl) { toast(message, 'error'); return; }
    ctx.errorEl.hidden = false;
    ctx.errorEl.textContent = message;
    setActivity('Something went wrong', 'error');
    scrollFeed();
  }

  function handleEvent(ev, ctx) {
    if (!ev) return;
    switch (ev.type) {
      case 'start':
        if (ev.note) setActivity(ev.note, 'thinking');
        break;
      case 'notice':
        if (ev.text) setActivity(ev.text, 'thinking');
        break;
      case 'thinking':
        setActivity('Thinking', 'thinking');
        break;
      case 'tool':
        handleTool(ctx, ev);
        break;
      case 'phase':
        handleTool(ctx, { ...ev, type: 'tool', id: `phase:${ev.label}` });
        break;
      case 'content':
        if (ev.text) {
          ensureStreamCtx(ctx);
          if (!ctx.textEl) appendTextSegment(ctx);
          ctx.segmentRaw += ev.text;
          ctx.raw += ev.text;
          setActivity('Writing', 'writing');
          paintStreamText(ctx);
          window.dispatchEvent(new CustomEvent('chalk-stream-content', { detail: { thread: ctx.thread, text: ev.text } }));
        }
        break;
      case 'panel':
        if (ev.panel) {
          ensureStreamCtx(ctx);
          ctx.segments.appendChild(renderPanel(ev.panel, { compact: true }));
          ctx.textEl = null;
          ctx.lastWasPanel = true;
          setActivity('Thinking', 'thinking');
          scrollFeed();
        }
        break;
      case 'artifact':
        ensureStreamCtx(ctx);
        addArtifact(ctx.artifacts, ev);
        break;
      case 'sources':
        ensureStreamCtx(ctx);
        addSources(ctx.sources, ev.items || []);
        break;
      case 'ask':
        ensureStreamCtx(ctx);
        renderAsk(ctx, ev, true);
        break;
      case 'divider':
        addTopicDivider(ev.title || 'New topic');
        break;
      case 'reset':
        ctx.raw = '';
        ctx.segmentRaw = '';
        if (ctx.textEl) ctx.textEl.innerHTML = '';
        break;
      case 'ui':
        if (ev.event) handleUiEvent(ev.event);
        break;
      case 'error':
        if (ev.error) {
          ensureStreamCtx(ctx);
          addBubbleError(ctx, ev.error);
        }
        break;
      case 'done':
        finalizeStream(ctx, { steps: ev.steps, failed: ev.failed });
        break;
      default:
        break;
    }
  }

  function addArtifact(container, a) {
    if (!a || !a.kind) return;
    const kind = a.kind;
    if (kind === 'app_proposal' && window.ChalkApps) {
      container.appendChild(window.ChalkApps.chatCard(a));
      scrollFeed();
      return;
    }
    if (kind === 'tool' && window.ChalkTools) {
      container.appendChild(window.ChalkTools.chatCard(a));
      scrollFeed();
      return;
    }
    const iconName = kind === 'event' ? 'calendar' : kind === 'memory' ? 'memory' : kind === 'browser' ? 'globe' : kind === 'buildpro_task' ? 'cpu' : 'spark';
    const btn = el(`<button type="button" class="artifact kind-${esc(kind)}"><span class="artifact-ic">${icon(iconName, 14)}</span><span class="artifact-main"><span class="artifact-title"></span><span class="artifact-sub"></span></span><span class="artifact-arrow">${icon('arrow', 13)}</span></button>`);
    btn.querySelector('.artifact-title').textContent = a.title || titleCase(kind);
    btn.querySelector('.artifact-sub').textContent = a.subtitle || '';
    btn.onclick = () => {
      if (kind === 'event') {
        openTodayAtAgenda();
      } else if (kind === 'memory') {
        openSettings('memory', { memoryThread: S.activeThread });
      } else if (kind === 'browser') {
        toast('Browser work runs in the background. Chalk will bring the result back here.', 'info');
      } else if (kind === 'buildpro_task' && window.ChalkBuildPro) {
        window.ChalkBuildPro.openTask(a.id);
      } else {
        toast(a.title || 'Done', 'info');
      }
    };
    container.appendChild(btn);
    scrollFeed();
  }

  const sourceUrls = new WeakMap();
  function addSources(container, items) {
    if (!container) return;
    let seen = sourceUrls.get(container);
    if (!seen) { seen = new Set(); sourceUrls.set(container, seen); }
    for (const item of items || []) {
      const href = safeUrl(item?.url);
      if (href) seen.add(href);
    }
    if (!seen.size) return;
    let pill = container.querySelector('.source-pill');
    if (!pill) {
      pill = el(`<span class="source-pill"><span class="source-pill-ic"></span><span class="source-pill-label"></span></span>`);
      pill.querySelector('.source-pill-ic').innerHTML = icon('globe', 13);
      container.appendChild(pill);
    }
    const count = seen.size;
    pill.querySelector('.source-pill-label').textContent = `Looked through ${count} ${count === 1 ? 'website' : 'websites'}`;
    scrollFeed();
  }

  function renderAsk(ctx, ev, active) {
    if (!ctx?.askEl) return;
    ctx.askEl.innerHTML = '';
    const wrap = el(`<div class="ask"><div class="ask-q"></div><div class="ask-opts"></div></div>`);
    wrap.querySelector('.ask-q').textContent = ev.question || '';
    const opts = wrap.querySelector('.ask-opts');
    for (const option of (ev.options || []).filter(Boolean)) {
      const b = el(`<button type="button" class="ask-opt"></button>`);
      b.textContent = option;
      b.onclick = () => {
        if (!active || S.busy) return;
        wrap.querySelectorAll('button').forEach((x) => { x.disabled = true; });
        const answered = el(`<div class="ask-answered"></div>`);
        answered.textContent = `You: ${option}`;
        wrap.appendChild(answered);
        sendMessage(option, { viaComposer: false });
      };
      opts.appendChild(b);
    }
    if (!active) {
      wrap.querySelectorAll('button').forEach((b) => { b.disabled = true; });
      const note = el(`<div class="ask-answered">Answered in the conversation</div>`);
      wrap.appendChild(note);
    }
    ctx.askEl.appendChild(wrap);
    scrollFeed();
  }

  function finalizeStream(ctx, { steps = 0, failed = false } = {}) {
    if (!ctx || !ctx.active) return;
    ctx.active = false;
    if (ctx.row) {
      const hasContent = !!ctx.raw.trim()
        || ctx.segments?.children.length
        || ctx.artifacts?.children.length
        || ctx.sources?.children.length
        || ctx.askEl?.children.length
        || !ctx.errorEl?.hidden;
      if (ctx.activity) {
        ctx.activity.innerHTML = '';
        ctx.activity.classList.remove('has-steps');
      }
      if (!hasContent) ctx.row.remove();
    }
    if (S.streamThread === ctx.thread) {
      S.streamTurnId = null;
      S.streamThread = null;
      S.serverTurnId = null;
      S.busy = false;
      S.activity = null;
      setBusy(false);
    }
    scrollFeed();
    loadNotifications().catch(() => {});
    loadThreads().catch(() => {});
    // Record the stored id without repainting the live reply.
    api(`/api/activity?thread=${encodeURIComponent(S.activeThread)}`).then((data) => {
      const last = data?.lastMessage?.id || '';
      if (last) S.lastMessageId = last;
    }).catch(() => {});
    if (!S.messages.some((m) => m.role !== 'divider')) renderSuggestions();
    if (failed) toast('Chalk’s reply ended early. You can ask again.', 'info');
    window.dispatchEvent(new CustomEvent('chalk-turn-finished', { detail: { thread: ctx.thread } }));
  }

  async function readNdjson(res, onLine) {
    const reader = res.body.getReader();
    const decoder = new TextDecoder();
    let buf = '';
    for (;;) {
      const { value, done } = await reader.read();
      if (done) break;
      buf += decoder.decode(value, { stream: true });
      let nl;
      while ((nl = buf.indexOf('\n')) >= 0) {
        onLine(buf.slice(0, nl));
        buf = buf.slice(nl + 1);
      }
    }
    buf += decoder.decode();
    if (buf.trim()) onLine(buf);
  }

  function stopStreaming() {
    if (!S.streamTurnId && !S.serverTurnId) return;
    const id = S.streamTurnId || S.serverTurnId;
    S.activity = { label: 'Stopping', phase: 'stopping' };
    renderActivity();
    if (id) {
      fetch('/api/chat/stop', {
        method: 'POST', credentials: 'same-origin',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ turn: id }),
      }).catch(() => {});
    }
    setTimeout(() => { refreshActivity({ syncThread: true }).catch(() => {}); }, 900);
  }

  async function attachTurn(turnId, threadId) {
    if (!turnId) return;
    if (S.streamTurnId === turnId && S.streamThread === threadId) return;
    if (S.activeThread !== threadId) return;
    abortStream();
    const ctrl = new AbortController();
    S.streamAbort = ctrl;
    S.streamTurnId = turnId;
    S.streamThread = threadId;
    S.serverTurnId = turnId;
    if (!S.activity) S.activity = { label: 'Thinking', phase: 'thinking' };
    setBusy(true);
    const ctx = makeStreamCtx(threadId);
    try {
      const res = await fetch(`/api/chat/turn/${encodeURIComponent(turnId)}?offset=0`, { credentials: 'same-origin', signal: ctrl.signal });
      if (!res.ok) {
        if (S.streamThread === threadId) {
          S.streamTurnId = null;
          S.streamThread = null;
          S.serverTurnId = null;
          S.busy = false;
          S.activity = null;
          setBusy(false);
          await loadThread(threadId, { preserve: true });
        }
        return;
      }
      await readNdjson(res, (line) => {
        if (!line.trim()) return;
        let ev;
        try { ev = JSON.parse(line); } catch { return; }
        if (S.activeThread === threadId) handleEvent(ev, ctx);
      });
    } catch (e) {
      if (e.name !== 'AbortError' && S.activeThread === threadId) {
        if (ctx.row) addBubbleError(ctx, 'Lost the connection to that reply.');
        else toast('Lost the connection to that reply.', 'error');
        finalizeStream(ctx, { failed: true });
      }
    } finally {
      if (S.streamTurnId === turnId) {
        S.streamTurnId = null;
        S.streamThread = null;
      }
      if (ctx.active && S.activeThread === threadId && !ctrl.signal.aborted) {
        finalizeStream(ctx);
      }
    }
  }

  function applyServerActivity(activeTurn) {
    const id = activeTurn?.id || null;
    S.serverTurnId = id;
    if (id) {
      const status = activeTurn.status || {};
      S.activity = { label: status.label || 'Thinking', phase: status.phase || 'thinking' };
      S.busy = true;
      renderActivity();
      if (S.streamTurnId !== id) attachTurn(id, S.activeThread).catch(() => {});
    } else if (!S.streamTurnId) {
      S.busy = false;
      S.activity = null;
      renderActivity();
    }
  }

  async function refreshActivity({ syncThread = false } = {}) {
    const thread = S.activeThread;
    const data = await api(`/api/activity?thread=${encodeURIComponent(thread)}`);
    if (S.activeThread !== thread) return data;
    const active = data?.activeTurn || null;
    const last = data?.lastMessage?.id || '';
    if (active) {
      if (S.serverTurnId !== active.id && !S.streamTurnId) {
        await loadThread(thread, { preserve: true }).catch(() => {});
      }
      applyServerActivity(active);
    } else if (!S.streamTurnId) {
      S.serverTurnId = null;
      S.busy = false;
      S.activity = null;
      setBusy(false);
    }
    if (!active && !S.streamTurnId && last && last !== S.lastMessageId) {
      if (syncThread) {
        await loadThread(thread, { preserve: true });
        if (data?.lastMessage?.proactive) toast('New message from Chalk', 'info');
      } else {
        S.lastMessageId = last;
      }
    }
    return data;
  }

  function renderFeed(messages, { activeTurn = null, preserve = false } = {}) {
    const feed = $('feed');
    const sc = $('feed-wrap');
    const beforeTop = sc.scrollTop;
    const wasBottom = sc.scrollHeight - sc.scrollTop - sc.clientHeight < 180;
    feed.innerHTML = '';
    S.messages = Array.isArray(messages) ? messages : [];
    if (S.threadHasMore) feed.appendChild(loadEarlierButton());
    const lastIndex = S.messages.length - 1;
    S.messages.forEach((m, index) => {
      const row = renderMessage(m, { answerable: index === lastIndex });
      if (row) feed.appendChild(row);
    });
    const hasConversation = S.messages.some((m) => m.role !== 'divider');
    if (!hasConversation) feed.appendChild(emptyWelcome());
    renderSuggestions();
    if (hasConversation) hideEmpty();
    else $('view-chat')?.classList.add('is-empty');
    if (preserve) {
      sc.scrollTop = wasBottom ? sc.scrollHeight : beforeTop;
    } else if (wasBottom || !messages?.length) {
      sc.scrollTop = sc.scrollHeight;
      requestAnimationFrame(() => { sc.scrollTop = sc.scrollHeight; });
    }
    const last = [...S.messages].reverse().find((m) => m.role !== 'divider');
    S.lastMessageId = last?.id || S.lastMessageId;
    if (activeTurn) applyServerActivity(activeTurn);
  }

  function loadEarlierButton() {
    const b = el(`<button type="button" class="load-earlier">Show earlier messages</button>`);
    b.onclick = async () => {
      if (S.busy) { toast('Let Chalk finish this reply first.', 'info'); return; }
      b.disabled = true;
      const sc = $('feed-wrap');
      const beforeHeight = sc.scrollHeight;
      const beforeTop = sc.scrollTop;
      try {
        const data = await api(`/api/thread?thread=${encodeURIComponent(S.activeThread)}&limit=150&before=${S.threadStart}`);
        const older = data.messages || [];
        S.threadStart = data.start || 0;
        S.threadHasMore = !!data.hasMore;
        const all = older.concat(S.messages);
        renderFeed(all, { preserve: true });
        sc.scrollTop = sc.scrollHeight - beforeHeight + beforeTop;
      } catch (e) {
        toast(e.message, 'error');
        b.disabled = false;
      }
    };
    return b;
  }

  function renderMessage(m, { answerable = false } = {}) {
    if (!m || !m.role) return null;
    if (m.role === 'divider') {
      return el(`<div class="topic-divider" role="separator"><span class="td-line"></span><span class="td-label">${esc(m.content || 'New topic')}</span><span class="td-line"></span></div>`);
    }
    if (m.role === 'user') {
      const row = el(`<div class="msg-row user"><div class="msg-main"><div class="msg-head"><span class="msg-time"></span><span class="msg-author">You</span></div><div class="bubble"><div class="msg-images"></div><div class="bubble-text"></div></div></div></div>`);
      row.querySelector('.msg-time').textContent = fmtMessageTime(m.at);
      row.querySelector('.msg-images').outerHTML = renderImageStrip(m.images || []);
      row.querySelector('.bubble-text').innerHTML = renderMarkdown(m.content || '');
      return row;
    }
    const row = assistantRow();
    const bubble = row.querySelector('.bubble');
    row.querySelector('.msg-time').textContent = fmtMessageTime(m.at);
    const segments = row.querySelector('.segments');
    const artifacts = row.querySelector('.artifacts');
    const sources = row.querySelector('.sources');
    const askSlot = row.querySelector('.ask-slot');
    let lastAsk = null;
    for (const a of m.actions || []) {
      if (a.type === 'artifact') addArtifact(artifacts, a);
      else if (a.type === 'sources') addSources(sources, a.items || []);
      else if (a.type === 'ask') lastAsk = a;
    }
    const hasSegments = Array.isArray(m.segments) && m.segments.length;
    const askQuestion = lastAsk ? readText(lastAsk.question) : '';
    if (hasSegments) {
      for (const seg of m.segments) {
        if (!seg) continue;
        if (seg.type === 'today') {
          const summary = readText(seg.text);
          if (summary && summary !== askQuestion) {
            const textNode = el(`<div class="bubble-text"></div>`);
            textNode.innerHTML = renderMarkdown(seg.text);
            segments.appendChild(textNode);
          }
          segments.appendChild(renderTodayCard(seg));
        } else if (seg.type === 'panel' && seg.panel) {
          segments.appendChild(renderPanel(seg.panel, { compact: true }));
        } else if (seg.type === 'text' && readText(seg.text) && readText(seg.text) !== askQuestion) {
          const textNode = el(`<div class="bubble-text"></div>`);
          textNode.innerHTML = renderMarkdown(seg.text);
          segments.appendChild(textNode);
        }
      }
    } else if (readText(m.content) && readText(m.content) !== askQuestion) {
      const textNode = el(`<div class="bubble-text"></div>`);
      textNode.innerHTML = renderMarkdown(m.content);
      segments.appendChild(textNode);
    }
    if (lastAsk) renderAsk({ askEl: askSlot }, lastAsk, answerable);
    if (m.stopped) {
      const stopped = el(`<span class="msg-stopped">Stopped</span>`);
      artifacts.appendChild(stopped);
    }
    const hasContent = segments.children.length || artifacts.children.length || sources.children.length || askSlot.children.length;
    if (!hasContent) return null;
    return row;
  }

  // The little block under the daily summary in chat: the way into the Today report without
  // turning the whole message into a giant card.
  function renderTodayCard(seg) {
    const cards = Number(seg.cards) || 0;
    const node = el(`<div class="today-card"><span class="today-card-sun" aria-hidden="true"></span><span class="today-card-main"><span class="today-card-title"></span><span class="today-card-count" hidden></span></span><button type="button" class="today-card-open" data-open-today aria-label="Open today">Open today <svg viewBox="0 0 24 24" width="12" height="12" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M7 17 17 7M8 7h9v9"/></svg></button></div>`);
    node.querySelector('.today-card-sun').innerHTML = `<svg viewBox="0 0 24 24" width="15" height="15" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="4.3"/><path d="M19.5 12H21.7M17.3 17.3l1.56 1.56M12 19.5v2.2M6.7 17.3l-1.56 1.56M4.5 12H2.3M6.7 6.7 5.14 5.14M12 4.5V2.3M17.3 6.7l1.56-1.56"/></svg>`;
    node.querySelector('.today-card-title').textContent = readText(seg.title) || 'Your day';
    if (cards > 0) {
      const count = node.querySelector('.today-card-count');
      count.textContent = `${cards} ${cards === 1 ? 'thing' : 'things'}, made for you`;
      count.hidden = false;
    }
    return node;
  }

  function ensureThreadLoaded(threadId = S.activeThread) {
    if (S.activeThread === threadId && S.threadLoaded) return Promise.resolve();
    if (S.threadLoading && S.threadLoadingFor === threadId) return S.threadLoading;
    const task = loadThread(threadId);
    const wrapped = task.finally(() => {
      if (S.threadLoading === wrapped) {
        S.threadLoading = null;
        S.threadLoadingFor = '';
      }
    });
    S.threadLoading = wrapped;
    S.threadLoadingFor = threadId;
    return wrapped;
  }

  async function loadThread(threadId = S.activeThread, { preserve = false, quiet = false } = {}) {
    if (S.activeThread !== threadId) return null;
    const data = await api(`/api/thread?thread=${encodeURIComponent(threadId)}&limit=300`);
    if (S.activeThread !== threadId) return data;
    S.threadLoaded = true;
    S.threadStart = data?.start || 0;
    S.threadHasMore = !!data?.hasMore;
    if (data?.thread && data.thread.id) {
      const index = S.threads.findIndex((t) => t.id === data.thread.id);
      if (index >= 0) S.threads[index] = { ...S.threads[index], ...data.thread };
    }
    const activeTurn = data?.activeTurn || null;
    renderFeed(data?.messages || [], { preserve, activeTurn: null });
    if (activeTurn) applyServerActivity(activeTurn);
    else if (!S.streamTurnId) {
      S.serverTurnId = null;
      S.busy = false;
      S.activity = null;
      setBusy(false);
    }
    const last = [...(data?.messages || [])].reverse().find((m) => m.role !== 'divider');
    S.lastMessageId = last?.id || '';
    if (!quiet) scrollFeed(true);
    return data;
  }

  async function sendMessage(text, { viaComposer = true, voice = false } = {}) {
    text = readText(text);
    const thread = S.activeThread;
    const images = S.attachments.map(({ mime, data, name }) => ({ mime, data, name }));
    if (!text && !images.length) return;
    if (S.busy) { toast('Chalk is still working on the last message.', 'error'); return; }
    if (!S.threadLoaded) {
      try {
        await ensureThreadLoaded(thread);
      } catch (e) {
        toast(e.message || 'Could not open that conversation.', 'error');
        return;
      }
      if (S.activeThread !== thread) return;
    }
    S.busy = true;
    S.serverTurnId = null;
    S.activity = { label: 'Thinking', phase: 'thinking' };
    renderActivity();
    const input = $('composer-input');
    if (viaComposer) {
      input.value = '';
      autosize(input);
      updateComposer();
    }
    S.attachments = [];
    renderAttachments();
    updateComposer();
    renderSuggestions();

    const userRow = appendUserMessage(text, images);
    const localUser = { id: `local_user_${Date.now()}`, role: 'user', content: text, images, at: Math.floor(Date.now() / 1000) };
    S.messages.push(localUser);
    const turnId = `turn_${(crypto.randomUUID?.() || `${Date.now().toString(36)}${Math.random().toString(36).slice(2)}`).replace(/[^a-zA-Z0-9]/g, '')}`.slice(0, 60);
    try {
      const body = { message: text, thread, images, turnId };
      if (voice) body.voice = true;
      const started = await api('/api/chat', { method: 'POST', body });
      const id = started?.turnId || turnId;
      if (S.activeThread === thread) {
        S.serverTurnId = id;
        await attachTurn(id, thread);
      }
    } catch (e) {
      if (S.activeThread !== thread) return;
      S.busy = false;
      S.serverTurnId = null;
      S.activity = null;
      setBusy(false);
      userRow.remove();
      S.messages = S.messages.filter((m) => m.id !== localUser.id);
      if (viaComposer) {
        input.value = text;
        autosize(input);
        S.attachments = images.map((image) => ({ ...image, preview: `data:${image.mime};base64,${image.data}` }));
        renderAttachments();
        updateComposer();
      }
      if (e.status === 409) {
        toast('Chalk is still finishing the last message.', 'info');
        if (e.body?.activeTurnId) await attachTurn(e.body.activeTurnId, thread).catch(() => {});
        else await refreshActivity().catch(() => {});
      } else {
        toast(e.message || 'Something went wrong.', 'error');
      }
      loadThread(thread, { preserve: true }).catch(() => {});
    }
  }

  function appendUserMessage(text, images = []) {
    hideEmpty();
    const feed = $('feed');
    const row = el(`<div class="msg-row user"><div class="msg-main"><div class="msg-head"><span class="msg-time"></span><span class="msg-author">You</span></div><div class="bubble"><div class="msg-images"></div><div class="bubble-text"></div></div></div></div>`);
    row.querySelector('.msg-time').textContent = fmtTimeShort(Math.floor(Date.now() / 1000));
    row.querySelector('.msg-images').outerHTML = renderImageStrip(images);
    row.querySelector('.bubble-text').innerHTML = renderMarkdown(text);
    feed.appendChild(row);
    scrollFeed(true);
    return row;
  }

  // ───────────────────────── Today ─────────────────────────
  async function loadToday({ quiet = false } = {}) {
    try {
      const data = await api('/api/today');
      S.today = data || null;
      S.todayLoadedAt = Date.now();
      window.ChalkToday?.attach(S.today);
      if (S.todayOpen) renderToday();
      const status = data?.view?.status || '';
      if (status === 'generating' || status === 'preparing' || data?.ready === false) {
        if (!quiet) scheduleTodayPoll();
      }
    } catch (e) {
      if (!quiet) {
        S.today = S.today || { error: e.message };
        if (S.todayOpen) renderToday();
      }
    }
  }

  function todayStatusLine() {
    const view = S.today?.view || {};
    if (S.today?.error) return { text: 'Could not reach today', tone: 'warn' };
    if (S.todayRefreshing || view.status === 'generating') return { text: 'Preparing your briefing', tone: 'busy' };
    if (view.status === 'preparing') return { text: 'Chalk is shaping the rest of your day', tone: 'busy' };
    if (view.status === 'failed') return { text: 'Preparing a simpler view', tone: 'warn' };
    const live = window.ChalkToday?.status(S.today);
    if (live) return live;
    if (view.readyAt) return { text: `Ready at ${fmtTimeShort(view.readyAt)}`, tone: 'ready' };
    if (S.today?.ready) return { text: 'Your briefing is ready', tone: 'ready' };
    return { text: 'Chalk is preparing your day', tone: 'busy' };
  }

  function scheduleTodayPoll() {
    if (S.todayPoll) clearInterval(S.todayPoll);
    let tries = 0;
    S.todayPoll = setInterval(async () => {
      tries += 1;
      if (document.hidden && tries < 30) return;
      try {
        const data = await api('/api/today');
        S.today = data || null;
        S.todayLoadedAt = Date.now();
        window.ChalkToday?.attach(S.today);
        if (S.todayOpen) renderToday();
        const status = data?.view?.status;
        if (data?.ready || status === 'ready' || status === 'failed' || tries > 30) {
          clearInterval(S.todayPoll);
          S.todayPoll = null;
          if (data?.ready) toast('Your day is ready', 'success');
        }
      } catch {
        if (tries > 30) {
          clearInterval(S.todayPoll);
          S.todayPoll = null;
        }
      }
    }, 4000);
  }

  async function refreshToday() {
    if (S.todayRefreshing) return;
    S.todayRefreshing = true;
    if (S.today?.view) S.today.view.status = 'generating';
    renderToday();
    try {
      await api('/api/today/refresh', { method: 'POST', body: {} });
      toast('Chalk is preparing a fresh briefing', 'info');
      scheduleTodayPoll();
    } catch (e) {
      toast(e.message, 'error');
      if (S.today?.view) S.today.view.status = 'preparing';
    } finally {
      S.todayRefreshing = false;
      if (S.todayOpen) renderToday();
    }
  }

  function widgetLayoutClass(widget, index, hasHero) {
    if (!hasHero && (widget.kind === 'agenda' || index === 0)) return 'hero';
    if (!hasHero && widget.size === 'wide') return 'hero';
    if (index === 1) return 'side';
    return 'small';
  }

  function widgetHTML(widget, index, hasHero, extraClass = '') {
    const accent = normalizeAccent(widget.accent);
    const layout = widgetLayoutClass(widget, index, hasHero);
    const rows = Array.isArray(widget.rows) ? widget.rows : [];
    const widgetId = layout === 'hero' ? ' id="today-agenda"' : '';
    const custom = window.ChalkToday?.widget({ ...widget, rows }, layout, extraClass, widgetId);
    if (custom) return custom;
    return `<section class="widget ${layout}${extraClass} accent-${accent} kind-${esc(widget.kind || 'note')}"${widgetId}>
      <header class="widget-head">
        <span class="widget-icon" aria-hidden="true">${widgetIcon(widget.kind)}</span>
        <div class="widget-title-wrap"><h2>${esc(widget.title || titleCase(widget.kind || 'Today'))}</h2>${widget.subtitle ? `<p>${esc(widget.subtitle)}</p>` : ''}</div>
      </header>
      ${rows.length ? renderRows(rows) : '<p class="widget-empty">Nothing here yet.</p>'}
    </section>`;
  }

  function fallbackAgendaRows(agenda) {
    return (agenda || []).map((item) => ({
      kind: 'agenda',
      value: item.startTime ? fmtClock(item.startTime) : 'Anytime',
      text: item.title || 'Untitled',
      detail: [titleCase(item.kind || 'event'), item.location].filter(Boolean).join(' · '),
    }));
  }

  function renderToday() {
    const box = $('today-content');
    if (!box) return;
    if (!S.today) {
      box.innerHTML = `<div class="view-error"><h1>Couldn’t load Today.</h1><button type="button" class="btn" id="today-retry">Try again</button></div>`;
      $('today-retry')?.addEventListener('click', () => loadToday());
      return;
    }
    const data = S.today;
    const view = data.view || {};
    const ready = !!data.ready && Array.isArray(view.widgets) && view.widgets.length > 0;
    const status = todayStatusLine();
    const dateLabel = data.dateLabel || fmtDateLong(data.date || todayISO());
    const name = data.name || S.user?.name || '';
    const greet = data.greeting ? `${data.greeting}${name && name !== 'there' ? `, ${String(name).split(/\s+/)[0]}` : ''}.` : greeting();
    const summary = ready ? (view.summary || '') : '';
    const refreshLabel = S.todayRefreshing || view.status === 'generating' ? 'Preparing…' : 'Refresh';
    const refreshIcon = S.todayRefreshing || view.status === 'generating' ? '<span class="mini-spinner"></span>' : icon('refresh', 14);

    let body;
    if (ready) {
      let hasHero = false;
      const total = view.widgets.length;
      body = `<div class="today-grid">${view.widgets.map((widget, index) => {
        const layout = widgetLayoutClass(widget, index, hasHero);
        let extra = '';
        if (layout === 'small') {
          const tailPosition = index - 2;
          const afterLead = total - 3;
          if (tailPosition === 0) extra = ' tail-lead';
          else if (afterLead === 1) extra = ' tail-full';
          else if (afterLead === 2) extra = ' tail-half';
        }
        const html = widgetHTML(widget, index, hasHero, extra);
        if (layout === 'hero') hasHero = true;
        return html;
      }).join('')}</div>`;
    } else {
      const rows = fallbackAgendaRows(data.agenda || []);
      const failed = data.error || view.status === 'failed';
      const heading = failed ? 'Couldn’t prepare Today' : 'Preparing Today';
      body = `<div class="today-grid is-fallback">
        <section class="widget hero kind-agenda accent-mint" id="today-agenda">
          <header class="widget-head"><span class="widget-icon" aria-hidden="true">${widgetIcon('agenda')}</span><div class="widget-title-wrap"><h2>Today</h2><p>${esc(fmtDateLong(data.date || todayISO()) || '')}</p></div></header>
          ${rows.length ? (window.ChalkToday?.fallbackAgenda ? window.ChalkToday.fallbackAgenda(data.agenda) : renderRows(rows)) : `<div class="widget-empty-state"><span class="empty-sun">${icon('sun', 20)}</span><p>Nothing on the calendar.</p></div>`}
        </section>
        <aside class="preparing-card${failed ? ' failed' : ''}">
          <span class="preparing-orbit" aria-hidden="true"><span></span></span>
          <h2>${esc(heading)}</h2>
          <div class="preparing-lines" aria-hidden="true"><span></span><span></span><span></span></div>
          <button type="button" class="btn small" id="today-prepare-refresh">${refreshIcon} ${refreshLabel}</button>
        </aside>
      </div>`;
    }

    const facts = Number(data.memoryFacts || 0);
    const agendaCount = (data.agenda || []).length;
    box.innerHTML = `<div class="today-head">
      <div class="today-heading">
        <p class="today-date">${esc(dateLabel)}</p>
        <h1>${esc(greet)}</h1>
        ${summary ? `<p class="today-summary">${esc(summary)}</p>` : ''}
        <div class="today-meta">
          <span class="today-status ${status.tone}"${status.title ? ` title="${esc(status.title)}"` : ''}><span class="status-dot" aria-hidden="true"></span>${status.since ? `<span data-tick="since" data-at="${status.since}">${esc(status.text)}</span>` : esc(status.text)}</span>
          ${(window.ChalkToday?.metaHTML(data) || '') ? `<span class="meta-sep" aria-hidden="true"></span>${window.ChalkToday.metaHTML(data)}` : ''}
        </div>
      </div>
      <button type="button" class="refresh-btn" id="today-refresh" ${S.todayRefreshing || view.status === 'generating' ? 'disabled' : ''}>${refreshIcon}<span>${refreshLabel}</span></button>
    </div>
    ${body}`;
    $('today-refresh')?.addEventListener('click', refreshToday);
    window.ChalkToday?.afterRender();
    $('today-prepare-refresh')?.addEventListener('click', refreshToday);
  }

  // ───────────────────────── Feed ─────────────────────────
  // A news feed Chalk writes for the person: stories from what they follow, a rundown reader
  // inside Chalk, and thumbs that teach it. Costs almost nothing: the server finds stories without
  // the model, picks them with one small call, and writes a rundown only when one is opened.
  async function loadFeed({ quiet = false } = {}) {
    try {
      const data = await api('/api/feed');
      S.feed = data || null;
      S.feedInterests = data?.interests || [];
      S.feedLoadedAt = Date.now();
      if (S.view === 'feed' && !S.reader) renderFeedView();
      if (data?.feed?.status === 'refreshing') scheduleFeedPoll();
    } catch (e) {
      if (!quiet) {
        S.feed = S.feed || { error: e.message };
        if (S.view === 'feed') renderFeedView();
      }
    }
  }

  function feedTopics() {
    const set = [];
    const learned = S.feed?.learnedTopics || [];
    for (const topic of (S.feed?.feed?.topics || []).concat(S.feedInterests || [], learned)) {
      const clean = readText(topic);
      if (clean && !set.some((t) => t.toLowerCase() === clean.toLowerCase())) set.push(clean);
    }
    return set;
  }

  function findFeedItem(id) {
    return (S.feed?.feed?.items || []).find((item) => item.id === id) || null;
  }

  function storyTime(item) {
    return item.publishedAt ? ago(item.publishedAt) : '';
  }

  function voteButtons(item) {
    const up = item.vote === 'up';
    const down = item.vote === 'down';
    return `<span class="vote-row" role="group" aria-label="Rate this story">
      <button type="button" class="vote-btn${up ? ' on' : ''}" data-feed-vote="up" data-feed-id="${esc(item.id)}" aria-pressed="${up}" aria-label="More like this" title="More like this">${icon(up ? 'thumbUpFill' : 'thumbUp', 16)}</button>
      <button type="button" class="vote-btn${down ? ' on' : ''}" data-feed-vote="down" data-feed-id="${esc(item.id)}" aria-pressed="${down}" aria-label="Less like this" title="Less like this">${icon('thumbDown', 16)}</button>
    </span>`;
  }

  function storyImage(item, cls = '') {
    const src = safeUrl(item.image);
    return src ? `<div class="story-img ${cls}"><img loading="lazy" decoding="async" referrerpolicy="no-referrer" src="${esc(src)}" alt="" onerror="this.parentNode.remove()"></div>` : '';
  }

  function storyCard(item, index) {
    if (!item) return '';
    if (item.vote === 'down') {
      return `<div class="story-hidden"><span>Fewer stories like this.</span><button type="button" class="link-btn" data-feed-vote="down" data-feed-id="${esc(item.id)}">Undo</button></div>`;
    }
    const accent = normalizeAccent(item.accent);
    const hero = index === 0;
    const time = storyTime(item);
    const blurb = readText(item.summary);
    const topic = readText(item.topic);
    return `<article class="story accent-${accent}${hero ? ' hero' : ''}${item.image ? ' has-img' : ''}" data-story="${esc(item.id)}" tabindex="0" role="link" aria-label="Read: ${esc(item.title || 'story')}">
      ${storyImage(item)}
      <div class="story-body">
        <div class="story-meta">
          <span class="story-source">${esc(item.source || 'News')}</span>${time ? `<span class="meta-dot" aria-hidden="true">·</span><span>${esc(time)}</span>` : ''}
        </div>
        <h2>${esc(item.title || 'Untitled')}</h2>
        ${blurb ? `<p class="story-blurb">${esc(blurb)}</p>` : ''}
        <div class="story-foot">
          ${topic ? `<span class="story-topic">${esc(topic)}</span>` : '<span></span>'}
          ${voteButtons(item)}
        </div>
      </div>
    </article>`;
  }

  function feedSkeleton() {
    const row = '<div class="story skeleton-feed"><div class="story-body"><div class="skeleton skeleton-line short"></div><div class="skeleton skeleton-line wide"></div><div class="skeleton skeleton-line medium"></div></div></div>';
    return `<div class="story-list"><div class="story hero skeleton-feed"><div class="story-body"><div class="skeleton skeleton-line short"></div><div class="skeleton skeleton-line wide"></div><div class="skeleton skeleton-line wide"></div><div class="skeleton skeleton-line medium"></div></div></div>${row}${row}${row}</div>`;
  }

  function renderFeedView() {
    const box = $('feed-content');
    if (!box) return;
    if (S.reader) { renderReader(); return; }
    if (!S.feed) {
      box.innerHTML = `<div class="view-error"><h1>Couldn’t load the feed.</h1><button type="button" class="btn" id="feed-retry">Try again</button></div>`;
      $('feed-retry')?.addEventListener('click', () => loadFeed());
      return;
    }
    const data = S.feed;
    const feed = data.feed || {};
    const enabled = data.enabled !== false;
    const items = Array.isArray(feed.items) ? feed.items : [];
    const topics = feedTopics();
    if (S.feedTopic !== 'all' && !topics.some((t) => t.toLowerCase() === S.feedTopic.toLowerCase())) S.feedTopic = 'all';
    const filtered = S.feedTopic === 'all'
      ? items
      : items.filter((item) => String(item.topic || '').toLowerCase() === S.feedTopic.toLowerCase());
    const refreshing = !!S.feedRefreshing || feed.status === 'refreshing';
    const failed = (feed.status === 'failed' && !items.length) || !!data.error;
    const statusText = !enabled ? 'Feed is off'
      : refreshing ? 'Finding stories'
      : failed ? 'The last refresh didn’t finish'
      : feed.generatedAt ? `Updated ${ago(feed.generatedAt)}` : '';

    let content;
    if (!enabled) {
      content = `<div class="feed-state-card"><span class="state-icon">${icon('inbox', 22)}</span><h2>Feed is off.</h2><button type="button" class="btn primary" data-open-settings-section="today">Open settings</button></div>`;
    } else if (refreshing && !items.length) {
      content = feedSkeleton();
    } else if (!items.length) {
      content = `<div class="feed-state-card"><span class="state-icon">${icon('sun', 22)}</span><h2>No stories yet.</h2><button type="button" class="btn primary" id="feed-refresh">Find stories</button></div>`;
    } else if (!filtered.length) {
      content = `<div class="feed-state-card"><span class="state-icon">${icon('search', 22)}</span><h2>Nothing in “${esc(S.feedTopic)}”.</h2><button type="button" class="btn" data-feed-topic="all">Show all</button></div>`;
    } else {
      content = `<div class="story-list">${filtered.map(storyCard).join('')}</div>`;
    }

    const note = enabled && feed.note ? `<div class="feed-note"><span>${esc(feed.note)}</span><button type="button" class="link-btn" data-open-settings-section="today">Choose topics</button></div>` : '';

    box.innerHTML = `<div class="feed-head">
      <div>
        <h1>Feed</h1>
      </div>
      <div class="feed-head-actions">
        <span class="feed-status${refreshing ? ' busy' : ''}"><span class="status-dot" aria-hidden="true"></span>${esc(statusText)}</span>
        <button type="button" class="refresh-btn" id="feed-refresh" ${refreshing || !enabled ? 'disabled' : ''}>${refreshing ? '<span class="mini-spinner"></span>' : icon('refresh', 14)}<span>${refreshing ? 'Refreshing…' : 'Refresh'}</span></button>
      </div>
    </div>
    ${enabled && topics.length ? `<div class="feed-topics" role="group" aria-label="Feed topics">
      <button type="button" class="feed-topic${S.feedTopic === 'all' ? ' active' : ''}" aria-pressed="${S.feedTopic === 'all'}" data-feed-topic="all">All</button>
      ${topics.map((topic) => `<button type="button" class="feed-topic${S.feedTopic.toLowerCase() === topic.toLowerCase() ? ' active' : ''}" aria-pressed="${S.feedTopic.toLowerCase() === topic.toLowerCase()}" data-feed-topic="${esc(topic)}">${esc(topic)}</button>`).join('')}
      <button type="button" class="feed-topic edit" data-open-settings-section="today" title="Choose what you follow">${icon('plus', 12)}<span>Topics</span></button>
    </div>` : ''}
    ${note}
    ${content}`;
    $('feed-refresh')?.addEventListener('click', refreshFeed);
  }

  // ── thumbs ──
  async function voteFeed(id, vote) {
    const item = findFeedItem(id);
    if (!item) return;
    const prior = item.vote || '';
    const next = prior === vote ? 'none' : vote;
    item.vote = next === 'none' ? '' : next;
    if (S.reader?.id === id && S.reader.item) S.reader.item.vote = item.vote;
    if (S.view === 'feed') renderFeedView();
    try {
      await api(`/api/feed/items/${encodeURIComponent(id)}/vote`, { method: 'POST', body: { vote: next } });
    } catch (e) {
      item.vote = prior;
      if (S.reader?.id === id && S.reader.item) S.reader.item.vote = prior;
      if (S.view === 'feed') renderFeedView();
      toast(e.message, 'error');
    }
  }

  // ── reader ──
  async function openStory(id) {
    const item = findFeedItem(id);
    if (!item) return;
    S.feedScroll = $('feed-scroll')?.scrollTop || 0;
    S.reader = { id, item, state: 'loading' };
    renderFeedView();
    $('feed-scroll')?.scrollTo({ top: 0 });
    try {
      const data = await api(`/api/feed/items/${encodeURIComponent(id)}/story`);
      if (S.reader?.id !== id) return;
      S.reader = { id, item: Object.assign(item, data.item || {}), story: data.story, state: 'ready' };
    } catch (e) {
      if (S.reader?.id !== id) return;
      S.reader = { id, item, state: 'error', error: e.message };
    }
    renderFeedView();
  }

  function closeStory() {
    S.reader = null;
    renderFeedView();
    requestAnimationFrame(() => $('feed-scroll')?.scrollTo({ top: S.feedScroll || 0 }));
  }

  function storySectionHtml(sec) {
    const callout = /why it matters/i.test(sec.title) ? ' callout' : '';
    return `<section class="reader-sec${callout}">
      <h2>${esc(sec.title)}</h2>
      ${(sec.paragraphs || []).map((p) => `<p>${esc(p)}</p>`).join('')}
      ${(sec.bullets || []).length ? `<ul>${sec.bullets.map((b) => `<li>${esc(b)}</li>`).join('')}</ul>` : ''}
    </section>`;
  }

  function renderReader() {
    const box = $('feed-content');
    const r = S.reader;
    if (!box || !r) return;
    const item = r.item;
    const accent = normalizeAccent(item.accent);
    const story = r.story;
    const original = safeUrl(item.url);
    const meta = [item.topic, item.source, storyTime(item), story?.readMinutes ? `${story.readMinutes} min read` : ''].map(readText).filter(Boolean);
    let body;
    if (r.state === 'loading') {
      body = `<div class="reader-loading" aria-live="polite"><span class="mini-spinner"></span><span>Chalk is reading this one…</span></div>
        <div class="skeleton skeleton-line wide"></div><div class="skeleton skeleton-line wide"></div><div class="skeleton skeleton-line medium"></div><div class="skeleton skeleton-line wide"></div><div class="skeleton skeleton-line short"></div>`;
    } else if (r.state === 'error') {
      body = `<div class="reader-error"><p>${esc(r.error || 'Chalk couldn’t read that story.')}</p><div class="reader-error-actions"><button type="button" class="btn small" data-feed-reader-retry>Try again</button>${original ? `<a class="btn small ghost" href="${esc(original)}" target="_blank" rel="noopener noreferrer">Open the original ${icon('external', 12)}</a>` : ''}</div></div>`;
    } else {
      const sources = (story.sources || []).filter(Boolean);
      const sourceLine = sources.length
        ? `Rundown written by Chalk from reporting by ${sources.length === 1 ? esc(sources[0]) : `${sources.slice(0, -1).map(esc).join(', ')} and ${esc(sources[sources.length - 1])}`}.`
        : 'Rundown written by Chalk.';
      body = `${story.tldr ? `<section class="reader-tldr"><span class="reader-label">The rundown</span><p>${esc(story.tldr)}</p></section>` : ''}
        ${(story.sections || []).map(storySectionHtml).join('')}
        ${story.limited ? '<p class="reader-note">Chalk could only see part of this story, so this rundown is short on detail.</p>' : ''}
        <footer class="reader-foot">
          <p class="reader-sources">${sourceLine}</p>
          <div class="reader-foot-row">
            <span class="reader-rate"><span>Was this useful?</span>${voteButtons(item)}</span>
            ${original ? `<a class="reader-orig" href="${esc(original)}" target="_blank" rel="noopener noreferrer">Read the original at ${esc(item.source || hostOf(original) || 'the source')} ${icon('external', 12)}</a>` : ''}
          </div>
        </footer>`;
    }
    box.innerHTML = `<div class="reader-wrap accent-${accent}">
      <div class="reader-bar">
        <button type="button" class="reader-back" data-feed-reader-back>${icon('chevronLeft', 16)}<span>For you</span></button>
        <span class="reader-bar-votes">${voteButtons(item)}</span>
      </div>
      <article class="reader">
        <p class="reader-meta">${meta.map(esc).join('<span class="meta-dot" aria-hidden="true">·</span>')}</p>
        <h1>${esc(item.title || 'Untitled')}</h1>
        ${storyImage(item, 'reader-img')}
        ${body}
      </article>
    </div>`;
  }

  function scheduleFeedPoll() {
    if (S.feedPoll) clearInterval(S.feedPoll);
    let tries = 0;
    S.feedPoll = setInterval(async () => {
      tries += 1;
      if (document.hidden && tries < 30) return;
      try {
        const data = await api('/api/feed');
        S.feed = data || null;
        S.feedLoadedAt = Date.now();
        const status = data?.feed?.status;
        if (S.view === 'feed' && !S.reader) renderFeedView();
        if (status === 'ready' || status === 'failed' || tries > 30) {
          clearInterval(S.feedPoll);
          S.feedPoll = null;
          S.feedRefreshing = false;
          if (status === 'ready') toast('Your feed is fresh', 'success');
          if (S.view === 'feed' && !S.reader) renderFeedView();
        }
      } catch {
        if (tries > 30) { clearInterval(S.feedPoll); S.feedPoll = null; S.feedRefreshing = false; }
      }
    }, 4500);
  }

  async function refreshFeed() {
    if (S.feedRefreshing) return;
    S.feedRefreshing = true;
    renderFeedView();
    try {
      const res = await api('/api/feed/refresh', { method: 'POST', body: {} });
      if (res?.status === 'ready') {
        S.feedRefreshing = false;
        toast(res.message || 'Your feed is already up to date.', 'info');
      } else {
        if (S.feed?.feed) S.feed.feed.status = 'refreshing';
        toast('Finding fresh stories', 'info');
        scheduleFeedPoll();
      }
    } catch (e) {
      toast(e.message, 'error');
      S.feedRefreshing = false;
    }
    if (S.view === 'feed') renderFeedView();
  }

  // ───────────────────────── Notifications ─────────────────────────
  async function loadNotifications() {
    try {
      const data = await api('/api/notifications');
      S.notifications = data?.notifications || [];
      S.unread = data?.unread || 0;
      const badge = $('bell-count');
      if (badge) {
        badge.hidden = !S.unread;
        badge.textContent = S.unread > 99 ? '99+' : String(S.unread);
      }
    } catch { /* silent poll */ }
  }

  async function openNotifications() {
    await loadNotifications();
    const body = $('notifications-body');
    const items = S.notifications || [];
    body.innerHTML = `<div class="dlg-head"><div><h2>Notifications</h2></div><button class="dlg-close" type="button" data-close aria-label="Close">${icon('close', 15)}</button></div>
      ${items.length ? items.map((n) => `<div class="note-item ${n.read ? '' : 'unread'}"><span class="note-ic">${icon('spark', 14)}</span><span class="note-main"><span class="note-title"></span><span class="note-body"></span><span class="note-time">${esc(ago(n.createdAt))}</span></span></div>`).join('') : '<div class="agenda-empty">Nothing yet.</div>'}
      <div class="dlg-actions">${items.some((n) => !n.read) ? '<button type="button" class="btn small" id="notes-read-all">Mark all read</button>' : ''}<button type="button" class="btn small primary" data-close>Done</button></div>`;
    Array.from(body.querySelectorAll('.note-item')).forEach((node, i) => {
      const n = items[i];
      node.querySelector('.note-title').textContent = n.title || 'Chalk';
      node.querySelector('.note-body').textContent = n.body || '';
      node.onclick = async () => {
        if (!n.read) {
          try {
            await api(`/api/notifications/${encodeURIComponent(n.id)}/read`, { method: 'POST' });
            n.read = true;
            node.classList.remove('unread');
            loadNotifications();
          } catch { /* ignore */ }
        }
        if (n.actionKind === 'today') {
          $('notifications-dialog')?.close();
          openToday();
          loadToday({ quiet: true }).catch(() => {});
        }
      };
    });
    body.querySelectorAll('[data-close]').forEach((b) => { b.onclick = () => $('notifications-dialog').close(); });
    const all = body.querySelector('#notes-read-all');
    if (all) all.onclick = async () => {
      try {
        await api('/api/notifications/read-all', { method: 'POST' });
        await loadNotifications();
        openNotifications();
      } catch (e) { toast(e.message, 'error'); }
    };
    if (!$('notifications-dialog').open) $('notifications-dialog').showModal();
  }

  // ───────────────────────── Settings ─────────────────────────
  const SETTINGS_SECTIONS = [
    ['chat', 'Chat'],
    ['today', 'Daily'],
    ['calendar', 'Calendar'],
    ['memory', 'Memory'],
    ['tools', 'Tools & connections'],
    ['model', 'Model'],
    ['usage', 'Usage & plan'],
    ['devices', 'Devices & data'],
  ];

  function switchMarkup(name, checked, title, description) {
    return `<label class="setting-toggle">
      <span class="setting-copy"><span class="setting-title">${esc(title)}</span>${description ? `<span class="setting-desc">${esc(description)}</span>` : ''}</span>
      <input type="checkbox" name="${esc(name)}" ${checked ? 'checked' : ''}>
      <span class="switch" aria-hidden="true"></span>
    </label>`;
  }

  function settingsHTML() {
    const settings = S.settings || {};
    const life = S.life || {};
    const owner = !!S.isOwner;
    const canvas = S.canvas || {};
    const canvasConnected = !!canvas.connected;
    const canvasHint = canvas.token_hint || '';
    const memoryThread = S.memoryThread || S.activeThread || 'general';
    const threadOptions = threadsForMemory().map((t) => `<option value="${esc(t.id)}" ${t.id === memoryThread ? 'selected' : ''}>${esc(t.main ? 'Chalk' : t.title || 'Untitled')}</option>`).join('');
    const calendarFeed = life.calendarFeed || settings.calendarFeedUrl || '';
    return `<div class="sheet-head">
      <div class="sheet-title">
        <h2>Settings</h2>
      </div>
      <button class="dlg-close" type="button" data-close aria-label="Close settings">${icon('close', 16)}</button>
    </div>
    <div class="settings-layout">
      <nav class="settings-nav" aria-label="Settings sections">
        ${SETTINGS_SECTIONS.map(([id, label]) => `<button type="button" data-settings-section="${id}" class="${id === S.settingsSection ? 'active' : ''}">${label}</button>`).join('')}
      </nav>
      <div class="settings-scroll" id="settings-scroll">
        <form class="settings-form" id="settings-form">
          <section class="settings-section" id="settings-chat">
            <div class="section-head"><h2>Chat</h2></div>
            <label class="field compact-field"><span>Reply style</span><select name="tutorStyle">${[['concise', 'Short and direct'], ['balanced', 'Balanced'], ['detailed', 'More detail']].map(([v, l]) => `<option value="${v}" ${(settings.tutorStyle || 'concise') === v ? 'selected' : ''}>${l}</option>`).join('')}</select></label>
            ${switchMarkup('adaptiveUi', settings.adaptiveUi !== false, 'Cards in answers', 'Small charts and checklists when they help.')}
          </section>

          <section class="settings-section" id="settings-today">
            <div class="section-head"><h2>Daily</h2><p>The morning briefing, the interest feed, and when Chalk may speak first.</p></div>
            ${switchMarkup('todayEnabled', settings.todayEnabled !== false, 'Daily briefing', 'A short prepared view of the day.')}
            ${switchMarkup('todayNotify', settings.todayNotify !== false, 'Notify me when it’s ready', '')}
            ${switchMarkup('feedEnabled', settings.feedEnabled !== false, 'Interest feed', '')}
            <div class="interest-editor">
              <div class="field-label">Interests</div>
              <div class="interest-chips" id="interest-chips"></div>
              <div class="interest-add">
                <input id="interest-input" type="text" maxlength="40" placeholder="Add an interest, like typography or climate" aria-label="Add an interest">
                <button type="button" class="btn small" id="interest-add">Add</button>
              </div>
            </div>
            <div class="setting-inline">
              <span class="setting-copy"><span class="setting-title">Refresh briefing and feed</span></span>
              <button type="button" class="btn small" id="settings-refresh-daily">Refresh now</button>
            </div>
            <h3 class="settings-subhead">Staying in touch</h3>
            ${switchMarkup('proactiveEnabled', settings.proactiveEnabled !== false, 'Let Chalk message me first', '')}
            <div class="row-2 quiet-row">
              <label class="field compact-field"><span>Do not disturb from</span><input type="time" name="quietStart" value="${esc(settings.quietStart || '22:00')}"></label>
              <label class="field compact-field"><span>Do not disturb until</span><input type="time" name="quietEnd" value="${esc(settings.quietEnd || '07:00')}"></label>
            </div>
          </section>

          <section class="settings-section" id="settings-calendar">
            <div class="section-head"><h2>Calendar</h2></div>
            ${switchMarkup('aiCalendarWrite', settings.aiCalendarWrite !== false, 'Let Chalk edit my calendar', '')}
            <label class="field compact-field"><span>Private iCal feed</span><input id="calendar-feed-url" type="url" placeholder="https://calendar.google.com/calendar/ical/…/basic.ics" value="${esc(calendarFeed)}"></label>
            <p class="settings-note">${life.calendarFeedLastSync ? `Last sync ${esc(ago(life.calendarFeedLastSync))} · ${esc(life.calendarFeedStatus || '')}` : ''}</p>
            <div class="setting-actions"><button type="button" class="btn small" id="calendar-feed-save">Save &amp; sync</button><a class="btn small ghost" href="/api/calendar/export.ics">Export .ics</a></div>
          </section>

          <section class="settings-section" id="settings-memory">
            <div class="section-head"><h2>Memory</h2></div>
            <div class="memory-toolbar">
              <label class="field compact-field"><span>Thread</span><select id="memory-thread">${threadOptions}</select></label>
              <span class="memory-stats" id="memory-stats">Loading…</span>
            </div>
            <textarea class="memory-editor" id="memory-editor" spellcheck="false" aria-label="Memory file">Loading…</textarea>
            <div class="memory-footer">
              <code class="memory-path" id="memory-path">memory.md</code>
              <button type="button" class="btn small primary" id="memory-save">Save memory</button>
            </div>
            <div id="memory-panel"></div>
          </section>

          <section class="settings-section" id="settings-tools">
            <div class="section-head"><h2>Tools &amp; connections</h2><p>Services Chalk can sign in to for you, and the small tested tools it has made for itself. Secrets stay on this server and are never shown in chat.</p></div>
            <div class="settings-connect">
              <div class="settings-connect-head">
                <div>
                  <h3>Canvas</h3>
                  <p class="settings-note">Read-only. Chalk can read assignments and deadlines, and add them to your calendar.</p>
                </div>
                <span class="settings-pill ${canvasConnected ? 'ok' : ''}" id="canvas-pill">${canvasConnected ? 'Connected' : 'Not connected'}</span>
              </div>
              <div class="row-2">
                <label class="field compact-field"><span>Canvas address</span><input id="canvas-base" type="url" placeholder="https://school.instructure.com" value="${esc(canvas.base_url || '')}"></label>
                <label class="field compact-field"><span>Access token</span><input id="canvas-token" type="password" autocomplete="off" placeholder="${canvasConnected ? `Saved${canvasHint ? ` (${esc(canvasHint)})` : ''} — leave blank to keep` : 'Paste a Canvas access token'}"></label>
              </div>
              <div class="setting-actions">
                <button type="button" class="btn small primary" id="canvas-save">${canvasConnected ? 'Update Canvas' : 'Connect Canvas'}</button>
                <button type="button" class="btn small danger" id="canvas-disconnect" ${canvasConnected ? '' : 'hidden'}>Disconnect</button>
              </div>
              <p class="settings-note" id="canvas-status"></p>
            </div>
            <div class="settings-tools-embed" id="tools-content"></div>
          </section>

          <section class="settings-section" id="settings-model">
            <div class="section-head"><h2>Model</h2></div>
            <div class="model-panel" id="model-panel"><div class="loading-block" style="height:80px"></div></div>
          </section>

          <section class="settings-section" id="settings-usage">
            <div class="section-head"><h2>Usage &amp; plan</h2></div>
            <div id="usage-meters"></div>
            <div id="plan-panel"><div class="loading-block" style="height:80px"></div></div>
          </section>

          <section class="settings-section" id="settings-devices">
            <div class="section-head"><h2>Devices &amp; data</h2></div>
            <div class="devices-panel" id="devices-panel"><div class="loading-block" style="height:80px"></div></div>
            <div class="data-actions">
              <a class="btn" href="/api/export">Export all data</a>
              <button type="button" class="btn danger" id="settings-sign-out">Sign out</button>
            </div>
          </section>
        </form>
      </div>
    </div>
    <div class="sheet-foot">
      <span class="foot-note"></span>
      <button type="submit" form="settings-form" class="btn primary" id="settings-save">Save changes</button>
    </div>`;
  }

  function threadsForMemory() {
    const threads = S.threads.length ? S.threads : [{ id: 'general', title: 'Chalk', main: true }];
    return threads;
  }

  function renderInterestChips() {
    const box = $('interest-chips');
    if (!box) return;
    if (!S.interestDraft.length) {
      box.innerHTML = '<span class="interest-empty">No interests yet.</span>';
      return;
    }
    box.innerHTML = S.interestDraft.map((topic) => `<span class="interest-chip">${esc(topic)}<button type="button" data-interest-remove="${esc(topic)}" aria-label="Remove ${esc(topic)}">${icon('x', 11)}</button></span>`).join('');
    box.querySelectorAll('[data-interest-remove]').forEach((button) => {
      button.onclick = () => {
        S.interestDraft = S.interestDraft.filter((t) => t !== button.dataset.interestRemove);
        renderInterestChips();
      };
    });
  }

  function scrollSettingsTo(section) {
    const scroll = $('settings-scroll');
    const target = $(`settings-${section}`);
    if (!scroll || !target) return;
    S.settingsSection = section;
    $$('.settings-nav [data-settings-section]').forEach((b) => {
      const active = b.dataset.settingsSection === section;
      b.classList.toggle('active', active);
      if (active) b.setAttribute('aria-current', 'true');
      else b.removeAttribute('aria-current');
    });
    const top = target.getBoundingClientRect().top - scroll.getBoundingClientRect().top + scroll.scrollTop;
    scroll.scrollTo({ top: Math.max(0, top - 18), behavior: scrollBehavior() });
    if (section === 'memory' && $('memory-thread')?.value !== S.memoryThread) {
      loadMemoryEditor(S.memoryThread);
    }
    if (section === 'model' && !S.modelListing && !S.modelLoading) loadModelSection();
    if (section === 'devices' && !S.pushStatus) loadDevices();
    if (section === 'tools' && !$('tools-content')?.children.length) window.ChalkTools?.show();
  }

  function openSettings(section = 'chat', { memoryThread } = {}) {
    const dialog = $('settings-dialog');
    if (dialog.open) {
      if (memoryThread) {
        S.memoryThread = memoryThread;
        const picker = $('memory-thread');
        if (picker) picker.value = memoryThread;
        loadMemoryEditor(memoryThread);
      }
      scrollSettingsTo(section);
      return;
    }
    S.settingsSection = section;
    S.memoryThread = memoryThread || S.activeThread || 'general';
    S.interestDraft = Array.isArray(S.settings?.interests) ? [...S.settings.interests] : [];
    const body = $('settings-body');
    body.innerHTML = settingsHTML();
    bindSettings();
    dialog.showModal();
    renderInterestChips();
    loadMemoryEditor(S.memoryThread);
    loadModelSection();
    loadDevices();
    window.ChalkApps?.mountUsage($('usage-meters'));
    window.ChalkPro?.mountPlan($('plan-panel'));
    if (section === 'tools') window.ChalkTools?.show();
    requestAnimationFrame(() => scrollSettingsTo(section));
  }

  function bindSettings() {
    const body = $('settings-body');
    body.querySelectorAll('[data-close]').forEach((b) => { b.onclick = () => $('settings-dialog').close(); });
    body.querySelectorAll('[data-settings-section]').forEach((b) => {
      b.onclick = () => scrollSettingsTo(b.dataset.settingsSection);
    });
    const form = $('settings-form');
    if (form) {
      form.onsubmit = async (event) => {
        event.preventDefault();
        await saveSettings();
      };
    }
    $('settings-refresh-daily')?.addEventListener('click', async () => {
      const button = $('settings-refresh-daily');
      button.disabled = true;
      try {
        await Promise.all([
          api('/api/today/refresh', { method: 'POST', body: {} }),
          api('/api/feed/refresh', { method: 'POST', body: {} }),
        ]);
        if (S.today?.view) S.today.view.status = 'generating';
        if (S.feed?.feed) S.feed.feed.status = 'refreshing';
        scheduleTodayPoll();
        scheduleFeedPoll();
        toast('A fresh briefing and feed are on the way', 'success');
      } catch (e) { toast(e.message, 'error'); }
      finally { button.disabled = false; }
    });
    $('interest-add')?.addEventListener('click', addInterestFromInput);
    $('interest-input')?.addEventListener('keydown', (event) => {
      if (event.key === 'Enter') { event.preventDefault(); addInterestFromInput(); }
    });
    $('calendar-feed-save')?.addEventListener('click', saveCalendarFeed);
    $('canvas-save')?.addEventListener('click', saveCanvas);
    $('canvas-disconnect')?.addEventListener('click', disconnectCanvas);
    $('memory-thread')?.addEventListener('change', (event) => {
      S.memoryThread = event.target.value || 'general';
      loadMemoryEditor(S.memoryThread);
    });
    $('memory-save')?.addEventListener('click', saveMemoryEditor);
    $('settings-sign-out')?.addEventListener('click', async () => { if (await window.uiConfirm('Sign out of Chalk?', { confirmLabel: 'Sign out', danger: true })) logout(); });
  }

  function addInterestFromInput() {
    const input = $('interest-input');
    if (!input) return;
    const raw = readText(input.value);
    if (!raw) return;
    const parts = raw.split(',').map((p) => readText(p)).filter(Boolean);
    for (const part of parts) {
      if (S.interestDraft.length >= 12) { toast('Up to 12 interests.', 'info'); break; }
      if (!S.interestDraft.some((t) => t.toLowerCase() === part.toLowerCase())) S.interestDraft.push(part);
    }
    input.value = '';
    renderInterestChips();
    input.focus();
  }

  async function saveSettings() {
    const form = $('settings-form');
    if (!form) return;
    const get = (name) => form.querySelector(`[name="${name}"]`);
    const current = S.settings || {};
    const payload = {};
    const nextStyle = get('tutorStyle')?.value || 'concise';
    if (nextStyle !== (current.tutorStyle || 'concise')) payload.tutorStyle = nextStyle;
    const nextAdaptive = !!get('adaptiveUi')?.checked;
    if (nextAdaptive !== (current.adaptiveUi !== false)) payload.adaptiveUi = nextAdaptive;
    const nextToday = !!get('todayEnabled')?.checked;
    if (nextToday !== (current.todayEnabled !== false)) payload.todayEnabled = nextToday;
    const nextNotify = !!get('todayNotify')?.checked;
    if (nextNotify !== (current.todayNotify !== false)) payload.todayNotify = nextNotify;
    const nextFeed = !!get('feedEnabled')?.checked;
    if (nextFeed !== (current.feedEnabled !== false)) payload.feedEnabled = nextFeed;
    const nextProactive = !!get('proactiveEnabled')?.checked;
    if (nextProactive !== (current.proactiveEnabled !== false)) payload.proactiveEnabled = nextProactive;
    const nextQuietStart = get('quietStart')?.value || '22:00';
    if (nextQuietStart !== (current.quietStart || '22:00')) payload.quietStart = nextQuietStart;
    const nextQuietEnd = get('quietEnd')?.value || '07:00';
    if (nextQuietEnd !== (current.quietEnd || '07:00')) payload.quietEnd = nextQuietEnd;
    const nextWrite = !!get('aiCalendarWrite')?.checked;
    if (nextWrite !== (current.aiCalendarWrite !== false)) payload.aiCalendarWrite = nextWrite;
    const currentInterests = Array.isArray(current.interests) ? current.interests : [];
    const sameInterests = currentInterests.length === S.interestDraft.length
      && currentInterests.every((t, i) => t.toLowerCase() === String(S.interestDraft[i] || '').toLowerCase());
    if (!sameInterests) payload.interests = [...S.interestDraft];
    const nextFeedUrl = readText($('calendar-feed-url')?.value);
    const currentFeedUrl = readText(S.life?.calendarFeed || '');
    if (nextFeedUrl !== currentFeedUrl) payload.calendarFeedUrl = nextFeedUrl;
    const button = $('settings-save');
    if (button) { button.disabled = true; button.textContent = 'Saving…'; }
    try {
      const data = await api('/api/settings', { method: 'PATCH', body: payload });
      S.settings = data?.settings || { ...current, ...payload };
      if ('calendarFeedUrl' in payload) {
        S.life = { ...S.life, calendarFeed: payload.calendarFeedUrl, calendarFeedStatus: payload.calendarFeedUrl ? 'Saved' : 'Off' };
      }
      S.interestDraft = Array.isArray(S.settings.interests) ? [...S.settings.interests] : [...S.interestDraft];
      S.feedInterests = [...S.interestDraft];
      renderInterestChips();
      toast('Settings saved', 'success');
      if (button) { button.textContent = 'Saved'; setTimeout(() => { if (button) button.textContent = 'Save changes'; }, 1600); }
      const dailyChanged = 'interests' in payload || payload.feedEnabled === true || payload.todayEnabled === true;
      if (dailyChanged) {
        if (S.feed?.feed) S.feed.feed.status = 'refreshing';
        if (S.today?.view) S.today.view.status = 'generating';
        scheduleFeedPoll();
        scheduleTodayPoll();
      }
      loadToday({ quiet: true }).catch(() => {});
      loadFeed({ quiet: true }).catch(() => {});
      loadNotifications().catch(() => {});
    } catch (e) {
      toast(e.message, 'error');
      if (button) button.textContent = 'Save changes';
    } finally {
      if (button) button.disabled = false;
    }
  }

  function paintCanvasPanel() {
    const c = S.canvas || {};
    const connected = !!c.connected;
    const pill = $('canvas-pill');
    if (pill) {
      pill.textContent = connected ? 'Connected' : 'Not connected';
      pill.classList.toggle('ok', connected);
    }
    const token = $('canvas-token');
    if (token) {
      token.value = '';
      token.placeholder = connected
        ? `Saved${c.token_hint ? ` (${c.token_hint})` : ''} — leave blank to keep`
        : 'Paste a Canvas access token';
    }
    const base = $('canvas-base');
    if (base && connected && c.base_url) base.value = c.base_url;
    const disconnect = $('canvas-disconnect');
    if (disconnect) disconnect.hidden = !connected;
    const save = $('canvas-save');
    if (save) save.textContent = connected ? 'Update Canvas' : 'Connect Canvas';
  }

  async function saveCanvas() {
    const base = readText($('canvas-base')?.value);
    const token = readText($('canvas-token')?.value);
    if (!base) { toast('Enter your school’s Canvas address.', 'error'); return; }
    if (!token && !S.canvas?.connected) { toast('Paste a Canvas access token.', 'error'); return; }
    const button = $('canvas-save');
    const status = $('canvas-status');
    if (button) { button.disabled = true; button.textContent = 'Checking…'; }
    if (status) status.textContent = '';
    try {
      const data = await api('/api/canvas', { method: 'POST', body: { baseUrl: base, token } });
      S.canvas = { connected: true, base_url: data?.base_url || base, token_hint: data?.token_hint || '' };
      paintCanvasPanel();
      if (status) status.textContent = data?.canvas_user ? `Connected as ${data.canvas_user}.` : 'Canvas connected.';
      toast('Canvas connected', 'success');
    } catch (e) {
      if (status) status.textContent = e.message;
      toast(e.message, 'error');
    } finally {
      if (button) { button.disabled = false; paintCanvasPanel(); }
    }
  }

  async function disconnectCanvas() {
    if (!(await window.uiConfirm('Disconnect Canvas? Chalk will stop reading assignments until you connect it again.', { confirmLabel: 'Disconnect', danger: true }))) return;
    const button = $('canvas-disconnect');
    if (button) button.disabled = true;
    try {
      await api('/api/canvas', { method: 'DELETE' });
      S.canvas = { connected: false };
      paintCanvasPanel();
      const status = $('canvas-status');
      if (status) status.textContent = 'Canvas disconnected.';
      toast('Canvas disconnected', 'success');
    } catch (e) {
      toast(e.message, 'error');
    } finally {
      if (button) button.disabled = false;
    }
  }

  async function saveCalendarFeed() {    const input = $('calendar-feed-url');
    const button = $('calendar-feed-save');
    if (!input || !button) return;
    button.disabled = true;
    try {
      const data = await api('/api/calendar/feed', { method: 'POST', body: { url: readText(input.value), sync: true } });
      if (data?.feed) S.life = data.feed;
      else S.life = { ...S.life, calendarFeed: readText(input.value), calendarFeedLastSync: Math.floor(Date.now() / 1000), calendarFeedStatus: readText(input.value) ? 'Synced' : 'Off' };
      await loadToday({ quiet: true });
      toast(readText(input.value) ? `Calendar synced (${data?.synced || 0} events)` : 'Calendar feed removed', 'success');
    } catch (e) {
      toast(e.message, 'error');
    } finally {
      button.disabled = false;
    }
  }

  async function loadMemoryEditor(threadId) {
    const editor = $('memory-editor');
    const stats = $('memory-stats');
    const path = $('memory-path');
    const saveButton = $('memory-save');
    if (!editor) return;
    const token = ++S.memoryLoadToken;
    const thread = threadId || 'general';
    S.memoryThread = thread;
    editor.value = 'Loading…';
    editor.disabled = true;
    if (saveButton) saveButton.disabled = true;
    if (stats) stats.textContent = 'Loading…';
    if (path) path.textContent = 'memory.md';
    try {
      const data = await api(`/api/memory-file?thread=${encodeURIComponent(thread)}`);
      if (token !== S.memoryLoadToken) return;
      editor.value = data?.content || '';
      editor.dataset.base = editor.value;
      editor.disabled = false;
      if (saveButton) saveButton.disabled = false;
      editor.dataset.thread = thread;
      window.ChalkMemory?.mount($('memory-panel'), thread, { onChange: refreshMemoryEditor });
      updateMemoryStats(editor.value, data?.path || 'memory.md', data?.facts);
      if (!editor.dataset.boundInput) {
        editor.dataset.boundInput = '1';
        editor.addEventListener('input', () => updateMemoryStats(editor.value));
      }
    } catch (e) {
      if (token !== S.memoryLoadToken) return;
      editor.value = '';
      editor.disabled = false;
      if (saveButton) saveButton.disabled = false;
      if (stats) stats.textContent = e.message;
    }
  }

  // The structured list changed memory: pull the text editor along unless it has unsaved edits.
  function refreshMemoryEditor() {
    const editor = $('memory-editor');
    if (editor && editor.value === editor.dataset.base) loadMemoryEditor(S.memoryThread);
  }

  function updateMemoryStats(content, path, facts) {
    const text = String(content || '');
    const count = facts ?? text.split('\n').filter((line) => line.trimStart().startsWith('-')).length;
    const stats = $('memory-stats');
    const pathNode = $('memory-path');
    if (stats) stats.textContent = `${count} ${count === 1 ? 'fact' : 'facts'} · ${text.length.toLocaleString()} characters`;
    if (path && pathNode) pathNode.textContent = path;
  }

  async function saveMemoryEditor() {
    const editor = $('memory-editor');
    const button = $('memory-save');
    if (!editor || !button) return;
    button.disabled = true;
    try {
      const thread = S.memoryThread || 'general';
      const data = await api('/api/memory-file', { method: 'POST', body: { content: editor.value, thread, base: editor.dataset.base ?? null } });
      updateMemoryStats(editor.value, $('memory-path')?.textContent || 'memory.md', data?.facts);
      toast('Memory saved', 'success');
      loadMemoryEditor(thread);
    } catch (e) {
      toast(e.message, 'error');
    } finally {
      button.disabled = false;
    }
  }

  // ───────────────────────── model settings ─────────────────────────
  async function loadModelSection() {
    const panel = $('model-panel');
    if (!panel || S.modelLoading) return;
    S.modelLoading = true;
    if (!S.modelListing) panel.innerHTML = '<div class="loading-block" style="height:80px"></div>';
    try {
      const listing = await api('/api/models');
      applyModelListing(listing);
      renderModelPanel();
      startModelPolling();
    } catch (e) {
      panel.innerHTML = `<div class="model-error"><p>${esc(e.message)}</p><button type="button" class="btn small" id="model-retry">Try again</button></div>`;
      $('model-retry')?.addEventListener('click', () => loadModelSection());
    } finally {
      S.modelLoading = false;
    }
  }

  function applyModelListing(listing) {
    S.modelListing = listing || null;
    if (typeof listing?.vision === 'boolean') S.model.vision = listing.vision;
    if (listing?.provider) S.model.provider = listing.provider;
    if (listing?.providerId) S.model.providerId = listing.providerId;
    if (listing?.active) S.model.model = listing.active;
    syncVision();
  }

  function startModelPolling() {
    if (!$('settings-dialog')?.open) return;
    if (S.modelTimer) clearInterval(S.modelTimer);
    S.modelTimer = setInterval(async () => {
      if (!$('settings-dialog')?.open || document.hidden || S.settingsSection !== 'model') return;
      const panel = $('model-panel');
      if (panel && panel.contains(document.activeElement)) return;
      try {
        const listing = await api('/api/models');
        applyModelListing(listing);
        if ($('model-panel')) renderModelPanel();
      } catch { /* keep the last known listing */ }
    }, 4500);
  }

  function stopModelPolling() {
    if (S.modelTimer) { clearInterval(S.modelTimer); S.modelTimer = null; }
  }

  function modelRow(model, canInstall, activeModel) {
    const active = !!model.active || String(model.id || '') === String(activeModel || '');
    const installed = model.installed !== false;
    const loading = model.loading?.status || model.installing?.status || '';
    const percent = model.installing?.percent;
    const error = model.installError || '';
    const size = Number(model.sizeGb || 0);
    const note = loading || model.note || (installed ? 'Ready' : 'Not installed');
    const meta = [note, size ? `${size} GB` : ''].filter(Boolean).join(' · ');
    const search = `${model.id || ''} ${model.label || ''} ${model.note || ''} ${model.tags || ''}`.toLowerCase();
    let action = '';
    if (loading) {
      action = `<span class="model-progress-label">${percent != null ? `${percent}%` : 'Working'}</span>`;
    } else if (active) {
      action = '<span class="badge mint">In use</span>';
    } else if (!installed && canInstall) {
      action = `<button type="button" class="btn small" data-model-install="${esc(model.id)}">${error ? 'Retry' : 'Install'}</button>`;
    } else if (!installed) {
      action = '<span class="model-unavailable">Unavailable</span>';
    } else {
      action = `<button type="button" class="btn small" data-model-use="${esc(model.id)}">Use</button>`;
    }
    return `<div class="model-row${active ? ' active' : ''}" data-model-search="${esc(search)}">
      <span class="model-icon${active ? ' active' : ''}" aria-hidden="true">${icon('cpu', 15)}</span>
      <span class="model-main"><span class="model-name">${esc(model.label || model.id)} ${model.vision ? '<span class="badge mint">images</span>' : ''} ${model.recommended && !active ? '<span class="badge">recommended</span>' : ''}</span><span class="model-note">${esc(meta)}</span>${error ? `<span class="model-error-text">${esc(error)}</span>` : ''}</span>
      <span class="model-action">${action}</span>
    </div>`;
  }

  function renderModelPanel() {
    const panel = $('model-panel');
    if (!panel || !S.modelListing) return;
    const listing = S.modelListing;
    const providers = listing.providers || [];
    const models = listing.models || [];
    const query = (S.modelQuery || '').trim().toLowerCase();
    const visible = query ? models.filter((m) => `${m.id || ''} ${m.label || ''} ${m.note || ''}`.toLowerCase().includes(query)) : models;
    const owner = !!S.isOwner;
    const engineText = listing.reachable === false
      ? `${listing.providerLabel || listing.provider || 'Engine'} · not reachable`
      : `${listing.providerLabel || listing.provider || 'Engine'}${listing.thinking ? ` · thinking ${listing.thinking}` : ''}`;
    const activeModel = listing.active || listing.default || '';
    const opencodeCopy = S.opencode
      ? (S.opencode.configured ? `Saved key ${S.opencode.hint} · default model: ${S.opencode.model}` : 'No key saved yet. Paste your OpenCode Go key below.')
      : 'Checking the saved key…';
    panel.innerHTML = `<div class="model-engine-line"><span class="model-engine-name">${esc(engineText)}</span><span class="model-engine-note">${esc(listing.error || listing.hint || '')}</span></div>
      <div class="provider-tabs" role="group" aria-label="Model engine">
        ${providers.map((p) => `<button type="button" data-model-provider="${esc(p.id)}" class="${p.current ? 'active' : ''}" ${(p.available === false || (p.id === 'openai' && !p.current)) ? 'disabled' : ''} title="${esc(p.available === false ? (p.id === 'opencode' ? 'Add an OpenCode key first.' : 'Not available') : p.label)}">${esc(p.label)}</button>`).join('')}
      </div>
      <div class="model-list-head"><label class="model-search"><span class="sr-only">Search models</span><input id="model-search" type="search" placeholder="Search models" value="${esc(S.modelQuery)}"></label><button type="button" class="btn small ghost" id="model-refresh">${icon('refresh', 13)} Refresh</button></div>
      <div class="model-list" id="model-list">${visible.length ? visible.map((m) => modelRow(m, !!listing.canInstall, activeModel)).join('') : '<div class="agenda-empty">No models match that search.</div>'}</div>
      ${listing.downloading ? `<p class="settings-note">Downloading ${esc(listing.downloading)} · ${esc(listing.downloadDone || 0)}%</p>` : ''}
      ${owner ? `<div class="opencode-block">
        <div class="opencode-head"><span class="model-icon" aria-hidden="true">${icon('spark', 15)}</span><div><h3>OpenCode Go key</h3><p id="opencode-status">${esc(opencodeCopy)}</p></div></div>
        <div class="opencode-row"><label class="field compact-field"><span>API key</span><input id="opencode-key" type="password" autocomplete="new-password" spellcheck="false" placeholder="oc_sk_…"></label><button type="button" class="btn small" id="opencode-save">Save key &amp; restart</button></div>
        <p class="settings-note">Only this account can change it. The key is written to .env, then Chalk restarts and picks it up.</p>
      </div>` : ''}`;
    S.modelQuery = query;
    $('model-refresh')?.addEventListener('click', () => loadModelSection());
    $('model-search')?.addEventListener('keydown', (event) => {
      if (event.key === 'Enter') event.preventDefault();
    });
    $('model-search')?.addEventListener('input', (event) => {
      S.modelQuery = event.target.value;
      const term = S.modelQuery.trim().toLowerCase();
      let any = false;
      $$('.model-row[data-model-search]', panel).forEach((row) => {
        const match = !term || row.dataset.modelSearch.includes(term);
        row.hidden = !match;
        if (match) any = true;
      });
      const list = $('model-list');
      let empty = list?.querySelector('.model-search-empty');
      if (!any) {
        if (!empty && list) {
          empty = el('<div class="agenda-empty model-search-empty">No models match that search.</div>');
          list.appendChild(empty);
        }
      } else if (empty) empty.remove();
    });
    panel.querySelectorAll('[data-model-provider]').forEach((button) => {
      button.onclick = () => switchProvider(button.dataset.modelProvider, button);
    });
    panel.querySelectorAll('[data-model-use]').forEach((button) => {
      button.onclick = () => useModel(button.dataset.modelUse, button);
    });
    panel.querySelectorAll('[data-model-install]').forEach((button) => {
      button.onclick = () => installModel(button.dataset.modelInstall, button);
    });
    $('opencode-save')?.addEventListener('click', saveOpencodeKey);
    if (owner && !S.opencode) loadOpencodeStatus();
    if (!owner) {
      // The engine and model are server-wide, and which one serves you comes from your plan.
      // The server refuses these changes from anyone but the owner; the page just says so.
      panel.querySelectorAll('[data-model-provider],[data-model-use],[data-model-install]').forEach((b) => {
        b.disabled = true;
        b.title = 'Only the Chalk owner can change this.';
      });
      panel.appendChild(el('<p class="settings-note">Only the Chalk owner can change the engine or model. Which model answers you comes from your plan.</p>'));
    }
  }

  async function switchProvider(provider, button) {
    if (!provider) return;
    if (button) button.disabled = true;
    try {
      const listing = await api('/api/models/provider', { method: 'POST', body: { provider } });
      applyModelListing(listing);
      renderModelPanel();
      toast('Model engine switched', 'success');
    } catch (e) {
      toast(e.message, 'error');
      if (button) button.disabled = false;
    }
  }

  async function useModel(model, button) {
    if (!model) return;
    if (button) button.disabled = true;
    try {
      const listing = await api('/api/models/select', { method: 'POST', body: { model } });
      applyModelListing(listing);
      renderModelPanel();
      toast('Model selected', 'success');
    } catch (e) {
      toast(e.message, 'error');
      if (button) button.disabled = false;
    }
  }

  async function installModel(model, button) {
    if (!model) return;
    if (button) button.disabled = true;
    try {
      const listing = await api('/api/models/install', { method: 'POST', body: { model } });
      applyModelListing(listing);
      renderModelPanel();
      toast('Model download started', 'success');
      startModelPolling();
    } catch (e) {
      toast(e.message, 'error');
      if (button) button.disabled = false;
    }
  }

  async function loadOpencodeStatus() {
    const status = $('opencode-status');
    if (!status || !S.isOwner) return;
    try {
      const info = await api('/api/opencode');
      S.opencode = info;
      status.textContent = info.configured
        ? `Saved key ${info.hint} · default model: ${info.model}`
        : 'No key saved yet. Paste your OpenCode Go key below.';
    } catch (e) {
      status.textContent = e.message;
    }
  }

  async function saveOpencodeKey() {
    const input = $('opencode-key');
    const button = $('opencode-save');
    const status = $('opencode-status');
    if (!input || !button) return;
    const key = readText(input.value);
    if (!key) { toast('Paste your OpenCode Go API key first.', 'error'); input.focus(); return; }
    button.disabled = true;
    button.textContent = 'Saving…';
    try {
      await api('/api/opencode', { method: 'POST', body: { apiKey: key } });
      input.value = '';
      if (status) status.textContent = 'Saved. Restarting Chalk…';
      button.textContent = 'Restarting…';
      try { sessionStorage.setItem('chalk-settings-model', '1'); } catch { /* ignore */ }
      waitForServer();
    } catch (e) {
      toast(e.message, 'error');
      button.disabled = false;
      button.textContent = 'Save key & restart';
    }
  }

  // ───────────────────────── devices / push ─────────────────────────
  async function loadDevices() {
    const panel = $('devices-panel');
    if (!panel) return;
    try {
      const status = await api('/api/push/status');
      S.pushStatus = status;
      renderDevices();
    } catch (e) {
      panel.innerHTML = `<div class="model-error"><p>${esc(e.message)}</p><button type="button" class="btn small" id="devices-retry">Try again</button></div>`;
      $('devices-retry')?.addEventListener('click', loadDevices);
    }
  }

  function renderDevices() {
    const panel = $('devices-panel');
    if (!panel) return;
    const status = S.pushStatus || {};
    const devices = status.devices || [];
    const native = window.__CHALK_NATIVE__;
    const nativeCard = native ? `<div class="device-card">
        <div class="device-card-icon" aria-hidden="true">${icon('inbox', 20)}</div>
        <div>
          <h3>${native.platform === 'ios' ? 'Chalk for iPhone' : 'Chalk for Mac'}</h3>
          <p class="settings-note">${native.platform === 'ios' ? 'Notifications reach this iPhone through APNs once you allow them.' : 'You are using the Chalk desktop app.'}</p>
          <div class="device-actions">${native.platform === 'ios' ? '<button type="button" class="btn small primary" id="devices-enable-push">Enable notifications</button>' : ''}<button type="button" class="btn small ghost" id="devices-refresh">Refresh status</button></div>
        </div>
      </div>` : `<div class="device-card">
        <div class="device-card-icon" aria-hidden="true">${icon('inbox', 20)}</div>
        <div>
          <h3>Chalk for Mac</h3>
          <div class="device-actions"><a class="btn small primary" href="/download/chalk-mac.zip" download>${icon('download', 14)} Download Chalk for Mac</a><button type="button" class="btn small ghost" id="devices-refresh">Refresh status</button></div>
        </div>
      </div>`;
    panel.innerHTML = `<div class="device-summary">
        <span class="device-status ${status.configured ? 'ok' : 'quiet'}"><span class="status-dot" aria-hidden="true"></span>${status.configured ? 'Notifications are on' : 'Notifications are off on this server'}</span>
        <span class="device-count">${devices.length} ${devices.length === 1 ? 'device' : 'devices'} connected</span>
      </div>
      ${nativeCard}
      ${devices.length ? `<div class="device-list">${devices.map((d) => `<div class="device-row"><span class="device-name">${esc(d.deviceName || 'iPhone')}</span><span class="device-env">${esc(d.environment || '')}</span><span class="device-last">${d.lastOk ? `Last seen ${esc(ago(d.lastOk))}` : 'Not seen yet'}${d.lastError ? ` · ${esc(d.lastError)}` : ''}</span></div>`).join('')}</div>` : ''}
`;
    $('devices-refresh')?.addEventListener('click', loadDevices);
    $('devices-enable-push')?.addEventListener('click', () => window.__CHALK_NATIVE__?.requestPush?.());
  }

  // ───────────────────────── account / auth ─────────────────────────
  let signInInfo = null;
  let authNotice = window.__CHALK_AUTH_NOTICE__ || takeLoginError();
  window.__CHALK_AUTH_NOTICE__ = '';

  function takeLoginError() {
    try {
      const url = new URL(location.href);
      const code = url.searchParams.get('login_error');
      if (!code) return '';
      url.searchParams.delete('login_error');
      history.replaceState(null, '', url.pathname + url.hash);
      return {
        denied: 'Vortice sign-in was cancelled.',
        expired: 'That sign-in link expired. Try again.',
        failed: 'Vortice could not complete the sign-in. Try again.',
      }[code] || 'Vortice sign-in could not be completed. Try again.';
    } catch { return ''; }
  }

  function showAuth() {
    stopPolling();
    abortStream();
    $$('dialog').forEach((d) => { if (d.open) d.close(); });
    $('app').hidden = true;
    $('auth-screen').hidden = false;
    const unavailable = signInInfo && signInInfo.enabled === false;
    const link = $('auth-vortice');
    if (link) link.setAttribute('aria-disabled', unavailable ? 'true' : 'false');
    const message = $('auth-msg');
    if (message) {
      const notice = authNotice || window.__CHALK_AUTH_NOTICE__ || '';
      message.textContent = notice || (unavailable
        ? 'Vortice sign-in is not configured. Add VORTICE_CLIENT_ID and VORTICE_CLIENT_SECRET to .env, then restart Chalk.'
        : '');
    }
    window.__CHALK_AUTH_NOTICE__ = '';
    authNotice = '';
    if (!unavailable) setTimeout(() => link?.focus(), 80);
  }

  function showApp() {
    $('auth-screen').hidden = true;
    $('app').hidden = false;
  }

  async function logout() {
    stopPolling();
    abortStream();
    try { await fetch('/api/logout', { method: 'POST', credentials: 'same-origin' }); } catch { /* ignore */ }
    try { await window.__CHALK_NATIVE__?.clearSession?.(); } catch { /* ignore */ }
    S.user = null;
    S.isOwner = false;
    S.plan = null;
    S.messages = [];
    S.lastMessageId = '';
    S.life = {};
    S.threads = [];
    S.activeThread = 'general';
    S.threadLoaded = false;
    $('feed').innerHTML = '';
    $('today-content').innerHTML = '';
    $('feed-content').innerHTML = '';
    $$('dialog').forEach((d) => { if (d.open) d.close(); });
    showAuth();
  }

  // ───────────────────────── account menu / menus ─────────────────────────
  function closeMenu() {
    $('menu-root').innerHTML = '';
    const account = $('account-btn');
    if (account) account.setAttribute('aria-expanded', 'false');
  }

  function openMenu(anchor, items, { align = 'right' } = {}) {
    closeMenu();
    const root = $('menu-root');
    const menu = el('<div class="menu" role="menu"></div>');
    for (const item of items) {
      if (item.label) {
        const label = el('<div class="menu-label"></div>');
        label.textContent = item.label;
        menu.appendChild(label);
        continue;
      }
      const button = el(`<button type="button" class="menu-item${item.danger ? ' danger' : ''}" role="menuitem"></button>`);
      button.textContent = item.text;
      button.onclick = () => { closeMenu(); item.action?.(); };
      menu.appendChild(button);
    }
    root.appendChild(menu);
    const rect = anchor.getBoundingClientRect();
    const menuRect = menu.getBoundingClientRect();
    let top = rect.bottom + 8;
    let left = align === 'right' ? rect.right - menuRect.width : rect.left;
    if (top + menuRect.height > window.innerHeight - 8) top = Math.max(8, rect.top - menuRect.height - 8);
    left = clamp(left, 8, window.innerWidth - menuRect.width - 8);
    menu.style.top = `${top}px`;
    menu.style.left = `${left}px`;
    setTimeout(() => document.addEventListener('click', closeMenu, { once: true }), 0);
    if (anchor === $('account-btn')) anchor.setAttribute('aria-expanded', 'true');
    menu.querySelector('button')?.focus();
  }

  function openAccountMenu(event) {
    event.stopPropagation();
    const name = S.user?.name || 'Chalk';
    openMenu(event.currentTarget, [
      { label: `Signed in as ${name}` },
      { text: 'Settings', action: () => openSettings('chat') },
      { text: 'Download my data', action: () => { window.location.href = '/api/export'; } },
      { text: 'Sign out', danger: true, action: async () => { if (await window.uiConfirm('Sign out of Chalk?', { confirmLabel: 'Sign out', danger: true })) logout(); } },
    ]);
  }

  function openThreadMenu(anchor, threadId) {
    const thread = S.threads.find((t) => t.id === threadId);
    if (!thread) return;
    const items = thread.main || thread.kind === 'build'
      ? [
          { text: 'New topic', action: () => newTopic(thread.id) },
        ]
      : [
          { label: thread.title || 'Thread' },
          { text: 'Edit thread', action: () => openThreadEditor(thread.id) },
          { text: 'New topic', action: () => newTopic(thread.id) },
          { text: 'Archive thread', danger: true, action: () => deleteThread(thread) },
        ];
    openMenu(anchor, items);
  }

  // ───────────────────────── polling / boot ─────────────────────────
  let pollTimer = null;
  let notifyTimer = null;

  function stopPolling() {
    if (pollTimer) clearInterval(pollTimer);
    if (notifyTimer) clearInterval(notifyTimer);
    pollTimer = notifyTimer = null;
    if (S.todayPoll) { clearInterval(S.todayPoll); S.todayPoll = null; }
    if (S.feedPoll) { clearInterval(S.feedPoll); S.feedPoll = null; }
    stopModelPolling();
  }

  function startPolling() {
    stopPolling();
    pollTimer = setInterval(async () => {
      if (document.hidden) return;
      try { await refreshActivity({ syncThread: true }); } catch { /* offline */ }
    }, 3500);
    notifyTimer = setInterval(() => { if (!document.hidden) loadNotifications().catch(() => {}); }, 60000);
  }

  async function waitForServer() {
    for (let i = 0; i < 45; i++) {
      await new Promise((r) => setTimeout(r, i === 0 ? 5000 : 1000));
      try {
        const res = await fetch('/api/status', { cache: 'no-store', credentials: 'same-origin' });
        if (res.status < 500) { location.reload(); return; }
      } catch { /* still restarting */ }
    }
    toast('Saved. The server is taking longer to come back; refresh this page in a moment.', 'success');
  }

  async function boot() {
    try {
      if (window.__CHALK_NATIVE__?.ready) { try { await window.__CHALK_NATIVE__.ready; } catch { /* ignore */ } }
      const me = await fetch('/api/me', { credentials: 'same-origin', cache: 'no-store' }).then((r) => r.json());
      signInInfo = me.sign_in || null;
      if (!me.logged_in) { showAuth(); return; }
      const bs = await api('/api/bootstrap');
      if (!bs.logged_in) { showAuth(); return; }
      S.user = { ...(bs.user || {}), name: readText(bs.profile?.preferredName) || bs.user?.display_name || bs.user?.username || 'there' };
      S.canvas = bs.canvas || { connected: false };
      // Who the owner is and which plan this is come from the server; the page never decides.
      S.isOwner = bs.isOwner === true || bs.plan?.isOwner === true;
      S.plan = bs.plan || null;
      S.settings = bs.settings || {};
      S.life = bs.life || {};
      S.model = bs.model || {};
      S.feedInterests = S.settings.interests || [];
      S.interestDraft = [...S.feedInterests];
      syncVision();
      showApp();
      window.ChalkBuildPro?.init();
      window.ChalkToday?.init();
      const initials = $('avatar-initials');
      if (initials) initials.textContent = (S.user.name || 'C').slice(0, 1).toUpperCase();
      renderThreadBar();
      setStatus('Ready', 'idle');
      updateComposer();
      switchView('chat');
      await Promise.allSettled([
        loadToday(),
        loadFeed({ quiet: true }),
        loadThreads(),
        loadNotifications(),
        ensureThreadLoaded('general'),
      ]);
      startPolling();
      if (S.todayOpen) renderToday();
      try {
        if (sessionStorage.getItem('chalk-settings-model') === '1') {
          sessionStorage.removeItem('chalk-settings-model');
          openSettings('model');
        }
      } catch { /* ignore */ }
      const dbg = window.__CHALK_NATIVE_DEBUG__;
      if (dbg) {
        if (dbg.startTab === 'today') openToday();
        else if (['chat', 'feed', 'apps', 'build'].includes(dbg.startTab)) switchView(dbg.startTab);
        if (dbg.startThread && dbg.startThread !== S.activeThread) await selectThread(dbg.startThread);
        if (dbg.settingsSection) openSettings(dbg.settingsSection);
        if (dbg.devSend) { if (!S.threadLoaded) await ensureThreadLoaded(S.activeThread); sendMessage(dbg.devSend, { viaComposer: false }); }
      }
      window.dispatchEvent(new CustomEvent('chalk-ready'));
    } catch (e) {
      showAuth();
      if (e.status !== 401) {
        const message = $('auth-msg');
        if (message) message.textContent = e.message || 'Could not reach the Chalk server.';
      }
    }
  }

  // ───────────────────────── static bindings ─────────────────────────
  function handleUiEvent(ev) {
    if (!ev || !ev.type) return;
    if (ev.type === 'refresh') {
      if (['calendar', 'today'].includes(ev.target)) loadToday({ quiet: true }).catch(() => {});
      if (ev.target === 'feed') loadFeed({ quiet: true }).catch(() => {});
      if (ev.target === 'heartbeat') refreshActivity().catch(() => {});
      if (ev.target === 'memory') {
        if ($('settings-dialog')?.open && S.settingsSection === 'memory') loadMemoryEditor(S.memoryThread);
      }
      if (ev.target === 'thread') loadThreads().catch(() => {});
    }
  }

  function bindStatic() {
    const authLink = $('auth-vortice');
    authLink?.addEventListener('click', async (event) => {
      const native = window.__CHALK_NATIVE__;
      if (!native) return;
      event.preventDefault();
      if (authLink.getAttribute('aria-disabled') === 'true' || window.__CHALK_AUTH_BUSY__) return;
      window.__CHALK_AUTH_BUSY__ = true;
      window.__CHALK_AUTH_LABEL__ = authLink.innerHTML;
      authLink.textContent = 'Waiting for Vortice…';
      authLink.setAttribute('aria-disabled', 'true');
      const message = $('auth-msg');
      if (message) message.textContent = '';
      try {
        await native.signIn();
      } catch (e) {
        window.__CHALK_AUTH_BUSY__ = false;
        authLink.innerHTML = window.__CHALK_AUTH_LABEL__;
        const unavailable = signInInfo && signInInfo.enabled === false;
        authLink.setAttribute('aria-disabled', unavailable ? 'true' : 'false');
        if (message) message.textContent = e?.message || 'Could not open the Vortice sign-in.';
      }
    });
    window.addEventListener('chalk-auth-error', (event) => {
      window.__CHALK_AUTH_BUSY__ = false;
      const link = $('auth-vortice');
      if (link && window.__CHALK_AUTH_LABEL__) {
        link.innerHTML = window.__CHALK_AUTH_LABEL__;
        const unavailable = signInInfo && signInInfo.enabled === false;
        link.setAttribute('aria-disabled', unavailable ? 'true' : 'false');
      }
      const message = $('auth-msg');
      if (message) message.textContent = event.detail || '';
    });
    window.addEventListener('chalk-push-updated', () => { if ($('devices-panel')) loadDevices(); });
    const input = $('composer-input');
    input.addEventListener('input', () => { autosize(input); updateComposer(); });
    input.addEventListener('keydown', (e) => {
      if (e.key === 'Enter' && !e.shiftKey) {
        e.preventDefault();
        if (!S.busy) sendMessage(input.value);
      }
    });
    $('composer').addEventListener('submit', (e) => { e.preventDefault(); if (!S.busy) sendMessage(input.value); });
    $('stop-btn').addEventListener('click', stopStreaming);
    $('composer-attach').addEventListener('click', () => $('composer-file').click());
    $('composer-file').addEventListener('change', async (e) => {
      await addImages(e.target.files);
      e.target.value = '';
    });
    input.addEventListener('paste', (e) => {
      const files = Array.from(e.clipboardData?.items || [])
        .filter((item) => item.kind === 'file' && item.type.startsWith('image/'))
        .map((item) => item.getAsFile())
        .filter(Boolean);
      if (files.length) { e.preventDefault(); addImages(files); }
    });

    let dragDepth = 0;
    const hasFiles = (e) => Array.from(e.dataTransfer?.types || []).includes('Files');
    window.addEventListener('dragenter', (e) => {
      if (!hasFiles(e)) return;
      e.preventDefault();
      dragDepth += 1;
      if (S.model?.vision) $('view-chat')?.classList.add('is-dropping');
    });
    window.addEventListener('dragover', (e) => {
      if (!hasFiles(e)) return;
      e.preventDefault();
      if (e.dataTransfer) e.dataTransfer.dropEffect = 'copy';
    });
    window.addEventListener('dragleave', (e) => {
      if (!hasFiles(e)) return;
      e.preventDefault();
      dragDepth = Math.max(0, dragDepth - 1);
      if (!dragDepth) $('view-chat')?.classList.remove('is-dropping');
    });
    window.addEventListener('drop', (e) => {
      if (!hasFiles(e)) return;
      e.preventDefault();
      dragDepth = 0;
      $('view-chat')?.classList.remove('is-dropping');
      addImages(e.dataTransfer.files);
    });
    $('drop-veil')?.addEventListener('click', () => $('view-chat')?.classList.remove('is-dropping'));
    $('feed').addEventListener('click', (e) => {
      const img = e.target.closest('.bubble-images img');
      if (img) window.open(img.src, '_blank', 'noopener');
    });
    $('suggestions').addEventListener('click', (e) => {
      const b = e.target.closest('[data-suggest]');
      if (!b) return;
      const value = b.dataset.suggest;
      if (value.endsWith(' ')) { input.value = value; input.focus(); autosize(input); updateComposer(); }
      else sendMessage(value);
    });

    $('today-btn')?.addEventListener('click', openToday);
    document.addEventListener('click', (event) => {
      const t = event.target instanceof Element ? event.target : null;
      if (!t) return;
      if (t.closest('[data-close-today]')) { closeToday(); return; }
      if (t.closest('[data-open-today]')) { event.preventDefault(); openToday(); }
    });

    $$('[data-go-view]').forEach((button) => {
      button.addEventListener('click', (event) => {
        event.preventDefault();
        switchView(button.dataset.goView, { focus: button.dataset.goView === 'chat' });
      });
    });
    $('settings-btn')?.addEventListener('click', () => openSettings('chat'));
    $('bell-btn').addEventListener('click', openNotifications);
    $('account-btn').addEventListener('click', openAccountMenu);
    $('thread-add').addEventListener('click', () => openThreadEditor(null));
    $('new-topic-btn').addEventListener('click', () => newTopic());
    $('chat-refresh').addEventListener('click', async () => {
      if (S.busy) { toast('Let Chalk finish this reply before reloading.', 'info'); return; }
      try { await loadThread(S.activeThread, { preserve: true }); toast('Conversation reloaded'); }
      catch (e) { toast(e.message, 'error'); }
    });

    const suggestions = $('thread-chips');
    suggestions.addEventListener('click', (event) => {
      const select = event.target.closest('[data-select-thread]');
      if (select) { selectThread(select.dataset.selectThread); return; }
      const more = event.target.closest('[data-thread-menu]');
      if (more) { event.stopPropagation(); openThreadMenu(more, more.dataset.threadMenu); }
    });

    $('feed-content').addEventListener('click', (event) => {
      const vote = event.target.closest('[data-feed-vote]');
      if (vote) { event.preventDefault(); event.stopPropagation(); voteFeed(vote.dataset.feedId, vote.dataset.feedVote); return; }
      if (event.target.closest('[data-feed-reader-back]')) { closeStory(); return; }
      if (event.target.closest('[data-feed-reader-retry]')) { if (S.reader) openStory(S.reader.id); return; }
      const topic = event.target.closest('[data-feed-topic]');
      if (topic) { S.feedTopic = topic.dataset.feedTopic; renderFeedView(); return; }
      const story = event.target.closest('[data-story]');
      if (story) { openStory(story.dataset.story); return; }
      const card = event.target.closest('[data-feed-action]');
      if (card) { event.preventDefault(); askChalkMain(card.dataset.feedAction); }
    });
    $('feed-content').addEventListener('keydown', (event) => {
      if (event.key !== 'Enter' && event.key !== ' ') return;
      const story = event.target.closest?.('[data-story]');
      if (story && event.target === story) { event.preventDefault(); openStory(story.dataset.story); }
    });

    // Shared row actions and settings shortcuts.
    document.addEventListener('click', (event) => {
      const action = event.target.closest('[data-row-action]');
      if (action) {
        event.preventDefault();
        const prompt = action.dataset.rowAction;
        if (!prompt) return;
        if ($('feed')?.contains(action)) {
          if (S.busy) toast('Chalk is still working on the last message.', 'info');
          else sendMessage(prompt, { viaComposer: false });
        } else {
          askChalkMain(prompt);
        }
        return;
      }
      const settingsJump = event.target.closest('[data-open-settings-section]');
      if (settingsJump) {
        event.preventDefault();
        openSettings(settingsJump.dataset.openSettingsSection || 'chat');
      }
    });

    $$('dialog').forEach((dialog) => {
      dialog.addEventListener('click', (e) => {
        if (e.target === dialog) dialog.close();
      });
    });
    $('settings-dialog').addEventListener('close', () => {
      stopModelPolling();
    });

    document.addEventListener('keydown', (e) => {
      if (e.key === 'Escape') {
        closeMenu();
        if (S.todayOpen && !$$('dialog').some((d) => d.open)) { closeToday(); return; }
        const anyDialog = $$('dialog').some((d) => d.open);
        $$('dialog').forEach((d) => { if (d.open) d.close(); });
        if (!anyDialog && S.reader && S.view === 'feed') closeStory();
      }
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'k') {
        e.preventDefault();
        closeMenu();
        $$('dialog').forEach((d) => { if (d.open) d.close(); });
        switchView('chat');
        setTimeout(() => {
          const composer = $('composer-input');
          composer?.focus();
          composer?.setSelectionRange(composer.value.length, composer.value.length);
        }, 40);
      }
    });

    document.addEventListener('visibilitychange', () => {
      if (!document.hidden) {
        refreshActivity({ syncThread: true }).catch(() => {});
        loadNotifications().catch(() => {});
      }
    });
    window.addEventListener('focus', () => {
      refreshActivity({ syncThread: true }).catch(() => {});
    });
  }

  // ───────────────────────── init ─────────────────────────
  async function init() {
    bindStatic();
    autosize($('composer-input'));
    await boot();
  }

  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', init);
  else init();
})();
