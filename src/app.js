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
  const plural = (n, one, many) => `${n} ${n === 1 ? one : (many || one + 's')}`;
  const wait = (ms) => new Promise((r) => setTimeout(r, ms));
  const reducedMotion = () => !!(window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches);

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
  function fmtTimestamp(ts) {
    if (!ts) return '';
    const d = new Date(Number(ts) * 1000);
    const time = d.toLocaleTimeString(undefined, { hour: 'numeric', minute: '2-digit' });
    if (isoDate(d) === todayISO()) return time;
    return `${d.toLocaleDateString(undefined, { month: 'short', day: 'numeric' })}, ${time}`;
  }
  function ago(ts) {
    if (!ts) return 'never';
    const sec = Math.max(0, Math.floor(Date.now() / 1000 - Number(ts)));
    if (sec < 45) return 'just now';
    if (sec < 3600) return `${Math.floor(sec / 60)}m ago`;
    if (sec < 86400) return `${Math.floor(sec / 3600)}h ago`;
    return `${Math.floor(sec / 86400)}d ago`;
  }
  function countdown(ts) {
    if (!ts) return 'not scheduled';
    const sec = Number(ts) - (Date.now() / 1000 + S.serverOffset);
    if (sec <= 0) return 'any moment';
    if (sec < 60) return `${Math.ceil(sec)}s`;
    if (sec < 3600) return `${Math.ceil(sec / 60)}m`;
    return `${Math.floor(sec / 3600)}h ${Math.round((sec % 3600) / 60)}m`;
  }
  function monthStart(date) {
    const d = new Date(date);
    return new Date(d.getFullYear(), d.getMonth(), 1);
  }
  function monthEnd(date) {
    const d = new Date(date);
    return new Date(d.getFullYear(), d.getMonth() + 1, 0);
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

  // ───────────────────────── avatar ─────────────────────────
  const AVATAR_SVG = `
<svg viewBox="0 0 140 170" class="chalk-svg" aria-hidden="true">
  <ellipse class="shadow" cx="70" cy="158" rx="39" ry="7"/>
  <g class="dust d1"><path d="M112 53 l2.4 6.6 6.6 2.4 -6.6 2.4 -2.4 6.6 -2.4 -6.6 -6.6 -2.4 6.6 -2.4z" fill="#df6849"/></g>
  <g class="dust d2"><circle cx="25" cy="84" r="3.6" fill="#8171c2"/></g>
  <g class="dust d3"><path d="M111 116 l1.8 4.8 4.8 1.8 -4.8 1.8 -1.8 4.8 -1.8 -4.8 -4.8 -1.8 4.8 -1.8z" fill="#e5b64b"/></g>
  <path class="chalk-body" d="M47 56 C45 34 54 22 70 22 C86 22 95 34 93 56 L98 126 C99 143 88 152 70 152 C52 152 41 143 42 126 Z"/>
  <path class="chalk-face" d="M55 41 q4 -5 9 -1" opacity=".18"/>
  <path class="chalk-face" d="M77 34 q6 1 7 7" opacity=".14"/>
  <g class="pupils">
    <ellipse class="eye" cx="57.5" cy="71" rx="4.6" ry="6.4"/>
    <ellipse class="eye" cx="82.5" cy="71" rx="4.6" ry="6.4"/>
    <circle class="glint" cx="59" cy="68.4" r="1.5"/>
    <circle class="glint" cx="84" cy="68.4" r="1.5"/>
  </g>
  <ellipse class="cheek" cx="50.5" cy="83" rx="5" ry="3"/>
  <ellipse class="cheek" cx="89.5" cy="83" rx="5" ry="3"/>
  <path class="mouth" d="M62 88 Q70 95 78 88"/>
  <path class="scarf" d="M45 102 C56 111 84 111 95 102 L93 117 C82 124 58 124 47 117 Z"/>
  <path class="scarf-tail" d="M87 116 l9 2 -3 22 -9 -2 z"/>
  <path class="arm arm-left" d="M44 108 C35 110 31 117 32 124"/>
  <path class="arm arm-right" d="M96 108 C105 110 109 117 108 124"/>
  <ellipse class="foot" cx="57" cy="153" rx="9.5" ry="4"/>
  <ellipse class="foot" cx="83" cy="153" rx="9.5" ry="4"/>
  <g class="magnifier">
    <circle cx="112" cy="86" r="9" fill="none" stroke="#2b2c25" stroke-width="2.6"/>
    <circle cx="112" cy="86" r="9" fill="rgba(47,125,104,.14)"/>
    <path d="M118 93 l7 7" stroke="#2b2c25" stroke-width="2.6" stroke-linecap="round"/>
  </g>
  <g class="zzz" fill="#8171c2" font-family="ui-rounded, system-ui, sans-serif" font-weight="800">
    <text x="105" y="51" font-size="14">z</text>
    <text x="117" y="38" font-size="10">z</text>
    <text x="126" y="26" font-size="7">z</text>
  </g>
</svg>`;

  function paintAvatars(root = document) {
    $$('[data-avatar]', root).forEach((host) => {
      if (host.dataset.painted) return;
      host.innerHTML = `<div class="avatar-mover"><div class="avatar-bob">${AVATAR_SVG}</div></div>`;
      host.dataset.painted = '1';
      if (host.dataset.avatar !== 'stage') host.classList.add('mini-avatar');
    });
  }

  function setMood(mood) {
    S.mood = mood;
    $$('[data-avatar="stage"], [data-avatar="mini"], [data-avatar="status"]').forEach((a) => { a.dataset.mood = mood; });
    if (mood !== 'idle') resetWander();
  }

  function resetWander() {
    const mover = document.querySelector('#chalk-avatar .avatar-mover');
    if (mover) mover.style.transform = 'translate(0px, 0px) rotate(0deg)';
  }

  function startWander() {
    if (S.wander) clearInterval(S.wander);
    S.wander = setInterval(() => {
      if (S.mood !== 'idle' || S.busy || reducedMotion()) return;
      const mover = document.querySelector('#chalk-avatar .avatar-mover');
      const stage = $('avatar-stage');
      if (!mover || !stage?.offsetParent) return;
      const x = (Math.random() * 52 - 26).toFixed(1);
      const y = (Math.random() * 14 - 7).toFixed(1);
      const r = (Math.random() * 5 - 2.5).toFixed(1);
      mover.style.transform = `translate(${x}px, ${y}px) rotate(${r}deg)`;
    }, 3400);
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
    busy: false, mood: 'idle', activeTurnId: null, stream: null,
    wander: null, typingTimer: null, lastInteraction: Date.now(),
    modelListing: null, modelTimer: null, waking: false,
    threadStart: 0, threadHasMore: false,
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

  // ───────────────────────── status / typing / mood ─────────────────────────
  function setStatus(text, mode = 'idle') {
    const bubble = $('status-bubble');
    if (!bubble) return;
    $('status-text').textContent = text;
    bubble.classList.toggle('busy', mode === 'busy');
    bubble.classList.toggle('alert', mode === 'alert');
    if (mode === 'idle') {
      const next = S.life?.nextAt;
      const line = S.life?.enabled && next
        ? `Next check-in in ${countdown(next)}`
        : 'Here when you need me.';
      if ($('companion-line') && !S.busy) $('companion-line').textContent = line;
    } else if ($('companion-line') && S.busy) {
      $('companion-line').textContent = text;
    }
  }

  function setBusy(busy) {
    S.busy = busy;
    $('send-btn').hidden = busy;
    $('stop-btn').hidden = !busy;
    const wake = $('hb-wake');
    if (wake) wake.disabled = busy;
    $('composer-input').disabled = false;
    if (!busy) setTyping(false);
    updateComposer();
  }

  function setTyping(show) {
    const node = $('typing');
    if (!node) return;
    node.hidden = !show;
    if (show) requestAnimationFrame(() => scrollFeed());
  }

  function busyMoodForTool(name) {
    if (name === 'web_search' || name === 'open_website' || name === 'search_conversation' || name === 'search_memory') return 'searching';
    return 'working';
  }

  function settleMood() {
    if (S.busy) return;
    setMood('happy');
    setTimeout(() => { if (!S.busy) setMood('idle'); }, 1700);
  }

  // ───────────────────────── composer ─────────────────────────
  function autosize(node) {
    if (!node) return;
    node.style.height = 'auto';
    node.style.height = `${Math.min(150, node.scrollHeight)}px`;
  }
  function updateComposer() {
    const text = readText($('composer-input')?.value);
    $('send-btn').disabled = S.busy || !text;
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
    if (S.busy) { toast('Chalk is still finishing the last message.', 'error'); return; }
    S.lastInteraction = Date.now();
    setMood('working');
    setBusy(true);
    setTyping(true);
    setStatus('Thinking', 'busy');
    if (viaComposer) {
      $('composer-input').value = '';
      autosize($('composer-input'));
      updateComposer();
    }
    renderSuggestions();

    const userRow = appendUserMessage(text);
    const ctx = appendAssistantStream();
    S.messages.push({ id: `local_user_${Date.now()}`, role: 'user', content: text, at: Math.floor(Date.now() / 1000) });
    S.activeTurnId = `turn_${(crypto.randomUUID?.() || `${Date.now().toString(36)}${Math.random().toString(36).slice(2)}`).replace(/[^a-zA-Z0-9]/g, '')}`.slice(0, 60);
    try {
      const res = await fetch('/api/chat', {
        method: 'POST',
        credentials: 'same-origin',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ message: text, turnId: S.activeTurnId }),
      });
      if (!res.ok) {
        const raw = await res.text();
        let data = null; try { data = JSON.parse(raw); } catch { /* ignore */ }
        throw new Error(data?.error || raw || `Request failed (${res.status}).`);
      }
      await readNdjson(res, (line) => {
        if (!line.trim()) return;
        let ev; try { ev = JSON.parse(line); } catch { return; }
        handleEvent(ev, ctx);
      });
    } catch (e) {
      if (e.name === 'AbortError') {
        finalizeStream(ctx, { stopped: true });
      } else {
        addBubbleError(ctx, e.message || 'Something went wrong.');
        finalizeStream(ctx, { failed: true });
      }
    } finally {
      S.activeTurnId = null;
      S.stream = null;
    }
  }

  function appendUserMessage(text) {
    hideEmpty();
    const feed = $('feed');
    if (S.messages.length === 0) feed.appendChild(el(`<div class="day-sep">Today</div>`));
    const row = el(`<div class="msg-row user"><div class="bubble"><div class="bubble-text"></div><div class="msg-meta"><span>You</span><span>${esc(fmtTimestamp(Math.floor(Date.now() / 1000)))}</span></div></div></div>`);
    row.querySelector('.bubble-text').innerHTML = renderMarkdown(text);
    feed.appendChild(row);
    scrollFeed(true);
    return row;
  }

  function appendAssistantStream() {
    hideEmpty();
    const feed = $('feed');
    const row = el(`<div class="msg-row assistant"><span class="msg-avatar" data-avatar="mini"></span><div class="bubble"><div class="activity"></div><div class="bubble-text"></div><div class="artifacts"></div><div class="sources"></div><div class="ask-slot"></div><div class="msg-error" hidden></div><div class="msg-meta"><span>Chalk</span><span>now</span></div></div></div>`);
    paintAvatars(row);
    feed.appendChild(row);
    scrollFeed(true);
    return {
      row,
      bubble: row.querySelector('.bubble'),
      activity: row.querySelector('.activity'),
      textEl: row.querySelector('.bubble-text'),
      artifacts: row.querySelector('.artifacts'),
      sources: row.querySelector('.sources'),
      askEl: row.querySelector('.ask-slot'),
      errorEl: row.querySelector('.msg-error'),
      raw: '',
      steps: new Map(),
      ask: null,
      active: true,
    };
  }

  function handleEvent(ev, ctx) {
    if (!ctx) return;
    switch (ev.type) {
      case 'start':
        if (ev.note) addNote(ctx, ev.note);
        break;
      case 'notice':
        addNote(ctx, ev.text);
        break;
      case 'thinking':
        break;
      case 'tool':
        handleTool(ctx, ev);
        break;
      case 'phase':
        handleTool(ctx, { ...ev, type: 'tool', id: `phase:${ev.label}` });
        break;
      case 'content':
        ctx.raw += ev.text || '';
        if (ev.text) {
          setTyping(false);
          setMood('typing');
          setStatus('Writing', 'busy');
        }
        paintStreamText(ctx);
        break;
      case 'artifact':
        addArtifact(ctx.artifacts, ev);
        break;
      case 'sources':
        addSources(ctx.sources, ev.items || []);
        break;
      case 'ask':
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
        addBubbleError(ctx, ev.error || 'Something went wrong.');
        break;
      case 'done':
        finalizeStream(ctx, { steps: ev.steps, failed: ev.failed });
        break;
      default:
        break;
    }
  }

  function handleTool(ctx, ev) {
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
    detail.textContent = state === 'running' ? '' : (ev.detail || '');
    detail.hidden = !detail.textContent;
    if (state === 'running') {
      setTyping(true);
      setMood(busyMoodForTool(ev.name));
      setStatus(ev.label || 'Working', 'busy');
    } else if (state === 'error') {
      setStatus(ev.label ? `${ev.label} — couldn't finish` : 'Something went wrong', 'alert');
    }
    scrollFeed();
  }

  function actIcon(name, state) {
    if (state === 'error') return icon('alert', 14);
    if (['web_search', 'open_website'].includes(name)) return icon('globe', 14);
    if (['create_calendar_event', 'update_calendar_event', 'delete_calendar_event', 'list_calendar', 'get_today'].includes(name)) return icon('calendar', 14);
    if (['remember', 'forget_memory', 'search_memory'].includes(name)) return icon('memory', 14);
    if (['search_conversation'].includes(name)) return icon('search', 14);
    if (['set_heartbeat', 'pause_assistant', 'resume_assistant'].includes(name)) return icon('spark', 14);
    return icon('check', 14);
  }

  function paintStreamText(ctx) {
    if (!ctx.raw) { ctx.textEl.innerHTML = ''; return; }
    ctx.textEl.innerHTML = renderMarkdown(ctx.raw);
    scrollFeed();
  }

  function addNote(ctx, text) {
    if (!text) return;
    const note = el(`<div class="msg-note"></div>`);
    note.textContent = text;
    ctx.row.appendChild(note);
    scrollFeed();
  }

  function addBubbleError(ctx, message) {
    ctx.errorEl.hidden = false;
    ctx.errorEl.textContent = message;
    setStatus("Couldn't finish that", 'alert');
    setMood('idle');
    scrollFeed();
  }

  function addArtifact(container, a) {
    if (!a || !a.kind) return;
    const kind = a.kind;
    const iconName = kind === 'event' ? 'calendar' : kind === 'memory' ? 'memory' : 'spark';
    const btn = el(`<button type="button" class="artifact kind-${esc(kind)}"><span class="artifact-ic">${icon(iconName, 15)}</span><span class="artifact-main"><span class="artifact-title"></span><span class="artifact-sub"></span></span><span>${icon('arrow', 14)}</span></button>`);
    btn.querySelector('.artifact-title').textContent = a.title || titleCase(kind);
    btn.querySelector('.artifact-sub').textContent = a.subtitle || '';
    btn.onclick = () => {
      if (kind === 'event') {
        const date = a.date || S.calSelected;
        openCalendar(date, { id: a.id, title: a.title, date });
      } else if (kind === 'memory') {
        openMemory();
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
    if (stopped && !ctx.raw) {
      ctx.textEl.innerHTML = '<p><em>Stopped.</em></p>';
    }
    if (!ctx.raw && !ctx.artifacts.children.length && !ctx.activity.children.length && !ctx.askEl.children.length && !failed) {
      ctx.textEl.innerHTML = '<p class="muted">Done.</p>';
    }
    setBusy(false);
    setTyping(false);
    setStatus("Here with you", 'idle');
    if (failed) setMood('idle'); else settleMood();
    scrollFeed();
    // Refresh the visible thread and the rest of the life data quietly.
    loadCalendar().catch(() => {});
    loadHeartbeat().catch(() => {});
    loadNotifications().catch(() => {});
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
    if (!S.busy) return;
    const id = S.activeTurnId;
    S.activeTurnId = null;
    if (id) {
      fetch('/api/chat/stop', {
        method: 'POST', credentials: 'same-origin',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ turn: id }),
      }).catch(() => {});
    }
    setStatus('Stopped', 'idle');
    setMood('idle');
    setBusy(false);
    setTyping(false);
    loadThread().catch(() => {});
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
    if (force || (sc.scrollHeight - sc.scrollTop - sc.clientHeight < 180)) {
      sc.scrollTop = sc.scrollHeight;
    }
  }

  function renderFeed(messages, { activeTurn = null } = {}) {
    const feed = $('feed');
    feed.innerHTML = '';
    S.messages = Array.isArray(messages) ? messages : [];
    if (S.threadHasMore) feed.appendChild(loadEarlierButton());
    let lastDate = '';
    const lastAssistantIndex = (() => {
      for (let i = S.messages.length - 1; i >= 0; i--) if (S.messages[i].role === 'assistant') return i;
      return -1;
    })();
    S.messages.forEach((m, index) => {
      const when = new Date(Number(m.at || 0) * 1000);
      const dateKey = isoDate(when);
      if (dateKey !== lastDate) {
        const label = dateKey === todayISO() ? 'Today' : (dateKey === addDaysISO(todayISO(), -1) ? 'Yesterday' : when.toLocaleDateString(undefined, { month: 'long', day: 'numeric', year: when.getFullYear() === new Date().getFullYear() ? undefined : 'numeric' }));
        feed.appendChild(el(`<div class="day-sep">${esc(label)}</div>`));
        lastDate = dateKey;
      }
      feed.appendChild(renderMessage(m, index, index === lastAssistantIndex));
    });
    if (!S.messages.length) feed.appendChild(emptyWelcome());
    paintAvatars(feed);
    renderSuggestions();
    if (S.messages.length) hideEmpty(); else $('chat-pane').classList.add('is-empty');
    scrollFeed(true);
    if (activeTurn) attachTurn(activeTurn);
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
        renderFeed(all);
        sc.scrollTop = sc.scrollHeight - beforeHeight + beforeTop;
      } catch (e) {
        toast(e.message, 'error');
        b.disabled = false;
      }
    };
    return b;
  }

  function emptyWelcome() {    const row = el(`<div class="empty-welcome"><span class="msg-avatar" data-avatar="mini"></span><div class="bubble"><div class="empty-kicker">Chalk</div><p>I'm here. Tell me what's on your mind, ask me to plan around a date, or give me something to remember.</p><p class="empty-small">I keep the long story in memory.md, so you never have to start over.</p></div></div>`);
    return row;
  }

  function renderMessage(m, index, isLastAssistant) {    if (m.role === 'user') {
      const row = el(`<div class="msg-row user"><div class="bubble"><div class="bubble-text"></div><div class="msg-meta"><span>You</span><span></span></div></div></div>`);
      row.querySelector('.bubble-text').innerHTML = renderMarkdown(m.content || '');
      row.querySelector('.msg-meta span:last-child').textContent = fmtTimestamp(m.at);
      return row;
    }
    const row = el(`<div class="msg-row assistant"><span class="msg-avatar" data-avatar="mini"></span><div class="bubble"><div class="activity"></div><div class="bubble-text"></div><div class="artifacts"></div><div class="sources"></div><div class="ask-slot"></div><div class="msg-meta"><span>Chalk</span><span></span></div></div></div>`);
    const bubble = row.querySelector('.bubble');
    if (m.proactive) bubble.classList.add('proactive');
    const activity = row.querySelector('.activity');
    const artifacts = row.querySelector('.artifacts');
    const sources = row.querySelector('.sources');
    const askSlot = row.querySelector('.ask-slot');
    let lastAsk = null;
    for (const a of m.actions || []) {
      if (a.type === 'tool' && a.state !== 'running') {
        const state = a.state === 'error' ? 'error' : 'done';
        const act = el(`<div class="act-row ${state}"><span class="act-ic">${actIcon(a.name, state)}</span><span class="act-main"><span class="act-label"></span><span class="act-detail" ${a.detail ? '' : 'hidden'}></span></span></div>`);
        act.querySelector('.act-label').textContent = a.label || titleCase(a.name || 'Step');
        act.querySelector('.act-detail').textContent = a.detail || '';
        activity.appendChild(act);
        activity.classList.add('has-steps');
      } else if (a.type === 'artifact') {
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
    if (lastAsk) {
      const active = isLastAssistant;
      renderAsk({ askEl: askSlot }, lastAsk, active);
    }
    row.querySelector('.msg-meta').innerHTML = `<span>${m.proactive ? '<span class="proactive-tag">Check-in</span>' : 'Chalk'}</span><span>${esc(fmtTimestamp(m.at))}</span>`;
    return row;
  }

  async function loadThread({ scroll = true } = {}) {
    const data = await api('/api/thread?limit=300');
    if (data?.heartbeat) {
      S.life = data.heartbeat;
      renderHeartbeat();
    }
    const activeTurn = data?.activeTurn?.id || null;
    S.threadStart = data?.start || 0;
    S.threadHasMore = !!data?.hasMore;
    const changed = (data.messages || []).length !== S.messages.length || (data.messages || []).at(-1)?.id !== S.messages.at(-1)?.id;
    if (changed || activeTurn || scroll) {
      renderFeed(data.messages || [], { activeTurn });
      S.lastMessageId = (data.messages || []).at(-1)?.id || '';
    }
    return data;
  }

  async function attachTurn(turnId) {
    const ctx = appendAssistantStream();
    setBusy(true);
    setTyping(true);
    setStatus('Picking up where I left off', 'busy');
    try {
      const res = await fetch(`/api/chat/turn/${encodeURIComponent(turnId)}?offset=0`, { credentials: 'same-origin' });
      if (!res.ok) { ctx.row.remove(); setBusy(false); await loadThread(); return; }
      S.activeTurnId = turnId;
      await readNdjson(res, (line) => {
        if (!line.trim()) return;
        let ev; try { ev = JSON.parse(line); } catch { return; }
        handleEvent(ev, ctx);
      });
    } catch (e) {
      if (e.name !== 'AbortError') addBubbleError(ctx, 'Lost the connection to that reply.');
      finalizeStream(ctx, { failed: true });
    } finally {
      S.activeTurnId = null;
    }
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

  // ───────────────────────── heartbeat ─────────────────────────
  function shortResult(result) {
    const r = String(result || '').toLowerCase();
    if (!r) return 'checked in';
    if (r.startsWith('nothing')) return 'nothing needed';
    if (r.startsWith('acted')) return 'took action';
    if (r.startsWith('checked')) return 'checked in';
    if (r.startsWith('paused')) return 'paused';
    if (r.startsWith('error')) return 'check-in issue';
    if (r.startsWith('waiting')) return 'waiting for chat';
    return r.length > 45 ? `${r.slice(0, 44)}…` : String(result);
  }

  function renderHeartbeat() {
    const hb = S.life || {};
    const card = $('heartbeat-card');
    if (!card) return;
    const on = !!hb.enabled;
    const isPaused = Number(hb.pausedUntil || 0) * 1000 > Date.now();
    $('hb-orb').classList.toggle('off', !on || isPaused);
    $('hb-title').textContent = isPaused ? 'Quiet for now' : on ? 'Check-ins on' : 'Check-ins off';
    let sub = on ? `Every ${hb.minutes || 15} minutes` : 'Chalk won’t wake on its own';
    if (on && !isPaused && hb.nextAt) sub += ` · next in ${countdown(hb.nextAt)}`;
    else if (on && !isPaused && !hb.lastAt) sub = `Every ${hb.minutes || 15} minutes · starts after your first message`;
    if (isPaused) sub = `Back ${fmtTimestamp(hb.pausedUntil)}`;
    $('hb-sub').textContent = sub;
    $('hb-last').textContent = hb.lastAt ? `Last: ${shortResult(hb.lastResult)} · ${ago(hb.lastAt)}` : 'Not woken yet';
    $('hb-toggle').setAttribute('aria-checked', on ? 'true' : 'false');
    if (S.life?.enabled && S.life?.nextAt && !S.busy) {
      $('companion-line').textContent = `Next check-in in ${countdown(S.life.nextAt)}`;
    }
    if (!S.busy && S.mood === 'idle') setStatus('Here with you', 'idle');
  }

  async function loadHeartbeat() {
    const data = await api('/api/heartbeat');
    if (data) {
      S.life = data.heartbeat || S.life;
      S.serverOffset = Number(data.serverNow || 0) - Date.now() / 1000;
      renderHeartbeat();
    }
  }

  async function toggleHeartbeat() {
    const next = !S.life?.enabled;
    try {
      await api('/api/settings', { method: 'PATCH', body: { heartbeatEnabled: next } });
      S.life = { ...S.life, enabled: next, nextAt: next ? Date.now() / 1000 + (Number(S.life?.minutes) || 15) * 60 : 0 };
      renderHeartbeat();
      toast(next ? 'Check-ins are back on' : 'Check-ins are off', 'success');
    } catch (e) { toast(e.message, 'error'); }
  }

  async function wakeNow() {
    if (S.waking || S.busy) { if (S.busy) toast('Finish this message first, then I can check in.', 'info'); return; }
    S.waking = true;
    $('hb-wake').disabled = true;
    setMood('working');
    setStatus('Checking in…', 'busy');
    setTyping(true);
    try {
      const data = await api('/api/heartbeat/wake', { method: 'POST' });
      S.life = data.heartbeat || S.life;
      const result = data.result || {};
      await loadThread({ scroll: true });
      await loadCalendar();
      await loadNotifications();
      if (result.message && result.delivered) toast('Chalk left you a note', 'success');
      else if (result.acted) toast('Chalk did something quietly', 'success');
      else toast('Nothing needed right now');
      setStatus('Here with you', 'idle');
      setMood('idle');
    } catch (e) {
      toast(e.message, 'error');
      setStatus('Check-in failed', 'alert');
      setMood('idle');
    } finally {
      S.waking = false;
      $('hb-wake').disabled = false;
      setTyping(false);
      renderHeartbeat();
    }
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
    body.innerHTML = `<div class="dlg-head"><div><h2>Notes from Chalk</h2><p>Check-ins, reminders and things worth knowing.</p></div><button class="dlg-close" type="button" data-close aria-label="Close">✕</button></div>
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

  // ───────────────────────── settings ─────────────────────────
  function renderModelPill() {
    const m = S.model || {};
    const st = S.modelStatus || {};
    const label = m.model || st.model || 'Model';
    $('model-name').textContent = label;
    const dot = $('model-dot');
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
          <h3>Companion</h3>
          <label class="check-row"><input type="checkbox" name="heartbeatEnabled" ${settings.heartbeatEnabled !== false ? 'checked' : ''}> Let Chalk check in automatically</label>
          <div class="row-2" style="margin-top:8px">
            <label class="field" style="margin:0"><span>Every</span><select name="heartbeatMinutes">${[5,10,15,20,30,45,60,120].map((m) => `<option value="${m}" ${(settings.heartbeatMinutes || 15) === m ? 'selected' : ''}>${m} minutes</option>`).join('')}</select></label>
            <label class="field" style="margin:0"><span>Reply style</span><select name="tutorStyle">${[['concise','Short and direct'],['balanced','Balanced'],['detailed','More detail']].map(([v,l]) => `<option value="${v}" ${(settings.tutorStyle || 'concise') === v ? 'selected' : ''}>${l}</option>`).join('')}</select></label>
          </div>
          <p class="settings-note">The assistant wakes in the background, checks your calendar, tasks and memory, acts if something needs doing, then goes back to sleep. A manual “Wake now” always works.</p>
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
        if (data.feed) { S.life = data.feed; renderHeartbeat(); }
        await loadCalendar();
        toast(url ? `Calendar synced (${data.synced || 0} events)` : 'Calendar feed removed', 'success');
      } catch (e) { toast(e.message, 'error'); }
      finally { btn.disabled = false; }
    };
    $('settings-form').onsubmit = async (e) => {
      e.preventDefault();
      const fd = new FormData(e.target);
      const payload = {
        heartbeatEnabled: fd.get('heartbeatEnabled') === 'on',
        heartbeatMinutes: Number(fd.get('heartbeatMinutes') || 15),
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
        await loadHeartbeat();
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
    try { await fetch('/api/logout', { method: 'POST', credentials: 'same-origin' }); } catch { /* ignore */ }
    S.user = null; S.messages = []; S.lastMessageId = ''; S.life = {}; S.memory = {};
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
      paintAvatars();
      $('avatar-initials').textContent = (S.user.name || 'C').slice(0, 1).toUpperCase();
      $('side-date').textContent = new Date().toLocaleDateString(undefined, { weekday: 'long', month: 'long', day: 'numeric' });
      $('side-greeting').textContent = greeting();
      renderModelPill();
      renderMemoryPeek();
      renderHeartbeat();
      renderMiniCalendar();
      renderAgenda();
      loadModelStatus().catch(() => {});
      const [thread] = await Promise.allSettled([
        api('/api/thread?limit=300'),
        loadCalendar(),
        loadNotifications(),
        loadHeartbeat(),
      ]);
      if (thread.status === 'fulfilled') {
        const data = thread.value;
        S.life = data?.heartbeat || S.life;
        S.threadStart = data?.start || 0;
        S.threadHasMore = !!data?.hasMore;
        renderHeartbeat();
        renderFeed(data?.messages || [], { activeTurn: data?.activeTurn?.id || null });
        S.lastMessageId = (data?.messages || []).at(-1)?.id || '';
      } else {
        renderFeed([]);
      }
      renderHeartbeat();
      startWander();
      startPolling();
      setMood('idle');
      setStatus('Here with you', 'idle');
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
  let hbTimer = null;
  function stopPolling() {
    if (pollTimer) clearInterval(pollTimer);
    if (notifyTimer) clearInterval(notifyTimer);
    if (hbTimer) clearInterval(hbTimer);
    if (S.modelTimer) { clearInterval(S.modelTimer); S.modelTimer = null; }
    if (S.wander) { clearInterval(S.wander); S.wander = null; }
    pollTimer = notifyTimer = hbTimer = null;
  }
  function startPolling() {
    if (pollTimer) clearInterval(pollTimer);
    if (notifyTimer) clearInterval(notifyTimer);
    if (hbTimer) clearInterval(hbTimer);
    pollTimer = setInterval(async () => {
      if (S.busy || document.hidden) return;
      try {
        const data = await api('/api/thread?limit=300');
        const messages = data?.messages || [];
        const last = messages.at(-1)?.id || '';
        if (last && last !== S.lastMessageId) {
          S.lastMessageId = last;
          S.threadStart = data?.start || 0;
          S.threadHasMore = !!data?.hasMore;
          renderFeed(messages, { activeTurn: data?.activeTurn?.id || null });
          if (messages.at(-1)?.proactive && !S.busy) {
            setMood('happy');
            setTimeout(() => { if (!S.busy) setMood('idle'); }, 1800);
            toast('Chalk left you a note', 'info');
          }
        }
        if (data?.heartbeat) { S.life = data.heartbeat; renderHeartbeat(); }
      } catch { /* ignore */ }
    }, 45000);
    notifyTimer = setInterval(() => { if (!document.hidden) loadNotifications().catch(() => {}); }, 60000);
    hbTimer = setInterval(() => { if (!document.hidden) renderHeartbeat(); }, 30000);
    setInterval(() => {
      if (S.busy || Date.now() - S.lastInteraction < 5 * 60 * 1000) return;
      if (S.mood === 'idle') {
        setMood('sleeping');
        setStatus('Napping until the next check-in', 'idle');
        if ($('companion-line')) $('companion-line').textContent = S.life?.nextAt ? `Next check-in in ${countdown(S.life.nextAt)}` : 'Wake me whenever you need.';
      }
    }, 30000);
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
    $('memory-peek-btn').addEventListener('click', openMemory);
    $('settings-btn').addEventListener('click', openSettings);
    $('bell-btn').addEventListener('click', openNotifications);
    $('model-pill').addEventListener('click', openModels);
    $('hb-toggle').addEventListener('click', toggleHeartbeat);
    $('hb-wake').addEventListener('click', wakeNow);
    $('wake-btn').addEventListener('click', wakeNow);

    $('account-btn').addEventListener('click', (e) => {
      e.stopPropagation();
      const menu = el(`<div class="menu" role="menu"><button type="button" class="menu-item" data-act="settings">Settings</button><button type="button" class="menu-item" data-act="memory">memory.md</button><button type="button" class="menu-item" data-act="export">Download my data</button><button type="button" class="menu-item danger" data-act="logout">Sign out</button></div>`);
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
        if (act === 'memory') openMemory();
        if (act === 'export') window.location.href = '/api/export';
        if (act === 'logout') { if (confirm('Sign out of Chalk?')) logout(); }
      });
      setTimeout(() => document.addEventListener('click', close), 0);
    });

    [$('calendar-dialog'), $('memory-dialog'), $('settings-dialog'), $('notifications-dialog'), $('model-dialog')].forEach((dlg) => {
      dlg.addEventListener('click', (e) => { if (e.target === dlg) dlg.close(); });
    });

    document.addEventListener('pointermove', (e) => {
      const avatar = $('chalk-avatar');
      const stage = $('avatar-stage');
      if (!avatar || !stage) return;
      if (S.mood === 'sleeping' && !S.busy) {
        S.lastInteraction = Date.now();
        setMood('idle');
        setStatus('Here with you', 'idle');
      }
      const r = stage.getBoundingClientRect();
      const cx = r.left + r.width / 2;
      const cy = r.top + r.height / 2;
      const dx = clamp((e.clientX - cx) / 55, -2.4, 2.4);
      const dy = clamp((e.clientY - cy) / 70, -1.8, 1.8);
      avatar.style.setProperty('--gaze-x', `${dx.toFixed(1)}px`);
      avatar.style.setProperty('--gaze-y', `${dy.toFixed(1)}px`);
    }, { passive: true });

    document.addEventListener('keydown', (e) => {
      if (e.key === 'Escape') {
        ["calendar-dialog", 'memory-dialog', 'settings-dialog', 'notifications-dialog', 'model-dialog'].forEach((id) => { const d = $(id); if (d?.open) d.close(); });
      }
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'k') { e.preventDefault(); input.focus(); }
    });
  }

  function handleUiEvent(ev) {
    if (!ev || !ev.type) return;
    if (ev.type === 'refresh') {
      if (ev.target === 'calendar') loadCalendar().catch(() => {});
      if (ev.target === 'heartbeat') loadHeartbeat().catch(() => {});
      if (ev.target === 'memory') api('/api/memory-file').then((d) => { S.memory = { facts: d.facts, chars: d.chars, preview: memoryPreviewFromContent(d.content) }; renderMemoryPeek(); }).catch(() => {});
    }
  }

  // ───────────────────────── init ─────────────────────────
  async function init() {
    paintAvatars();
    bindStatic();
    autosize($('composer-input'));
    $('side-date').textContent = new Date().toLocaleDateString(undefined, { weekday: 'long', month: 'long', day: 'numeric' });
    $('side-greeting').textContent = greeting();
    await boot();
  }

  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', init);
  else init();
})();
