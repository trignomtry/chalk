/* Chalk Build Pro — the web client for the coding agent that runs on your own computer.
 *
 * Chalk Cloud decides what to do and keeps the history; the Chalk Desktop Agent on the person's
 * computer does the work. This file only shows what the server reports (GET /api/buildpro) and
 * sends what the person decided. It never decides entitlement and never executes anything.
 *
 * Rules this file keeps:
 *  - every piece of server text goes through textContent / setAttribute (h() below), never innerHTML;
 *  - polling and streams only run while the Build screen (or a task opened from chat) is showing;
 *  - the UI only says what the agent verified, never what it hopes. */
(() => {
  'use strict';
  const shell = () => window.ChalkShell;
  const $ = (id) => document.getElementById(id);
  const BASE = '/api/buildpro';
  const enc = encodeURIComponent;
  const api = (...a) => shell().api(...a);
  const toast = (...a) => shell().toast(...a);

  // ───────────────────────── state ─────────────────────────
  const B = {
    ov: null, sig: '', skew: 0, loading: false, stale: false, lastLoad: 0, loadError: null,
    visible: false, started: false,
    route: { page: 'home' },
    tab: 'projects',
    hist: { filter: '', items: null, extended: false, more: false, loading: false },
    proj: null,
    T: null,
    poll: null,
    timers: new Set(),
    lastProject: '',
  };

  const INVITE = 'Chalk Pro is invite-only. It adds much higher usage limits, more capable models, and Build Pro — a coding agent that works on your own computer.';

  // ───────────────────────── tiny DOM helpers ─────────────────────────
  /** Element builder. Text is only ever set with textContent / text nodes, so server text cannot inject markup. */
  function h(tag, props, ...kids) {
    const n = document.createElement(tag);
    if (props) {
      for (const [k, v] of Object.entries(props)) {
        if (v === undefined || v === null || v === false) continue;
        if (k === 'class') n.className = v;
        else if (k === 'text') n.textContent = String(v);
        else if (k.startsWith('on') && typeof v === 'function') n.addEventListener(k.slice(2), v);
        else n.setAttribute(k, v === true ? '' : String(v));
      }
    }
    for (const kid of kids.flat(Infinity)) {
      if (kid === undefined || kid === null || kid === false) continue;
      n.append(kid.nodeType ? kid : document.createTextNode(String(kid)));
    }
    return n;
  }

  /** Null-safe replaceChildren: the DOM would turn a null argument into the text "null". */
  function fill(node, ...kids) {
    node.replaceChildren(...kids.flat(Infinity).filter((k) => k !== null && k !== undefined && k !== false));
    return node;
  }

  /** Error text for people: server sentences pass through; raw network failures do not. */
  const errText = (e) => (e && e.status ? (e.body?.error || e.message) : 'Couldn’t reach Chalk. Check your connection and try again.');

  const ICONS = {
    check: '<path d="m5 12 4 4L19 6"/>',
    x: '<path d="M6 6l12 12M18 6 6 18"/>',
    alert: '<path d="M12 8v5M12 17h.01"/><path d="M10.3 3.9 2.5 18a2 2 0 0 0 1.8 3h15.4a2 2 0 0 0 1.8-3L13.7 3.9a2 2 0 0 0-3.4 0z"/>',
    refresh: '<path d="M20 11a8 8 0 1 0-2.3 5.7"/><path d="M20 4v7h-7"/>',
    folder: '<path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/>',
    branch: '<circle cx="6" cy="5" r="2"/><circle cx="6" cy="19" r="2"/><circle cx="18" cy="9" r="2"/><path d="M6 7v10M18 11c0 4-6 3-12 6"/>',
    laptop: '<rect x="4" y="5" width="16" height="11" rx="2"/><path d="M2 19h20"/>',
    clock: '<circle cx="12" cy="12" r="9"/><path d="M12 7v5l3 2"/>',
    back: '<path d="M19 12H5M11 6l-6 6 6 6"/>',
    copy: '<rect x="9" y="9" width="11" height="11" rx="2"/><path d="M5 15V6a2 2 0 0 1 2-2h9"/>',
    plus: '<path d="M12 5v14M5 12h14"/>',
    chat: '<path d="M21 11.5a8.4 8.4 0 0 1-8.5 8.4 9.5 9.5 0 0 1-3.3-.6L4 21l1.4-4.4A8.3 8.3 0 0 1 4 11.5 8.4 8.4 0 0 1 12.5 3 8.4 8.4 0 0 1 21 11.5z"/>',
    stop: '<rect x="6" y="6" width="12" height="12" rx="2"/>',
    shield: '<path d="M12 3 5 6v6c0 4.4 3 7.4 7 9 4-1.6 7-4.6 7-9V6z"/><path d="m9 12 2 2 4-4"/>',
    info: '<circle cx="12" cy="12" r="9"/><path d="M12 11v5M12 8h.01"/>',
    pause: '<path d="M9 6v12M15 6v12"/>',
    search: '<circle cx="11" cy="11" r="7"/><path d="m20 20-4-4"/>',
  };
  function ic(name, size = 16) {
    const s = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
    s.setAttribute('viewBox', '0 0 24 24');
    s.setAttribute('width', String(size));
    s.setAttribute('height', String(size));
    s.setAttribute('fill', 'none');
    s.setAttribute('stroke', 'currentColor');
    s.setAttribute('stroke-width', '1.8');
    s.setAttribute('stroke-linecap', 'round');
    s.setAttribute('stroke-linejoin', 'round');
    s.setAttribute('aria-hidden', 'true');
    s.innerHTML = ICONS[name] || ''; // constant, trusted markup above; never server text
    return s;
  }

  const btn = (label, { cls = '', onclick, icon, title, type = 'button', disabled, aria } = {}) => {
    const b = h('button', { type, class: `btn ${cls}`.trim(), onclick, title, disabled, 'aria-label': aria }, icon ? ic(icon, 14) : null, label);
    return b;
  };

  // ───────────────────────── time + text helpers ─────────────────────────
  const sec = (v) => { const n = Number(v); return !n ? 0 : n > 1e12 ? n / 1000 : n; };
  const nowSec = () => Date.now() / 1000 + B.skew;
  function ago(ts) {
    ts = sec(ts);
    if (!ts) return 'never';
    const s = Math.max(0, Math.floor(nowSec() - ts));
    if (s < 45) return 'just now';
    if (s < 3600) return `${Math.floor(s / 60)}m ago`;
    if (s < 86400) return `${Math.floor(s / 3600)}h ago`;
    return `${Math.floor(s / 86400)}d ago`;
  }
  function fmtDur(total) {
    total = Math.max(0, Math.round(Number(total) || 0));
    if (total < 60) return `${total}s`;
    const m = Math.floor(total / 60); const s = total % 60;
    if (m < 60) return s ? `${m}m ${s}s` : `${m}m`;
    return `${Math.floor(m / 60)}h ${m % 60}m`;
  }
  const clock = (ts) => new Date(sec(ts) * 1000).toLocaleTimeString(undefined, { hour: 'numeric', minute: '2-digit', second: '2-digit' });
  const dayLabel = (ts) => new Date(sec(ts) * 1000).toLocaleDateString(undefined, { month: 'short', day: 'numeric' });
  const when = (ts) => `${dayLabel(ts)}, ${new Date(sec(ts) * 1000).toLocaleTimeString(undefined, { hour: 'numeric', minute: '2-digit' })}`;
  const short = (s) => String(s || '').slice(0, 7);
  const plural = (n, a, b) => `${n} ${n === 1 ? a : b}`;
  const clip = (s, n) => { s = String(s || ''); return s.length > n ? `${s.slice(0, n - 1)}…` : s; };
  const oneLine = (s) => String(s || '').replace(/\s+/g, ' ').trim();
  let uidN = 0;
  const uid = (p = 'bp') => `${p}-${++uidN}`;

  async function copyText(text) {
    try {
      await navigator.clipboard.writeText(text);
    } catch {
      const t = h('textarea', { style: 'position:fixed;opacity:0;top:0;left:0' });
      t.value = text;
      document.body.appendChild(t);
      t.select();
      try { document.execCommand('copy'); } catch { /* nothing else to try */ }
      t.remove();
    }
    toast('Copied', 'success', 1600);
  }

  /** A timer that is cleaned up when the Build screen is left. Returns a cancel function. */
  function later(fn, ms, { every = false } = {}) {
    const id = every ? setInterval(fn, ms) : setTimeout(() => { B.timers.delete(id); fn(); }, ms);
    B.timers.add(id);
    return () => { B.timers.delete(id); every ? clearInterval(id) : clearTimeout(id); };
  }

  // ───────────────────────── meaning tables ─────────────────────────
  const STATE = {
    queued: { label: 'Waiting to start', tone: 'muted' },
    preflight: { label: 'Checking your project', tone: 'mint', live: true },
    running: { label: 'Working…', tone: 'mint', live: true },
    waiting_approval: { label: 'Waiting for your OK', tone: 'sun' },
    paused: { label: 'Paused', tone: 'sun' },
    cancelling: { label: 'Stopping…', tone: 'muted' },
    succeeded: { label: 'Done — verified', tone: 'mint', final: true },
    completed_unverified: { label: 'Done — not verified', tone: 'sun', final: true },
    failed: { label: 'Failed', tone: 'coral', final: true },
    cancelled: { label: 'Cancelled', tone: 'muted', final: true },
    interrupted: { label: 'Interrupted', tone: 'coral', final: true },
    rejected: { label: 'Rejected', tone: 'coral', final: true },
  };
  const isFinal = (s) => !!STATE[s]?.final;
  const stateLabel = (t) => t?.stateLabel || STATE[t?.state]?.label || 'Working…';

  function stateChip(t) {
    const m = STATE[t?.state] || { tone: 'muted' };
    return h('span', { class: `bp-chip bp-tone-${m.tone}${m.live ? ' live' : ''}` }, !m.final ? h('i', { class: 'bp-chip-dot' }) : null, stateLabel(t));
  }

  const FRESH = {
    current: ['Current', 'mint', 'Checked recently, and nothing has changed since.'],
    changes_detected: ['Changes detected', 'sun', 'Something in the project changed since Chalk last looked. Refresh so its notes catch up.'],
    refreshing: ['Refreshing', 'lilac', 'Chalk is re-reading the project right now.'],
    stale: ['Stale', 'sun', 'It has been a while since Chalk checked, or the branch changed. Refresh before relying on its notes.'],
    unavailable: ['Unavailable', 'coral', 'The folder is missing or is a different project now. Find it again to reconnect it.'],
    needs_attention: ['Needs attention', 'coral', 'Something needs a person: a conflict, a repository Chalk cannot read, or a failed refresh.'],
  };
  function freshChip(p) {
    const f = FRESH[p.freshness] || [String(p.freshness || 'Unknown'), 'muted', 'Chalk is not sure how up to date its notes are.'];
    return h('span', { class: `bp-chip bp-tone-${f[1]}${p.freshness === 'refreshing' ? ' live' : ''}`, title: f[2] }, p.freshness === 'refreshing' ? h('span', { class: 'bp-spin' }) : h('i', { class: 'bp-chip-dot' }), f[0]);
  }

  const APPROVAL = {
    destructive: { label: 'Destructive', tone: 'coral', icon: 'alert', warn: 'This can delete or overwrite work and may not be reversible.' },
    push: { label: 'Sends code out', tone: 'coral', icon: 'alert', warn: 'This sends your commits to another place, such as GitHub.' },
    deploy: { label: 'Publishes', tone: 'coral', icon: 'alert', warn: 'This publishes something outside your computer.' },
    network: { label: 'Uses the internet', tone: 'sun', icon: 'info' },
    install: { label: 'Installs packages', tone: 'sun', icon: 'info' },
    sensitive_file: { label: 'Sensitive file', tone: 'sun', icon: 'shield', warn: 'It wants to read or change a file that may hold passwords or keys.' },
    external_change: { label: 'Changed underneath', tone: 'lilac', icon: 'pause' },
    other: { label: 'Needs your OK', tone: 'sun', icon: 'info' },
  };
  const ALWAYS_OK_KINDS = new Set(['network', 'install', 'other']);

  const CHANGE = { added: ['A', 'mint', 'Added'], modified: ['M', 'sun', 'Changed'], deleted: ['D', 'coral', 'Deleted'], renamed: ['R', 'lilac', 'Renamed'] };

  // ───────────────────────── dialogs ─────────────────────────
  function dialog({ title, sub, wide = false, onClose }) {
    const dlg = h('dialog', { class: `bp-dialog${wide ? ' wide' : ''}`, 'aria-label': title });
    const closeBtn = h('button', { type: 'button', class: 'bp-x', 'aria-label': 'Close', onclick: () => dlg.close() }, ic('x', 16));
    const body = h('div', { class: 'bp-dialog-body' });
    dlg.append(h('div', { class: 'bp-dialog-inner' },
      h('div', { class: 'bp-dialog-head' }, h('div', null, h('h2', null, title), sub ? h('p', { class: 'bp-sub' }, sub) : null), closeBtn),
      body));
    dlg.addEventListener('click', (e) => { if (e.target === dlg) dlg.close(); });
    dlg.addEventListener('close', () => { try { if (onClose) onClose(); } finally { dlg.remove(); } });
    document.body.appendChild(dlg);
    dlg.showModal();
    return { dlg, body, close: () => dlg.close() };
  }

  function confirmDialog({ title, body, confirmLabel = 'Confirm', danger = false, cancelLabel = 'Cancel' }) {
    return new Promise((resolve) => {
      let answer = false;
      const d = dialog({ title, onClose: () => resolve(answer) });
      const ok = btn(confirmLabel, { cls: danger ? 'danger' : 'primary', onclick: () => { answer = true; d.close(); } });
      const no = btn(cancelLabel, { cls: 'ghost', onclick: () => d.close() });
      d.body.append(h('div', { class: 'bp-stack' }, [].concat(body).map((b) => (typeof b === 'string' ? h('p', { class: 'bp-lede' }, b) : b))), h('div', { class: 'bp-actions' }, no, ok));
      no.focus();
    });
  }

  function commandBox(text, { label = 'Copy' } = {}) {
    return h('div', { class: 'bp-cmdbox' },
      h('pre', { tabindex: '0' }, text),
      btn(label, { cls: 'small', icon: 'copy', onclick: () => copyText(text), aria: `Copy: ${clip(text, 60)}` }));
  }

  // ───────────────────────── overview (the one source of truth) ─────────────────────────
  async function loadOverview({ quiet = false } = {}) {
    if (B.loading) return;
    B.loading = true;
    const t0 = Date.now() / 1000;
    try {
      const d = await api(BASE);
      if (d && d.serverNow) B.skew = Number(d.serverNow) - t0;
      B.ov = d || {};
      B.loadError = null;
      B.stale = false;
      B.lastLoad = Date.now();
      updateRailDot();
      if (B.visible) {
        const sig = JSON.stringify({ ...B.ov, serverNow: 0 });
        if (sig !== B.sig || !quiet) {
          B.sig = sig;
          if (B.route.page === 'home') renderHome();
          else if (B.route.page === 'project') renderProjectPage({ keepComposer: true });
          else if (B.route.page === 'task') refreshTaskLinks();
        }
      }
    } catch (e) {
      if (B.ov) { B.stale = true; if (B.visible && B.route.page === 'home') renderHome(); }
      else { B.loadError = e; if (B.visible && B.route.page === 'home') renderHome(); }
    } finally {
      B.loading = false;
    }
  }

  function updateRailDot() {
    const need = !!(B.ov?.entitled && (B.ov.tasks || []).some((t) => t.needsAttention));
    const dot = $('build-dot');
    if (dot) dot.hidden = !need;
    const b = document.querySelector('.rail-btn[data-go-view="build"]');
    if (b) b.setAttribute('aria-label', need ? 'Build — a task needs your attention' : 'Build');
  }

  const projects = () => B.ov?.projects || [];
  const projectById = (id) => projects().find((p) => p.id === id);
  const agent = () => B.ov?.agent || { state: 'none' };

  // ───────────────────────── show / hide / routing ─────────────────────────
  function show() {
    B.visible = true;
    renderCurrent();
    if (B.route.page === 'task' && B.T) startTask(B.T);
    if (B.route.page === 'project') loadProject({ quiet: !!B.proj?.data });
    loadOverview({ quiet: !!B.ov });
    startPoll();
  }

  function hide() {
    if (!B.visible) return;
    B.visible = false;
    stopPoll();
    stopTaskActivity();
    for (const id of [...B.timers]) { clearTimeout(id); clearInterval(id); }
    B.timers.clear();
    document.querySelectorAll('dialog.bp-dialog[open]').forEach((d) => d.close());
  }

  function startPoll() {
    stopPoll();
    B.poll = setInterval(() => {
      if (document.hidden || !B.visible || B.route.page === 'task') return;
      loadOverview({ quiet: true });
      if (B.route.page === 'project') loadProject({ quiet: true });
    }, 12000);
  }
  function stopPoll() { if (B.poll) clearInterval(B.poll); B.poll = null; }

  /** Called once after sign-in: one cheap read so the rail can show a dot. No interval; refreshed when the tab regains focus. */
  function init() {
    if (B.started) return;
    B.started = true;
    loadOverview({ quiet: true });
    document.addEventListener('visibilitychange', () => {
      if (!document.hidden && !B.visible && Date.now() - B.lastLoad > 60000) loadOverview({ quiet: true });
    });
  }

  function go(route) {
    B.route = route;
    if (B.visible) { renderCurrent(); window.requestAnimationFrame(() => { const s = $('bp-scroll'); if (s) s.scrollTop = 0; }); }
    else shell().switchView('build');
  }
  const goHome = (tab) => { if (tab) B.tab = tab; stopTaskActivity(); go({ page: 'home' }); if (B.visible) loadOverview(); };
  function openProject(id) {
    stopTaskActivity();
    if (!B.proj || B.proj.id !== id) B.proj = { id, data: null, err: null, composer: null };
    go({ page: 'project', id });
    if (B.visible) loadProject({ quiet: false });
  }
  function openTask(id, { back } = {}) {
    if (!id) return;
    const prev = B.route.page === 'task' ? B.route.back : B.route;
    if (!B.T || B.T.id !== id) { teardownTask(); B.T = newTask(id); }
    go({ page: 'task', id, back: back || prev || { page: 'home' } });
    if (B.visible) startTask(B.T);
  }
  function goBack() {
    const r = B.route.back || { page: 'home' };
    stopTaskActivity();
    if (r.page === 'project') openProject(r.id);
    else goHome();
  }

  function renderCurrent() {
    const host = $('bp-content');
    if (!host) return;
    if (B.route.page === 'task') renderTaskPage(host);
    else if (B.route.page === 'project') renderProjectPage({});
    else renderHome();
  }

  // ───────────────────────── home ─────────────────────────
  function pageHead(actions) {
    return h('header', { class: 'bp-head' },
      h('div', null,
        h('p', { class: 'eyebrow' }, 'Chalk Build Pro'),
        h('h2', null, 'Build'),
        h('p', { class: 'bp-sub' }, 'A coding agent that works on your own computer. Describe a change; Chalk makes it there, checks it, and shows you exactly what happened.')),
      actions);
  }

  function renderHome() {
    const host = $('bp-content');
    if (!host) return;
    const ov = B.ov;
    if (!ov) {
      host.replaceChildren(pageHead(null), B.loadError ? loadErrorCard() : h('div', { class: 'bp-card', 'aria-busy': 'true' }, h('div', { class: 'skeleton skeleton-line wide' }), h('div', { class: 'skeleton skeleton-line medium' })));
      return;
    }
    if (!ov.entitled) { host.replaceChildren(pageHead(null), inviteCard(ov)); return; }
    const actions = h('div', { class: 'bp-row' },
      btn('Start from an idea', { cls: 'ghost', onclick: () => openGuided() }),
      btn('New task', { cls: 'primary', icon: 'plus', onclick: () => openNewTask() }));
    const kids = [pageHead(actions)];
    if (B.stale) kids.push(h('p', { class: 'bp-stale', role: 'status' }, 'Can’t reach Chalk right now. Showing what it last reported.'));
    kids.push(statusBanner(ov));
    const need = (ov.tasks || []).filter((t) => t.needsAttention);
    if (need.length) {
      kids.push(h('section', { class: 'bp-attn', 'aria-label': 'Needs your attention' },
        h('h3', { class: 'bp-h3' }, 'Needs your attention'),
        need.map((t) => taskRow(t))));
    }
    kids.push(tabsBar(ov), h('div', { class: 'bp-panel', id: 'bp-panel', role: 'tabpanel', 'aria-labelledby': `bp-tab-${B.tab}` }));
    host.replaceChildren(...kids);
    renderTabPanel();
  }

  function loadErrorCard() {
    const e = B.loadError;
    const missing = e?.status === 404;
    return h('div', { class: 'bp-card bp-stack', role: 'alert' },
      h('h3', null, missing ? 'Build Pro isn’t available on this server' : 'Couldn’t load Build Pro'),
      h('p', { class: 'bp-lede' }, missing ? 'This Chalk server doesn’t have Build Pro turned on.' : errText(e)),
      missing ? null : h('div', { class: 'bp-actions left' }, btn('Try again', { icon: 'refresh', onclick: () => { B.loadError = null; renderHome(); loadOverview(); } })));
  }

  function inviteCard(ov) {
    return h('section', { class: 'bp-card bp-invite', 'aria-label': 'About Build Pro' },
      h('span', { class: 'bp-kicker' }, 'Chalk Pro · invite-only'),
      h('h3', null, 'Build Pro isn’t on your account'),
      h('p', { class: 'bp-lede' }, ov.message || INVITE),
      h('ul', { class: 'bp-points' },
        h('li', null, 'Describe a change in plain words; a coding agent makes it on your own computer.'),
        h('li', null, 'It asks before anything risky, and you can review every change before you rely on it.'),
        h('li', null, 'It tells you honestly when it could not check its own work.')),
      h('p', { class: 'bp-small' }, `Your plan: ${ov.plan?.label || 'Free'}`));
  }

  function statusBanner(ov) {
    const a = ov.agent || { state: 'none' };
    const name = a.deviceName || 'your computer';
    const wrap = h('section', { class: `bp-banner ${a.state === 'online' ? 'ok' : a.state === 'offline' ? 'warn' : 'none'}`, 'aria-label': 'Desktop agent status' });
    const main = h('div', { class: 'bp-banner-main' });
    wrap.append(h('div', { class: 'bp-banner-top' }, h('i', { class: 'bp-banner-dot', 'aria-hidden': 'true' }), main));
    const can = (yes, no) => h('div', { class: 'bp-can' },
      h('div', null, h('h4', null, 'Chalk can right now'), h('ul', null, yes.map((x) => h('li', null, x)))),
      h('div', null, h('h4', null, 'Chalk can’t'), h('ul', null, no.map((x) => h('li', null, x)))));
    if (a.state === 'online') {
      main.append(
        h('h3', null, `Connected to ${name}`),
        h('p', null, a.explanation || 'The Chalk Desktop Agent is running, so Chalk can read, change and test your connected projects.'),
        h('p', { class: 'bp-small' }, `Last heard from ${ago(a.lastSeenAt)}`));
      wrap.append(can(
        ['Read the projects you connected', 'Make changes and run tests when you ask', 'Stop and ask you before anything risky'],
        ['Reach folders you haven’t authorised', 'Give itself more permission than you set on your computer', 'Push or publish anything without asking']));
    } else if (a.state === 'offline') {
      main.append(
        h('h3', null, `${name} is offline`),
        h('p', null, a.explanation || `Chalk can still talk about your projects from what it last knew, but it can’t read, change or test the repository until the Chalk Desktop Agent is running on ${name}.`),
        h('p', { class: 'bp-small' }, `Last heard from ${ago(a.lastSeenAt)}`));
      wrap.append(
        can(['Discuss your projects from what it last knew', 'Queue a task to start when the computer is back (up to 30 minutes)'], ['Read, change or test the repository', 'Start a task right now']),
        h('div', { class: 'bp-stack' }, h('p', { class: 'bp-small' }, 'Chalk’s helper starts by itself when that computer logs in. Make sure it is on, awake and online.'), h('p', { class: 'bp-small' }, 'On Linux or Windows, start it from a terminal with: ', h('code', null, 'chalk-agent run'))));
    } else {
      main.append(
        h('h3', null, 'No computer connected yet'),
        h('p', null, a.explanation || 'Build Pro works on the computer where your projects live. Connect it once and Chalk can read, change and test them from here. Until then Chalk can only chat.'));
      wrap.append(h('div', { class: 'bp-actions left' }, btn('Connect your computer', { cls: 'primary', icon: 'laptop', onclick: () => openPairing() })));
    }
    return wrap;
  }

  // ───────────────────────── tabs ─────────────────────────
  const TABS = [['projects', 'Projects'], ['tasks', 'Tasks'], ['access', 'Computers & access'], ['usage', 'Usage']];

  function tabsBar(ov) {
    const counts = { projects: (ov.projects || []).length, tasks: null, access: (ov.devices || []).filter((d) => !d.revokedAt).length, usage: null };
    const bar = h('div', { class: 'bp-tabs', role: 'tablist', 'aria-label': 'Build sections' });
    TABS.forEach(([id, label]) => {
      const b = h('button', {
        type: 'button', class: 'bp-tab', role: 'tab', id: `bp-tab-${id}`, 'aria-selected': B.tab === id ? 'true' : 'false', tabindex: B.tab === id ? '0' : '-1',
        'aria-controls': 'bp-panel', onclick: () => setTab(id),
      }, label, counts[id] ? h('span', { class: 'bp-count' }, counts[id]) : null);
      bar.append(b);
    });
    bar.addEventListener('keydown', (e) => {
      if (!['ArrowLeft', 'ArrowRight', 'Home', 'End'].includes(e.key)) return;
      const ids = TABS.map((t) => t[0]);
      let i = ids.indexOf(B.tab);
      if (e.key === 'ArrowRight') i = (i + 1) % ids.length;
      else if (e.key === 'ArrowLeft') i = (i - 1 + ids.length) % ids.length;
      else if (e.key === 'Home') i = 0; else i = ids.length - 1;
      e.preventDefault();
      setTab(ids[i]);
      $(`bp-tab-${ids[i]}`)?.focus();
    });
    return bar;
  }

  function setTab(id) {
    B.tab = id;
    document.querySelectorAll('.bp-tab').forEach((t) => {
      const on = t.id === `bp-tab-${id}`;
      t.setAttribute('aria-selected', on ? 'true' : 'false');
      t.tabIndex = on ? 0 : -1;
    });
    const panel = $('bp-panel');
    if (panel) panel.setAttribute('aria-labelledby', `bp-tab-${id}`);
    renderTabPanel();
  }

  function renderTabPanel() {
    const panel = $('bp-panel');
    const ov = B.ov;
    if (!panel || !ov) return;
    const fn = { projects: projectsPanel, tasks: tasksPanel, access: accessPanel, usage: usagePanel }[B.tab] || projectsPanel;
    panel.replaceChildren(...[].concat(fn(ov)));
    if (B.tab === 'tasks' && B.hist.items === null && B.hist.filter) loadHistory();
  }

  // ───────────────────────── projects panel ─────────────────────────
  function gitLine(p) {
    const g = p.git;
    if (!g) return null;
    const bits = [];
    if (g.branch || g.detached) bits.push(h('span', { title: 'Current branch' }, ic('branch', 13), g.detached ? `detached at ${short(g.head)}` : g.branch));
    if (g.dirty) bits.push(h('span', { class: 'bp-dirty', title: 'Files with changes that haven’t been committed' }, plural(g.changedFiles || 0, 'file', 'files') + ' with uncommitted changes'));
    else if (g.branch) bits.push(h('span', null, 'no uncommitted changes'));
    return bits;
  }

  function projectCard(p) {
    const stack = [p.language, p.framework].filter(Boolean).join(' · ');
    const unavailable = p.freshness === 'unavailable';
    const card = h('article', { class: 'bp-card bp-project' },
      h('div', { class: 'bp-project-top' },
        h('button', { type: 'button', class: 'bp-link', onclick: () => openProject(p.id), 'aria-label': `Open project ${p.name}` }, p.name),
        freshChip(p)),
      h('div', { class: 'bp-meta' }, h('span', { class: 'bp-path' }, ic('folder', 13), p.displayPath)),
      stack ? h('div', { class: 'bp-meta' }, h('span', null, stack)) : null,
      h('div', { class: 'bp-meta' }, gitLine(p)),
      h('div', { class: 'bp-meta' },
        h('span', null, ic('laptop', 13), `${p.deviceName || 'Computer'}${p.online === false ? ' (offline)' : ''}`),
        h('span', null, ic('clock', 13), p.lastActivityAt ? `Active ${ago(p.lastActivityAt)}` : 'No activity yet')),
      p.activeTaskId ? h('div', { class: 'bp-meta' }, h('button', { type: 'button', class: 'btn small', onclick: () => openTask(p.activeTaskId) }, 'A task is running — open it')) : null,
      h('div', { class: 'bp-actions' },
        btn('New task', { cls: 'small primary', disabled: unavailable, title: unavailable ? 'Reconnect this project first' : undefined, onclick: () => openNewTask({ projectId: p.id }) }),
        unavailable
          ? btn('Find it again', { cls: 'small', icon: 'search', onclick: () => openDiscover({ relocate: p }) })
          : btn('Refresh', { cls: 'small', icon: 'refresh', disabled: p.freshness === 'refreshing', onclick: (e) => refreshProject(p, e.currentTarget) }),
        btn('Details', { cls: 'small ghost', onclick: () => openProject(p.id) })));
    return card;
  }

  function projectsPanel(ov) {
    const list = ov.projects || [];
    const head = h('div', { class: 'bp-spread' },
      h('h3', { class: 'bp-h3' }, 'Your projects'),
      (ov.devices || []).some((d) => !d.revokedAt)
        ? h('div', { class: 'bp-row' }, btn('Find projects on this computer', { cls: 'small', icon: 'search', onclick: () => openDiscover({}) })) : null);
    if (!list.length) return [head, emptyProjects(ov)];
    return [head, h('div', { class: 'bp-grid' }, list.map(projectCard))];
  }

  function emptyProjects(ov) {
    const a = ov.agent?.state || 'none';
    const dev = a === 'none';
    return h('div', { class: 'bp-empty' },
      h('h3', null, dev ? 'Connect a computer to begin' : 'No projects connected yet'),
      h('p', null, dev
        ? 'Chalk works inside project folders on your own computer. Connect the computer first, then choose which projects Chalk may work in.'
        : 'A project is a folder of code on your computer. Chalk can look inside the folders you’ve authorised and offer the ones it finds.'),
      h('div', { class: 'bp-row', style: 'justify-content:center' },
        dev ? btn('Connect your computer', { cls: 'primary', icon: 'laptop', onclick: () => openPairing() })
          : btn('Find projects on this computer', { cls: 'primary', icon: 'search', onclick: () => openDiscover({}) }),
        btn('I’m starting from an idea', { onclick: () => openGuided() })));
  }

  async function refreshProject(p, button) {
    if (button) button.disabled = true;
    try {
      await api(`${BASE}/projects/${enc(p.id)}/refresh`, { method: 'POST', body: {} });
      toast('Refreshing. This takes a moment.', 'info', 2200);
      later(() => { loadOverview(); if (B.route.page === 'project') loadProject({ quiet: true }); }, 1500);
      later(() => { loadOverview({ quiet: true }); if (B.route.page === 'project') loadProject({ quiet: true }); }, 5000);
    } catch (e) {
      toast(errText(e), 'error');
      if (button) button.disabled = false;
    }
  }

  // ───────────────────────── tasks panel (history) ─────────────────────────
  function taskRow(t, { showProject = true } = {}) {
    const files = Number(t.changedFileCount || 0);
    return h('button', { type: 'button', class: `bp-task-row${t.needsAttention ? ' attn' : ''}`, onclick: () => openTask(t.id) },
      h('span', { class: 'bp-task-top' }, stateChip(t), t.kind === 'inspect' ? h('span', { class: 'bp-chip bp-tone-muted' }, 'Inspect only') : null),
      h('span', { class: 'bp-task-text' }, oneLine(t.instruction) || 'Task'),
      h('span', { class: 'bp-task-meta' },
        showProject ? h('span', null, t.projectName || 'Project') : null,
        t.deviceName ? h('span', null, t.deviceName) : null,
        h('span', null, ago(t.updatedAt || t.createdAt)),
        t.kind !== 'inspect' ? h('span', null, isFinal(t.state) || files ? plural(files, 'file changed', 'files changed') : null) : null));
  }

  function tasksFor(ov) {
    const H = B.hist;
    if (H.filter) return H.items || [];
    if (H.items && H.extended) return H.items;
    return ov.tasks || [];
  }

  function tasksPanel(ov) {
    const H = B.hist;
    const out = [];
    const sel = h('select', { 'aria-label': 'Filter by project', onchange: (e) => { H.filter = e.target.value; H.items = null; H.extended = false; H.more = false; renderTabPanel(); if (H.filter) loadHistory(); } },
      h('option', { value: '' }, 'All projects'),
      (ov.projects || []).map((p) => h('option', { value: p.id, selected: H.filter === p.id }, p.name)));
    out.push(h('div', { class: 'bp-filter' }, h('h3', { class: 'bp-h3' }, 'History'), (ov.projects || []).length > 1 ? sel : null));
    const list = tasksFor(ov);
    if (H.filter && H.loading && !H.items) { out.push(h('p', { class: 'bp-small' }, 'Loading…')); return out; }
    if (!list.length) {
      out.push(h('div', { class: 'bp-empty' }, h('h3', null, 'No tasks yet'), h('p', null, 'When you ask Chalk to do something in a project, it shows up here, and you can reopen it any time.'),
        h('div', { class: 'bp-row' }, btn('New task', { cls: 'primary', icon: 'plus', onclick: () => openNewTask() }))));
      return out;
    }
    out.push(h('div', { class: 'bp-tasks' }, list.map((t) => taskRow(t))));
    const canMore = H.filter ? H.more : (H.extended ? H.more : (ov.tasks || []).length >= 25);
    if (canMore) out.push(h('div', { class: 'bp-actions left' }, btn(H.loading ? 'Loading…' : 'Show older tasks', { disabled: H.loading, onclick: () => loadHistory({ more: true }) })));
    return out;
  }

  async function loadHistory({ more = false } = {}) {
    const H = B.hist;
    if (H.loading) return;
    H.loading = true;
    if (B.tab === 'tasks') renderTabPanel();
    try {
      const params = new URLSearchParams({ limit: '25' });
      if (H.filter) params.set('projectId', H.filter);
      const base = H.filter ? (H.items || []) : (H.extended ? H.items : (B.ov?.tasks || []));
      if (more && base.length) params.set('before', String(sec(base[base.length - 1].createdAt)));
      const r = await api(`${BASE}/tasks?${params}`);
      const got = r.tasks || [];
      if (more) {
        const seen = new Set(base.map((t) => t.id));
        H.items = [...base, ...got.filter((t) => !seen.has(t.id))];
        H.extended = true;
      } else {
        H.items = got;
        H.extended = !!H.filter;
      }
      H.more = got.length >= 25;
    } catch (e) {
      toast(errText(e), 'error');
    } finally {
      H.loading = false;
      if (B.visible && B.route.page === 'home' && B.tab === 'tasks') renderTabPanel();
    }
  }

  // ───────────────────────── usage panel ─────────────────────────
  function fmtCount(n) {
    if (n >= 1e6) return `${(n / 1e6).toFixed(n >= 1e7 ? 0 : 1)}M`;
    if (n >= 1e3) return `${(n / 1e3).toFixed(n >= 1e4 ? 0 : 1)}k`;
    return String(Math.round(n));
  }

  function usagePanel(ov) {
    const meters = ov.usage || [];
    const list = h('div', { class: 'usage-list' });
    meters.forEach((m) => {
      const pct = m.limit ? Math.min(100, (m.used / m.limit) * 100) : 0;
      const fill = h('i', { class: pct >= 90 ? 'hot' : '' });
      fill.style.width = `${pct}%`;
      list.append(h('div', { class: 'usage-row' },
        h('div', { class: 'usage-top' }, h('span', null, m.label), h('span', { class: 'usage-num' }, m.limit ? `${fmtCount(m.used)} of ${fmtCount(m.limit)}` : fmtCount(m.used))),
        h('div', { class: 'usage-track', role: 'img', 'aria-label': m.limit ? `${Math.round(pct)}% used` : 'No limit' }, fill),
        m.limit && m.resetsAt ? h('span', { class: 'apps-small' }, `Resets ${dayLabel(m.resetsAt)}`) : null));
    });
    return [
      h('h3', { class: 'bp-h3' }, 'Build Pro usage'),
      meters.length ? list : h('div', { class: 'bp-empty' }, h('p', null, 'Nothing used yet this period.')),
      h('p', { class: 'bp-small' }, 'These limits exist to prevent runaway use, not to ration it. Model usage is counted when a task asks the model to work.'),
    ];
  }

  // ───────────────────────── access panel: capabilities, grants, devices ─────────────────────────
  const modeChip = (m) => h('span', { class: `bp-chip bp-tone-${m === 'allow' ? 'mint' : m === 'ask' ? 'sun' : 'coral'}` }, m === 'allow' ? 'Allowed' : m === 'ask' ? 'Asks first' : 'Blocked');

  function accessPanel(ov) {
    const caps = ov.capabilities || [];
    const out = [];
    out.push(h('section', { class: 'bp-card bp-stack', 'aria-label': 'What the agent can access' },
      h('h3', null, 'What the agent can access'),
      h('p', { class: 'bp-sub' }, 'Chalk can only do what these permissions allow, and only inside folders you chose on your computer. From here you can make a permission stricter. To allow more, you change it on the computer itself — that way nobody can widen access remotely.'),
      caps.length
        ? h('div', { class: 'bp-caps' }, caps.map((c) => h('div', { class: 'bp-cap' }, h('span', { class: 'bp-cap-name' }, c.label), h('span', { class: 'bp-cap-desc' }, c.description))))
        : h('p', { class: 'bp-small' }, 'The server did not list any permissions.')));
    const ps = ov.projects || [];
    out.push(h('div', { class: 'bp-spread' }, h('h3', { class: 'bp-h3' }, 'Permissions by project')));
    if (!ps.length) out.push(h('p', { class: 'bp-small' }, 'Connect a project to see its permissions.'));
    ps.forEach((p) => {
      const modes = Object.entries(p.grants || {}).filter(([id]) => id !== 'discover_projects').map(([, m]) => m);
      const tally = ['allow', 'ask', 'deny'].map((m) => [modes.filter((x) => x === m).length, { allow: 'allowed', ask: 'ask first', deny: 'blocked' }[m]]).filter(([n]) => n).map(([n, l]) => `${n} ${l}`).join(' · ');
      out.push(h('details', { class: 'bp-card bp-adv-card', open: ps.length === 1 },
        h('summary', null, h('span', { class: 'bp-cap-name' }, p.name), h('span', { class: 'bp-path' }, p.displayPath), tally ? h('span', { class: 'bp-small', style: 'margin:0' }, tally) : null),
        h('div', { class: 'bp-stack', style: 'margin-top:10px' }, grantsTable(p, caps), h('div', { class: 'bp-actions left' }, btn('Open project', { cls: 'small ghost', onclick: () => openProject(p.id) })))));
    });
    out.push(h('div', { class: 'bp-spread' },
      h('h3', { class: 'bp-h3' }, 'Your computers'),
      btn('Connect a computer', { cls: 'small', icon: 'laptop', onclick: () => openPairing() })));
    const devices = ov.devices || [];
    if (!devices.length) out.push(h('p', { class: 'bp-small' }, 'No computers connected.'));
    devices.forEach((d) => out.push(deviceCard(d)));
    return out;
  }

  function grantsTable(p, caps) {
    const grants = p.grants || {};
    const rows = (caps.length ? caps : Object.keys(grants).map((id) => ({ id, label: id.replace(/_/g, ' '), description: '' })))
      .filter((c) => c.id !== 'discover_projects' && grants[c.id]);
    if (!rows.length) return h('p', { class: 'bp-small' }, 'The agent hasn’t reported permissions for this project yet.');
    return h('div', { class: 'bp-caps' }, rows.map((c) => {
      const mode = grants[c.id];
      const ctl = h('div', { class: 'bp-cap-ctl' }, modeChip(mode));
      if (mode === 'allow') ctl.append(btn('Ask first', { cls: 'small', aria: `Make ${c.label} ask first for ${p.name}`, onclick: (e) => setGrant(p, c, 'ask', e.currentTarget) }));
      if (mode !== 'deny') ctl.append(btn('Block', { cls: 'small danger', aria: `Block ${c.label} for ${p.name}`, onclick: (e) => setGrant(p, c, 'deny', e.currentTarget) }));
      return h('div', { class: 'bp-cap' }, h('span', { class: 'bp-cap-name' }, c.label), h('span', { class: 'bp-cap-desc' }, mode === 'deny' ? 'Blocked. To turn it back on, change it on your computer.' : (c.description || '')), ctl);
    }));
  }

  async function setGrant(p, cap, mode, button) {
    if (button) button.disabled = true;
    try {
      await api(`${BASE}/projects/${enc(p.id)}/grants`, { method: 'POST', body: { capability: cap.id, mode } });
      if (p.grants) p.grants[cap.id] = mode; // optimistic; the agent confirms on its next report
      toast(mode === 'deny' ? `${cap.label} is now blocked for ${p.name}.` : `${cap.label} will now ask first in ${p.name}.`, 'success');
      if (B.visible && B.route.page === 'home') renderTabPanel();
      else if (B.visible && B.route.page === 'project') renderProjectPage({ keepComposer: true });
      later(() => { loadOverview({ quiet: true }); if (B.route.page === 'project') loadProject({ quiet: true }); }, 1800);
    } catch (e) {
      toast(errText(e), 'error');
      if (button) button.disabled = false;
    }
  }

  function deviceCard(d) {
    const revoked = !!d.revokedAt;
    const engines = d.engines || [];
    const card = h('article', { class: 'bp-card bp-device', style: revoked ? 'opacity:.6' : null },
      h('div', { class: 'bp-device-top' },
        h('div', null,
          h('h3', null, d.name || 'Computer'),
          h('div', { class: 'bp-meta' },
            h('span', null, [d.platform, d.agentVersion ? `agent ${d.agentVersion}` : null].filter(Boolean).join(' · ') || 'Unknown system'),
            h('span', null, revoked ? `Revoked ${ago(d.revokedAt)}` : (d.online ? 'Online now' : `Last seen ${ago(d.lastSeenAt)}`)),
            d.createdAt ? h('span', null, `Connected ${dayLabel(d.createdAt)}`) : null)),
        revoked ? h('span', { class: 'bp-chip bp-tone-muted' }, 'Revoked')
          : h('span', { class: `bp-chip bp-tone-${d.online ? 'mint' : 'muted'}${d.online ? ' live' : ''}` }, h('i', { class: 'bp-chip-dot' }), d.online ? 'Online' : 'Offline')),
      engines.length ? h('div', { class: 'bp-meta' }, engines.map((e) => h('span', { title: e.note || '' }, `${e.name}${e.version ? ` ${e.version}` : ''}: ${e.available ? 'ready' : (e.note || 'not available')}`))) : null,
      (d.authorizedRoots || []).length && revoked ? null : (d.authorizedRoots || []).length
        ? h('div', null, h('p', { class: 'bp-small' }, 'Folders Chalk may look in (set on the computer):'), h('ul', { class: 'bp-list' }, d.authorizedRoots.map((r) => h('li', null, h('span', { class: 'bp-path' }, r)))))
        : (revoked ? null : h('p', { class: 'bp-small' }, 'No folders yet. Open Chalk for Mac on that computer and use Build, Computers, Add a folder. On Linux or Windows, run chalk-agent roots add followed by a folder.')),
      revoked ? null : h('div', { class: 'bp-actions left' },
        btn('Rename', { cls: 'small', onclick: () => renameDevice(d) }),
        btn('Find projects', { cls: 'small', icon: 'search', disabled: !d.online, title: d.online ? undefined : 'The computer must be online', onclick: () => openDiscover({ deviceId: d.id }) }),
        btn('Revoke', { cls: 'small danger', onclick: () => revokeDevice(d) })));
    return card;
  }

  function renameDevice(d) {
    const dlg = dialog({ title: 'Rename this computer' });
    const input = h('input', { type: 'text', maxlength: '60', value: d.name || '', 'aria-label': 'Computer name' });
    const err = h('p', { class: 'bp-form-error', role: 'alert' });
    const save = btn('Save', { cls: 'primary', type: 'submit' });
    const form = h('form', { class: 'bp-stack', onsubmit: async (e) => {
      e.preventDefault();
      const name = input.value.trim();
      if (!name) { err.textContent = 'Give it a name you will recognise.'; return; }
      save.disabled = true;
      try {
        await api(`${BASE}/devices/${enc(d.id)}`, { method: 'PATCH', body: { name } });
        dlg.close();
        toast('Renamed.', 'success');
        loadOverview();
      } catch (ex) { err.textContent = errText(ex); save.disabled = false; }
    } }, h('label', { class: 'bp-field' }, h('span', { class: 'bp-label' }, 'Name'), input), err,
    h('div', { class: 'bp-actions' }, btn('Cancel', { cls: 'ghost', onclick: () => dlg.close() }), save));
    dlg.body.append(form);
    input.focus(); input.select();
  }

  async function revokeDevice(d) {
    const ok = await confirmDialog({
      title: `Revoke “${d.name || 'this computer'}”?`,
      body: ['Any task running on this computer stops and is marked Interrupted. Its connection token is cancelled right away, so Chalk can no longer reach it until you pair it again.', 'Nothing on the computer is deleted, and work already done in your projects stays where it is.'],
      confirmLabel: 'Revoke this computer', danger: true,
    });
    if (!ok) return;
    try {
      await api(`${BASE}/devices/${enc(d.id)}`, { method: 'DELETE' });
      toast('Computer revoked.', 'success');
      loadOverview();
    } catch (e) { toast(errText(e), 'error'); }
  }

  // ───────────────────────── pairing ("Connect your computer") ─────────────────────────
  function openPairing() {
    let stopCountdown = null; let stopPoll = null;
    const stopAll = () => { if (stopCountdown) stopCountdown(); if (stopPoll) stopPoll(); stopCountdown = stopPoll = null; };
    const d = dialog({ title: 'Connect your computer', sub: 'Build Pro works on the computer where your projects live. This takes about a minute.', wide: true, onClose: stopAll });
    const known = new Set((B.ov?.devices || []).map((x) => x.id));
    const host = h('div', { class: 'bp-stack' });
    d.body.append(host);

    const isMac = /Mac/i.test(navigator.platform || '') || /Macintosh/i.test(navigator.userAgent || '');
    const intro = () => {
      const codePath = h('div', { class: 'bp-stack' },
        h('p', { class: 'bp-small' }, 'For a Linux or Windows computer, or a Mac without Chalk installed. Chalk gives you a one-time code, you paste a single line into a terminal on that computer, and the two connect. The code works once and expires after 10 minutes.'),
        h('div', { class: 'bp-actions left' }, btn('Create a code', { cls: isMac ? '' : 'primary', onclick: create })));
      const others = h('details', { class: 'bp-more', open: isMac ? null : '' },
        h('summary', null, isMac ? 'Linux, Windows, or a Mac without the app' : 'Connect a computer without Chalk for Mac'),
        codePath);
      host.replaceChildren(
        h('p', { class: 'bp-lede' }, 'Chalk for Mac sets Build Pro up in a few clicks. It includes the Chalk Desktop Agent and the OpenCode coding engine, so there is nothing to install and no Terminal.'),
        h('ol', { class: 'bp-steps' },
          h('li', null, h('div', null, h('p', null, 'Open Chalk for Mac and sign in.'), h('p', { class: 'bp-small' }, 'Don’t have it yet? Download it below.'))),
          h('li', null, h('div', null, h('p', null, 'Go to Build and click “Set up this Mac”.'), h('p', { class: 'bp-small' }, 'You choose the folder where your projects live. Chalk only looks inside it.')))),
        h('div', { class: 'bp-actions left' }, h('a', { class: 'btn primary', href: '/download/chalk-mac.zip', download: '' }, 'Download Chalk for Mac')),
        others);
    };

    async function create() {
      host.replaceChildren(h('div', { class: 'bp-wait' }, h('span', { class: 'bp-spin' }), 'Creating your code…'));
      try {
        // Baseline from the server right now, not from a possibly stale overview.
        try { (await api(`${BASE}/devices`)).devices.forEach((x) => known.add(x.id)); } catch { /* the overview baseline still applies */ }
        const r = await api(`${BASE}/devices/pair`, { method: 'POST', body: {} });
        showCode(r);
      } catch (e) {
        host.replaceChildren(h('p', { class: 'bp-form-error', role: 'alert' }, errText(e)), h('div', { class: 'bp-actions left' }, btn('Try again', { onclick: create })));
      }
    }

    function showCode(r) {
      const expires = sec(r.expiresAt) || (nowSec() + 600);
      const left = h('span', { class: 'bp-count-down' }, '10:00');
      const status = h('div', { class: 'bp-wait', role: 'status', 'aria-live': 'polite' }, h('span', { class: 'bp-spin' }), 'Waiting for your computer to connect…');
      host.replaceChildren(
        h('ol', { class: 'bp-steps' },
          h('li', null, h('div', null, h('p', null, 'On the computer you want Chalk to work on, open a Terminal window.'), h('p', { class: 'bp-small' }, 'On a Mac: press ⌘ Space, type “Terminal” and press Return. On Windows: open the Start menu and search for “PowerShell”.'))),
          h('li', null, h('div', null, h('p', null, 'Make sure the Chalk Desktop Agent is installed there. If you’re not sure, step 3 will tell you.'))),
          h('li', null, h('div', null, h('p', null, 'Paste this line into Terminal and press Return:'), commandBox(r.command || `chalk-agent pair ${r.code}`))),
          h('li', null, h('div', null, h('p', null, 'Keep this window open. It notices as soon as your computer connects.'), status))),
        h('p', { class: 'bp-small' }, 'Your code: ', h('code', null, r.code), ' · expires in ', left));
      let expired = false;
      const tick = () => {
        const s = Math.max(0, Math.floor(expires - nowSec()));
        left.textContent = `${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')}`;
        if (s === 0 && !expired) {
          expired = true;
          if (stopPoll) stopPoll();
          status.className = 'bp-wait bad';
          status.replaceChildren('This code has expired. Codes only work for 10 minutes. ', btn('Make a new code', { cls: 'small', onclick: create }));
        }
      };
      tick();
      stopCountdown = later(tick, 1000, { every: true });
      stopPoll = later(async () => {
        if (expired) return;
        try {
          const r2 = await api(`${BASE}/devices`);
          const fresh = (r2.devices || []).find((x) => !known.has(x.id) && !x.revokedAt);
          if (fresh) {
            stopAll();
            status.className = 'bp-wait ok';
            status.replaceChildren(ic('check', 15), `${fresh.name || 'Your computer'} is connected.`);
            host.append(h('div', { class: 'bp-actions left' },
              btn('Find my projects', { cls: 'primary', icon: 'search', onclick: () => { d.close(); openDiscover({ deviceId: fresh.id }); } }),
              btn('Done', { cls: 'ghost', onclick: () => d.close() })));
            loadOverview();
          }
        } catch { /* keep waiting; the next tick tries again */ }
      }, 3000, { every: true });
    }
    intro();
  }

  // ───────────────────────── discover / connect / relocate ─────────────────────────
  function openDiscover({ deviceId, relocate } = {}) {
    let cancelPoll = null;
    const d = dialog({
      title: relocate ? `Find “${relocate.name}” again` : 'Find projects on this computer',
      sub: relocate ? 'Chalk looks inside the folders you authorised for the project’s new home.' : 'Chalk only looks inside the folders you authorised on your computer, and only for code projects.',
      wide: true,
      onClose: () => { if (cancelPoll) cancelPoll(); },
    });
    const host = h('div', { class: 'bp-stack' });
    d.body.append(host);
    const online = (B.ov?.devices || []).filter((x) => x.online && !x.revokedAt);
    const target = relocate ? (B.ov?.devices || []).find((x) => x.id === relocate.deviceId) : null;

    function pickDevice() {
      if (relocate) return start(relocate.deviceId);
      if (deviceId) return start(deviceId);
      if (online.length === 1) return start(online[0].id);
      if (!online.length) {
        host.replaceChildren(
          h('div', { class: 'bp-note warn' }, 'Your computer needs to be on and online so Chalk’s helper can look. It starts by itself when the computer logs in.'),
          h('div', { class: 'bp-actions' }, btn('Close', { cls: 'ghost', onclick: () => d.close() }), btn('Check again', { onclick: async () => { await loadOverview(); d.close(); openDiscover({ deviceId, relocate }); } })));
        return null;
      }
      const sel = h('select', { 'aria-label': 'Computer' }, online.map((x) => h('option', { value: x.id }, x.name)));
      host.replaceChildren(h('label', { class: 'bp-field' }, h('span', { class: 'bp-label' }, 'Which computer?'), sel),
        h('div', { class: 'bp-actions' }, btn('Look for projects', { cls: 'primary', onclick: () => start(sel.value) })));
      return null;
    }

    async function start(devId) {
      const dev = (B.ov?.devices || []).find((x) => x.id === devId);
      if (relocate && dev && !dev.online) {
        host.replaceChildren(h('div', { class: 'bp-note warn' }, `${dev.name || 'That computer'} is offline, so Chalk can’t look for the project. Make sure it is on and online (Chalk’s helper starts when it logs in), then try again.`));
        return;
      }
      host.replaceChildren(h('div', { class: 'bp-wait', role: 'status' }, h('span', { class: 'bp-spin' }), 'Asking your computer to look…'));
      const startedAt = nowSec();
      try {
        await api(`${BASE}/devices/${enc(devId)}/discover`, { method: 'POST', body: {} });
      } catch (e) { return fail(errText(e), devId); }
      let tries = 0;
      const poll = async () => {
        tries += 1;
        try {
          const r = await api(`${BASE}/devices/${enc(devId)}/candidates`);
          const at = sec(r.at);
          if (at && at >= startedAt - 3) return showCandidates(r.candidates || [], devId);
          if (!at && (r.candidates || []).length) return showCandidates(r.candidates, devId);
        } catch (e) { if (tries > 3) return fail(errText(e), devId); }
        if (tries >= 30) return fail('The scan is taking longer than expected. Make sure the Chalk Desktop Agent is running on your computer.', devId);
        cancelPoll = later(poll, 1500);
      };
      cancelPoll = later(poll, 1200);
    }

    function fail(message, devId) {
      host.replaceChildren(h('div', { class: 'bp-note bad', role: 'alert' }, message),
        h('div', { class: 'bp-actions' }, btn('Close', { cls: 'ghost', onclick: () => d.close() }), btn('Try again', { onclick: () => start(devId) })));
    }

    function showCandidates(cands, devId) {
      const dev = (B.ov?.devices || []).find((x) => x.id === devId) || target;
      const roots = dev?.authorizedRoots || [];
      const kids = [];
      const connected = new Set(projects().map((p) => `${p.deviceId}|${p.displayPath}`));
      if (relocate) {
        const sorted = [...cands].sort((a, b) => (b.matchesProject === relocate.id) - (a.matchesProject === relocate.id));
        if (!sorted.length) kids.push(h('div', { class: 'bp-note' }, 'Chalk didn’t find a project to replace this one in the folders you authorised. If it moved somewhere else, add that folder from Chalk on your computer (Build, Computers, Add a folder), then try again.'));
        sorted.forEach((c) => kids.push(candidateRow(c, {
          match: c.matchesProject === relocate.id, label: 'Use this folder',
          action: async (b) => {
            b.disabled = true;
            try {
              await api(`${BASE}/projects/${enc(relocate.id)}/relocate`, { method: 'POST', body: { candidateId: c.candidateId } });
              toast('Reconnecting the project…', 'success');
              d.close();
              later(() => { loadOverview(); if (B.route.page === 'project') loadProject({ quiet: true }); }, 1500);
              later(() => { loadOverview({ quiet: true }); if (B.route.page === 'project') loadProject({ quiet: true }); }, 5000);
            } catch (e) { toast(errText(e), 'error'); b.disabled = false; }
          },
        })));
      } else {
        if (!cands.length) kids.push(h('div', { class: 'bp-note' }, `Chalk didn’t find any projects${roots.length ? ` in ${roots.join(', ')}` : ''}. To let it look somewhere else, add a folder from Chalk on your computer (Build, Computers, Add a folder), then search again.`));
        cands.forEach((c) => {
          const already = connected.has(`${devId}|${c.displayPath}`);
          kids.push(candidateRow(c, {
            label: 'Connect', done: already,
            action: async (b, rowEl) => {
              b.disabled = true;
              try {
                await api(`${BASE}/devices/${enc(devId)}/connect`, { method: 'POST', body: { candidateId: c.candidateId } });
                b.replaceChildren(h('span', { class: 'bp-spin' }), 'Connecting…');
                waitForProject(devId, c, b, rowEl);
              } catch (e) { toast(errText(e), 'error'); b.disabled = false; }
            },
          }));
        });
      }
      if (roots.length) kids.push(h('p', { class: 'bp-small' }, `Searched: ${roots.join(', ')}. To search another folder, add it from Chalk on your computer (Build, Computers, Add a folder).`));
      kids.push(h('div', { class: 'bp-actions' }, btn('Search again', { cls: 'ghost', icon: 'refresh', onclick: () => start(devId) }), btn('Done', { cls: 'primary', onclick: () => d.close() })));
      host.replaceChildren(...kids);
    }

    function candidateRow(c, { match, label, action, done }) {
      // When reconnecting, only a folder the agent recognises as the same project is the suggested choice.
      const b = btn(done ? 'Already connected' : label, { cls: `small ${done || (relocate && !match) ? '' : 'primary'}`, disabled: !!done });
      const row = h('div', { class: `bp-cand${match ? ' match' : ''}` },
        h('div', null,
          h('strong', null, c.name),
          h('span', { class: 'bp-path' }, c.displayPath),
          h('span', { class: 'bp-small', style: 'margin:0' }, [c.language, c.remote].filter(Boolean).join(' · ') || 'Git repository'),
          match ? h('span', { class: 'bp-chip bp-tone-mint', style: 'justify-self:start' }, 'Looks like the same project') : null),
        b);
      if (!done) b.addEventListener('click', () => action(b, row));
      return row;
    }

    function waitForProject(devId, c, b, row) {
      let tries = 0;
      const before = projects().length;
      const check = async () => {
        tries += 1;
        try {
          const r = await api(`${BASE}/projects`);
          const list = r.projects || [];
          const hit = list.find((p) => p.deviceId === devId && p.displayPath === c.displayPath) || (list.length > before ? list[list.length - 1] : null);
          if (hit) {
            b.replaceChildren(ic('check', 14), 'Connected');
            row.classList.add('match');
            loadOverview();
            return;
          }
        } catch { /* try again */ }
        if (tries < 12) later(check, 1500);
        else { b.replaceChildren('Connect'); b.disabled = false; toast('Still waiting for your computer to confirm. Check Projects in a moment.', 'info'); }
      };
      later(check, 1200);
    }

    pickDevice();
  }

  // ───────────────────────── composer ─────────────────────────
  function parsePaths(text) {
    return String(text || '').split(/[\n,]/).map((s) => s.trim()).filter(Boolean);
  }
  function badPath(p) {
    return !p || p.length > 1024 || p.includes('\0') || p.includes('\\') || p.startsWith('/') || p.startsWith('~') || p[1] === ':' || p.split('/').includes('..');
  }

  function explainError(e) {
    const code = e?.body?.code;
    const msg = errText(e);
    if (e?.status === 403 && (code === 'pro_required' || code === 'pro_suspended')) return { kind: 'pro', text: msg };
    if (e?.status === 429 || code === 'usage_limit') {
      const r = e?.body?.resetsAt;
      return { kind: 'limit', text: `${msg}${r ? ` It resets ${dayLabel(r)}.` : ''}` };
    }
    if (e?.status === 409 && code === 'agent_offline') return { kind: 'offline', text: msg };
    if (e?.status === 409 && code === 'project_busy') return { kind: 'busy', text: msg, holder: e?.body?.holderTaskId };
    if (e?.status === 409 && code === 'project_unavailable') return { kind: 'unavailable', text: msg };
    if (e?.status === 404) return { kind: 'missing', text: 'That project isn’t connected any more. Refresh the page and pick another.' };
    return { kind: 'other', text: msg };
  }

  /** The one form behind New task, a project's own box, and "Continue" on a finished task. */
  function buildComposer(opts = {}) {
    const { project = null, parentTaskId = null, compact = false, placeholder, submitLabel = 'Start task', onCreated, defaultKind = 'edit', prefill = '', projectId = '' } = opts;
    const name = uid('bp-kind');
    let forcedOffline = false;
    const err = h('div', { class: 'bp-form-error', role: 'alert' });
    const ta = h('textarea', { rows: compact ? '3' : '5', maxlength: '8000', placeholder: placeholder || 'What should Chalk do? e.g. “Fix the login button so it works on phones, then run the tests.”', 'aria-label': 'What should Chalk do?', required: true });
    ta.value = prefill;
    let select = null;
    const projectField = project ? null : (() => {
      const list = projects();
      select = h('select', { 'aria-label': 'Project' });
      list.forEach((p) => select.append(h('option', { value: p.id, disabled: p.freshness === 'unavailable' }, `${p.name} — ${p.displayPath}${p.freshness === 'unavailable' ? ' (unavailable)' : ''}`)));
      const want = projectId || B.lastProject;
      if (want && list.some((p) => p.id === want && p.freshness !== 'unavailable')) select.value = want;
      else { const first = list.find((p) => p.freshness !== 'unavailable'); if (first) select.value = first.id; }
      return h('label', { class: 'bp-field' }, h('span', { class: 'bp-label' }, 'Project'), select);
    })();
    const kindOpt = (v, l, dsc) => h('label', { class: 'bp-seg-opt' }, h('input', { type: 'radio', name, value: v, checked: v === defaultKind }), h('span', null, h('b', null, l), h('small', null, dsc)));
    const seg = h('div', { class: 'bp-seg', role: 'radiogroup', 'aria-label': 'What may Chalk do?' },
      kindOpt('edit', 'Make changes', 'Chalk may edit files and run commands. Anything risky asks you first.'),
      kindOpt('inspect', 'Inspect only (no changes)', 'Chalk reads and explains. It never writes.'));
    const paths = h('textarea', { rows: '3', placeholder: 'src/\nREADME.md', 'aria-label': 'Files it will touch' });
    const adv = h('details', { class: 'bp-adv' },
      h('summary', null, 'Advanced: files it will touch'),
      h('p', { class: 'bp-small', style: 'margin:0 0 8px' }, 'One path per line, relative to the project (a trailing / means a whole folder). If you list them, tasks that touch different files can run side by side. If you leave this empty, Chalk treats the whole project as in use while it works.'),
      paths);
    const queue = h('input', { type: 'checkbox' });
    const queueRow = h('label', { class: 'bp-check', hidden: true }, queue, h('span', null, 'Queue it until my computer is back', h('small', null, 'It waits up to 30 minutes for the agent to come online, then starts by itself.')));
    const submit = btn(submitLabel, { cls: 'primary', type: 'submit' });
    const form = h('form', { class: `bp-composer${compact ? ' compact' : ''}`, novalidate: true }, projectField, h('label', { class: 'bp-field' }, h('span', { class: 'bp-label' }, compact ? 'Instruction' : 'What should Chalk do?'), ta), seg, adv, queueRow, err, h('div', { class: 'bp-actions' }, submit));

    const selected = () => project || projectById(select?.value);
    const syncOffline = () => {
      const p = selected();
      const off = forcedOffline || (p ? p.online === false : agent().state === 'offline');
      queueRow.hidden = !off;
      if (!off) queue.checked = false;
    };
    if (select) select.addEventListener('change', syncOffline);
    syncOffline();

    form.addEventListener('submit', async (ev) => {
      ev.preventDefault();
      err.replaceChildren();
      const p = selected();
      const text = ta.value.trim();
      if (!p) { err.textContent = projects().length ? 'Choose a project first.' : 'There’s no project yet. Connect one first.'; return; }
      if (!text) { err.textContent = 'Tell Chalk what you’d like it to do.'; ta.focus(); return; }
      const list = parsePaths(paths.value);
      const bad = list.find(badPath);
      if (bad) { adv.open = true; err.textContent = `“${clip(bad, 60)}” isn’t a path inside the project. Use relative paths such as src/ or README.md.`; return; }
      const kind = form.querySelector(`input[name="${name}"]:checked`)?.value || 'edit';
      const body = { projectId: p.id, instruction: text, kind };
      if (list.length) body.intentPaths = list;
      if (parentTaskId) body.parentTaskId = parentTaskId;
      if (!queueRow.hidden && queue.checked) body.queueIfOffline = true;
      submit.disabled = true;
      const label = submit.textContent;
      submit.replaceChildren(h('span', { class: 'bp-spin' }), 'Starting…');
      try {
        const r = await api(`${BASE}/tasks`, { method: 'POST', body });
        B.lastProject = p.id;
        ta.value = '';
        loadOverview({ quiet: true });
        if (onCreated) onCreated(r.task || r);
      } catch (e) {
        const x = explainError(e);
        err.replaceChildren(x.text);
        if (x.kind === 'offline') {
          forcedOffline = true; syncOffline();
          err.append(h('span', { class: 'bp-small' }, 'You can tick “Queue it until my computer is back” above, and Chalk will start it when the agent returns.'));
        } else if (x.kind === 'busy') {
          err.append(h('span', { class: 'bp-small' }, 'Wait for it to finish, run an “Inspect only” task (those can run alongside), or list different files under Advanced so the two don’t overlap.'));
          if (x.holder) err.append(btn('Open the task that’s running', { cls: 'small', onclick: () => { closeDialogs(); openTask(x.holder); } }));
        } else if (x.kind === 'unavailable') {
          err.append(h('span', { class: 'bp-small' }, 'Find the project again from the Projects tab, then retry.'));
        } else if (x.kind === 'pro') {
          loadOverview();
        }
      } finally {
        submit.disabled = false;
        submit.textContent = label;
      }
    });
    return { el: form, focus: () => ta.focus(), textarea: ta };
  }

  const closeDialogs = () => document.querySelectorAll('dialog.bp-dialog[open]').forEach((d) => d.close());

  function openNewTask({ projectId = '', prefill = '' } = {}) {
    const ov = B.ov;
    if (!ov?.entitled) return;
    const d = dialog({ title: 'New task', sub: 'Say what you want in your own words. Chalk will check your project first, then work on your computer.', wide: true });
    if (!projects().length) {
      d.body.append(
        h('div', { class: 'bp-note warn' }, agent().state === 'none' ? 'Connect your computer first, then choose a project for Chalk to work in.' : 'Chalk needs a project to work in. Find the ones on your computer, or start from an idea and Chalk will show you how.'),
        h('div', { class: 'bp-actions' },
          btn('Start from an idea', { onclick: () => { d.close(); openGuided(); } }),
          agent().state === 'none'
            ? btn('Connect your computer', { cls: 'primary', icon: 'laptop', onclick: () => { d.close(); openPairing(); } })
            : btn('Find projects', { cls: 'primary', icon: 'search', onclick: () => { d.close(); openDiscover({}); } })));
      return;
    }
    const c = buildComposer({ projectId, prefill, onCreated: (t) => { d.close(); toast('Task started.', 'success', 2000); openTask(t.id, { back: { page: 'home' } }); } });
    d.body.append(c.el, h('p', { class: 'bp-small' }, 'New to this? ', h('button', { type: 'button', class: 'bp-link', style: 'font-size:12px;font-weight:600', onclick: () => { d.close(); openGuided(); } }, 'Start from an idea instead')));
    c.focus();
  }

  // ───────────────────────── guided start for non-developers ─────────────────────────
  function openGuided() {
    const d = dialog({ title: 'Start from an idea', sub: 'No technical knowledge needed. Answer three quick questions and Chalk will turn them into a first task.', wide: true });
    const host = h('div', { class: 'bp-stack' });
    d.body.append(host);
    const answers = { what: '', who: '', extras: '' };
    const examples = ['A website for my business', 'A small app that tracks something for me', 'A script that tidies up my files'];

    function stepQuestions() {
      const what = h('textarea', { rows: '3', placeholder: 'e.g. A website for my bakery with our menu, opening hours and a map', 'aria-label': 'What would you like Chalk to build?' });
      const who = h('input', { type: 'text', placeholder: 'e.g. Customers who find us on Google', 'aria-label': 'Who is it for?' });
      const extras = h('input', { type: 'text', placeholder: 'e.g. A contact form, warm colours, works well on phones', 'aria-label': 'Anything it must include or look like?' });
      what.value = answers.what; who.value = answers.who; extras.value = answers.extras;
      const err = h('p', { class: 'bp-form-error', role: 'alert' });
      host.replaceChildren(
        h('div', { class: 'bp-row' }, examples.map((x) => h('button', { type: 'button', class: 'bp-chip bp-tone-muted', style: 'cursor:pointer', onclick: () => { what.value = x; what.focus(); } }, x))),
        h('label', { class: 'bp-field' }, h('span', { class: 'bp-label' }, '1. What would you like Chalk to build?'), what),
        h('label', { class: 'bp-field' }, h('span', { class: 'bp-label' }, '2. Who is it for?'), who),
        h('label', { class: 'bp-field' }, h('span', { class: 'bp-label' }, '3. Anything it must include or look like? (optional)'), extras),
        err,
        h('div', { class: 'bp-actions' }, btn('Cancel', { cls: 'ghost', onclick: () => d.close() }), btn('Next', { cls: 'primary', onclick: () => {
          if (!what.value.trim()) { err.textContent = 'Tell Chalk what you’d like to build first.'; what.focus(); return; }
          answers.what = what.value.trim(); answers.who = who.value.trim(); answers.extras = extras.value.trim();
          stepWhere();
        } })));
      what.focus();
    }

    function instruction() {
      return [
        'Build the following for me in this project.',
        '',
        `What I want: ${answers.what}`,
        answers.who ? `Who it’s for: ${answers.who}` : null,
        answers.extras ? `It should include or look like: ${answers.extras}` : null,
        '',
        'Start with a simple first version that works. Explain what you made in plain words and tell me how I can open it.',
      ].filter((x) => x !== null).join('\n');
    }

    function stepWhere() {
      const ov = B.ov;
      const list = projects().filter((p) => p.freshness !== 'unavailable');
      const kids = [h('p', { class: 'bp-lede' }, 'Chalk builds inside a project — a folder on your computer. That keeps everything it makes in one place that you own.')];
      if (agent().state === 'none') {
        kids.push(h('div', { class: 'bp-note warn' }, 'First, connect your computer so Chalk has somewhere to build.'),
          h('div', { class: 'bp-actions' }, btn('Back', { cls: 'ghost', onclick: stepQuestions }), btn('Connect your computer', { cls: 'primary', icon: 'laptop', onclick: () => { d.close(); openPairing(); } })));
        host.replaceChildren(...kids);
        return;
      }
      const err = h('p', { class: 'bp-form-error', role: 'alert' });
      let choice = list[0]?.id || '__new';
      const radios = [];
      list.forEach((p) => radios.push(h('label', { class: 'bp-seg-opt' }, h('input', { type: 'radio', name: 'bp-where', value: p.id, checked: p.id === choice, onchange: () => { choice = p.id; stepWhereRefresh(); } }), h('span', null, h('b', null, `Use “${p.name}”`), h('small', null, p.displayPath)))));
      radios.push(h('label', { class: 'bp-seg-opt' }, h('input', { type: 'radio', name: 'bp-where', value: '__new', checked: choice === '__new', onchange: () => { choice = '__new'; stepWhereRefresh(); } }), h('span', null, h('b', null, 'Make a new project folder'), h('small', null, 'Recommended if this is something brand new.'))));
      const newBox = h('div', { class: 'bp-stack' });
      const go = btn('Start building', { cls: 'primary' });
      function stepWhereRefresh() {
        newBox.replaceChildren();
        if (choice === '__new') {
          const folder = h('input', { type: 'text', value: 'my-first-project', 'aria-label': 'Folder name' });
          const cmd = h('div', null);
          const renderCmd = () => {
            const slug = folder.value.toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-+|-+$/g, '') || 'my-first-project';
            cmd.replaceChildren(commandBox(`mkdir -p ~/Projects/${slug} && chalk-agent project add ~/Projects/${slug}`));
          };
          folder.addEventListener('input', renderCmd);
          renderCmd();
          newBox.append(
            h('p', { class: 'bp-lede' }, 'Chalk can’t create a folder on your computer by itself — that’s a safety feature. Here’s how to make one in under a minute:'),
            h('ol', { class: 'bp-steps' },
              h('li', null, h('div', null, h('p', null, 'Pick a name for the folder:'), folder)),
              h('li', null, h('div', null, h('p', null, 'Open Terminal on your computer and paste this line, then press Return:'), cmd, h('p', { class: 'bp-small' }, 'If it says the folder isn’t authorised, run chalk-agent roots add ~/Projects first and try again.'))),
              h('li', null, h('div', null, h('p', null, 'Come back here and press “Check again”.')))),
            h('div', { class: 'bp-actions left' }, btn('Check again', { icon: 'refresh', onclick: async (e) => {
              const b = e.currentTarget; b.disabled = true;
              await loadOverview();
              b.disabled = false;
              const now = projects().filter((p) => p.freshness !== 'unavailable');
              if (now.length > list.length) { toast('Found your new project.', 'success'); stepWhere(); } else toast('Not there yet. Make sure the line ran without errors, then try again.', 'info');
            } }), btn('Search my folders', { icon: 'search', onclick: () => { d.close(); openDiscover({}); } })));
          go.disabled = true;
        } else go.disabled = false;
      }
      go.addEventListener('click', async () => {
        if (choice === '__new') return;
        err.textContent = '';
        go.disabled = true;
        try {
          const r = await api(`${BASE}/tasks`, { method: 'POST', body: { projectId: choice, instruction: instruction(), kind: 'edit' } });
          d.close();
          loadOverview({ quiet: true });
          openTask((r.task || r).id, { back: { page: 'home' } });
        } catch (e) {
          const x = explainError(e);
          err.textContent = x.kind === 'offline' ? `${x.text} Start the agent on your computer, then try again.` : x.text;
          go.disabled = false;
        }
      });
      kids.push(h('div', { class: 'bp-seg', style: 'grid-template-columns:1fr', role: 'radiogroup', 'aria-label': 'Where to build' }, radios), newBox, err,
        h('div', { class: 'bp-actions' }, btn('Back', { cls: 'ghost', onclick: stepQuestions }), go));
      host.replaceChildren(...kids);
      stepWhereRefresh();
      void ov;
    }
    stepQuestions();
  }

  // ───────────────────────── project page ─────────────────────────
  async function loadProject({ quiet = false } = {}) {
    const P = B.proj;
    if (!P) return;
    try {
      const r = await api(`${BASE}/projects/${enc(P.id)}`);
      if (B.proj !== P) return;
      P.data = r; P.err = null;
    } catch (e) {
      if (B.proj !== P) return;
      P.err = e;
      if (quiet && P.data) return;
    }
    if (B.visible && B.route.page === 'project' && B.route.id === P.id) renderProjectPage({ keepComposer: true });
  }

  function renderProjectPage({ keepComposer = false } = {}) {
    const host = $('bp-content');
    const P = B.proj;
    if (!host || !P) return;
    const back = btn('Build', { cls: 'ghost small bp-back', icon: 'back', onclick: () => goHome('projects') });
    if (!P.data) {
      if (P.err) {
        host.replaceChildren(back, h('div', { class: 'bp-card bp-stack', role: 'alert' }, h('h3', null, P.err.status === 404 ? 'That project isn’t connected' : 'Couldn’t load this project'), h('p', { class: 'bp-lede' }, errText(P.err)),
          h('div', { class: 'bp-actions left' }, btn('Try again', { icon: 'refresh', onclick: () => loadProject() }))));
      } else {
        host.replaceChildren(back, h('div', { class: 'bp-card', 'aria-busy': 'true' }, h('div', { class: 'skeleton skeleton-line wide' }), h('div', { class: 'skeleton skeleton-line medium' })));
      }
      return;
    }
    const { project: p, tasks = [], memory = [] } = P.data;
    const view = projectById(p.id) || p;
    const unavailable = p.freshness === 'unavailable';
    if (!P.composer || !keepComposer) {
      P.composer = buildComposer({ project: view, compact: true, placeholder: `What should Chalk do in ${p.name}?`, submitLabel: 'Start task', onCreated: (t) => openTask(t.id, { back: { page: 'project', id: p.id } }) });
    }
    const stack = [p.language, p.framework].filter(Boolean).join(' · ');
    const cmds = (list, empty) => (list && list.length
      ? list.map((c) => h('div', { class: 'bp-cmd-row' },
        h('div', { class: 'bp-row' }, h('strong', null, c.label), c.lastOk === true ? h('span', { class: 'bp-ok', title: 'The last run passed' }, ic('check', 14)) : c.lastOk === false ? h('span', { class: 'bp-bad', title: 'The last run failed' }, ic('x', 14)) : null,
          h('span', { class: 'bp-small', style: 'margin:0' }, c.verifiedAt ? `Verified ${ago(c.verifiedAt)}` : 'Not verified yet')),
        h('code', null, c.command)))
      : [h('p', { class: 'bp-small', style: 'margin:0' }, empty)]);
    const fresh = FRESH[p.freshness] || [p.freshness, 'muted', ''];

    fill(host,
      back,
      h('header', { class: 'bp-pagehead' },
        h('div', null, h('p', { class: 'eyebrow' }, 'Project'), h('h2', null, p.name),
          h('div', { class: 'bp-meta' }, h('span', { class: 'bp-path' }, ic('folder', 13), p.displayPath), stack ? h('span', null, stack) : null, gitLine(p))),
        h('div', { class: 'bp-row' }, freshChip(p),
          unavailable ? btn('Find it again', { icon: 'search', onclick: () => openDiscover({ relocate: view }) })
            : btn('Refresh', { icon: 'refresh', disabled: p.freshness === 'refreshing', onclick: (e) => refreshProject(p, e.currentTarget) }),
          btn('Disconnect', { cls: 'danger', onclick: () => disconnectProject(p) }))),
      h('div', { class: 'bp-note' + (p.freshness === 'current' ? '' : (p.freshness === 'unavailable' || p.freshness === 'needs_attention' ? ' bad' : ' warn')) },
        h('b', null, `${fresh[0]}. `), p.freshnessNote || fresh[2],
        view.online === false ? ' The computer this project lives on is offline.' : ''),
      h('section', { class: 'bp-card bp-stack', 'aria-label': 'Ask Chalk' }, h('h3', null, 'Ask Chalk to do something'),
        unavailable ? h('p', { class: 'bp-small', style: 'margin:0' }, 'Reconnect the project first. It can’t run tasks while its folder is unavailable.') : null,
        P.composer.el),
      h('section', { class: 'bp-card bp-stack', 'aria-label': 'About this project' }, h('h3', null, 'About this project'),
        p.summary ? h('p', { class: 'bp-prose' }, p.summary) : h('p', { class: 'bp-small', style: 'margin:0' }, 'Chalk hasn’t written a summary of this project yet. Run a refresh, or ask it to look around with an inspect-only task.'),
        p.description ? h('p', { class: 'bp-small', style: 'margin:0' }, p.description) : null,
        (p.entryPoints || []).length ? h('div', null, h('p', { class: 'bp-small' }, 'Where the project starts'), h('ul', { class: 'bp-list' }, p.entryPoints.map((e) => h('li', null, h('code', null, e))))) : null),
      h('section', { class: 'bp-card bp-stack', 'aria-label': 'Checks' }, h('h3', null, 'How Chalk checks its work'),
        h('p', { class: 'bp-small', style: 'margin:0' }, 'Chalk only calls a task “verified” when one of these actually ran and passed.'),
        h('div', null, h('p', { class: 'bp-small' }, 'Build'), cmds(p.buildCommands, 'No build command found.')),
        h('div', null, h('p', { class: 'bp-small' }, 'Tests'), cmds(p.testCommands, 'No test command found. Tasks here can finish, but only as “not verified”.'))),
      h('section', { class: 'bp-stack', 'aria-label': 'Recent tasks' }, h('h3', { class: 'bp-h3' }, 'Recent tasks'),
        tasks.length ? h('div', { class: 'bp-tasks' }, tasks.map((t) => taskRow(t, { showProject: false }))) : h('p', { class: 'bp-small', style: 'margin:0' }, 'No tasks in this project yet.')),
      h('section', { class: 'bp-card bp-stack', 'aria-label': 'Permissions' }, h('h3', null, 'What Chalk may do here'),
        h('p', { class: 'bp-small', style: 'margin:0' }, 'You can make these stricter. To allow more, change them on your computer.'),
        grantsTable(view, B.ov?.capabilities || [])),
      memory.length ? h('section', { class: 'bp-card bp-stack', 'aria-label': 'What Chalk remembers' }, h('h3', null, 'What Chalk remembers'),
        h('ul', { class: 'bp-list' }, memory.map((m) => { const t = typeof m === 'string' ? m : (m?.text || m?.summary || m?.title || ''); return t ? h('li', null, t) : null; }))) : null);
  }

  async function disconnectProject(p) {
    const ok = await confirmDialog({
      title: `Disconnect “${p.name}”?`,
      body: ['Chalk will stop working in this project and forget its notes. Your files, git history and folders on the computer are not touched.', 'You can connect it again later by searching for projects.'],
      confirmLabel: 'Disconnect', danger: true,
    });
    if (!ok) return;
    try {
      await api(`${BASE}/projects/${enc(p.id)}/disconnect`, { method: 'POST', body: {} });
      toast('Disconnecting…', 'success');
      B.proj = null;
      goHome('projects');
      later(() => loadOverview(), 1500);
    } catch (e) { toast(errText(e), 'error'); }
  }

  // ───────────────────────── task: state + stream ─────────────────────────
  function newTask(id) {
    return {
      id, task: null, loadErr: null, fetching: false, refetchAgain: false, fetchedAt: 0, elapsedBase: null,
      items: [], newItems: [], dirty: new Set(), trimmed: false,
      count: 0, lastSeq: 0, replayed: false, conn: 'connecting',
      pending: [], files: new Map(), activity: null, outcome: null,
      version: 0, busy: new Set(), abort: null, reconnect: null, backoff: 1000,
      safety: null, tick: null, refetchTimer: null,
      dom: null, composer: null, diffKey: '', pinned: true,
    };
  }

  function stopTaskActivity() {
    const T = B.T;
    if (!T) return;
    if (T.abort) { try { T.abort.abort(); } catch { /* already closed */ } }
    T.abort = null;
    for (const k of ['reconnect', 'refetchTimer']) { if (T[k]) clearTimeout(T[k]); T[k] = null; }
    for (const k of ['safety', 'tick']) { if (T[k]) clearInterval(T[k]); T[k] = null; }
    T.conn = 'paused';
  }
  function teardownTask() { stopTaskActivity(); B.T = null; }

  function startTask(T) {
    if (!T) return;
    stopPollingFor(T);
    refreshTask(T);
    if (!T.abort) runStream(T);
    T.safetyN = 0;
    T.safety = setInterval(() => {
      if (document.hidden || isFinal(T.task?.state)) return;
      refreshTask(T);
      T.safetyN += 1;
      if (T.safetyN % 3 === 0) loadOverview({ quiet: true }); // keeps "computer offline" and project links honest
    }, 5000);
    T.tick = setInterval(() => updateElapsed(T), 1000);
  }
  function stopPollingFor(T) {
    for (const k of ['safety', 'tick']) { if (T[k]) clearInterval(T[k]); T[k] = null; }
  }

  async function refreshTask(T) {
    if (T.fetching) { T.refetchAgain = true; return; }
    T.fetching = true;
    const v = T.version;
    try {
      const r = await api(`${BASE}/tasks/${enc(T.id)}`);
      const fresh = r.task || r;
      const justFinished = isFinal(fresh.state) && T.task && !isFinal(T.task.state);
      T.task = fresh; T.loadErr = null; T.fetchedAt = Date.now();
      if (justFinished) loadOverview({ quiet: true }); // the rail dot and project cards should not lag behind
      T.elapsedBase = { secs: Number(fresh.elapsedSecs) || 0, at: Date.now() };
      if (fresh.outcome) T.outcome = fresh.outcome;
      if (T.version === v) T.pending = Array.isArray(fresh.pendingApprovals) ? fresh.pendingApprovals : [];
      else T.refetchAgain = true;
      const list = fresh.outcome?.changedFiles || fresh.changedFiles;
      if (Array.isArray(list)) {
        if (isFinal(fresh.state)) T.files = new Map(list.map((f) => [f.path, f]));
        else list.forEach((f) => { if (!T.files.has(f.path)) T.files.set(f.path, f); });
      }
      if (isFinal(fresh.state)) { stopPollingFor(T); T.conn = T.abort ? T.conn : 'done'; }
    } catch (e) {
      if (!T.task) T.loadErr = e;
      else if (e.status === 403) T.loadErr = e;
    } finally {
      T.fetching = false;
      if (B.T === T && B.visible && B.route.page === 'task') renderTaskParts(T);
      if (T.refetchAgain) { T.refetchAgain = false; scheduleRefetch(T, 400); }
    }
  }
  function scheduleRefetch(T, ms = 350) {
    if (T.refetchTimer) clearTimeout(T.refetchTimer);
    T.refetchTimer = setTimeout(() => { T.refetchTimer = null; refreshTask(T); }, ms);
  }

  async function readNdjson(body, onLine, onChunk) {
    const reader = body.getReader();
    const dec = new TextDecoder();
    let buf = '';
    for (;;) {
      const { value, done } = await reader.read();
      if (value) buf += dec.decode(value, { stream: !done });
      let i;
      while ((i = buf.indexOf('\n')) >= 0) {
        const line = buf.slice(0, i).trim();
        buf = buf.slice(i + 1);
        if (line) onLine(line);
      }
      onChunk();
      if (done) break;
    }
    const rest = buf.trim();
    if (rest) { onLine(rest); onChunk(); }
  }

  async function runStream(T) {
    if (T.abort) return;
    const ctrl = new AbortController();
    T.abort = ctrl;
    setConn(T, T.count ? 'reconnecting' : 'connecting');
    let ok = false;
    try {
      const res = await fetch(`${BASE}/tasks/${enc(T.id)}/events?offset=${T.count}`, { credentials: 'same-origin', cache: 'no-store', signal: ctrl.signal });
      if (!res.ok) {
        const e = new Error(`stream ${res.status}`); e.status = res.status; throw e;
      }
      ok = true;
      T.backoff = 1000;
      setConn(T, T.replayed ? 'live' : 'replaying');
      await readNdjson(res.body, (line) => onStreamLine(T, line), () => flushTimeline(T));
    } catch (e) {
      if (ctrl.signal.aborted) return;
      if (e.status === 401 || e.status === 403 || e.status === 404) { T.abort = null; if (!T.task) T.loadErr = e; refreshTask(T); setConn(T, 'error'); return; }
    }
    if (T.abort === ctrl) T.abort = null;
    if (ctrl.signal.aborted || B.T !== T) return;
    flushTimeline(T);
    await refreshTask(T);
    if (isFinal(T.task?.state)) { setConn(T, 'done'); return; }
    setConn(T, 'reconnecting');
    const wait = ok ? 800 : T.backoff;
    T.backoff = Math.min(8000, T.backoff * 2);
    if (T.reconnect) clearTimeout(T.reconnect);
    T.reconnect = setTimeout(() => { T.reconnect = null; if (B.T === T && B.visible && B.route.page === 'task') runStream(T); }, wait);
  }

  function setConn(T, state) {
    T.conn = state;
    if (T.dom?.conn) renderConn(T);
  }

  function onStreamLine(T, line) {
    let obj;
    try { obj = JSON.parse(line); } catch { T.count += 1; return; }
    if (obj && (obj.type === 'resume' || obj.event?.type === 'resume')) {
      T.replayed = true;
      if (!isFinal(T.task?.state)) setConn(T, 'live');
      T.pinned = true;
      return;
    }
    T.count += 1;
    applyEvent(T, obj);
  }

  // ───────────────────────── task: events → state + timeline ─────────────────────────
  const ENGINE_NOTE = new Set(['engine', 'system']);

  function addItem(T, it) {
    T.items.push(it);
    T.newItems.push(it);
    if (T.items.length > 1600) {
      T.items.splice(0, 400);
      T.trimmed = true;
      T.rebuild = true;
    }
    return it;
  }

  function applyEvent(T, env) {
    const ev = env?.event;
    if (!ev) return;
    const seq = Number(env.seq) || 0;
    if (seq > 0) { if (seq <= T.lastSeq) return; T.lastSeq = seq; }
    if (ev.taskId && ev.taskId !== T.id) return;
    const at = env.at || Math.floor(Date.now() / 1000);
    T.version += 1;
    switch (ev.type) {
      case 'task_accepted':
        addItem(T, { kind: 'accepted', at, ev });
        break;
      case 'task_state': {
        if (T.task) { T.task.state = ev.state; T.task.stateLabel = undefined; }
        addItem(T, { kind: 'state', at, state: ev.state, message: ev.message });
        T.dirty.add('header'); T.dirty.add('now');
        scheduleRefetch(T);
        break;
      }
      case 'activity': {
        T.activity = { label: ev.label, tool: ev.tool, detail: ev.detail, at };
        const last = T.items[T.items.length - 1];
        if (!(last && last.kind === 'activity' && last.label === ev.label && last.tool === ev.tool)) addItem(T, { kind: 'activity', at, label: ev.label, tool: ev.tool, detail: ev.detail });
        T.dirty.add('now');
        break;
      }
      case 'log': {
        const text = String(ev.text ?? '');
        if (!text) break;
        if (ENGINE_NOTE.has(ev.stream)) { addItem(T, { kind: 'say', at, stream: ev.stream, text }); break; }
        const last = T.items[T.items.length - 1];
        if (last && last.kind === 'out' && last.stream === ev.stream) {
          last.text = (last.text + '\n' + text).slice(-24000); last.lines += text.split('\n').length; T.dirty.add(last);
        } else addItem(T, { kind: 'out', at, stream: ev.stream, text: text.slice(-24000), lines: text.split('\n').length });
        break;
      }
      case 'file_changed':
        if (ev.change?.path) {
          T.files.set(ev.change.path, ev.change);
          addItem(T, { kind: 'file', at, change: ev.change });
          T.dirty.add('files');
          scheduleRefetch(T, 800);
        }
        break;
      case 'approval_requested':
        if (ev.approval && !T.pending.some((a) => a.id === ev.approval.id)) T.pending.push(ev.approval);
        addItem(T, { kind: 'approval', at, approval: ev.approval, resolution: null });
        if (T.task && T.task.state !== 'paused') { T.task.state = 'waiting_approval'; T.task.stateLabel = undefined; }
        T.dirty.add('header'); T.dirty.add('approvals');
        scheduleRefetch(T);
        break;
      case 'approval_resolved': {
        T.pending = T.pending.filter((a) => a.id !== ev.approvalId);
        const it = T.items.find((x) => x.kind === 'approval' && x.approval?.id === ev.approvalId);
        if (it) { it.resolution = ev.decision; T.dirty.add(it); } else addItem(T, { kind: 'approval', at, approval: { id: ev.approvalId, title: 'An approval' }, resolution: ev.decision });
        if (T.task && !T.pending.length && (T.task.state === 'waiting_approval' || T.task.state === 'paused')) { T.task.state = 'running'; T.task.stateLabel = undefined; }
        T.dirty.add('header'); T.dirty.add('approvals');
        scheduleRefetch(T);
        break;
      }
      case 'progress':
        T.elapsedBase = { secs: Number(ev.elapsedSecs) || 0, at: Date.now() };
        if (T.task) T.task.commandsRun = ev.commandsRun;
        T.dirty.add('header');
        break;
      case 'finished':
        if (ev.outcome) { T.outcome = ev.outcome; if (T.task) { T.task.state = ev.outcome.state; T.task.stateLabel = undefined; T.task.outcome = ev.outcome; } }
        addItem(T, { kind: 'finished', at, outcome: ev.outcome });
        T.dirty.add('all');
        scheduleRefetch(T, 150);
        break;
      case 'notice':
        addItem(T, { kind: 'notice', at, text: ev.text });
        break;
      default:
        break;
    }
  }

  // ───────────────────────── task page ─────────────────────────
  function renderTaskPage(host) {
    const T = B.T;
    if (!T) { goHome(); return; }
    const back = btn(B.route.back?.page === 'project' ? 'Project' : 'Build', { cls: 'ghost small bp-back', icon: 'back', onclick: goBack });
    T.dom = {
      head: h('section', { class: 'bp-card bp-task-head', 'aria-label': 'Task' }),
      now: h('div', { role: 'status', 'aria-live': 'polite' }),
      notes: h('div', { class: 'bp-stack' }),
      approvals: h('div', { class: 'bp-approvals', 'aria-live': 'polite' }),
      outcome: h('div'),
      files: h('section', { 'aria-label': 'Changed files' }),
      diff: h('section', { 'aria-label': 'Changes' }),
      conn: h('span', { class: 'bp-conn' }),
      timeline: h('ol', { class: 'bp-tl' }),
      scroll: null,
      cont: h('div'),
    };
    T.dom.scroll = h('div', { class: 'bp-tl-scroll', tabindex: '0', role: 'region', 'aria-label': 'Activity log' }, T.dom.timeline);
    T.dom.scroll.addEventListener('scroll', () => { const s = T.dom.scroll; T.pinned = s.scrollHeight - s.scrollTop - s.clientHeight < 48; });
    T.diffKey = '';
    T.rebuild = true;
    T.dom.activity = h('section', { 'aria-label': 'Activity' }, h('div', { class: 'bp-sec-title' }, h('h3', { class: 'bp-h3' }, 'What happened'), T.dom.conn), T.dom.scroll);
    host.replaceChildren(back, T.dom.head, T.dom.now, T.dom.notes, T.dom.approvals, T.dom.outcome, T.dom.files, T.dom.diff, T.dom.activity, T.dom.cont);
    renderTaskParts(T);
    flushTimeline(T);
  }

  function refreshTaskLinks() { const T = B.T; if (T?.dom) renderHeader(T); }

  function renderTaskParts(T) {
    if (!T.dom) return;
    if (T.loadErr && !T.task) { renderTaskError(T); return; }
    if (T.dom.activity) T.dom.activity.hidden = false;
    renderHeader(T);
    renderNow(T);
    renderNotes(T);
    renderApprovals(T);
    renderOutcome(T);
    renderFiles(T);
    renderDiff(T);
    renderContinue(T);
    renderConn(T);
    flushTimeline(T);
  }

  function renderTaskError(T) {
    const e = T.loadErr;
    const pro = e.status === 403;
    T.dom.head.replaceChildren(
      h('h3', null, pro ? 'Build Pro isn’t available on your account' : e.status === 404 ? 'That task isn’t available' : 'Couldn’t load this task'),
      h('p', { class: 'bp-lede' }, pro ? (e.body?.error || INVITE) : e.status === 404 ? 'It may belong to a different account, or it may have been removed.' : errText(e)),
      h('div', { class: 'bp-actions left' }, btn('Back to Build', { onclick: goBack }), pro ? null : btn('Try again', { icon: 'refresh', onclick: () => { T.loadErr = null; renderTaskPage($('bp-content')); refreshTask(T); } })));
    for (const k of ['now', 'notes', 'approvals', 'outcome', 'files', 'diff', 'cont']) T.dom[k]?.replaceChildren();
    T.dom.activity.hidden = true;
  }

  function elapsedNow(T) {
    const b = T.elapsedBase;
    if (!b) return 0;
    return b.secs + (isFinal(T.task?.state) ? 0 : (Date.now() - b.at) / 1000);
  }
  function updateElapsed(T) {
    const el = T.dom?.head?.querySelector('[data-elapsed]');
    if (el) el.textContent = fmtDur(elapsedNow(T));
  }

  function renderHeader(T) {
    const t = T.task;
    const host = T.dom.head;
    if (!t) { host.replaceChildren(h('div', { class: 'skeleton skeleton-line wide', 'aria-busy': 'true' }), h('div', { class: 'skeleton skeleton-line medium' })); return; }
    const live = !isFinal(t.state);
    const p = projectById(t.projectId);
    const long = String(t.instruction || '').length > 280 || String(t.instruction || '').split('\n').length > 6;
    const instr = h('p', { class: `bp-instruction${long ? ' clamp' : ''}` }, t.instruction || '');
    const meta = h('div', { class: 'bp-meta' },
      h('span', null, ic('laptop', 13), t.deviceName || 'Computer'),
      h('span', null, ic('folder', 13), t.projectId ? h('button', { type: 'button', class: 'bp-link', style: 'font-size:12.5px;font-weight:500;color:var(--ink-soft)', onclick: () => openProject(t.projectId) }, t.projectName || 'Project') : (t.projectName || 'Project')),
      (t.branch || T.outcome?.branch) ? h('span', null, ic('branch', 13), t.branch || T.outcome.branch, t.headBefore ? ` · ${short(t.headBefore)}${t.headAfter && t.headAfter !== t.headBefore ? ` → ${short(t.headAfter)}` : ''}` : '') : null,
      h('span', null, t.kind === 'inspect' ? 'Inspect only' : 'Can change files'),
      h('span', null, ic('clock', 13), h('span', { 'data-elapsed': '' }, fmtDur(elapsedNow(T)))),
      Number(t.commandsRun) ? h('span', null, plural(Number(t.commandsRun), 'command', 'commands')) : null,
      t.parentTaskId ? h('button', { type: 'button', class: 'bp-link', style: 'font-size:12.5px;font-weight:500;color:var(--mint)', onclick: () => openTask(t.parentTaskId) }, 'Follow-up to an earlier task') : null);
    const actions = h('div', { class: 'bp-row' });
    if (live) {
      actions.append(btn(t.state === 'cancelling' ? 'Stopping…' : 'Stop task', { cls: 'danger small', icon: 'stop', disabled: t.state === 'cancelling', onclick: () => cancelTask(T) }));
    }
    actions.append(btn('Talk about this in chat', { cls: 'small', icon: 'chat', onclick: () => talkAboutTask(t) }));
    fill(host,
      h('div', { class: 'bp-spread' }, h('div', { class: 'bp-row' }, stateChip(t), p && p.online === false && live ? h('span', { class: 'bp-chip bp-tone-sun' }, 'Computer offline') : null), actions),
      instr,
      long ? h('button', { type: 'button', class: 'bp-link', style: 'font-size:12.5px;color:var(--mint)', onclick: (e) => { const c = instr.classList.toggle('clamp'); e.currentTarget.textContent = c ? 'Show the full request' : 'Show less'; } }, 'Show the full request') : null,
      meta);
  }

  function nowText(T) {
    const t = T.task;
    if (!t) return null;
    const act = T.activity?.label || t.activity?.label;
    const tool = T.activity?.tool || t.activity?.tool;
    switch (t.state) {
      case 'queued': return { text: t.offlineNote || 'Waiting for your computer to pick this up. It starts by itself when the agent is ready.', tone: 'sun' };
      case 'preflight': return { text: 'Checking the repository before touching anything…', tone: 'mint' };
      case 'running': return { text: act ? `${act}${tool ? ` · ${tool}` : ''}` : 'Working…', tone: 'mint' };
      case 'waiting_approval': return { text: 'Waiting for your OK on the card below. Nothing else happens until you answer.', tone: 'sun' };
      case 'paused': return { text: 'Paused. The repository changed underneath the task, so Chalk stopped to let you decide.', tone: 'sun' };
      case 'cancelling': return { text: 'Stopping…', tone: 'muted' };
      default: return null;
    }
  }

  function renderNow(T) {
    const n = nowText(T);
    if (!n) { T.dom.now.replaceChildren(); T.dom.now.className = ''; return; }
    T.dom.now.className = 'bp-now';
    T.dom.now.replaceChildren(h('i', { class: `bp-pulse${n.tone === 'sun' ? ' sun' : ''}`, 'aria-hidden': 'true' }), h('span', { class: 'txt' }, h('b', null, 'Right now: '), n.text));
  }

  function renderNotes(T) {
    const t = T.task;
    const kids = [];
    if (t?.offlineNote && t.state !== 'queued') kids.push(h('div', { class: 'bp-note warn' }, t.offlineNote));
    if (t?.state === 'paused' && !T.pending.length) {
      kids.push(h('div', { class: 'bp-note warn' }, h('b', null, 'The repository changed underneath this task. '), 'Chalk stopped and has not overwritten anything. It will wait here for you.'));
    }
    T.dom.notes.replaceChildren(...kids);
  }

  // ── approvals ──
  function allowAlways(a) {
    if (typeof a.canAlwaysAllow === 'boolean') return a.canAlwaysAllow;
    return !!a.capability && ALWAYS_OK_KINDS.has(a.kind);
  }

  function renderApprovals(T) {
    // A finished task cannot be waiting on anyone, whatever a stale response says.
    const list = isFinal(T.task?.state) ? [] : T.pending;
    T.dom.approvals.replaceChildren(...list.map((a) => approvalCard(T, a)));
  }

  function approvalCard(T, a) {
    const meta = APPROVAL[a.kind] || APPROVAL.other;
    const busy = T.busy.has(a.id);
    const card = h('article', { class: `bp-approval kind-${a.kind || 'other'} bp-tone-${meta.tone}`, 'aria-label': `Approval needed: ${a.title}` });
    card.append(
      h('div', { class: 'bp-row' }, h('span', { class: `bp-chip bp-tone-${meta.tone}` }, ic(meta.icon, 12), meta.label), a.capability ? h('span', { class: 'bp-small', style: 'margin:0' }, (B.ov?.capabilities || []).find((c) => c.id === a.capability)?.label || '') : null),
      h('h3', null, a.title || 'Chalk needs your OK'));
    if (a.detail) card.append(h('p', null, a.detail));
    if (meta.warn) card.append(h('p', { class: 'bp-small', style: 'margin:0;color:var(--coral)' }, meta.warn));
    if (a.kind === 'external_change') card.append(h('div', { class: 'bp-note' }, h('b', null, 'Nothing was overwritten. '), 'Something in the repository changed while this task was running, such as a branch switch or edits to files it was using. Approve to continue from the repository as it is now. Deny to stop the task.'));
    if (a.command) card.append(h('pre', { class: 'bp-code', tabindex: '0', 'aria-label': 'Exact command' }, a.command));
    if ((a.paths || []).length) card.append(h('ul', { class: 'bp-paths', 'aria-label': 'Files involved' }, a.paths.map((p) => h('li', null, h('code', null, p)))));
    const acts = h('div', { class: 'bp-actions' });
    acts.append(btn('Approve', { cls: 'primary', disabled: busy, onclick: () => decide(T, a, 'approve') }));
    if (allowAlways(a)) acts.append(btn('Always allow in this project', { disabled: busy, onclick: () => decide(T, a, 'approve_always') }));
    acts.append(btn(a.kind === 'external_change' ? 'Deny and stop' : 'Deny', { cls: 'danger', disabled: busy, onclick: () => decide(T, a, 'deny') }));
    card.append(acts);
    return card;
  }

  async function decide(T, a, decision) {
    T.busy.add(a.id);
    renderApprovals(T);
    try {
      const r = await api(`${BASE}/tasks/${enc(T.id)}/approvals/${enc(a.id)}`, { method: 'POST', body: { decision } });
      T.version += 1;
      if (r?.task) { T.task = r.task; T.pending = r.task.pendingApprovals || []; }
      else T.pending = T.pending.filter((x) => x.id !== a.id);
      toast(decision === 'deny' ? 'Denied.' : decision === 'approve_always' ? 'Approved, and Chalk won’t ask again for this in the project.' : 'Approved.', 'success', 2200);
    } catch (e) {
      toast(errText(e), 'error');
    } finally {
      T.busy.delete(a.id);
      if (B.T === T) renderTaskParts(T);
      scheduleRefetch(T, 300);
    }
  }

  async function cancelTask(T) {
    const ok = await confirmDialog({
      title: 'Stop this task?',
      body: ['Chalk stops as soon as it safely can. Changes made so far stay on your computer — nothing is reset, deleted or undone.'],
      confirmLabel: 'Stop task', danger: true, cancelLabel: 'Keep going',
    });
    if (!ok) return;
    try {
      const r = await api(`${BASE}/tasks/${enc(T.id)}/cancel`, { method: 'POST', body: {} });
      if (r?.task) { T.task = r.task; T.version += 1; }
      if (B.T === T) renderTaskParts(T);
      scheduleRefetch(T, 400);
    } catch (e) { toast(errText(e), 'error'); }
  }

  function talkAboutTask(t) {
    const what = clip(oneLine(t.instruction), 140);
    const prompt = `Tell me about my Build Pro task "${what}"${t.projectName ? ` on ${t.projectName}` : ''} (task id ${t.id}). It is currently: ${stateLabel(t)}. Check its status, explain in plain words what happened, and tell me what to do next.`;
    if (shell().askChalk) shell().askChalk(prompt);
  }

  // ── changed files ──
  function filesFor(T) {
    return [...T.files.values()];
  }

  function renderFiles(T) {
    const t = T.task;
    const list = filesFor(T);
    const host = T.dom.files;
    const finalState = isFinal(t?.state);
    if (!list.length) {
      host.replaceChildren(...(finalState && t?.kind !== 'inspect' && t?.state !== 'rejected' ? [h('div', { class: 'bp-sec-title' }, h('h3', { class: 'bp-h3' }, 'Changed files')), h('p', { class: 'bp-small', style: 'margin:0' }, 'No files were changed.')] : []));
      return;
    }
    const adds = list.reduce((n, f) => n + (f.additions || 0), 0);
    const dels = list.reduce((n, f) => n + (f.deletions || 0), 0);
    const hasDiff = !!T.outcome?.diff?.patch;
    host.replaceChildren(
      h('div', { class: 'bp-sec-title' }, h('h3', { class: 'bp-h3' }, `Changed files · ${list.length}`), h('span', { class: 'bp-meta' }, h('span', { class: 'bp-add' }, `+${adds}`), h('span', { class: 'bp-del' }, `−${dels}`))),
      h('ul', { class: 'bp-files' }, list.map((f) => {
        const k = CHANGE[f.kind] || ['?', 'muted', 'Changed'];
        const path = hasDiff && !f.redacted
          ? h('button', { type: 'button', class: 'bp-file-path', onclick: () => jumpToDiff(T, f.path), title: 'Jump to the changes' }, f.path)
          : h('span', { class: 'bp-file-path' }, f.path);
        return h('li', { class: 'bp-file' },
          h('span', { class: `bp-file-kind bp-tone-${k[1]}`, title: k[2], 'aria-label': k[2] }, k[0]),
          path,
          f.redacted ? h('span', { class: 'bp-chip bp-tone-muted', title: 'This looks like a file that may hold secrets, such as .env. Its contents stay on your computer and are never shown here.' }, ic('shield', 12), 'content hidden')
            : h('span', { class: 'bp-meta' }, h('span', { class: 'bp-add' }, `+${f.additions || 0}`), h('span', { class: 'bp-del' }, `−${f.deletions || 0}`)),
          f.hadPriorChanges ? h('span', { class: 'bp-chip bp-tone-lilac', title: 'You already had uncommitted edits in this file when the task began. Chalk built on top of them instead of replacing them.' }, 'already had your uncommitted changes') : null);
      })));
  }

  // ── diff viewer ──
  function parsePatch(patch) {
    const files = [];
    let f = null; let hunk = null; let o = 0; let n = 0;
    const strip = (p) => String(p || '').replace(/^"?[ab]\//, '').replace(/"$/, '');
    const lines = String(patch || '').split('\n');
    for (let i = 0; i < lines.length; i += 1) {
      const line = lines[i];
      if (line.startsWith('diff --git ')) {
        const m = line.match(/^diff --git a\/(.*) b\/(.*)$/);
        f = { path: m ? m[2] : strip(line.slice(11)), oldPath: m ? m[1] : '', hunks: [], adds: 0, dels: 0, binary: false, status: 'modified' };
        files.push(f); hunk = null;
        continue;
      }
      if (!f) {
        if (line.startsWith('--- ') || line.startsWith('+++ ')) { f = { path: strip(line.slice(4)), oldPath: '', hunks: [], adds: 0, dels: 0, binary: false, status: 'modified' }; files.push(f); } else continue;
      }
      if (line.startsWith('@@')) {
        const m = line.match(/^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@(.*)$/);
        hunk = { header: line, rows: [] };
        o = m ? Number(m[1]) : 0; n = m ? Number(m[2]) : 0;
        f.hunks.push(hunk);
        continue;
      }
      if (!hunk) {
        if (line.startsWith('new file mode')) f.status = 'added';
        else if (line.startsWith('deleted file mode')) f.status = 'deleted';
        else if (line.startsWith('rename from ')) { f.oldPath = line.slice(12); f.status = 'renamed'; } else if (line.startsWith('rename to ')) f.path = line.slice(10);
        else if (line.startsWith('Binary files') || line.startsWith('GIT binary patch')) f.binary = true;
        else if (line.startsWith('+++ ') && !line.includes('/dev/null')) f.path = strip(line.slice(4));
        else if (line.startsWith('--- ') && f.status === 'deleted') f.path = strip(line.slice(4));
        continue;
      }
      const c = line[0];
      if (c === '+') { hunk.rows.push({ t: 'add', n, text: line.slice(1) }); n += 1; f.adds += 1; }
      else if (c === '-') { hunk.rows.push({ t: 'del', o, text: line.slice(1) }); o += 1; f.dels += 1; }
      else if (c === '\\') hunk.rows.push({ t: 'nl', text: line.slice(1).trim() });
      else if (c === ' ') { hunk.rows.push({ t: 'ctx', o, n, text: line.slice(1) }); o += 1; n += 1; }
      else if (line === '' && i < lines.length - 1) { hunk.rows.push({ t: 'ctx', o, n, text: '' }); o += 1; n += 1; }
    }
    return files;
  }

  const LINE_CAP = 700;
  function diffTable(file, upTo) {
    const tbody = h('tbody');
    let count = 0;
    let hidden = 0;
    for (const hunk of file.hunks) {
      tbody.append(h('tr', { class: 'hunk' }, h('td', { colspan: '4' }, hunk.header)));
      for (const r of hunk.rows) {
        if (count >= upTo) { hidden += 1; continue; }
        count += 1;
        if (r.t === 'nl') { tbody.append(h('tr', { class: 'nl' }, h('td', { class: 'ln' }), h('td', { class: 'ln' }), h('td', { class: 'sign' }), h('td', { class: 'code' }, r.text))); continue; }
        tbody.append(h('tr', { class: r.t },
          h('td', { class: 'ln' }, r.t === 'add' ? '' : r.o),
          h('td', { class: 'ln' }, r.t === 'del' ? '' : r.n),
          h('td', { class: 'sign', 'aria-hidden': 'true' }, r.t === 'add' ? '+' : r.t === 'del' ? '−' : ''),
          h('td', { class: 'code' }, r.text === '' ? ' ' : r.text)));
      }
    }
    return { table: h('table', { class: 'bp-diff' }, tbody), hidden };
  }

  function fillDiffBody(file, body) {
    let shown = LINE_CAP;
    const paint = () => {
      const { table, hidden } = diffTable(file, shown);
      const kids = [h('div', { class: 'bp-diff-scroll' }, table)];
      if (hidden > 0) kids.push(h('div', { class: 'bp-diff-more' }, btn(`Show ${hidden} more lines`, { cls: 'small', onclick: () => { shown += 1500; paint(); } })));
      body.replaceChildren(...kids);
    };
    if (file.binary) body.replaceChildren(h('p', { class: 'bp-diff-note' }, 'This is a binary file, so there’s no text to show.'));
    else if (!file.hunks.length) body.replaceChildren(h('p', { class: 'bp-diff-note' }, file.status === 'renamed' ? 'Renamed without other changes.' : 'No line changes to show.'));
    else paint();
  }

  function renderDiff(T) {
    const d = T.outcome?.diff;
    const host = T.dom.diff;
    const patch = d?.patch || '';
    const key = `${patch.length}:${(d?.omittedPaths || []).join('|')}:${d?.truncated ? 1 : 0}`;
    if (T.diffKey === key) return;
    T.diffKey = key;
    if (!d || (!patch && !(d.omittedPaths || []).length)) { host.replaceChildren(); return; }
    const files = parsePatch(patch);
    const kids = [h('div', { class: 'bp-sec-title' }, h('h3', { class: 'bp-h3' }, 'Changes'), files.length > 1 ? h('span', { class: 'bp-small', style: 'margin:0' }, 'Tap a file to open it') : null)];
    if (d.truncated) kids.push(h('div', { class: 'bp-note warn', style: 'margin-bottom:10px' }, h('b', null, 'This diff was shortened because it was large. '), 'The files below are only part of what changed. The complete changes are in your repository.'));
    if ((d.omittedPaths || []).length) kids.push(h('div', { class: 'bp-note', style: 'margin-bottom:10px' }, h('b', null, 'Not shown: '), d.omittedPaths.join(', '), '. They were left out because they are sensitive or too large.'));
    const totalRows = files.reduce((n, f) => n + f.hunks.reduce((m, hk) => m + hk.rows.length, 0), 0);
    files.forEach((f, i) => {
      const body = h('div');
      const det = h('details', { class: 'bp-diff-file', 'data-path': f.path },
        h('summary', null, h('span', { class: 'bp-file-path' }, f.path), f.status !== 'modified' ? h('span', { class: 'bp-chip bp-tone-muted' }, f.status === 'added' ? 'New file' : f.status === 'deleted' ? 'Deleted' : 'Renamed') : null, h('span', { class: 'bp-meta' }, h('span', { class: 'bp-add' }, `+${f.adds}`), h('span', { class: 'bp-del' }, `−${f.dels}`))),
        body);
      let filled = false;
      const fill = () => { if (!filled) { filled = true; fillDiffBody(f, body); } };
      det.addEventListener('toggle', () => { if (det.open) fill(); });
      if (i === 0 && (files.length <= 3 || totalRows < 300)) { det.open = true; fill(); }
      kids.push(det);
    });
    if (!files.length && patch) kids.push(h('p', { class: 'bp-small' }, 'The changes couldn’t be displayed.'));
    host.replaceChildren(...kids);
  }

  function jumpToDiff(T, path) {
    const det = [...T.dom.diff.querySelectorAll('details.bp-diff-file')].find((x) => x.getAttribute('data-path') === path);
    if (!det) return;
    det.open = true;
    det.scrollIntoView({ behavior: window.matchMedia?.('(prefers-reduced-motion: reduce)').matches ? 'auto' : 'smooth', block: 'start' });
  }

  // ── outcome ──
  const CHECK = { passed: ['Passed', 'mint', 'check'], failed: ['Failed', 'coral', 'x'], not_available: ['Nothing to run', 'muted', 'info'], not_run: ['Not run', 'muted', 'info'] };

  function checkRow(label, c) {
    if (!c) return null;
    const m = CHECK[c.status] || ['Unknown', 'muted', 'info'];
    const detail = c.status === 'not_available' ? `Chalk couldn’t find a ${label.toLowerCase()} command for this project.` : c.status === 'not_run' ? `Chalk didn’t run the ${label.toLowerCase()}.` : null;
    const row = h('div', { class: 'bp-check-row' },
      h('span', { class: `bp-${m[1] === 'mint' ? 'ok' : m[1] === 'coral' ? 'bad' : 'muted'}` }, ic(m[2], 16)),
      h('div', null, h('strong', null, label), c.command ? h('code', null, c.command) : null, detail ? h('span', { class: 'bp-small', style: 'margin:0' }, detail) : null,
        c.outputTail ? h('details', { open: c.status === 'failed' }, h('summary', { class: 'bp-small' }, 'Last lines of output'), h('pre', null, c.outputTail)) : null),
      h('span', { class: `bp-chip bp-tone-${m[1]}` }, m[0]));
    return row;
  }

  function renderOutcome(T) {
    const t = T.task;
    const host = T.dom.outcome;
    if (!t || !isFinal(t.state)) { host.replaceChildren(); return; }
    const o = T.outcome || t.outcome || null;
    const state = o?.state || t.state;
    const v = o?.verification || null;
    const meta = STATE[state] || { tone: 'muted', label: stateLabel(t) };
    const FRAMES = {
      succeeded: ['check', 'Succeeded — verified', 'Chalk finished, and the checks that could be run on your computer passed.'],
      completed_unverified: ['alert', 'Completed — not verified', 'Chalk finished, but nothing could confirm the result: there was no build or test to run, or none could be run. Please review the changes yourself before you rely on them.'],
      failed: ['x', 'Failed', 'Something went wrong. The details are below.'],
      interrupted: ['pause', 'Interrupted', 'Your computer or the connection went away before this finished. Everything done so far is preserved on your computer, and nothing was reset or undone.'],
      cancelled: ['stop', 'Cancelled', 'You stopped this task. Changes made before you stopped were kept. Nothing was reset or undone.'],
      rejected: ['shield', 'Rejected', 'Chalk refused to start this task, so nothing was changed.'],
    };
    let [icon, title, blurb] = FRAMES[state] || ['info', stateLabel(t), ''];
    const passed = [v?.build, v?.tests].some((c) => c?.status === 'passed');
    if (state === 'succeeded' && t.kind === 'inspect') {
      title = 'Inspection finished';
      blurb = 'Chalk read the project and wrote nothing. There was nothing to build or test.';
    } else if (state === 'succeeded' && v && !passed) {
      // Never say "checks passed" unless one did.
      blurb = 'Chalk reports it finished, but no build or test result is attached to confirm it. Review the changes yourself before you rely on them.';
    }
    const kids = [h('div', { class: 'bp-outcome-top' }, h('span', { class: 'bp-outcome-ic' }, ic(icon, 18)), h('div', null, h('h3', null, title), blurb ? h('p', null, blurb) : null))];
    if (o?.summary) kids.push(h('div', null, h('p', { class: 'bp-small', style: 'margin:0 0 4px' }, 'What Chalk says it did'), h('p', { class: 'bp-prose' }, o.summary)));
    if (o?.error) kids.push(h('div', { class: 'bp-note bad', role: 'alert' }, h('b', null, state === 'rejected' ? 'Why: ' : 'Error: '), o.error));
    if (v) {
      const rows = [checkRow('Build', v.build), checkRow('Tests', v.tests)].filter(Boolean);
      if ((state === 'succeeded' || state === 'completed_unverified' || state === 'failed') && t.kind !== 'inspect') {
        if (rows.length) kids.push(h('div', null, h('p', { class: 'bp-small', style: 'margin:0 0 6px' }, 'What Chalk checked on your computer'), h('div', { class: 'bp-checks' }, rows)));
      }
      if (v.engineExitOk === false && state !== 'succeeded') kids.push(h('p', { class: 'bp-small', style: 'margin:0' }, 'The coding engine ended with an error.'));
      if ((v.notes || []).length) kids.push(h('ul', { class: 'bp-list' }, v.notes.map((n) => h('li', null, n))));
      const ext = v.externalChanges || []; const und = v.undeclaredChanges || [];
      if (ext.length) kids.push(h('div', { class: 'bp-note warn' }, h('b', null, 'Something changed outside this task: '), ext.join(', '), '. These changed while the task ran but not because of it, so review them before committing.'));
      if (und.length) kids.push(h('div', { class: 'bp-note warn' }, h('b', null, 'Also changed beyond the files you listed: '), und.join(', '), '.'));
    }
    const stats = [];
    const dur = o?.durationSecs ?? t.elapsedSecs;
    if (dur !== undefined && dur !== null) stats.push(['Took', fmtDur(dur)]);
    const cmds = o?.commandsRun ?? t.commandsRun;
    if (cmds !== undefined && cmds !== null) stats.push(['Commands run', String(cmds)]);
    const branch = o?.branch || t.branch;
    if (branch) stats.push(['Branch', branch]);
    const hb = o?.headBefore || t.headBefore; const ha = o?.headAfter || t.headAfter;
    if (hb) stats.push(['Commit', ha && ha !== hb ? `${short(hb)} → ${short(ha)}` : `${short(hb)} (unchanged)`]);
    if (stats.length) kids.push(h('div', { class: 'bp-stats' }, stats.map(([k, val]) => h('span', null, `${k}: `, h('b', null, val)))));
    host.replaceChildren(h('section', { class: `bp-card bp-outcome bp-tone-${meta.tone}`, 'aria-label': 'Outcome' }, kids));
  }

  function renderContinue(T) {
    const t = T.task;
    const host = T.dom.cont;
    if (!t || !isFinal(t.state)) { host.replaceChildren(); return; }
    const p = projectById(t.projectId);
    if (!p) { host.replaceChildren(h('p', { class: 'bp-small' }, 'This project isn’t connected any more, so you can’t continue from here.')); return; }
    if (!T.composer) {
      T.composer = buildComposer({ project: p, parentTaskId: t.id, compact: true, submitLabel: 'Continue', placeholder: 'Tell Chalk what to do next — it will pick up from this task.', onCreated: (nt) => { T.composer = null; openTask(nt.id, { back: B.route.back }); } });
    }
    if (host.firstChild) return;
    host.replaceChildren(h('section', { class: 'bp-card bp-stack', 'aria-label': 'Continue' }, h('h3', null, 'Keep going'), h('p', { class: 'bp-small', style: 'margin:0' }, 'Start a follow-up task in the same project. It remembers this one.'), T.composer.el));
  }

  // ── timeline ──
  const STREAM_LABEL = { stdout: 'Command output', stderr: 'Warnings and errors' };

  function tlBody(T, it) {
    switch (it.kind) {
      case 'accepted': {
        const e = it.ev;
        return [h('b', null, 'Checked your repository first. '), `On ${e.branch ? `branch ${e.branch}` : 'no branch'}${e.head ? ` at ${short(e.head)}` : ''} with ${plural(e.dirtyFiles || 0, 'uncommitted file', 'uncommitted files')}. Nothing is reset, stashed or cleaned.`];
      }
      case 'state': return [h('b', null, (STATE[it.state]?.label || it.state)), it.message ? ` — ${it.message}` : ''];
      case 'activity': return [h('span', null, it.label, it.tool ? h('span', { class: 'bp-chip bp-tone-muted', style: 'margin-left:8px' }, it.tool) : null), it.detail ? h('span', { class: 'bp-small', style: 'margin:0' }, clip(it.detail, 300)) : null];
      case 'file': {
        const f = it.change; const k = CHANGE[f.kind] || ['?', 'muted', 'Changed'];
        return [`${k[2]} `, h('code', null, f.path), f.redacted ? ' (content hidden)' : h('span', { class: 'bp-meta', style: 'display:inline-flex;margin-left:8px' }, h('span', { class: 'bp-add' }, `+${f.additions || 0}`), h('span', { class: 'bp-del' }, `−${f.deletions || 0}`))];
      }
      case 'approval': return approvalLine(it);
      case 'finished': return [h('b', null, STATE[it.outcome?.state]?.label || 'Finished')];
      case 'notice': return [it.text];
      case 'say': {
        const p = h('p', { class: 'bp-tl-say', title: 'Click to expand', onclick: () => p.classList.toggle('open') }, it.text);
        return [p];
      }
      case 'out': {
        const pre = h('pre', { class: it.stream === 'stderr' ? 'err' : '' }, it.text);
        it.pre = pre;
        it.sum = h('summary', null, `${STREAM_LABEL[it.stream] || 'Output'} · ${plural(it.lines, 'line', 'lines')}`);
        return [h('details', null, it.sum, pre)];
      }
      default: return [''];
    }
  }

  function approvalLine(it) {
    const r = it.resolution;
    const word = r === 'approve' ? 'You approved' : r === 'approve_always' ? 'You approved, and chose always allow for' : r === 'deny' ? 'You denied' : 'Asked for your OK:';
    return [h('b', null, word), ' ', it.approval?.title || ''];
  }

  function tlEl(T, it) {
    const tone = it.kind === 'state' && ['failed', 'interrupted', 'rejected'].includes(it.state) ? ' bp-tone-coral' : '';
    const li = h('li', { class: `bp-tl-item k-${it.kind}${tone}` }, h('span', { class: 'bp-tl-dot', 'aria-hidden': 'true' }), h('div', { class: 'bp-tl-main' }, tlBody(T, it)), h('time', { class: 'bp-tl-time' }, clock(it.at)));
    it.el = li;
    return li;
  }

  function flushTimeline(T) {
    const d = T.dom;
    if (!d) return;
    if (T.rebuild) {
      T.rebuild = false;
      const frag = document.createDocumentFragment();
      if (T.trimmed) frag.append(h('li', { class: 'bp-tl-item' }, h('span', { class: 'bp-tl-dot' }), h('div', { class: 'bp-tl-main bp-small' }, 'Older steps are hidden to keep this page fast.')));
      T.items.forEach((it) => frag.append(tlEl(T, it)));
      d.timeline.replaceChildren(frag);
      T.newItems = [];
    } else if (T.newItems.length) {
      const frag = document.createDocumentFragment();
      T.newItems.forEach((it) => frag.append(tlEl(T, it)));
      d.timeline.append(frag);
      T.newItems = [];
    }
    if (!T.items.length && !d.timeline.children.length) {
      d.timeline.replaceChildren(h('li', { class: 'bp-tl-item' }, h('span', { class: 'bp-tl-dot' }), h('div', { class: 'bp-tl-main bp-small' }, T.replayed || isFinal(T.task?.state) ? 'No steps were recorded for this task.' : 'Waiting for the first update from your computer…')));
    } else if (T.items.length && d.timeline.firstElementChild?.querySelector('.bp-small') && !T.trimmed && d.timeline.children.length === T.items.length + 1) {
      d.timeline.firstElementChild.remove();
    }
    for (const x of [...T.dirty]) {
      if (typeof x === 'string') continue;
      if (x.kind === 'out' && x.pre) { x.pre.textContent = x.text; if (x.sum) x.sum.textContent = `${STREAM_LABEL[x.stream] || 'Output'} · ${plural(x.lines, 'line', 'lines')}`; }
      if (x.kind === 'approval' && x.el) x.el.querySelector('.bp-tl-main').replaceChildren(...[].concat(approvalLine(x)));
    }
    const flags = [...T.dirty].filter((x) => typeof x === 'string');
    T.dirty.clear();
    if (flags.includes('now') || flags.includes('all')) renderNow(T);
    if (flags.includes('approvals') || flags.includes('all')) { renderApprovals(T); renderNow(T); }
    if (flags.includes('files') || flags.includes('all')) renderFiles(T);
    if (flags.includes('header') || flags.includes('all')) renderHeader(T);
    if (T.pinned) d.scroll.scrollTop = d.scroll.scrollHeight;
  }

  function renderConn(T) {
    const el = T.dom?.conn;
    if (!el) return;
    const final = isFinal(T.task?.state);
    const m = final ? ['Finished', 'mint', false]
      : { live: ['Live', 'mint', true], replaying: ['Loading history…', 'muted', true], connecting: ['Connecting…', 'muted', true], reconnecting: ['Reconnecting…', 'sun', true], paused: ['Paused', 'muted', false], error: ['Can’t follow live updates', 'coral', false], done: ['Finished', 'mint', false] }[T.conn] || ['', 'muted', false];
    fill(el, m[2] ? h('span', { class: 'bp-pulse', style: m[1] === 'sun' ? 'background:var(--sun)' : null, 'aria-hidden': 'true' }) : null, m[0]);
  }

  // ───────────────────────── public surface ─────────────────────────
  window.ChalkBuildPro = { show, hide, init, openTask };
})();
