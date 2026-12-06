/* Chalk — life assistant UI. No framework, no build step. */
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
    setTimeout(() => { node.style.opacity = '0'; node.style.transition = 'opacity .25s'; setTimeout(() => node.remove(), 260); }, ms);
  }

  function isoDate(d = new Date()) {
    const x = new Date(d);
    return `${x.getFullYear()}-${String(x.getMonth() + 1).padStart(2, '0')}-${String(x.getDate()).padStart(2, '0')}`;
  }
  function parseISO(str) {
    if (!str) return null;
    const d = new Date(`${String(str).slice(0, 10)}T12:00:00`);
    return Number.isNaN(d.getTime()) ? null : d;
  }
  const todayISO = () => isoDate(new Date());
  function addDays(date, days) {
    const d = typeof date === 'string' ? (parseISO(date) || new Date()) : new Date(date);
    d.setDate(d.getDate() + Number(days || 0));
    return d;
  }
  const addDaysISO = (date, days) => isoDate(addDays(date, days));
  function fmtDate(str, opts = {}) {
    const d = parseISO(str);
    return d ? d.toLocaleDateString(undefined, { month: 'short', day: 'numeric', ...opts }) : '';
  }
  function fmtDateLong(str) {
    const d = parseISO(str);
    return d ? d.toLocaleDateString(undefined, { weekday: 'long', month: 'long', day: 'numeric' }) : '';
  }
  function dayDiff(date) {
    const d = parseISO(date), t = parseISO(todayISO());
    return d && t ? Math.round((d - t) / 86400000) : 0;
  }
  function relativeDay(date) {
    const n = dayDiff(date);
    if (n === 0) return 'Today';
    if (n === 1) return 'Tomorrow';
    if (n === -1) return 'Yesterday';
    if (n > 1 && n < 7) return parseISO(date)?.toLocaleDateString(undefined, { weekday: 'long' }) || fmtDate(date);
    return fmtDate(date);
  }
  function fmtClock(time) {
    if (!time) return 'All day';
    const [h, m] = String(time).split(':').map(Number);
    if (Number.isNaN(h)) return time;
    const d = new Date(); d.setHours(h, m || 0, 0, 0);
    return d.toLocaleTimeString(undefined, { hour: 'numeric', minute: '2-digit' });
  }
  function ago(ts) {
    if (!ts) return 'never';
    const sec = Math.max(0, Math.floor(Date.now() / 1000 - Number(ts)));
    if (sec < 45) return 'just now';
    if (sec < 3600) return `${Math.floor(sec / 60)}m ago`;
    if (sec < 86400) return `${Math.floor(sec / 3600)}h ago`;
    return `${Math.floor(sec / 86400)}d ago`;
  }
  function monthStart(date) {
    const d = new Date(date);
    return new Date(d.getFullYear(), d.getMonth(), 1);
  }

  async function api(path, { method = 'GET', body, headers = {}, ...rest } = {}) {
    const opts = { method, headers: { ...headers }, credentials: 'same-origin', cache: 'no-store', ...rest };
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
    x: '<path d="M6 6l12 12M18 6 6 18"/>',
  };
  function icon(name, size = 14) {
    return `<svg viewBox="0 0 24 24" width="${size}" height="${size}" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">${ICON[name] || ICON.spark}</svg>`;
  }

  // ───────────────────────── state ─────────────────────────
  const S = {
    user: null, profile: {}, settings: {}, life: {}, memory: {}, model: {},
    modelStatus: null,
    messages: [], lastMessageId: '', serverOffset: 0,
    cal: { events: [], proposals: [], pendingProposalCount: 0, from: '', to: '' },
    calCursor: monthStart(new Date()), calSelected: todayISO(), calEdit: null,
    miniCursor: monthStart(new Date()),
    notifications: [], unread: 0,
    busy: false, activity: null, serverTurnId: null, streamTurnId: null,
    lastInteraction: Date.now(), modelListing: null, modelTimer: null,
    threadStart: 0, threadHasMore: false,
    imessage: {
      status: null, outbox: null, conversations: [], allowed: [], enabled: false,
      confirmId: null, editId: null, previews: {}, sending: false,
    },
    browser: null, browserTimer: null, browserBusy: false,
  };
  // Small debug hatch for local troubleshooting; harmless in a single-user local app.
  window.__chalk = S;

  // ───────────────────────── markdown in bubbles ─────────────────────────
  function renderMarkdown(text) {
    let t = String(text || '').replace(/\r/g, '');
    if (!t.trim()) return '';
    const holds = [];
    const hold = (html) => { holds.push(html); return `\u0000${holds.length - 1}\u0000`; };
    // code spans
    t = t.replace(/`([^`\n]+)`/g, (_, code) => hold(`<code>${esc(code)}</code>`));
    // links (http/https only)
    t = t.replace(/\[([^\]]+)\]\((https?:\/\/[^\s)]+)\)/g, (_, label, url) => {
      const safe = url.replace(/&amp;/g, '&');
      if (!/^https?:\/\//i.test(safe)) return esc(label);
      return hold(`<a href="${esc(safe)}" target="_blank" rel="noopener noreferrer">${esc(label)}</a>`);
    });
    // bare URLs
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
        out.push(`<li>${(ul ? ul[1] : ol[1])}</li>`);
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

  // ───────────────────────── status / activity / composer ─────────────────────────
  function setStatus(text, mode = 'idle') {
    const node = $('status-text');
    if (node) node.textContent = text || 'Ready';
    const identity = $('top-status');
    if (identity) identity.classList.toggle('busy', mode === 'busy');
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
    $('composer-input').disabled = false;
    updateComposer();
    renderActivity();
  }

  function autosize(node) {
    if (!node) return;
    node.style.height = 'auto';
    node.style.height = `${Math.min(160, node.scrollHeight)}px`;
  }

  function updateComposer() {
    const text = readText($('composer-input')?.value);
    const send = $('send-btn');
    if (send) send.disabled = S.busy || !text;
  }

  function renderSuggestions() {
    const box = $('suggestions');
    if (!box) return;
    if (S.busy || S.messages.length > 0) { box.innerHTML = ''; return; }
    const items = [
      ['Plan my day', 'Plan my day'],
      ['What’s on this week?', 'What’s on this week?'],
      ['Remind me to…', 'Remind me to '],
      ['Remember that…', 'Remember that '],
      ['Look something up', 'Search the web for '],
    ];
    box.innerHTML = items.map(([label, value]) => `<button type="button" class="suggestion" data-suggest="${esc(value)}">${esc(label)}</button>`).join('');
  }

  async function sendMessage(text, { viaComposer = true } = {}) {
    text = readText(text);
    if (!text) return;
    if (S.busy) { toast('Chalk is still working on the last message.', 'error'); return; }
    S.lastInteraction = Date.now();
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
    renderSuggestions();

    const userRow = appendUserMessage(text);
    const localUser = { id: `local_user_${Date.now()}`, role: 'user', content: text, at: Math.floor(Date.now() / 1000) };
    S.messages.push(localUser);
    const turnId = `turn_${(crypto.randomUUID?.() || `${Date.now().toString(36)}${Math.random().toString(36).slice(2)}`).replace(/[^a-zA-Z0-9]/g, '')}`.slice(0, 60);
    try {
      const started = await api('/api/chat', { method: 'POST', body: { message: text, turnId } });
      const id = started?.turnId || turnId;
      S.serverTurnId = id;
      await attachTurn(id);
    } catch (e) {
      S.busy = false;
      S.serverTurnId = null;
      S.activity = null;
      setBusy(false);
      userRow.remove();
      S.messages = S.messages.filter((m) => m.id !== localUser.id);
      if (viaComposer) {
        input.value = text;
        autosize(input);
        updateComposer();
      }
      if (e.status === 409) {
        toast('Chalk is still finishing the last message.', 'info');
        await refreshActivity().catch(() => {});
      } else {
        toast(e.message || 'Something went wrong.', 'error');
      }
      loadThread({ preserve: true }).catch(() => {});
    }
  }

  function appendUserMessage(text) {
    hideEmpty();
    const feed = $('feed');
    const row = el(`<div class="msg-row user"><span class="msg-author">You</span><div class="bubble"><div class="bubble-text"></div></div></div>`);
    row.querySelector('.bubble-text').innerHTML = renderMarkdown(text);
    feed.appendChild(row);
    scrollFeed(true);
    return row;
  }

  function makeStreamCtx() {
    return {
      row: null,
      bubble: null,
      activity: null,
      textEl: null,
      artifacts: null,
      sources: null,
      askEl: null,
      errorEl: null,
      raw: '',
      steps: new Map(),
      ask: null,
      active: true,
    };
  }

  function ensureStreamCtx(ctx) {
    if (!ctx) return null;
    if (ctx.row) return ctx;
    hideEmpty();
    const feed = $('feed');
    const row = el(`<div class="msg-row assistant"><span class="msg-author">Chalk</span><div class="bubble"><div class="activity"></div><div class="bubble-text"></div><div class="artifacts"></div><div class="sources"></div><div class="ask-slot"></div><div class="msg-error" hidden></div></div></div>`);
    feed.appendChild(row);
    ctx.row = row;
    ctx.bubble = row.querySelector('.bubble');
    ctx.activity = row.querySelector('.activity');
    ctx.textEl = row.querySelector('.bubble-text');
    ctx.artifacts = row.querySelector('.artifacts');
    ctx.sources = row.querySelector('.sources');
    ctx.askEl = row.querySelector('.ask-slot');
    ctx.errorEl = row.querySelector('.msg-error');
    scrollFeed(true);
    return ctx;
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
          ctx.raw += ev.text;
          setActivity('Writing', 'writing');
          paintStreamText(ctx);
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
      case 'reset':
        ctx.raw = '';
        paintStreamText(ctx);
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
    // Keep live steps to one concise line; details only matter when something failed.
    detail.textContent = state === 'error' ? (ev.detail || '') : '';
    detail.hidden = !detail.textContent;
    if (state === 'running') {
      setActivity(ev.label || 'Working', 'working');
    } else if (state === 'error') {
      setActivity('Trying another way', 'thinking');
    } else {
      setActivity('Thinking', 'thinking');
    }
    scrollFeed();
  }

  function actIcon(name, state) {
    if (state === 'error') return icon('alert', 13);
    if (['web_search', 'open_website'].includes(name)) return icon('globe', 13);
    if (['create_calendar_event', 'update_calendar_event', 'delete_calendar_event', 'list_calendar', 'get_today'].includes(name)) return icon('calendar', 13);
    if (['remember', 'forget_memory', 'search_memory'].includes(name)) return icon('memory', 13);
    if (['search_conversation'].includes(name)) return icon('search', 13);
    if (['set_heartbeat', 'schedule_followup', 'list_followups', 'cancel_followup', 'pause_assistant', 'resume_assistant'].includes(name)) return icon('spark', 13);
    return icon('check', 13);
  }

  function paintStreamText(ctx) {
    if (!ctx?.textEl) return;
    if (!ctx.raw) { ctx.textEl.innerHTML = ''; return; }
    ctx.textEl.innerHTML = renderMarkdown(ctx.raw);
    scrollFeed();
  }

  function addBubbleError(ctx, message) {
    if (!ctx?.errorEl) { toast(message, 'error'); return; }
    ctx.errorEl.hidden = false;
    ctx.errorEl.textContent = message;
    setActivity('Something went wrong', 'error');
    scrollFeed();
  }

  function addArtifact(container, a) {
    if (!a || !a.kind) return;
    const kind = a.kind;
    const iconName = kind === 'event' ? 'calendar' : kind === 'memory' ? 'memory' : kind === 'browser' ? 'globe' : 'spark';
    const btn = el(`<button type="button" class="artifact kind-${esc(kind)}"><span class="artifact-ic">${icon(iconName, 14)}</span><span class="artifact-main"><span class="artifact-title"></span><span class="artifact-sub"></span></span><span>${icon('arrow', 13)}</span></button>`);
    btn.querySelector('.artifact-title').textContent = a.title || titleCase(kind);
    btn.querySelector('.artifact-sub').textContent = a.subtitle || '';
    btn.onclick = () => {
      if (kind === 'event') {
        const date = a.date || S.calSelected;
        openCalendar(date, { id: a.id, title: a.title, date });
      } else if (kind === 'memory') {
        openMemory();
      } else if (kind === 'browser') {
        openBrowser();
      } else {
        toast(a.title || 'Done', 'info');
      }
    };
    container.appendChild(btn);
    if (kind === 'event') loadCalendar().catch(() => {});
    scrollFeed();
  }

  function addSources(container, items) {
    const seen = new Set();
    for (const item of items || []) {
      if (!item?.url || seen.has(item.url)) continue;
      seen.add(item.url);
      let host = 'web';
      try { host = new URL(item.url).hostname.replace(/^www\./, ''); } catch { /* ignore */ }
      const a = el(`<a class="source-chip" target="_blank" rel="noopener noreferrer"><span class="source-fav"></span><span></span></a>`);
      a.href = item.url;
      a.querySelector('.source-fav').textContent = (host[0] || 'w').toUpperCase();
      a.querySelector('span:last-child').textContent = item.title || host;
      container.appendChild(a);
    }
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
        if (!active) return;
        wrap.querySelectorAll('button').forEach((x) => { x.disabled = true; });
        const answered = el(`<div class="ask-answered"></div>`);
        answered.textContent = `You: ${option}`;
        wrap.appendChild(answered);
        sendMessage(option, { viaComposer: false });
      };
      opts.appendChild(b);
    }
    if (!active) opts.remove();
    ctx.askEl.appendChild(wrap);
    scrollFeed();
  }

  function finalizeStream(ctx, { stopped = false, failed = false, steps = 0 } = {}) {
    if (!ctx || !ctx.active) return;
    ctx.active = false;
    if (ctx.row) {
      const hasContent = !!ctx.raw.trim()
        || ctx.artifacts?.children.length
        || ctx.askEl?.children.length
        || !ctx.errorEl?.hidden;
      // Steps are a live view of the work, not part of the finished message.
      if (ctx.activity) {
        ctx.activity.innerHTML = '';
        ctx.activity.classList.remove('has-steps');
      }
      if (!hasContent) ctx.row.remove();
    }
    S.streamTurnId = null;
    S.serverTurnId = null;
    S.busy = false;
    S.activity = null;
    setBusy(false);
    scrollFeed();
    loadCalendar().catch(() => {});
    loadNotifications().catch(() => {});
    // Record the stored assistant message id without re-rendering the live reply.
    api('/api/activity').then((data) => {
      const last = data?.lastMessage?.id || '';
      if (last) S.lastMessageId = last;
    }).catch(() => {});
    if (!S.messages.length) renderSuggestions();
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
    S.streamTurnId = null;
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

  // ───────────────────────── feed rendering ─────────────────────────
  function hideEmpty() {
    $('chat-pane').classList.remove('is-empty');
    $('suggestions').innerHTML = '';
    $$('.empty-welcome').forEach((n) => n.remove());
  }

  function scrollFeed(force = false) {
    const sc = $('feed-wrap');
    if (!sc) return;
    if (force || (sc.scrollHeight - sc.scrollTop - sc.clientHeight < 160)) {
      sc.scrollTop = sc.scrollHeight;
    }
  }

  function renderFeed(messages, { activeTurn = null, preserve = false } = {}) {
    const feed = $('feed');
    const sc = $('feed-wrap');
    const beforeTop = sc.scrollTop;
    const wasBottom = sc.scrollHeight - sc.scrollTop - sc.clientHeight < 180;
    feed.innerHTML = '';
    S.messages = Array.isArray(messages) ? messages : [];
    if (S.threadHasMore) feed.appendChild(loadEarlierButton());
    for (const m of S.messages) {
      const row = renderMessage(m);
      if (row) feed.appendChild(row);
    }
    if (!S.messages.length) feed.appendChild(emptyWelcome());
    renderSuggestions();
    if (S.messages.length) hideEmpty(); else $('chat-pane').classList.add('is-empty');
    if (preserve) {
      sc.scrollTop = wasBottom ? sc.scrollHeight : beforeTop;
    } else if (wasBottom || !messages?.length) {
      sc.scrollTop = sc.scrollHeight;
      requestAnimationFrame(() => { sc.scrollTop = sc.scrollHeight; });
    }
    S.lastMessageId = S.messages.at(-1)?.id || S.lastMessageId;
    if (activeTurn) applyServerActivity(activeTurn);
  }

  function loadEarlierButton() {
    const b = el(`<button type="button" class="load-earlier">Show earlier messages</button>`);
    b.onclick = async () => {
      b.disabled = true;
      const sc = $('feed-wrap');
      const beforeHeight = sc.scrollHeight;
      const beforeTop = sc.scrollTop;
      try {
        const data = await api(`/api/thread?limit=150&before=${S.threadStart}`);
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

  function emptyWelcome() {
    return el(`<div class="empty-welcome"><h2>What’s on your mind?</h2><p>Tell me what’s going on, ask me to plan around a date, or give me something to remember. I keep the long story in memory.md, so you never have to start over.</p><p class="empty-small">One long chat. No starting over.</p></div>`);
  }

  function renderMessage(m) {
    if (!m || !m.role) return null;
    if (m.role === 'user') {
      const row = el(`<div class="msg-row user"><span class="msg-author">You</span><div class="bubble"><div class="bubble-text"></div></div></div>`);
      row.querySelector('.bubble-text').innerHTML = renderMarkdown(m.content || '');
      return row;
    }
    const row = el(`<div class="msg-row assistant"><span class="msg-author">Chalk</span><div class="bubble"><div class="activity"></div><div class="bubble-text"></div><div class="artifacts"></div><div class="sources"></div><div class="ask-slot"></div></div></div>`);
    const bubble = row.querySelector('.bubble');
    if (m.proactive) bubble.classList.add('proactive');
    const artifacts = row.querySelector('.artifacts');
    const sources = row.querySelector('.sources');
    const askSlot = row.querySelector('.ask-slot');
    let lastAsk = null;
    for (const a of m.actions || []) {
      // Stored messages show the finished result, never the intermediate tool steps.
      if (a.type === 'artifact') {
        addArtifact(artifacts, a);
      } else if (a.type === 'sources') {
        addSources(sources, a.items || []);
      } else if (a.type === 'ask') {
        lastAsk = a;
      }
    }
    let text = m.content || '';
    if (lastAsk && readText(text) === readText(lastAsk.question)) text = '';
    row.querySelector('.bubble-text').innerHTML = renderMarkdown(text);
    if (lastAsk) renderAsk({ askEl: askSlot }, lastAsk, false);
    const hasContent = text.trim()
      || artifacts.children.length
      || sources.children.length
      || askSlot.children.length;
    if (!hasContent) return null;
    return row;
  }

  async function loadThread({ scroll = false, preserve = false } = {}) {
    const data = await api('/api/thread?limit=300');
    S.threadStart = data?.start || 0;
    S.threadHasMore = !!data?.hasMore;
    const activeTurn = data?.activeTurn || null;
    renderFeed(data?.messages || [], { activeTurn: null, preserve });
    if (activeTurn) applyServerActivity(activeTurn);
    else if (!S.streamTurnId) {
      S.serverTurnId = null;
      S.busy = false;
      S.activity = null;
      setBusy(false);
    }
    S.lastMessageId = (data?.messages || []).at(-1)?.id || '';
    if (scroll) scrollFeed(true);
    return data;
  }

  function applyServerActivity(activeTurn) {
    const id = activeTurn?.id || null;
    S.serverTurnId = id;
    if (id) {
      const status = activeTurn.status || {};
      S.activity = { label: status.label || 'Thinking', phase: status.phase || 'thinking' };
      S.busy = true;
      renderActivity();
      if (S.streamTurnId !== id) attachTurn(id).catch(() => {});
    } else if (!S.streamTurnId) {
      S.busy = false;
      S.activity = null;
      renderActivity();
    }
  }

  async function attachTurn(turnId) {
    if (!turnId || S.streamTurnId === turnId) return;
    S.streamTurnId = turnId;
    S.serverTurnId = turnId;
    if (!S.activity) S.activity = { label: 'Thinking', phase: 'thinking' };
    setBusy(true);
    const ctx = makeStreamCtx();
    try {
      const res = await fetch(`/api/chat/turn/${encodeURIComponent(turnId)}?offset=0`, { credentials: 'same-origin' });
      if (!res.ok) {
        S.streamTurnId = null;
        S.serverTurnId = null;
        S.busy = false;
        S.activity = null;
        setBusy(false);
        await loadThread({ preserve: true });
        return;
      }
      await readNdjson(res, (line) => {
        if (!line.trim()) return;
        let ev; try { ev = JSON.parse(line); } catch { return; }
        handleEvent(ev, ctx);
      });
    } catch (e) {
      if (e.name !== 'AbortError') {
        if (ctx.row) addBubbleError(ctx, 'Lost the connection to that reply.');
        else toast('Lost the connection to that reply.', 'error');
      }
      finalizeStream(ctx, { failed: true });
    } finally {
      if (S.streamTurnId === turnId) S.streamTurnId = null;
    }
  }

  async function refreshActivity({ syncThread = false } = {}) {
    const data = await api('/api/activity');
    const active = data?.activeTurn || null;
    const last = data?.lastMessage?.id || '';
    if (active) {
      if (S.serverTurnId !== active.id && !S.streamTurnId) {
        await loadThread({ preserve: true }).catch(() => {});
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
        await loadThread({ preserve: true });
        if (data?.lastMessage?.proactive) toast('A note from Chalk', 'info');
      } else {
        S.lastMessageId = last;
      }
    }
    return data;
  }

  // ───────────────────────── calendar ─────────────────────────
  async function loadCalendar() {
    const base = new Date();
    const from = isoDate(new Date(base.getFullYear(), base.getMonth() - 1, 1));
    const to = isoDate(new Date(base.getFullYear(), base.getMonth() + 2, 0));
    const data = await api(`/api/calendar?from=${from}&to=${to}`);
    S.cal = { ...(data || {}), from: data?.from || from, to: data?.to || to };
    S.cal.events = data?.events || [];
    S.cal.proposals = data?.proposals || [];
    S.cal.pendingProposalCount = data?.pendingProposalCount || 0;
    renderMiniCalendar();
    renderAgenda();
  }

  async function loadCalendarRange(from, to) {
    const data = await api(`/api/calendar?from=${isoDate(from)}&to=${isoDate(to)}`);
    S.cal = { ...S.cal, ...(data || {}), from: data?.from || isoDate(from), to: data?.to || isoDate(to) };
    S.cal.events = data?.events || [];
    S.cal.proposals = data?.proposals || [];
    S.cal.pendingProposalCount = data?.pendingProposalCount || 0;
  }

  const eventsOn = (date) => (S.cal.events || []).filter((e) => e.date === date)
    .sort((a, b) => String(a.startTime || '').localeCompare(String(b.startTime || '')));

  function mergeEvents(...lists) {
    const map = new Map();
    for (const list of lists) {
      for (const e of list || []) map.set(`${e.id}|${e.date}`, e);
    }
    return Array.from(map.values()).sort((a, b) => String(a.date).localeCompare(String(b.date)) || String(a.startTime || '').localeCompare(String(b.startTime || '')));
  }

  async function ensureCalendarMonth(cursor) {
    const from = new Date(cursor.getFullYear(), cursor.getMonth() - 1, 1);
    const to = new Date(cursor.getFullYear(), cursor.getMonth() + 2, 0);
    if (S.cal.from && S.cal.to && isoDate(from) >= S.cal.from && isoDate(to) <= S.cal.to) return;
    try {
      const data = await api(`/api/calendar?from=${isoDate(from)}&to=${isoDate(to)}`);
      S.cal.events = mergeEvents(S.cal.events, data.events || []);
      S.cal.proposals = data.proposals || S.cal.proposals;
      S.cal.pendingProposalCount = data.pendingProposalCount || 0;
      S.cal.from = S.cal.from && S.cal.from < data.from ? S.cal.from : data.from;
      S.cal.to = S.cal.to && S.cal.to > data.to ? S.cal.to : data.to;
    } catch { /* offline: keep what we have */ }
  }

  function renderMiniCalendar() {
    const box = $('mini-cal');
    if (!box) return;
    const cursor = S.miniCursor || monthStart(new Date());
    const title = cursor.toLocaleDateString(undefined, { month: 'long', year: 'numeric' });
    const first = monthStart(cursor);
    const startOffset = first.getDay();
    const gridStart = addDays(first, -startOffset);
    const today = todayISO();
    let cells = '';
    for (let i = 0; i < 42; i++) {
      const d = addDays(gridStart, i);
      const key = isoDate(d);
      const inMonth = d.getMonth() === first.getMonth();
      const evs = eventsOn(key);
      const dots = evs.slice(0, 3).map(() => '<i></i>').join('');
      cells += `<button type="button" class="mini-day ${inMonth ? '' : 'out'} ${key === today ? 'today' : ''} ${key === S.calSelected ? 'selected' : ''}" data-day="${key}" aria-label="${esc(fmtDateLong(key))}"><span>${d.getDate()}</span>${evs.length ? `<span class="cal-dots">${dots}</span>` : ''}</button>`;
    }
    box.innerHTML = `<div class="mini-cal-head"><span class="mini-cal-title">${esc(title)}</span><span class="mini-cal-nav"><button type="button" data-cal-prev aria-label="Previous month">‹</button><button type="button" data-cal-next aria-label="Next month">›</button></span></div>
      <div class="mini-cal-grid">${['S','M','T','W','T','F','S'].map((d) => `<span class="mini-cal-dow">${d}</span>`).join('')}${cells}</div>`;
    box.querySelector('[data-cal-prev]').onclick = async () => { S.miniCursor = new Date(first.getFullYear(), first.getMonth() - 1, 1); await ensureCalendarMonth(S.miniCursor); renderMiniCalendar(); };
    box.querySelector('[data-cal-next]').onclick = async () => { S.miniCursor = new Date(first.getFullYear(), first.getMonth() + 1, 1); await ensureCalendarMonth(S.miniCursor); renderMiniCalendar(); };
    box.querySelectorAll('[data-day]').forEach((b) => {
      b.onclick = async () => {
        S.calSelected = b.dataset.day;
        S.miniCursor = monthStart(parseISO(b.dataset.day) || new Date());
        await ensureCalendarMonth(S.miniCursor);
        renderMiniCalendar();
        renderAgenda();
      };
    });
  }

  function renderAgenda() {
    const box = $('agenda');
    if (!box) return;
    const start = S.calSelected || todayISO();
    const days = Array.from({ length: 7 }, (_, i) => addDaysISO(start, i));
    const isToday = start === todayISO();
    const label = isToday ? 'Next 7 days' : `${fmtDate(start)} – ${fmtDate(addDaysISO(start, 6))}`;
    let html = `<div class="agenda-head"><span class="agenda-title">${esc(label)}</span>${isToday ? '' : '<button type="button" class="link-btn" data-agenda-today>Today</button>'}</div>`;
    let any = false;
    for (const date of days) {
      const evs = eventsOn(date);
      if (!evs.length) continue;
      any = true;
      html += `<div class="agenda-day"><div class="agenda-day-label">${esc(relativeDay(date))}</div>`;
      for (const e of evs) {
        const completed = !!e.completed;
        const completable = ['task', 'deadline', 'reminder'].includes(e.kind);
        html += `<div class="agenda-item" data-event-id="${esc(e.id)}" data-event-date="${esc(e.date)}">
          ${completable ? `<button type="button" class="agenda-check ${completed ? 'done' : ''}" data-complete="${esc(e.id)}" data-done="${completed ? '1' : '0'}" aria-label="Mark ${completed ? 'not done' : 'done'}">${completed ? '✓' : ''}</button>` : '<span class="agenda-check" style="border-color:transparent"></span>'}
          <span class="agenda-time">${esc(e.startTime ? fmtClock(e.startTime) : '—')}</span>
          <span class="agenda-body"><span class="agenda-name ${completed ? 'done' : ''}">${esc(e.title)}</span><span class="agenda-kind"><span class="kind-dot" style="background:${kindColor(e.kind)}"></span>${esc(titleCase(e.kind || 'event'))}${e.location ? ` · ${esc(e.location)}` : ''}</span></span>
        </div>`;
      }
      html += '</div>';
    }
    if (!any) html += '<div class="agenda-empty">Nothing on the calendar. Ask Chalk to add something, or use +.</div>';
    box.innerHTML = html;
    const todayBtn = box.querySelector('[data-agenda-today]');
    if (todayBtn) todayBtn.onclick = () => { S.calSelected = todayISO(); S.miniCursor = monthStart(new Date()); renderMiniCalendar(); renderAgenda(); };
    box.querySelectorAll('.agenda-body').forEach((b) => {
      b.onclick = () => {
        const item = b.closest('.agenda-item');
        const event = S.cal.events.find((e) => e.id === item.dataset.eventId && e.date === item.dataset.eventDate);
        if (event) openCalendar(event.date, event);
      };
    });
    box.querySelectorAll('[data-complete]').forEach((btn) => {
      btn.onclick = async (e) => {
        e.stopPropagation();
        const done = btn.dataset.done === '1';
        btn.disabled = true;
        try {
          await api(`/api/calendar/${encodeURIComponent(btn.dataset.complete)}`, { method: 'PATCH', body: { completed: !done } });
          await loadCalendar();
        } catch (err) { toast(err.message, 'error'); btn.disabled = false; }
      };
    });
  }

  function kindColor(kind) {
    return ({ appointment: 'var(--coral)', task: 'var(--lilac)', deadline: 'var(--lilac)', travel: 'var(--sun)', focus: 'var(--mint)', reminder: 'var(--lilac)', personal: 'var(--coral)' })[kind] || 'var(--mint)';
  }

  function openCalendar(date, edit = null) {
    S.calSelected = date || S.calSelected || todayISO();
    S.calCursor = monthStart(parseISO(S.calSelected) || new Date());
    if (edit?.id) {
      const full = (S.cal.events || []).find((e) => e.id === edit.id && (!edit.date || e.date === edit.date));
      if (full) {
        edit = full;
      } else if (!edit.__reloaded) {
        const retry = { ...edit, __reloaded: true };
        loadCalendar().then(() => openCalendar(date, retry)).catch(() => openCalendar(date, { ...edit, __reloaded: true }));
        return;
      }
    }
    S.calEdit = edit || null;
    renderCalendarDialog();
    const dlg = $('calendar-dialog');
    if (!dlg.open) dlg.showModal();
    if (edit) {
      setTimeout(() => $('calendar-body')?.querySelector('[name="title"]')?.focus(), 40);
    }
  }

  function renderCalendarDialog() {
    const body = $('calendar-body');
    const cursor = S.calCursor;
    const monthLabel = cursor.toLocaleDateString(undefined, { month: 'long', year: 'numeric' });
    const first = monthStart(cursor);
    const startOffset = first.getDay();
    const gridStart = addDays(first, -startOffset);
    const today = todayISO();
    let cells = '';
    for (let i = 0; i < 42; i++) {
      const d = addDays(gridStart, i);
      const key = isoDate(d);
      const inMonth = d.getMonth() === first.getMonth();
      const evs = eventsOn(key);
      cells += `<button type="button" class="cal-cell ${inMonth ? '' : 'out'} ${key === today ? 'today' : ''} ${key === S.calSelected ? 'selected' : ''}" data-cal-day="${key}">
        <span class="cal-num">${d.getDate()}</span>
        ${evs.slice(0, 4).map((e) => `<span class="cal-ev k-${esc(e.kind || 'other')}">${esc(e.title)}</span>`).join('')}
      </button>`;
    }
    const pending = (S.cal.proposals || []).filter((p) => p.status === 'pending');
    const edit = S.calEdit;
    const selectedEvents = eventsOn(S.calSelected);
    const value = (k, fallback = '') => esc(edit?.[k] ?? fallback);
    const form = `<form class="event-form" id="event-form">
      <h3>${edit ? 'Edit calendar item' : 'Add to your calendar'}</h3>
      <div class="form-grid">
        <label class="full">Title<input name="title" required value="${value('title')}" placeholder="Dentist, dinner with Sam, tax form…"></label>
        <label>Date<input name="date" type="date" required value="${value('date', S.calSelected)}"></label>
        <label>Kind<select name="kind">${['event','appointment','task','reminder','deadline','travel','focus','personal','other'].map((k) => `<option value="${k}" ${((edit?.kind || 'event') === k) ? 'selected' : ''}>${titleCase(k)}</option>`).join('')}</select></label>
        <label>Start<input name="startTime" type="time" value="${value('startTime')}"></label>
        <label>End<input name="endTime" type="time" value="${value('endTime')}"></label>
        <label class="full">Place<input name="location" value="${value('location')}" placeholder="Address, room, link, phone"></label>
        <label class="full">Notes<textarea name="notes" placeholder="Anything useful for later…">${esc(edit?.notes || '')}</textarea></label>
        <label>Remind me<input name="reminderMinutes" type="number" min="0" max="10080" value="${edit?.reminderMinutes ?? ''}" placeholder="minutes before"></label>
        <label>Repeat<select name="recurrence">${['none','daily','weekly','monthly','weekdays'].map((r) => `<option value="${r}" ${((edit?.recurrence || 'none') === r) ? 'selected' : ''}>${titleCase(r)}</option>`).join('')}</select></label>
      </div>
      <div class="dlg-actions">
        ${edit ? '<button type="button" class="btn danger" id="event-delete">Delete</button>' : ''}
        <button type="button" class="btn ghost" id="event-cancel">Cancel</button>
        <button type="submit" class="btn primary">${edit ? 'Save changes' : 'Add it'}</button>
      </div>
    </form>`;
    body.innerHTML = `<div class="dlg-head"><div><h2>Calendar</h2><p>Everything Chalk knows about your time, in one place.</p></div><button class="dlg-close" type="button" data-close aria-label="Close">✕</button></div>
      ${pending.length ? `<div class="cal-pending"><strong>Waiting for you</strong>${pending.map((p) => `<div class="pending-item"><span class="pi-main"><span class="pi-title">${esc(p.summary || p.reason || 'Calendar change')}</span><span class="pi-reason">${esc(p.reason || '')}</span></span><button class="btn small primary" type="button" data-approve="${esc(p.id)}">Approve</button><button class="btn small" type="button" data-decline="${esc(p.id)}">No</button></div>`).join('')}</div>` : ''}
      <div class="cal-top"><span class="cal-title">${esc(monthLabel)}</span><span class="mini-cal-nav"><button type="button" data-cal-prev aria-label="Previous month">‹</button><button type="button" class="btn small" data-cal-today>Today</button><button type="button" data-cal-next aria-label="Next month">›</button></span></div>
      <div class="cal-grid">${['Sun','Mon','Tue','Wed','Thu','Fri','Sat'].map((d) => `<span class="cal-dow">${d}</span>`).join('')}${cells}</div>
      <div class="day-list"><h3>${esc(relativeDay(S.calSelected))}</h3>${selectedEvents.length ? selectedEvents.map((e) => `<div class="day-event" data-edit="${esc(e.id)}" data-date="${esc(e.date)}"><span class="day-event-time">${esc(e.startTime ? fmtClock(e.startTime) : 'All day')}</span><span class="day-event-title">${esc(e.title)}</span><span class="day-event-kind">${esc(titleCase(e.kind || 'event'))}</span></div>`).join('') : '<div class="agenda-empty">Nothing on this day.</div>'}</div>
      ${form}
      <div class="dlg-actions"><a class="btn small ghost" href="/api/calendar/export.ics">Export .ics</a></div>`;
    body.querySelector('[data-close]').onclick = () => $('calendar-dialog').close();
    body.querySelector('[data-cal-prev]').onclick = async () => { S.calCursor = new Date(cursor.getFullYear(), cursor.getMonth() - 1, 1); await ensureCalendarMonth(S.calCursor); renderCalendarDialog(); };
    body.querySelector('[data-cal-next]').onclick = async () => { S.calCursor = new Date(cursor.getFullYear(), cursor.getMonth() + 1, 1); await ensureCalendarMonth(S.calCursor); renderCalendarDialog(); };
    body.querySelector('[data-cal-today]').onclick = () => { S.calCursor = monthStart(new Date()); S.calSelected = todayISO(); S.miniCursor = monthStart(new Date()); renderMiniCalendar(); renderAgenda(); renderCalendarDialog(); };
    body.querySelectorAll('[data-cal-day]').forEach((b) => { b.onclick = async () => { S.calSelected = b.dataset.calDay; S.calEdit = null; S.miniCursor = monthStart(parseISO(b.dataset.calDay) || new Date()); await ensureCalendarMonth(S.miniCursor); renderMiniCalendar(); renderAgenda(); renderCalendarDialog(); }; });
    body.querySelectorAll('[data-edit]').forEach((b) => { b.onclick = () => { const ev = S.cal.events.find((e) => e.id === b.dataset.edit && e.date === b.dataset.date); if (ev) { S.calEdit = ev; S.calSelected = ev.date; renderCalendarDialog(); } }; });
    body.querySelectorAll('[data-approve]').forEach((b) => { b.onclick = async () => { try { await api(`/api/calendar/proposals/${encodeURIComponent(b.dataset.approve)}/approve`, { method: 'POST' }); toast('Approved', 'success'); await loadCalendar(); renderCalendarDialog(); } catch (e) { toast(e.message, 'error'); } }; });
    body.querySelectorAll('[data-decline]').forEach((b) => { b.onclick = async () => { try { await api(`/api/calendar/proposals/${encodeURIComponent(b.dataset.decline)}/decline`, { method: 'POST' }); toast('Dismissed'); await loadCalendar(); renderCalendarDialog(); } catch (e) { toast(e.message, 'error'); } }; });
    const cancel = body.querySelector('#event-cancel');
    if (cancel) cancel.onclick = () => { S.calEdit = null; renderCalendarDialog(); };
    const del = body.querySelector('#event-delete');
    if (del) del.onclick = async () => {
      if (!edit || !confirm(`Remove “${edit.title}”?`)) return;
      try {
        await api(`/api/calendar/${encodeURIComponent(edit.id)}`, { method: 'DELETE' });
        S.calEdit = null;
        await loadCalendar();
        toast('Removed', 'success');
        renderCalendarDialog();
      } catch (e) { toast(e.message, 'error'); }
    };
    const formEl = body.querySelector('#event-form');
    formEl.onsubmit = async (e) => {
      e.preventDefault();
      const fd = new FormData(formEl);
      const payload = {
        title: readText(fd.get('title')),
        date: fd.get('date'),
        startTime: readText(fd.get('startTime')) || '',
        endTime: readText(fd.get('endTime')) || '',
        kind: fd.get('kind') || 'event',
        location: readText(fd.get('location')),
        notes: readText(fd.get('notes')),
        reminderMinutes: readText(fd.get('reminderMinutes')) === '' ? null : Number(fd.get('reminderMinutes')),
        recurrence: fd.get('recurrence') || 'none',
      };
      if (!payload.title || !payload.date) { toast('A title and date are required.', 'error'); return; }
      const submitBtn = formEl.querySelector('[type="submit"]');
      submitBtn.disabled = true;
      try {
        await saveEvent(payload, edit);
        S.calEdit = null;
        S.calSelected = payload.date;
        S.calCursor = monthStart(parseISO(payload.date) || new Date());
        S.miniCursor = monthStart(parseISO(payload.date) || new Date());
        await loadCalendar();
        await ensureCalendarMonth(S.calCursor);
        renderCalendarDialog();
        toast(edit ? 'Updated' : 'Added to your calendar', 'success');
      } catch (err) {
        if (err.status === 409) {
          if (confirm(`${err.message}\n\nKeep both anyway?`)) {
            try {
              await saveEvent({ ...payload, force: true }, edit);
              S.calEdit = null;
              S.calSelected = payload.date;
              S.calCursor = monthStart(parseISO(payload.date) || new Date());
              S.miniCursor = monthStart(parseISO(payload.date) || new Date());
              await loadCalendar();
              await ensureCalendarMonth(S.calCursor);
              renderCalendarDialog();
              toast('Kept both', 'success');
              return;
            } catch (e2) { toast(e2.message, 'error'); }
          }
        } else {
          toast(err.message, 'error');
        }
        submitBtn.disabled = false;
      }
    };
  }

  async function saveEvent(payload, edit) {
    if (edit?.id) {
      return api(`/api/calendar/${encodeURIComponent(edit.id)}`, { method: 'PATCH', body: payload });
    }
    return api('/api/calendar', { method: 'POST', body: payload });
  }

  // ───────────────────────── notifications ─────────────────────────
  async function loadNotifications() {
    try {
      const data = await api('/api/notifications');
      S.notifications = data?.notifications || [];
      S.unread = data?.unread || 0;
      const badge = $('bell-count');
      badge.hidden = !S.unread;
      badge.textContent = S.unread > 99 ? '99+' : String(S.unread);
    } catch { /* silent poll */ }
  }

  async function openNotifications() {
    await loadNotifications();
    const body = $('notifications-body');
    const items = S.notifications || [];
    body.innerHTML = `<div class="dlg-head"><div><h2>Notes from Chalk</h2><p>Reminders and things worth knowing.</p></div><button class="dlg-close" type="button" data-close aria-label="Close">✕</button></div>
      ${items.length ? items.map((n) => `<div class="note-item ${n.read ? '' : 'unread'}"><span class="note-ic">${icon('spark', 14)}</span><span class="note-main"><span class="note-title"></span><span class="note-body"></span><span class="note-time">${esc(ago(n.createdAt))}</span></span></div>`).join('') : '<div class="agenda-empty">No notes yet. Chalk will leave one when something matters.</div>'}
      <div class="dlg-actions">${items.some((n) => !n.read) ? '<button type="button" class="btn small" id="notes-read-all">Mark all read</button>' : ''}<button type="button" class="btn small primary" data-close>Done</button></div>`;
    // Fill text safely.
    Array.from(body.querySelectorAll('.note-item')).forEach((node, i) => {
      const n = items[i];
      node.querySelector('.note-title').textContent = n.title || 'Chalk';
      node.querySelector('.note-body').textContent = n.body || '';
      node.onclick = async () => {
        if (!n.read) {
          try { await api(`/api/notifications/${encodeURIComponent(n.id)}/read`, { method: 'POST' }); n.read = true; node.classList.remove('unread'); loadNotifications(); } catch { /* ignore */ }
        }
      };
    });
    body.querySelectorAll('[data-close]').forEach((b) => { b.onclick = () => $('notifications-dialog').close(); });
    const all = body.querySelector('#notes-read-all');
    if (all) all.onclick = async () => { try { await api('/api/notifications/read-all', { method: 'POST' }); await loadNotifications(); openNotifications(); } catch (e) { toast(e.message, 'error'); } };
    if (!$('notifications-dialog').open) $('notifications-dialog').showModal();
  }

  // ───────────────────────── memory ─────────────────────────
  async function openMemory() {
    const body = $('memory-body');
    body.innerHTML = `<div class="dlg-head"><div><h2>memory.md</h2><p>The one file Chalk reads at the start of every new context window.</p></div><button class="dlg-close" type="button" data-close aria-label="Close">✕</button></div><div class="loading-block" style="height:180px"></div>`;
    if (!$('memory-dialog').open) $('memory-dialog').showModal();
    try {
      const data = await api('/api/memory-file');
      body.innerHTML = `<div class="dlg-head"><div><h2>memory.md</h2><p>Everything important lives here. Edit it by hand if Chalk gets something wrong.</p></div><button class="dlg-close" type="button" data-close aria-label="Close">✕</button></div>
        <textarea class="memory-editor" id="memory-editor" spellcheck="false"></textarea>
        <div class="memory-stats"><span id="memory-stats"></span><span>${esc(data.path || '')}</span></div>
        <div class="dlg-actions"><button type="button" class="btn ghost" data-close>Cancel</button><button type="button" class="btn primary" id="memory-save">Save memory.md</button></div>`;
      const editor = $('memory-editor');
      editor.value = data.content || '';
      $('memory-stats').textContent = `${data.facts || 0} remembered facts · ${data.chars || 0} characters`;
      editor.addEventListener('input', () => {
        $('memory-stats').textContent = `${editor.value.split('\n').filter((l) => l.trim().startsWith('-')).length} remembered facts · ${editor.value.length} characters`;
      });
      body.querySelectorAll('[data-close]').forEach((b) => { b.onclick = () => $('memory-dialog').close(); });
      $('memory-save').onclick = async () => {
        $('memory-save').disabled = true;
        try {
          const saved = await api('/api/memory-file', { method: 'POST', body: { content: editor.value } });
          S.memory = { ...S.memory, facts: saved.facts, chars: saved.chars, preview: memoryPreviewFromContent(editor.value) };
          renderMemoryPeek();
          toast('memory.md saved', 'success');
          $('memory-dialog').close();
        } catch (e) { toast(e.message, 'error'); $('memory-save').disabled = false; }
      };
    } catch (e) {
      body.innerHTML = `<div class="dlg-head"><div><h2>memory.md</h2></div><button class="dlg-close" type="button" data-close>✕</button></div><div class="msg-error">${esc(e.message)}</div>`;
      body.querySelector('[data-close]').onclick = () => $('memory-dialog').close();
    }
  }

  function renderMemoryPeek() {
    const preview = (S.memory?.preview || '').split('\n').filter(Boolean).map((line) => line.replace(/^-\s*/, '• ')).join('\n');
    $('memory-preview').textContent = preview || 'memory.md is empty for now. Tell Chalk something worth keeping.';
  }

  function memoryPreviewFromContent(content) {
    const all = String(content || '').split('\n').map((l) => l.trim()).filter((l) => l.startsWith('-'));
    const personal = all.filter((l) => !/preferred name|reply style:/i.test(l));
    const source = personal.length ? personal : all;
    return source.slice(-4).join('\n');
  }

  // ───────────────────────── messages ─────────────────────────
  //
  // The model can only draft. This panel is the only place a text can be sent, and the
  // exact text plus the recipient are shown before the second, explicit "Send now" click.
  // The approval token comes from this panel's authenticated response, never from a tool.

  function fmtMsgTime(ts) {
    if (!ts) return '';
    return new Date(Number(ts) * 1000).toLocaleString(undefined, {
      month: 'short', day: 'numeric', hour: 'numeric', minute: '2-digit',
    });
  }

  async function loadImessageStatus() {
    try {
      const status = await api('/api/imessage/status?db=0');
      // The lightweight poll must not overwrite the probed DB status the open panel
      // already has. It only feeds the rail badge.
      if (!$('messages-dialog')?.open) S.imessage.status = status;
      const badge = $('imessage-count');
      if (badge) {
        badge.hidden = !status.pending;
        badge.textContent = status.pending > 9 ? '9+' : String(status.pending);
      }
      const rail = $('rail-messages');
      if (rail) rail.title = status.pending ? `Messages — ${status.pending} waiting for approval` : 'Messages';
    } catch { /* silent poll */ }
  }

  function messagesHead() {
    return `<div class="dlg-head"><div><h2>Messages</h2><p>Chalk can read only what you allow, and can never send without this panel.</p></div><div class="im-head-actions"><button type="button" class="btn small" id="im-refresh">Refresh</button><button class="dlg-close" type="button" data-close aria-label="Close">✕</button></div></div>`;
  }

  function bindMessagesChrome() {
    const body = $('messages-body');
    if (!body) return;
    body.querySelectorAll('[data-close]').forEach((b) => { b.onclick = () => $('messages-dialog').close(); });
    const refresh = body.querySelector('#im-refresh');
    if (refresh) refresh.onclick = () => refreshMessages();
  }

  async function openMessages() {
    const dlg = $('messages-dialog');
    if (!dlg.open) dlg.showModal();
    S.imessage.confirmId = null;
    S.imessage.editId = null;
    S.imessage.previews = {};
    $('messages-body').innerHTML = `${messagesHead()}<div class="loading-block" style="height:200px"></div>`;
    bindMessagesChrome();
    await refreshMessages();
  }

  async function refreshMessages() {
    const body = $('messages-body');
    if (!body) return;
    try {
      const status = await api('/api/imessage/status?db=1');
      S.imessage.status = status;
      if (status.ownerMismatch) {
        S.imessage.outbox = { drafts: [], pending: 0 };
        S.imessage.allowed = [];
        S.imessage.enabled = false;
        S.imessage.conversations = [];
        renderMessages();
        return;
      }
      const outbox = await api('/api/imessage/outbox');
      S.imessage.outbox = outbox;
      S.imessage.allowed = (status.conversations || []).map((c) => ({ ...c }));
      S.imessage.enabled = !!status.enabled;
      S.imessage.conversations = [];
      if (!status.ownerMismatch && status.db?.state === 'ok') {
        try {
          const data = await api('/api/imessage/conversations');
          S.imessage.conversations = data?.conversations || [];
        } catch { /* the allowlist still works without a picker */ }
      }
      renderMessages();
      loadImessageStatus();
    } catch (e) {
      body.innerHTML = `${messagesHead()}<div class="msg-error">${esc(e.message)}</div>`;
      bindMessagesChrome();
    }
  }

  function imessageDbBlock(status) {
    const db = status.db || {};
    if (db.state === 'ok') {
      return `<div class="im-ok">● ${esc(db.detail || 'Full Disk Access is granted.')}</div>`;
    }
    const title = db.state === 'needs_full_disk_access'
      ? 'Full Disk Access needed'
      : db.state === 'unknown' ? 'Access not checked' : 'Messages unavailable';
    return `<div class="im-warning"><strong>${title}</strong><p>${esc(db.detail || '')}</p><button type="button" class="btn small" id="im-check">Check again</button></div>`;
  }

  function imessagePreview(conversation) {
    const preview = S.imessage.previews[conversation.id];
    if (!preview) return '';
    if (preview.loading) return '<div class="im-preview"><p class="settings-note">Loading…</p></div>';
    if (preview.error) return `<div class="im-preview"><p class="msg-error">${esc(preview.error)}</p></div>`;
    if (!preview.messages?.length) return '<div class="im-preview"><p class="settings-note">No readable text messages.</p></div>';
    return `<div class="im-preview">${preview.messages.map((m) => `<div class="im-msg ${m.fromMe ? 'me' : ''}"><span class="im-when">${esc(fmtMsgTime(m.at))}</span><b>${m.fromMe ? 'You' : esc(conversation.label)}</b> ${esc(m.text)}</div>`).join('')}</div>`;
  }

  function imessageAllowSection(status) {
    const dbOk = status.db?.state === 'ok';
    const allowedIds = new Set(S.imessage.allowed.map((c) => c.id));
    const options = (S.imessage.conversations || []).filter((c) => !allowedIds.has(c.id));
    let html = `<div class="dlg-section"><h3>Allowed conversations</h3>
      <label class="check-row"><input type="checkbox" id="im-enabled" ${S.imessage.enabled ? 'checked' : ''}> Let Chalk read these conversations and draft texts to them</label>`;
    if (S.imessage.allowed.length) {
      html += S.imessage.allowed.map((c) => `<div class="im-allow-row">
        <input class="im-label-input" data-label-for="${esc(c.id)}" value="${esc(c.label || c.handle)}" aria-label="Conversation name">
        <span class="im-handle">${esc(c.handle)}</span>
        <span class="badge">${esc(c.service || 'iMessage')}</span>
        <button type="button" class="btn small ghost" data-preview-conv="${esc(c.id)}">Preview</button>
        <button type="button" class="btn small ghost" data-remove-conv="${esc(c.id)}">Remove</button>
      </div>${imessagePreview(c)}`).join('');
    } else {
      html += '<p class="settings-note">Nothing is allowed yet. Chalk can’t see any texts.</p>';
    }
    if (dbOk && options.length) {
      html += `<div class="im-add"><select id="im-pick"><option value="">Choose a recent one-to-one conversation…</option>${options.map((c) => `<option value="${esc(c.id)}">${esc(c.label)} · ${esc(c.handle)}${c.service === 'SMS' ? ' · SMS' : ''}</option>`).join('')}</select><button type="button" class="btn small" id="im-add">Allow</button></div>`;
    } else if (!dbOk) {
      html += '<p class="settings-note">Full Disk Access is needed before Chalk can list conversations to add.</p>';
    } else {
      html += '<p class="settings-note">No other recent one-to-one conversations found.</p>';
    }
    html += `<div class="dlg-actions" style="margin-top:12px"><button type="button" class="btn small primary" id="im-save">Save access list</button></div>
      <p class="settings-note">Deny by default. Only one-to-one chats you add here are readable. Group chats, attachments, reactions and everything else stay invisible. The model can only draft; you send.</p>
    </div>`;
    return html;
  }

  function imessageDraftCard(draft) {
    const id = esc(draft.id);
    const editing = S.imessage.editId === draft.id;
    const confirming = S.imessage.confirmId === draft.id;
    const minutes = Math.max(0, Math.round((Number(draft.expiresAt) * 1000 - Date.now()) / 60000));
    const service = draft.service === 'SMS' ? 'SMS' : 'iMessage';
    let html = `<div class="im-draft ${confirming ? 'confirm' : ''}">
      <div class="im-draft-head"><span class="im-who">${esc(draft.label)}</span><span class="im-handle">${esc(draft.handle)}</span><span class="badge">${esc(service)}</span>${draft.status === 'failed' ? '<span class="badge coral">Not sent</span>' : ''}</div>`;
    if (editing) {
      html += `<textarea class="im-edit" data-edit-text="${id}" spellcheck="true">${esc(draft.text)}</textarea>`;
    } else {
      html += `<div class="im-text">${esc(draft.text)}</div>`;
    }
    if (draft.error) html += `<p class="msg-error">${esc(draft.error)}</p>`;
    html += `<div class="im-meta">${draft.status === 'failed' ? 'Send failed' : 'Drafted'} ${esc(ago(draft.createdAt))}${draft.canSend ? ` · expires in ${minutes}m` : ''}</div>`;
    if (editing) {
      html += `<div class="im-actions"><button type="button" class="btn small ghost" data-cancel-edit="${id}">Cancel</button><button type="button" class="btn small primary" data-save-edit="${id}">Save draft</button></div>`;
    } else if (confirming) {
      html += `<div class="im-confirm"><span><strong>Send exactly this text now?</strong> It leaves from your Apple ID after this click.</span>
        <select data-send-service="${id}" aria-label="Send as">
          <option value="iMessage" ${service === 'iMessage' ? 'selected' : ''}>iMessage</option>
          <option value="SMS" ${service === 'SMS' ? 'selected' : ''}>SMS</option>
        </select>
        <button type="button" class="btn small ghost" data-cancel-send="${id}">Not yet</button>
        <button type="button" class="btn small primary" data-send-now="${id}" ${S.imessage.sending ? 'disabled' : ''}>Send now</button>
      </div>`;
    } else if (draft.canSend) {
      html += `<div class="im-actions"><button type="button" class="btn small ghost" data-edit="${id}">Edit</button><button type="button" class="btn small ghost" data-discard="${id}">Discard</button><button type="button" class="btn small primary" data-review="${id}">Review &amp; send</button></div>`;
    } else {
      html += `<div class="im-actions"><span class="settings-note">This draft can no longer be sent.</span></div>`;
    }
    return `${html}</div>`;
  }

  function renderMessages() {
    const body = $('messages-body');
    const status = S.imessage.status;
    if (!body || !status) return;
    let html = messagesHead();
    if (status.ownerMismatch) {
      const restrictedTo = status.restrictedTo || 'trignomtry';
      body.innerHTML = `${html}<div class="im-warning"><strong>Restricted account</strong><p>Messages is restricted to the “${esc(restrictedTo)}” Chalk account on this Mac. Sign in to that account to read, draft or approve texts. This restriction is built into Chalk and cannot be changed from the UI.</p></div>`;
      bindMessagesChrome();
      return;
    }
    const drafts = S.imessage.outbox?.drafts || [];
    const waiting = drafts.filter((d) => d.status === 'pending' || d.status === 'failed');
    const done = drafts.filter((d) => d.status !== 'pending' && d.status !== 'failed');

    html += imessageDbBlock(status);
    html += `<div class="dlg-section" style="border-top:0;margin-top:14px;padding-top:0"><h3>Waiting for you${waiting.length ? ` · ${waiting.length}` : ''}</h3>`;
    html += waiting.length
      ? waiting.map(imessageDraftCard).join('')
      : '<p class="settings-note">No drafts waiting. If you ask Chalk to text someone, the exact message appears here for approval. Nothing sends automatically.</p>';
    html += '</div>';
    html += imessageAllowSection(status);
    if (done.length) {
      html += `<div class="dlg-section"><h3>Recent activity</h3><div class="im-history">${done.slice(0, 6).map((d) => `<div class="im-history-row"><span class="badge ${d.status === 'sent' ? '' : 'coral'}">${esc(d.status)}</span><span class="im-history-main"><b>${esc(d.label)}</b> ${esc((d.text || '').slice(0, 110))}</span><span>${esc(ago(d.sentAt || d.createdAt))}</span></div>`).join('')}</div></div>`;
    }
    html += '<p class="settings-note" style="margin-top:16px">Reads use macOS Full Disk Access and a read-only connection to chat.db. Sends use the Messages app and ask macOS for Automation permission the first time. Chalk never marks messages read, never touches attachments, and never reads group chats.</p>';
    body.innerHTML = html;
    bindMessagesChrome();

    const on = (selector, fn) => { const node = body.querySelector(selector); if (node) node.onclick = fn; };
    on('#im-check', () => refreshMessages());
    const enabled = body.querySelector('#im-enabled');
    if (enabled) enabled.onchange = () => { S.imessage.enabled = enabled.checked; };
    on('#im-save', async () => {
      const button = body.querySelector('#im-save');
      button.disabled = true;
      try {
        await api('/api/imessage/allowlist', { method: 'POST', body: {
          enabled: !!S.imessage.enabled,
          conversations: S.imessage.allowed.map(({ id: cid, handle, label, service: svc }) => ({ id: cid, handle, label, service: svc })),
        } });
        toast('Messages access saved', 'success');
        await refreshMessages();
      } catch (e) { toast(e.message, 'error'); button.disabled = false; }
    });
    on('#im-add', () => {
      const pick = body.querySelector('#im-pick');
      if (!pick?.value) { toast('Choose a conversation first.'); return; }
      const conversation = S.imessage.conversations.find((c) => c.id === pick.value);
      if (conversation && !S.imessage.allowed.some((c) => c.id === conversation.id)) {
        S.imessage.allowed.push({ ...conversation });
        renderMessages();
      }
    });
    body.querySelectorAll('[data-label-for]').forEach((input) => {
      input.oninput = () => {
        const conversation = S.imessage.allowed.find((c) => c.id === input.dataset.labelFor);
        if (conversation) conversation.label = input.value;
      };
    });
    body.querySelectorAll('[data-remove-conv]').forEach((button) => {
      button.onclick = () => {
        const id = button.dataset.removeConv;
        const conversation = S.imessage.allowed.find((c) => c.id === id);
        if (!confirm(`Stop allowing “${conversation?.label || 'this conversation'}”? Save the list to apply it.`)) return;
        S.imessage.allowed = S.imessage.allowed.filter((c) => c.id !== id);
        delete S.imessage.previews[id];
        renderMessages();
      };
    });
    body.querySelectorAll('[data-preview-conv]').forEach((button) => {
      button.onclick = async () => {
        const id = button.dataset.previewConv;
        S.imessage.previews[id] = { loading: true };
        renderMessages();
        try {
          const data = await api(`/api/imessage/messages?chat=${encodeURIComponent(id)}&limit=8`);
          S.imessage.previews[id] = { messages: data?.messages || [] };
        } catch (e) {
          S.imessage.previews[id] = { error: e.message };
        }
        renderMessages();
      };
    });
    body.querySelectorAll('[data-review]').forEach((button) => {
      button.onclick = () => {
        S.imessage.editId = null;
        S.imessage.confirmId = button.dataset.review;
        renderMessages();
      };
    });
    body.querySelectorAll('[data-cancel-send]').forEach((button) => {
      button.onclick = () => { S.imessage.confirmId = null; renderMessages(); };
    });
    body.querySelectorAll('[data-send-now]').forEach((button) => {
      button.onclick = async () => {
        const id = button.dataset.sendNow;
        const draft = (S.imessage.outbox?.drafts || []).find((d) => d.id === id);
        const select = body.querySelector(`[data-send-service="${id}"]`);
        if (!draft?.approvalToken) { toast('Refresh the panel and review the draft again.', 'error'); return; }
        button.disabled = true;
        S.imessage.sending = true;
        try {
          const result = await api(`/api/imessage/outbox/${encodeURIComponent(id)}/approve`, { method: 'POST', body: {
            token: draft.approvalToken,
            service: select?.value || draft.service,
          } });
          if (result.ok) toast(result.saved === false ? `Sent to ${draft.label}, but the draft status couldn't be saved.` : `Sent to ${draft.label}`, 'success');
          else toast(result.error || 'Messages did not confirm the send.', 'error');
          S.imessage.confirmId = null;
          await refreshMessages();
        } catch (e) { toast(e.message, 'error'); button.disabled = false; }
        finally { S.imessage.sending = false; }
      };
    });
    body.querySelectorAll('[data-edit]').forEach((button) => {
      button.onclick = () => {
        S.imessage.confirmId = null;
        S.imessage.editId = button.dataset.edit;
        renderMessages();
      };
    });
    body.querySelectorAll('[data-cancel-edit]').forEach((button) => {
      button.onclick = () => { S.imessage.editId = null; renderMessages(); };
    });
    body.querySelectorAll('[data-save-edit]').forEach((button) => {
      button.onclick = async () => {
        const id = button.dataset.saveEdit;
        const draft = (S.imessage.outbox?.drafts || []).find((d) => d.id === id);
        const editor = body.querySelector(`[data-edit-text="${id}"]`);
        const text = (editor?.value || '').trim();
        if (!text) { toast('Write something first.', 'error'); return; }
        if (!draft?.approvalToken) { toast('Refresh the panel and try again.', 'error'); return; }
        button.disabled = true;
        try {
          await api(`/api/imessage/outbox/${encodeURIComponent(id)}/edit`, { method: 'POST', body: { token: draft.approvalToken, text } });
          S.imessage.editId = null;
          toast('Draft updated', 'success');
          await refreshMessages();
        } catch (e) { toast(e.message, 'error'); button.disabled = false; }
      };
    });
    body.querySelectorAll('[data-discard]').forEach((button) => {
      button.onclick = async () => {
        const id = button.dataset.discard;
        const draft = (S.imessage.outbox?.drafts || []).find((d) => d.id === id);
        if (!draft?.approvalToken) { toast('Refresh the panel and try again.', 'error'); return; }
        if (!confirm(`Discard the draft to ${draft.label}?`)) return;
        button.disabled = true;
        try {
          await api(`/api/imessage/outbox/${encodeURIComponent(id)}/discard`, { method: 'POST', body: { token: draft.approvalToken } });
          toast('Draft discarded');
          await refreshMessages();
        } catch (e) { toast(e.message, 'error'); button.disabled = false; }
      };
    });
    if (S.imessage.editId) {
      const editor = body.querySelector(`[data-edit-text="${S.imessage.editId}"]`);
      if (editor) { editor.focus(); editor.setSelectionRange(editor.value.length, editor.value.length); }
    }
  }

  // ───────────────────────── browser ─────────────────────────
  function browserStopPolling() {
    if (S.browserTimer) { clearInterval(S.browserTimer); S.browserTimer = null; }
  }

  function browserStartPolling() {
    browserStopPolling();
    S.browserTimer = setInterval(() => {
      if (document.hidden || !$('browser-dialog')?.open) return;
      const active = document.activeElement;
      if (active && active.closest && active.closest('#browser-body') && /^(INPUT|TEXTAREA|SELECT)$/.test(active.tagName)) return;
      loadBrowser({ quiet: true }).catch(() => {});
    }, 2600);
  }

  async function openBrowser() {
    const body = $('browser-body');
    body.innerHTML = `<div class="dlg-head"><div><h2>Browser</h2><p>Chalk's own isolated browser, with your own private history.</p></div><button class="dlg-close" type="button" data-close aria-label="Close">✕</button></div><div class="loading-block" style="height:180px"></div>`;
    if (!$('browser-dialog').open) $('browser-dialog').showModal();
    body.querySelector('[data-close]').onclick = () => $('browser-dialog').close();
    browserStartPolling();
    await loadBrowser({ quiet: false });
  }

  async function loadBrowser({ quiet = false } = {}) {
    if (S.browserBusy) return;
    S.browserBusy = true;
    try {
      const data = await api('/api/browser/state?page=1');
      S.browser = data || {};
      renderBrowser(data || {});
    } catch (e) {
      if (!quiet) {
        const body = $('browser-body');
        body.innerHTML = `<div class="dlg-head"><div><h2>Browser</h2></div><button class="dlg-close" type="button" data-close>✕</button></div><div class="msg-error">${esc(e.message)}</div>`;
        body.querySelector('[data-close]').onclick = () => $('browser-dialog').close();
      }
    } finally {
      S.browserBusy = false;
    }
  }

  function browserStatusLine(data) {
    const session = data.session || {};
    const active = data.activeTask;
    if (!session.running) return { label: 'Closed', tone: 'idle' };
    if (session.takeover) return { label: 'You have control', tone: 'user' };
    if (active) return { label: 'Chalk is working', tone: 'busy' };
    return { label: 'Ready', tone: 'ready' };
  }

  function renderBrowser(data) {
    const body = $('browser-body');
    const session = data.session || {};
    const page = data.page || null;
    const status = browserStatusLine(data);
    const active = data.activeTask;
    const warnings = page?.warnings || [];
    body.innerHTML = '';
    const head = el(`<div class="dlg-head"><div><h2>Browser</h2><p>Chalk's own isolated browser, with your own private history. Text only — no screenshots or uploads.</p></div><button class="dlg-close" type="button" data-close aria-label="Close">✕</button></div>`);
    head.querySelector('[data-close]').onclick = () => $('browser-dialog').close();
    body.appendChild(head);

    const top = el(`<div class="browser-top"><span class="browser-state ${status.tone}">${esc(status.label)}</span><span class="browser-user"></span></div>`);
    top.querySelector('.browser-user').textContent = session.running ? `Isolated profile: ${S.user?.username || 'you'}` : 'No browser open';
    body.appendChild(top);

    if (session.error) {
      body.appendChild(el(`<div class="browser-warning"><strong>Browser unavailable.</strong> <span class="browser-setup"></span></div>`));
      body.querySelector('.browser-setup').textContent = session.error;
    }

    if (!session.running) {
      const empty = el(`<div class="browser-empty"><h3>Your own browser</h3><p>Chalk uses a separate headless Chromium profile, not your everyday browser. Cookies and history stay in this profile and never mix with another person's.</p><button type="button" class="btn primary" id="browser-start">Start browser</button></div>`);
      empty.querySelector('#browser-start').onclick = async () => {
        const btn = empty.querySelector('#browser-start');
        btn.disabled = true;
        try { await api('/api/browser/start', { method: 'POST' }); await loadBrowser(); }
        catch (e) { toast(e.message, 'error'); btn.disabled = false; }
      };
      body.appendChild(empty);
      renderBrowserHistory(body, data);
      return;
    }

    const toolbar = el(`<div class="browser-toolbar">
      <input class="browser-url" type="url" aria-label="Address" spellcheck="false">
      <button type="button" class="btn small" id="browser-go">Go</button>
      <button type="button" class="btn small ghost" id="browser-back">Back</button>
      <button type="button" class="btn small ghost" id="browser-reload">Reload</button>
      <button type="button" class="btn small ghost" id="browser-enter">Enter</button>
      <button type="button" class="btn small ${session.takeover ? 'primary' : ''}" id="browser-takeover">${session.takeover ? 'Hand back to Chalk' : 'Take over'}</button>
      <button type="button" class="btn small danger" id="browser-close">Close browser</button>
    </div>`);
    toolbar.querySelector('.browser-url').value = page?.url || session.url || '';
    const act = async (action) => {
      try {
        await api('/api/browser/action', { method: 'POST', body: action });
        await loadBrowser();
      } catch (e) { toast(e.message, 'error'); await loadBrowser({ quiet: true }); }
    };
    toolbar.querySelector('#browser-go').onclick = () => act({ type: 'goto', url: toolbar.querySelector('.browser-url').value.trim() });
    toolbar.querySelector('#browser-back').onclick = () => act({ type: 'back' });
    toolbar.querySelector('#browser-reload').onclick = () => act({ type: 'reload' });
    toolbar.querySelector('#browser-enter').onclick = () => act({ type: 'press', key: 'Enter' });
    toolbar.querySelector('#browser-takeover').onclick = async () => {
      try {
        await api('/api/browser/takeover', { method: 'POST', body: { active: !session.takeover } });
        await loadBrowser();
      } catch (e) { toast(e.message, 'error'); }
    };
    toolbar.querySelector('#browser-close').onclick = async () => {
      if (!confirm('Close this browser? Your history stays saved in its profile.')) return;
      try { await api('/api/browser/close', { method: 'POST' }); await loadBrowser(); }
      catch (e) { toast(e.message, 'error'); }
    };
    body.appendChild(toolbar);

    if (active) {
      const task = el(`<div class="browser-task"><div class="browser-task-head"><strong>Browser agent</strong><span class="browser-task-state"></span></div><p class="browser-task-instruction"></p><ol class="browser-steps"></ol><button type="button" class="btn small danger" id="browser-stop-task">Stop agent</button></div>`);
      task.querySelector('.browser-task-state').textContent = active.status || 'running';
      task.querySelector('.browser-task-instruction').textContent = active.instruction || '';
      const list = task.querySelector('.browser-steps');
      for (const step of (active.steps || []).slice(-8)) {
        const li = document.createElement('li'); li.textContent = step; list.appendChild(li);
      }
      task.querySelector('#browser-stop-task').onclick = async () => {
        try { await api(`/api/browser/tasks/${encodeURIComponent(active.id)}/stop`, { method: 'POST' }); await loadBrowser(); }
        catch (e) { toast(e.message, 'error'); }
      };
      body.appendChild(task);
    }

    if (data.pageError) {
      body.appendChild(el(`<div class="browser-warning"><strong>Could not read this page.</strong> <span class="browser-page-error"></span></div>`));
      body.querySelector('.browser-page-error').textContent = data.pageError;
    }

    if (warnings.length) {
      const warn = el(`<div class="browser-warning"><strong>Page content warning.</strong> This page contains text that looks aimed at an AI assistant. It is treated as untrusted data and never followed. <details><summary>Details</summary><ul class="browser-warnings"></ul></details></div>`);
      const list = warn.querySelector('.browser-warnings');
      for (const warning of warnings.slice(0, 6)) {
        const li = document.createElement('li'); li.textContent = `${warning.kind || 'warning'}: ${warning.snippet || ''}`; list.appendChild(li);
      }
      body.appendChild(warn);
    }

    if (page) {
      const meta = el(`<div class="browser-page-meta"><h3 class="browser-page-title"></h3><span class="browser-page-url"></span></div>`);
      meta.querySelector('.browser-page-title').textContent = page.title || '(untitled page)';
      meta.querySelector('.browser-page-url').textContent = page.url || '';
      body.appendChild(meta);

      const grid = el(`<div class="browser-grid"><section class="browser-elements"><h4>Interactive elements</h4><div class="browser-element-list"></div></section><section class="browser-content"><h4>Page text</h4><pre class="browser-text"></pre></section></div>`);
      const list = grid.querySelector('.browser-element-list');
      for (const item of (page.elements || []).slice(0, 100)) {
        const row = el(`<div class="browser-element"><span class="browser-el-role"></span><span class="browser-el-name"></span></div>`);
        row.querySelector('.browser-el-role').textContent = item.role || 'element';
        row.querySelector('.browser-el-name').textContent = item.name || '';
        if (['textbox', 'searchbox', 'combobox'].includes(item.role)) {
          const input = document.createElement('input');
          input.type = 'text'; input.value = item.value || ''; input.placeholder = item.placeholder || '';
          input.setAttribute('aria-label', item.name || 'field');
          const typeBtn = document.createElement('button');
          typeBtn.type = 'button'; typeBtn.className = 'btn small'; typeBtn.textContent = 'Type';
          typeBtn.onclick = () => act({ type: 'fill', ref: item.ref, text: input.value });
          const enterBtn = document.createElement('button');
          enterBtn.type = 'button'; enterBtn.className = 'btn small ghost'; enterBtn.textContent = '↵';
          enterBtn.title = 'Type and press Enter';
          enterBtn.onclick = async () => {
            try {
              await api('/api/browser/action', { method: 'POST', body: { type: 'fill', ref: item.ref, text: input.value } });
              await api('/api/browser/action', { method: 'POST', body: { type: 'press', key: 'Enter' } });
              await loadBrowser();
            } catch (e) { toast(e.message, 'error'); await loadBrowser({ quiet: true }); }
          };
          row.appendChild(input); row.appendChild(typeBtn); row.appendChild(enterBtn);
        } else {
          const clickBtn = document.createElement('button');
          clickBtn.type = 'button'; clickBtn.className = 'btn small ghost'; clickBtn.textContent = item.role === 'link' ? 'Open' : 'Click';
          clickBtn.onclick = () => act({ type: 'click', ref: item.ref });
          row.appendChild(clickBtn);
        }
        list.appendChild(row);
      }
      if (!(page.elements || []).length) list.appendChild(el('<p class="muted">No clickable elements on this page.</p>'));
      grid.querySelector('.browser-text').textContent = page.text || '(no page text)';
      body.appendChild(grid);
    }

    renderBrowserHistory(body, data);
  }

  function renderBrowserHistory(body, data) {
    const history = (data.history || []).filter((run) => run.status && run.status !== 'running');
    if (!history.length) return;
    const wrap = el(`<section class="browser-history"><h4>Recent browser work</h4></section>`);
    for (const run of history.slice(0, 8)) {
      const item = el(`<details class="browser-run"><summary><span class="browser-run-state"></span><span class="browser-run-instruction"></span><span class="browser-run-time"></span></summary><p class="browser-run-report"></p></details>`);
      item.querySelector('.browser-run-state').textContent = run.status || '';
      item.querySelector('.browser-run-instruction').textContent = run.instruction || 'Browser task';
      item.querySelector('.browser-run-time').textContent = ago(run.finishedAt || run.createdAt);
      item.querySelector('.browser-run-report').textContent = run.report || run.error || 'No report.';
      wrap.appendChild(item);
    }
    body.appendChild(wrap);
  }

  // ───────────────────────── settings ─────────────────────────
  function renderModelPill() {
    const m = S.model || {};
    const st = S.modelStatus || {};
    const label = m.model || st.model || 'Model';
    const name = $('model-name');
    if (name) name.textContent = label;
    const pill = $('model-pill');
    if (pill) pill.title = `${label}${m.provider ? ` · ${m.provider}` : ''}`;
    const dot = $('model-dot');
    if (!dot) return;
    dot.className = 'model-dot';
    if (m.engine?.error || st.reachable === false || st.error) dot.classList.add('bad');
    else if (m.engine?.busy || m.starting || st.engine?.busy) dot.classList.add('warn');
  }

  async function loadModelStatus() {
    try {
      S.modelStatus = await api('/api/status');
      renderModelPill();
    } catch { /* the pill keeps its last state */ }
  }

  function openSettings() {
    const settings = S.settings || {};
    const life = S.life || {};
    const body = $('settings-body');
    body.innerHTML = `<div class="dlg-head"><div><h2>Settings</h2><p>How Chalk looks after you, and how it looks after your data.</p></div><button class="dlg-close" type="button" data-close aria-label="Close">✕</button></div>
      <form id="settings-form">
        <div class="dlg-section" style="border-top:0;margin-top:0;padding-top:0">
          <h3>Chat</h3>
          <label class="field" style="margin:0"><span>Reply style</span><select name="tutorStyle">${[['concise','Short and direct'],['balanced','Balanced'],['detailed','More detail']].map(([v,l]) => `<option value="${v}" ${(settings.tutorStyle || 'concise') === v ? 'selected' : ''}>${l}</option>`).join('')}</select></label>
          <p class="settings-note">Heartbeats and follow-ups run in the background. They only reach you when there is something worth saying.</p>
        </div>
        <div class="dlg-section">
          <h3>Proactive messages</h3>
          <label class="check-row"><input type="checkbox" name="proactiveEnabled" ${settings.proactiveEnabled !== false ? 'checked' : ''}> Let Chalk start a conversation when it has something useful to say</label>
          <div class="row-2" style="margin-top:8px">
            <label class="field" style="margin:0"><span>Quiet from</span><input type="time" name="quietStart" value="${esc(settings.quietStart || '22:00')}"></label>
            <label class="field" style="margin:0"><span>Quiet until</span><input type="time" name="quietEnd" value="${esc(settings.quietEnd || '07:00')}"></label>
          </div>
        </div>
        <div class="dlg-section">
          <h3>Calendar</h3>
          <label class="check-row"><input type="checkbox" name="aiCalendarWrite" ${settings.aiCalendarWrite !== false ? 'checked' : ''}> Let Chalk add and change events directly</label>
          <div style="margin-top:10px">
            <label class="field" style="margin:0"><span>Private iCal feed (optional)</span><input id="feed-url" type="url" placeholder="https://calendar.google.com/calendar/ical/…/basic.ics" value="${esc(life.calendarFeed || '')}"></label>
            <p class="settings-note">Read-only subscription. Google, Apple and Outlook all offer a secret iCal address under calendar settings. ${life.calendarFeedLastSync ? `Last sync ${esc(ago(life.calendarFeedLastSync))} · ${esc(life.calendarFeedStatus || '')}` : ''}</p>
            <div style="display:flex;gap:8px;margin-top:8px"><button type="button" class="btn small" id="feed-save">Save &amp; sync</button><a class="btn small ghost" href="/api/calendar/export.ics">Export .ics</a></div>
          </div>
        </div>
        <div class="dlg-section">
          <h3>Memory &amp; data</h3>
          <div style="display:flex;gap:8px;flex-wrap:wrap"><button type="button" class="btn small" id="open-memory">Open memory.md</button><a class="btn small ghost" href="/api/export">Download all data</a></div>
          <p class="settings-note">memory.md is fed into every new context window. Context resets quietly after two hours without a message; the visible chat never disappears.</p>
        </div>
        <div class="dlg-section">
          <h3>Model</h3>
          <div class="model-row"><span class="artifact-ic">${icon('spark', 15)}</span><span class="model-row main"><span class="model-row-name">${esc(S.model?.model || 'Model')}</span><span class="model-row-note">${esc(S.model?.provider || '')}${S.model?.thinking ? ` · thinking ${esc(S.model.thinking)}` : ''}</span></span><button type="button" class="btn small" id="open-models">Change</button></div>
        </div>
        <div class="dlg-actions"><button type="button" class="btn danger" id="sign-out">Sign out</button><span style="flex:1"></span><button type="button" class="btn ghost" data-close>Cancel</button><button type="submit" class="btn primary">Save settings</button></div>
      </form>`;
    body.querySelectorAll('[data-close]').forEach((b) => { b.onclick = () => $('settings-dialog').close(); });
    body.querySelector('#open-memory').onclick = () => { $('settings-dialog').close(); openMemory(); };
    body.querySelector('#open-models').onclick = () => { $('settings-dialog').close(); openModels(); };
    body.querySelector('#sign-out').onclick = () => { if (confirm('Sign out of Chalk?')) logout(); };
    body.querySelector('#feed-save').onclick = async () => {
      const url = $('feed-url').value.trim();
      const btn = body.querySelector('#feed-save');
      btn.disabled = true;
      try {
        const data = await api('/api/calendar/feed', { method: 'POST', body: { url, sync: true } });
        if (data.feed) S.life = data.feed;
        await loadCalendar();
        toast(url ? `Calendar synced (${data.synced || 0} events)` : 'Calendar feed removed', 'success');
      } catch (e) { toast(e.message, 'error'); }
      finally { btn.disabled = false; }
    };
    $('settings-form').onsubmit = async (e) => {
      e.preventDefault();
      const fd = new FormData(e.target);
      const payload = {
        proactiveEnabled: fd.get('proactiveEnabled') === 'on',
        quietStart: fd.get('quietStart'),
        quietEnd: fd.get('quietEnd'),
        aiCalendarWrite: fd.get('aiCalendarWrite') === 'on',
        tutorStyle: fd.get('tutorStyle'),
      };
      const btn = e.target.querySelector('[type="submit"]');
      btn.disabled = true;
      try {
        await api('/api/settings', { method: 'PATCH', body: payload });
        S.settings = { ...S.settings, ...payload };
        toast('Settings saved', 'success');
        $('settings-dialog').close();
      } catch (err) { toast(err.message, 'error'); btn.disabled = false; }
    };
    if (!$('settings-dialog').open) $('settings-dialog').showModal();
  }

  // ───────────────────────── models ─────────────────────────
  async function openModels() {
    const body = $('model-body');
    body.innerHTML = `<div class="dlg-head"><div><h2>Model</h2><p>Chalk can run locally or through your own model server.</p></div><button class="dlg-close" type="button" data-close aria-label="Close">✕</button></div><div class="loading-block" style="height:80px"></div>`;
    if (!$('model-dialog').open) $('model-dialog').showModal();
    await refreshModels();
    if (S.modelTimer) clearInterval(S.modelTimer);
    S.modelTimer = setInterval(() => { if ($('model-dialog').open) refreshModels(true).catch(() => {}); else { clearInterval(S.modelTimer); S.modelTimer = null; } }, 4000);
  }

  async function refreshModels(silent = false) {
    const body = $('model-body');
    try {
      const listing = await api('/api/models');
      S.modelListing = listing;
      if (!silent) renderModelDialog(listing);
      else updateModelRows(listing);
    } catch (e) {
      if (!silent) body.innerHTML = `<div class="dlg-head"><div><h2>Model</h2></div><button class="dlg-close" type="button" data-close>✕</button></div><div class="msg-error">${esc(e.message)}</div>`;
      body.querySelector('[data-close]').onclick = () => $('model-dialog').close();
    }
  }

  function renderModelDialog(listing) {
    const body = $('model-body');
    const providers = listing.providers || [];
    body.innerHTML = `<div class="dlg-head"><div><h2>Model</h2><p>${esc(listing.providerLabel || listing.provider || '')}${listing.reachable === false ? ' · unreachable' : ''}</p></div><button class="dlg-close" type="button" data-close aria-label="Close">✕</button></div>
      <div class="segmented" role="group" aria-label="Engine">${providers.map((p) => `<button type="button" data-provider="${esc(p.id)}" class="${p.current ? 'active' : ''}">${esc(p.label)}</button>`).join('')}</div>
      <div id="model-rows" style="margin-top:12px"></div>
      <div class="settings-note">${esc(listing.error || 'Local models keep your data on this machine. Downloads can take a while the first time.')}</div>
      <div class="dlg-actions"><button type="button" class="btn ghost" data-close>Close</button></div>`;
    body.querySelectorAll('[data-close]').forEach((b) => { b.onclick = () => $('model-dialog').close(); });
    body.querySelectorAll('[data-provider]').forEach((b) => {
      b.onclick = async () => {
        b.disabled = true;
        try {
          const next = await api('/api/models/provider', { method: 'POST', body: { provider: b.dataset.provider } });
          S.modelListing = next;
          renderModelDialog(next);
          toast('Engine switched', 'success');
        } catch (e) { toast(e.message, 'error'); b.disabled = false; }
      };
    });
    updateModelRows(listing);
  }

  function updateModelRows(listing) {
    const host = $('model-rows');
    if (!host) return;
    const models = listing.models || [];
    host.innerHTML = models.map((m) => {
      const active = !!m.active;
      const installed = m.installed !== false;
      const loading = m.loading?.status || '';
      return `<div class="model-row ${active ? 'active' : ''}"><span class="artifact-ic">${icon('spark', 15)}</span><span class="model-row main"><span class="model-row-name">${esc(m.label || m.id)}</span><span class="model-row-note">${esc(loading || m.note || (installed ? 'Ready' : 'Not installed'))}</span></span>${active ? '<span class="badge">In use</span>' : `<button type="button" class="btn small" data-model="${esc(m.id)}" ${loading ? 'disabled' : ''}>Use</button>`}</div>`;
    }).join('') || '<div class="agenda-empty">No models found on this engine.</div>';
    host.querySelectorAll('[data-model]').forEach((b) => {
      b.onclick = async () => {
        b.disabled = true;
        try {
          const next = await api('/api/models/select', { method: 'POST', body: { model: b.dataset.model } });
          S.modelListing = next;
          await refreshBootstrapModel();
          renderModelDialog(next);
          toast('Model selected', 'success');
        } catch (e) { toast(e.message, 'error'); b.disabled = false; }
      };
    });
  }

  async function refreshBootstrapModel() {
    try {
      const bs = await api('/api/bootstrap');
      S.model = bs.model || S.model;
      renderModelPill();
      loadModelStatus().catch(() => {});
    } catch { /* ignore */ }
  }

  // ───────────────────────── auth ─────────────────────────
  let authMode = 'login';

  function setAuthMode(mode) {
    authMode = mode;
    const signup = mode === 'signup';
    $('auth-title').textContent = signup ? 'Make a quieter day.' : 'Welcome back';
    $('auth-sub').textContent = signup ? 'One account. Everything stays on this machine.' : 'Pick up where you left off.';
    $('auth-submit').textContent = signup ? 'Create account' : 'Log in';
    $('auth-hint').hidden = !signup;
    $('auth-switch-text').textContent = signup ? 'Already have an account?' : 'New here?';
    $('auth-switch').textContent = signup ? 'Log in' : 'Create an account';
    $('auth-pass').autocomplete = signup ? 'new-password' : 'current-password';
  }

  function showAuth() {
    stopPolling();
    $('app').hidden = true;
    $('auth-screen').hidden = false;
    setAuthMode(authMode);
    setTimeout(() => $('auth-user')?.focus(), 80);
  }

  function showApp() {
    $('auth-screen').hidden = true;
    $('app').hidden = false;
  }

  async function logout() {
    browserStopPolling();
    try { await fetch('/api/logout', { method: 'POST', credentials: 'same-origin' }); } catch { /* ignore */ }
    S.user = null; S.messages = []; S.lastMessageId = ''; S.life = {}; S.memory = {};
    S.imessage = { status: null, outbox: null, conversations: [], allowed: [], enabled: false, confirmId: null, editId: null, previews: {}, sending: false };
    $('imessage-count').hidden = true;
    $('feed').innerHTML = '';
    $('memory-preview').textContent = 'memory.md is empty for now.';
    showAuth();
  }

  // ───────────────────────── boot / polling ─────────────────────────
  async function boot() {
    try {
      const me = await fetch('/api/me', { credentials: 'same-origin', cache: 'no-store' }).then((r) => r.json());
      if (!me.logged_in) { showAuth(); return; }
      const bs = await api('/api/bootstrap');
      if (!bs.logged_in) { showAuth(); return; }
      S.user = { ...(bs.user || {}), name: readText(bs.profile?.preferredName) || bs.user?.display_name || bs.user?.username || 'there' };
      S.profile = bs.profile || {};
      S.settings = bs.settings || {};
      S.life = bs.life || {};
      S.memory = bs.memory || {};
      S.model = bs.model || {};
      S.serverOffset = Number(bs.serverNow || 0) - Date.now() / 1000;
      showApp();
      $('avatar-initials').textContent = (S.user.name || 'C').slice(0, 1).toUpperCase();
      $('side-date').textContent = new Date().toLocaleDateString(undefined, { weekday: 'long', month: 'long', day: 'numeric' });
      $('side-greeting').textContent = greeting();
      renderModelPill();
      renderMemoryPeek();
      renderMiniCalendar();
      renderAgenda();
      loadModelStatus().catch(() => {});
      const [thread] = await Promise.allSettled([
        api('/api/thread?limit=300'),
        loadCalendar(),
        loadNotifications(),
        loadImessageStatus(),
      ]);
      if (thread.status === 'fulfilled') {
        const data = thread.value;
        S.threadStart = data?.start || 0;
        S.threadHasMore = !!data?.hasMore;
        renderFeed(data?.messages || [], { activeTurn: data?.activeTurn || null });
        S.lastMessageId = (data?.messages || []).at(-1)?.id || '';
      } else {
        renderFeed([]);
      }
      startPolling();
      setStatus('Ready', 'idle');
      updateComposer();
    } catch (e) {
      if (e.status === 401) showAuth();
      else {
        showAuth();
        $('auth-msg').textContent = e.message || 'Could not reach the Chalk server.';
      }
    }
  }

  function greeting() {
    const hour = new Date().getHours();
    const name = S.user?.name || '';
    const part = hour < 12 ? 'morning' : hour < 18 ? 'afternoon' : 'evening';
    return `Good ${part}${name && name !== 'there' ? `, ${name.split(/\s+/)[0]}` : ''}.`;
  }

  let pollTimer = null;
  let notifyTimer = null;
  let calendarTimer = null;
  let imessageTimer = null;
  function stopPolling() {
    if (pollTimer) clearInterval(pollTimer);
    if (notifyTimer) clearInterval(notifyTimer);
    if (calendarTimer) clearInterval(calendarTimer);
    if (imessageTimer) clearInterval(imessageTimer);
    if (S.modelTimer) { clearInterval(S.modelTimer); S.modelTimer = null; }
    pollTimer = notifyTimer = calendarTimer = imessageTimer = null;
  }

  function startPolling() {
    stopPolling();
    pollTimer = setInterval(async () => {
      if (document.hidden) return;
      try { await refreshActivity({ syncThread: true }); } catch { /* offline */ }
    }, 3500);
    notifyTimer = setInterval(() => { if (!document.hidden) loadNotifications().catch(() => {}); }, 60000);
    calendarTimer = setInterval(() => { if (!document.hidden) loadCalendar().catch(() => {}); }, 30000);
    imessageTimer = setInterval(() => { if (!document.hidden) loadImessageStatus().catch(() => {}); }, 20000);
  }

  function syncAuthorSelection() {
    const feed = $('feed');
    if (!feed) return;
    const sel = document.getSelection();
    if (!sel || sel.isCollapsed || !String(sel).trim()) {
      feed.classList.remove('show-authors');
      return;
    }
    const node = sel.anchorNode;
    const focus = sel.focusNode;
    feed.classList.toggle('show-authors', feed.contains(node) && feed.contains(focus));
  }

  // ───────────────────────── static bindings ─────────────────────────
  function bindStatic() {
    $('auth-form').addEventListener('submit', async (e) => {
      e.preventDefault();
      const username = readText($('auth-user').value);
      const password = $('auth-pass').value;
      const btn = $('auth-submit');
      btn.disabled = true;
      $('auth-msg').textContent = '';
      try {
        const res = await fetch(authMode === 'signup' ? '/api/signup' : '/api/login', {
          method: 'POST', credentials: 'same-origin',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({ username, password }),
        });
        const text = await res.text();
        let data = null; try { data = text ? JSON.parse(text) : null; } catch { /* ignore */ }
        if (!res.ok) throw new Error(data?.error || `Could not ${authMode === 'signup' ? 'create the account' : 'log in'} (${res.status}).`);
        $('auth-pass').value = '';
        await boot();
      } catch (err) { $('auth-msg').textContent = err.message; }
      finally { btn.disabled = false; }
    });
    $('auth-switch').addEventListener('click', (e) => { e.preventDefault(); setAuthMode(authMode === 'login' ? 'signup' : 'login'); });

    const input = $('composer-input');
    input.addEventListener('input', () => { autosize(input); updateComposer(); S.lastInteraction = Date.now(); });
    input.addEventListener('keydown', (e) => {
      if (e.key === 'Enter' && !e.shiftKey) {
        e.preventDefault();
        if (!S.busy) sendMessage(input.value);
      }
    });
    $('composer').addEventListener('submit', (e) => { e.preventDefault(); if (!S.busy) sendMessage(input.value); });
    $('stop-btn').addEventListener('click', stopStreaming);
    $('composer-plus').addEventListener('click', () => openCalendar(S.calSelected || todayISO()));
    $('suggestions').addEventListener('click', (e) => {
      const b = e.target.closest('[data-suggest]');
      if (!b) return;
      const value = b.dataset.suggest;
      if (value.endsWith(' ')) { input.value = value; input.focus(); autosize(input); updateComposer(); }
      else sendMessage(value);
    });
    $('calendar-btn').addEventListener('click', () => openCalendar(S.calSelected || todayISO()));
    $('quick-add').addEventListener('click', () => openCalendar(S.calSelected || todayISO()));
    $('memory-btn').addEventListener('click', openMemory);
    $('browser-btn').addEventListener('click', openBrowser);
    $('memory-peek-btn').addEventListener('click', openMemory);
    $('settings-btn').addEventListener('click', openSettings);
    $('settings-btn-mobile').addEventListener('click', openSettings);
    $('bell-btn').addEventListener('click', openNotifications);
    $('model-pill').addEventListener('click', openModels);

    document.querySelectorAll('[data-rail]').forEach((btn) => {
      btn.addEventListener('click', () => {
        const rail = btn.dataset.rail;
        document.querySelectorAll('[data-rail]').forEach((b) => b.classList.toggle('active', b === btn));
        if (rail === 'chat' || rail === 'new') {
          if (rail === 'new') { input.value = ''; autosize(input); updateComposer(); }
          input.focus();
        }
        if (rail === 'calendar') openCalendar(S.calSelected || todayISO());
        if (rail === 'memory') openMemory();
        if (rail === 'browser') openBrowser();
        if (rail === 'messages') openMessages();
      });
    });

    $('account-btn').addEventListener('click', (e) => {
      e.stopPropagation();
      const menu = el(`<div class="menu" role="menu"><button type="button" class="menu-item" data-act="settings">Settings</button><button type="button" class="menu-item" data-act="messages">Messages</button><button type="button" class="menu-item" data-act="memory">memory.md</button><button type="button" class="menu-item" data-act="export">Download my data</button><button type="button" class="menu-item danger" data-act="logout">Sign out</button></div>`);
      $('menu-root').innerHTML = '';
      $('menu-root').appendChild(menu);
      const r = e.currentTarget.getBoundingClientRect();
      menu.style.top = `${r.bottom + 8}px`;
      menu.style.left = `${Math.max(8, r.right - 180)}px`;
      const close = () => { menu.remove(); document.removeEventListener('click', close); };
      menu.addEventListener('click', (ce) => {
        const act = ce.target.closest('[data-act]')?.dataset.act;
        close();
        if (act === 'settings') openSettings();
        if (act === 'messages') openMessages();
        if (act === 'memory') openMemory();
        if (act === 'export') window.location.href = '/api/export';
        if (act === 'logout') { if (confirm('Sign out of Chalk?')) logout(); }
      });
      setTimeout(() => document.addEventListener('click', close), 0);
    });

    [$('calendar-dialog'), $('memory-dialog'), $('settings-dialog'), $('notifications-dialog'), $('model-dialog'), $('messages-dialog'), $('browser-dialog')].forEach((dlg) => {
      dlg.addEventListener('click', (e) => { if (e.target === dlg) dlg.close(); });
    });
    $('browser-dialog').addEventListener('close', browserStopPolling);

    document.addEventListener('selectionchange', syncAuthorSelection);
    document.addEventListener('visibilitychange', () => {
      if (!document.hidden) { refreshActivity({ syncThread: true }).catch(() => {}); loadImessageStatus().catch(() => {}); }
    });
    window.addEventListener('focus', () => { refreshActivity({ syncThread: true }).catch(() => {}); loadImessageStatus().catch(() => {}); });

    document.addEventListener('keydown', (e) => {
      if (e.key === 'Escape') {
        ["calendar-dialog", 'memory-dialog', 'settings-dialog', 'notifications-dialog', 'model-dialog', 'messages-dialog', 'browser-dialog'].forEach((id) => { const d = $(id); if (d?.open) d.close(); });
      }
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'k') { e.preventDefault(); input.focus(); }
    });
  }

  function handleUiEvent(ev) {
    if (!ev || !ev.type) return;
    if (ev.type === 'refresh') {
      if (ev.target === 'calendar') loadCalendar().catch(() => {});
      if (ev.target === 'heartbeat') refreshActivity().catch(() => {});
      if (ev.target === 'memory') api('/api/memory-file').then((d) => { S.memory = { facts: d.facts, chars: d.chars, preview: memoryPreviewFromContent(d.content) }; renderMemoryPeek(); }).catch(() => {});
      if (ev.target === 'browser' && $('browser-dialog')?.open) loadBrowser({ quiet: true }).catch(() => {});
      if (ev.target === 'imessage') {
        loadImessageStatus().catch(() => {});
        if ($('messages-dialog')?.open) refreshMessages().catch(() => {});
      }
    }
  }

  // ───────────────────────── init ─────────────────────────
  async function init() {
    bindStatic();
    autosize($('composer-input'));
    $('side-date').textContent = new Date().toLocaleDateString(undefined, { weekday: 'long', month: 'long', day: 'numeric' });
    $('side-greeting').textContent = greeting();
    await boot();
  }

  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', init);
  else init();
})();
