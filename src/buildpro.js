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
    T: null,
    poll: null,
    timers: new Set(),
    local: null,
    shell: null,
    drawer: false,
  };

  const nativeBridge = () => window.__CHALK_NATIVE__ || null;
  const localAgent = () => {
    const n = nativeBridge();
    return n && n.platform === 'mac' && n.localAgent ? n.localAgent : null;
  };
  const nativeError = (e) => (typeof e === 'string' ? e : (e?.message || 'Something went wrong.'));
  async function refreshLocalAgent() {
    const la = localAgent();
    if (!la) return;
    try { B.local = await la.status(); } catch { /* keep the last status */ }
  }

  const INVITE = 'Build is part of Chalk Pro, which is invite-only.';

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
    globe: '<circle cx="12" cy="12" r="9"/><path d="M3 12h18M12 3c2.5 2.4 4 5.7 4 9s-1.5 6.6-4 9c-2.5-2.4-4-5.7-4-9s1.5-6.6 4-9z"/>',
    play: '<path d="M7 5v14l11-7z"/>',
    arrowUp: '<path d="M12 19V5M6 11l6-6 6 6"/>',
    spark: '<path d="M12 3v4M12 17v4M3 12h4M17 12h4M6 6l2.5 2.5M15.5 15.5 18 18M6 18l2.5-2.5M15.5 8.5 18 6"/>',
    cpu: '<rect x="6" y="6" width="12" height="12" rx="2"/><path d="M9 2v4M15 2v4M9 18v4M15 18v4M2 9h4M2 15h4M18 9h4M18 15h4"/>',
    sliders: '<path d="M4 6h10M18 6h2M4 12h2M10 12h10M4 18h10M18 18h2"/><circle cx="16" cy="6" r="2"/><circle cx="8" cy="12" r="2"/><circle cx="16" cy="18" r="2"/>',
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
    question: { label: 'Question', tone: 'lilac', icon: 'chat' },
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
      await refreshLocalAgent();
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
          renderSidebar();
          if (B.route.page === 'task') refreshTaskLinks();
          else if (B.shell) refreshNewTask();
        }
      }
      renderBar();
    } catch (e) {
      if (B.ov) { B.stale = true; if (B.visible) renderSidebar(); }
      else if (B.visible) {
        B.loadError = e;
        renderSidebar();
        if (B.route.page !== 'task' && B.shell?.main) renderNewTask(B.shell.main);
      }
    } finally {
      B.loading = false;
    }
  }

  function updateRailDot() {
    const need = !!(B.ov?.entitled && (B.ov.tasks || []).some((t) => t.needsAttention));
    // Build only appears for people who have it.
    const rail = $('build-rail-btn');
    if (rail) rail.hidden = !B.ov?.entitled;
    const dot = $('build-dot');
    if (dot) dot.hidden = !need;
    const b = document.querySelector('.rail-btn[data-go-view="build"]');
    if (b) b.setAttribute('aria-label', need ? 'Build — a task needs your OK' : 'Build');
  }

  const projects = () => B.ov?.projects || [];
  const projectById = (id) => projects().find((p) => p.id === id);
  const agent = () => B.ov?.agent || { state: 'none' };

  // ───────────────────────── show / hide / routing ─────────────────────────
  function show() {
    B.visible = true;
    renderCurrent();
    if (B.route.page === 'task' && B.T) startTask(B.T);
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
    }, 12000);
  }
  function stopPoll() { if (B.poll) clearInterval(B.poll); B.poll = null; }

  /** Called once after sign-in: one cheap read so the rail can show a dot. No interval; refreshed when the tab regains focus. */
  function init() {
    if (B.started) return;
    B.started = true;
    refreshLocalAgent().then(() => loadOverview({ quiet: true }));
    document.addEventListener('visibilitychange', () => {
      if (!document.hidden && !B.visible && Date.now() - B.lastLoad > 60000) loadOverview({ quiet: true });
    });
  }

  function go(route) {
    B.route = route;
    if (B.visible) {
      renderCurrent();
      window.requestAnimationFrame(() => {
        const s = $('bp-chat-scroll');
        if (s) s.scrollTop = route.page === 'task' ? s.scrollHeight : 0;
      });
    } else shell().switchView('build');
  }
  const goHome = () => { stopTaskActivity(); go({ page: 'home' }); if (B.visible) loadOverview(); };
  function openTask(id) {
    if (!id) return;
    closeDialogs();
    if (!B.T || B.T.id !== id) { teardownTask(); B.T = newTask(id); }
    go({ page: 'task', id });
    if (B.visible && !B.T.abort && !B.T.safety) startTask(B.T);
  }
  const goBack = () => goHome();

  // ───────────────────────── OpenCode-style Build shell ─────────────────────────
  const iconSvg = (name, size = 16) => ic(name, size);

  function ensureShell() {
    const host = $('bp-content');
    if (!host) return null;
    if (B.shell && B.shell.root.parentElement === host) return B.shell;
    const side = h('aside', { class: 'bp-side', id: 'bp-side', 'aria-label': 'Build chats' });
    const backdrop = h('div', { class: 'bp-side-backdrop', onclick: () => setDrawer(false) });
    const main = h('section', { class: 'bp-main' });
    const root = h('div', { class: 'bp-app' }, side, backdrop, main);
    host.replaceChildren(root);
    B.shell = { root, side, backdrop, main };
    return B.shell;
  }

  function setDrawer(open) {
    B.drawer = !!open;
    B.shell?.root?.classList.toggle('drawer-open', B.drawer);
  }
  const closeSideDrawer = () => setDrawer(false);

  function renderSidebar() {
    const sh = ensureShell();
    if (!sh) return;
    const ov = B.ov;
    const side = sh.side;
    if (!ov) {
      fill(side,
        h('div', { class: 'bp-side-head' }, h('div', { class: 'bp-brandline' }, h('span', { class: 'bp-brandmark' }, iconSvg('cpu', 17)), h('div', null, h('strong', null, 'Build'), h('span', { class: 'bp-side-sub' }, 'Chalk coding agent')))),
        h('div', { class: 'bp-side-scroll' }, h('div', { class: 'bp-side-loading' }, h('div', { class: 'skeleton skeleton-line wide' }), h('div', { class: 'skeleton skeleton-line medium' }))));
      return;
    }
    const entitled = !!ov.entitled;
    const list = projects();
    const tasks = (ov.tasks || []).slice().sort((a, b) => (Number(b.updatedAt) || 0) - (Number(a.updatedAt) || 0));
    const byProject = new Map();
    tasks.forEach((t) => { if (!byProject.has(t.projectId)) byProject.set(t.projectId, []); byProject.get(t.projectId).push(t); });
    const activeId = B.route.page === 'task' ? B.route.id : '';
    const activeProject = B.route.page === 'task' ? (B.T?.task?.projectId || tasks.find((t) => t.id === activeId)?.projectId || '') : P.project;

    const sessionRow = (t, showProject = false) => {
      const m = STATE[t.state] || {};
      const meta = showProject
        ? `${t.projectName || 'Project'} · ${ago(t.updatedAt || t.createdAt)}`
        : `${stateLabel(t)}${t.turnCount > 1 ? ` · ${t.turnCount} turns` : ''} · ${ago(t.updatedAt || t.createdAt)}`;
      return h('button', {
        type: 'button',
        class: `bp-session${t.id === activeId ? ' active' : ''}${t.needsAttention ? ' attn' : ''}`,
        onclick: () => openTask(t.id),
      },
        h('span', { class: `bp-session-dot tone-${m.tone || 'muted'}${m.live ? ' live' : ''}`, 'aria-hidden': 'true' }),
        h('span', { class: 'bp-session-main' },
          h('span', { class: 'bp-session-title' }, oneLine(t.instruction) || 'New chat'),
          h('span', { class: 'bp-session-meta' }, meta)),
        t.needsAttention ? h('i', { class: 'bp-session-badge', title: 'Needs your OK' }) : null);
    };
    const groups = [];
    if (entitled) {
      for (const p of list) {
        const rows = byProject.get(p.id) || [];
        const head = h('div', { class: 'bp-proj-head' },
          h('span', { class: 'bp-proj-ic', 'aria-hidden': 'true' }, iconSvg('folder', 13)),
          h('span', { class: 'bp-proj-name', title: p.displayPath || p.name }, p.name),
          p.online === false ? h('span', { class: 'bp-tiny-dot warn', title: 'Computer offline' }) : null,
          h('button', {
            type: 'button', class: 'bp-proj-new', title: `New chat in ${p.name}`, 'aria-label': `New chat in ${p.name}`,
            disabled: p.freshness === 'unavailable',
            onclick: (e) => { e.stopPropagation(); openNewTask({ project: p.id }); },
          }, iconSvg('plus', 14)));
        const body = rows.length ? rows.map((t) => sessionRow(t)) : [h('div', { class: 'bp-proj-empty' }, 'No chats yet')];
        groups.push(h('section', { class: `bp-proj-group${p.id === activeProject ? ' active' : ''}`, 'aria-label': p.name }, head, ...body));
      }
      const stray = tasks.filter((t) => !list.some((p) => p.id === t.projectId));
      if (stray.length) {
        groups.push(h('section', { class: 'bp-proj-group', 'aria-label': 'Other chats' },
          h('div', { class: 'bp-proj-head' }, h('span', { class: 'bp-proj-name' }, 'Other chats')),
          ...stray.map((t) => sessionRow(t, true))));
      }
    }
    const a = ov.agent || { state: 'none' };
    const stateText = a.state === 'online' ? (a.deviceName || 'Computer online') : a.state === 'offline' ? `${a.deviceName || 'Computer'} offline` : 'No computer connected';
    const dotClass = a.state === 'online' ? 'ok' : a.state === 'offline' ? 'warn' : 'none';
    fill(side,
      h('div', { class: 'bp-side-head' },
        h('div', { class: 'bp-brandline' },
          h('span', { class: 'bp-brandmark' }, iconSvg('cpu', 17)),
          h('div', null, h('strong', null, 'Build'), h('span', { class: 'bp-side-sub' }, 'Chalk coding agent'))),
        h('button', { type: 'button', class: 'bp-side-close', 'aria-label': 'Close chats', onclick: () => setDrawer(false) }, iconSvg('x', 16))),
      h('div', { class: 'bp-side-actions' },
        entitled
          ? h('button', { type: 'button', class: 'bp-newbtn', onclick: () => openNewTask() }, iconSvg('plus', 15), h('span', null, 'New chat'))
          : null),
      h('div', { class: 'bp-side-scroll' },
        !entitled
          ? h('div', { class: 'bp-side-note' }, h('strong', null, 'Chalk Pro'), h('p', null, ov.message || INVITE))
          : (list.length || tasks.length)
            ? groups
            : h('div', { class: 'bp-side-note' }, h('strong', null, 'No projects yet'), h('p', null, 'Connect a folder on your computer to start building.'), h('div', { class: 'bp-actions left' }, btn('Set up', { cls: 'primary small', icon: 'laptop', onclick: () => openComputerSetup() })))),
      h('div', { class: 'bp-side-foot' },
        h('button', { type: 'button', class: 'bp-computer-btn', title: 'Computers and projects', onclick: () => openManage() },
          h('span', { class: `bp-status-dot ${dotClass}` }),
          h('span', { class: 'bp-computer-btn-main' }, h('strong', null, stateText), h('span', null, 'Computers & projects')),
          iconSvg('sliders', 15))));
  }

  function openComputerSetup() {
    const ov = B.ov;
    const la = localAgent();
    const local = B.local;
    const a = ov?.agent || { state: 'none' };
    if (la && local?.available) { openNativeSetup(); return; }
    if (a.state === 'none') { openPairing(); return; }
    openDiscover({});
  }

  function openManage() {
    const ov = B.ov;
    if (!ov) return;
    const d = dialog({ title: 'Computers & projects', sub: 'The computer Build runs on, and the folders it can work in.', wide: true });
    const host = h('div', { class: 'bp-stack' });
    const paint = () => {
      if (!B.ov) return;
      fill(host, computerBar(B.ov), projectsSection(B.ov));
    };
    d.body.append(host);
    paint();
    const stopPaint = later(() => { if (d.dlg.isConnected) paint(); }, 4000, { every: true });
    d.dlg.addEventListener('close', () => { try { stopPaint(); } catch { /* ignore */ } loadOverview({ quiet: true }); });
  }

  function renderCurrent() {
    ensureShell();
    renderSidebar();
    if (B.visible) {
      if (B.route.page === 'task') renderTaskPage(B.shell.main);
      else renderNewTask(B.shell.main);
    }
    closeSideDrawer();
  }

  // ───────────────────────── Build page: one page, no tabs ─────────────────────────
  function pageHead() {
    return h('header', { class: 'bp-head' },
      h('h2', null, 'Build'),
      B.ov?.entitled ? btn('New task', { cls: 'primary', icon: 'plus', onclick: () => openNewTask() }) : null);
  }

  /** A new task in the Build tab. `project` is picked; `prefill` is typed for the person, never sent. */
  function openBuildThread({ project = '', prefill = '' } = {}) {
    openNewTask({ project, prefill });
  }

  function renderHome() {
    const host = $('bp-content');
    if (!host) return;
    const ov = B.ov;
    if (!ov) {
      host.replaceChildren(pageHead(), B.loadError ? loadErrorCard() : h('div', { class: 'bp-card', 'aria-busy': 'true' }, h('div', { class: 'skeleton skeleton-line wide' }), h('div', { class: 'skeleton skeleton-line medium' })));
      return;
    }
    if (!ov.entitled) { host.replaceChildren(pageHead(), inviteCard(ov)); return; }
    const kids = [pageHead()];
    kids.push(h('p', { class: 'bp-lede bp-build-lede' }, 'Ask for a change in one of your projects. Build plans the work first, runs it in a separate copy, and only changes your files when it is done.'));
    if (B.stale) kids.push(h('p', { class: 'bp-stale', role: 'status' }, 'Can’t reach Chalk. Showing the last update.'));
    kids.push(computerBar(ov));
    const need = (ov.tasks || []).filter((t) => t.needsAttention);
    if (need.length) {
      kids.push(h('section', { class: 'bp-attn', 'aria-label': 'Needs your attention' },
        h('h3', { class: 'bp-h3' }, 'Needs your OK'),
        need.map((t) => taskRow(t))));
    }
    kids.push(projectsSection(ov));
    host.replaceChildren(...kids);
  }

  function loadErrorCard() {
    const e = B.loadError;
    const missing = e?.status === 404;
    return h('div', { class: 'bp-card bp-stack', role: 'alert' },
      h('h3', null, missing ? 'Build isn’t available on this server' : 'Couldn’t load Build'),
      missing ? null : h('p', { class: 'bp-lede' }, errText(e)),
      missing ? null : h('div', { class: 'bp-actions left' }, btn('Try again', { icon: 'refresh', onclick: () => { B.loadError = null; renderHome(); loadOverview(); } })));
  }

  function inviteCard(ov) {
    return h('section', { class: 'bp-card bp-invite', 'aria-label': 'Build' },
      h('h3', null, 'Build is part of Chalk Pro'),
      h('p', { class: 'bp-lede' }, ov.message || INVITE));
  }

  /** The computer Build works on, in one line. */
  function computerBar(ov) {
    const a = ov.agent || { state: 'none' };
    const devices = (ov.devices || []).filter((d) => !d.revokedAt);
    const name = a.deviceName || 'Your computer';
    const row = h('section', { class: `bp-computer ${a.state}`, 'aria-label': 'Computer' });
    const label = a.state === 'online' ? `${name} is online`
      : a.state === 'offline' ? `${name} is offline`
        : 'No computer connected';
    const actions = h('div', { class: 'bp-row' });
    const la = localAgent();
    const local = B.local;
    if (la && local?.available) {
      if (a.state === 'none' || !local.serviceInstalled) {
        actions.append(btn('Set up this Mac', { cls: 'primary small', icon: 'laptop', onclick: () => openNativeSetup() }));
      } else {
        actions.append(btn('Add folder…', { cls: 'small', icon: 'plus', disabled: a.state !== 'online', title: a.state === 'online' ? undefined : 'Your computer must be online', onclick: () => addFolderFlow() }));
      }
    } else if (a.state === 'none') actions.append(btn('Connect a computer', { cls: 'primary small', icon: 'laptop', onclick: () => openPairing() }));
    else actions.append(btn('Add project', { cls: 'small', icon: 'plus', disabled: a.state !== 'online', title: a.state === 'online' ? undefined : 'Your computer must be online', onclick: () => openDiscover({}) }));
    if (devices.length || (la && local?.available)) {
      const items = [];
      if (la && local?.available) {
        if (a.state !== 'none') items.push({ text: 'Add folder…', onclick: () => addFolderFlow() });
        if (local.serviceInstalled) items.push({ text: 'Restart helper', onclick: async () => {
          try { await la.restartService(); toast('Restarting the helper…', 'info', 1800); setTimeout(() => loadOverview(), 2500); }
          catch (e) { toast(nativeError(e), 'error'); }
        } });
        if (a.state === 'none' || !local.serviceInstalled) items.push({ text: 'Set up this Mac', onclick: () => openNativeSetup() });
      }
      items.push(...devices.map((d) => ({ text: devices.length > 1 ? `Rename ${d.name}` : 'Rename', onclick: () => renameDevice(d) })));
      items.push({ text: 'Connect another computer', onclick: () => openPairing() });
      items.push(...devices.map((d) => ({ text: devices.length > 1 ? `Disconnect ${d.name}` : 'Disconnect', danger: true, onclick: () => revokeDevice(d) })));
      actions.append(menu('Computer options', items));
    }
    row.append(h('span', { class: 'bp-computer-label' }, h('i', { class: 'bp-banner-dot', 'aria-hidden': 'true' }), label), actions);
    return row;
  }

  /** A small ⋯ menu. Closes on any choice or an outside click. */
  function menu(label, items) {
    const d = h('details', { class: 'bp-menu' },
      h('summary', { 'aria-label': label, title: label }, '⋯'),
      h('div', { class: 'bp-menu-list', role: 'menu' }, items.map((it) => h('button', {
        type: 'button', role: 'menuitem', class: it.danger ? 'danger' : '',
        onclick: () => { d.open = false; it.onclick(); },
      }, it.text))));
    const away = (e) => { if (!d.isConnected) { document.removeEventListener('click', away); return; } if (!d.contains(e.target)) d.open = false; };
    document.addEventListener('click', away);
    return d;
  }

  // ───────────────────────── projects, each with its tasks ─────────────────────────
  function gitLine(p) {
    const g = p.git;
    if (!g) return null;
    const bits = [];
    if (g.branch || g.detached) bits.push(h('span', { title: 'Branch' }, ic('branch', 13), g.detached ? `detached at ${short(g.head)}` : g.branch));
    if (g.dirty) bits.push(h('span', { class: 'bp-dirty' }, plural(g.changedFiles || 0, 'changed file', 'changed files')));
    return bits;
  }

  function projectCard(p, tasks) {
    const unavailable = p.freshness === 'unavailable';
    const items = [{ text: 'Refresh', onclick: (e) => refreshProject(p) }];
    if (unavailable) items.unshift({ text: 'Find it again', onclick: () => openDiscover({ relocate: p }) });
    items.push({ text: 'Remove', danger: true, onclick: () => disconnectProject(p) });
    const shown = tasks.slice(0, 6);
    return h('article', { class: 'bp-card bp-project' },
      h('div', { class: 'bp-project-top' },
        h('strong', { class: 'bp-project-name' }, p.name),
        p.freshness && p.freshness !== 'current' ? freshChip(p) : null,
        h('span', { class: 'bp-spacer' }),
        btn('New task', { cls: 'small', icon: 'plus', disabled: unavailable, title: unavailable ? 'Find this project again first' : undefined, onclick: () => openBuildThread({ project: p.id }) }),
        menu(`Options for ${p.name}`, items)),
      h('div', { class: 'bp-meta' }, h('span', { class: 'bp-path' }, ic('folder', 13), p.displayPath), gitLine(p)),
      shown.length ? h('div', { class: 'bp-tasks' }, shown.map((t) => taskRow(t, { showProject: false }))) : null);
  }

  function projectsSection(ov) {
    const list = ov.projects || [];
    const byProject = new Map();
    (ov.tasks || []).forEach((t) => { if (!byProject.has(t.projectId)) byProject.set(t.projectId, []); byProject.get(t.projectId).push(t); });
    if (!list.length) {
      const none = (ov.agent?.state || 'none') === 'none';
      const useLocal = !!(localAgent() && B.local?.available);
      const addBtn = useLocal
        ? btn('Add folder…', { cls: 'primary', icon: 'plus', disabled: ov.agent?.state !== 'online', onclick: () => addFolderFlow() })
        : btn('Add project', { cls: 'primary', icon: 'plus', disabled: ov.agent?.state !== 'online', onclick: () => openDiscover({}) });
      return h('div', { class: 'bp-empty' },
        h('h3', null, 'No projects yet'),
        none ? null : h('div', { class: 'bp-row', style: 'justify-content:center' }, addBtn));
    }
    return h('section', { class: 'bp-stack', 'aria-label': 'Projects' },
      h('h3', { class: 'bp-h3' }, 'Projects'),
      list.map((p) => projectCard(p, byProject.get(p.id) || [])));
  }

  async function refreshProject(p) {
    try {
      await api(`${BASE}/projects/${enc(p.id)}/refresh`, { method: 'POST', body: {} });
      toast('Refreshing…', 'info', 2000);
      later(() => loadOverview(), 1500);
      later(() => loadOverview({ quiet: true }), 5000);
    } catch (e) {
      toast(errText(e), 'error');
    }
  }

  function taskRow(t, { showProject = true } = {}) {
    const files = Number(t.changedFileCount || 0);
    return h('button', { type: 'button', class: `bp-task-row${t.needsAttention ? ' attn' : ''}`, onclick: () => openTask(t.id) },
      h('span', { class: 'bp-task-top' }, stateChip(t)),
      h('span', { class: 'bp-task-text' }, oneLine(t.instruction) || 'Task'),
      h('span', { class: 'bp-task-meta' },
        showProject ? h('span', null, t.projectName || 'Project') : null,
        h('span', null, ago(t.updatedAt || t.createdAt)),
        Number(t.planTotal) ? h('span', null, `${Number(t.planDone) || 0} of ${Number(t.planTotal)} steps`) : null,
        t.kind !== 'inspect' && (isFinal(t.state) || files) ? h('span', null, plural(files, 'file changed', 'files changed')) : null));
  }

  // ───────────────────────── the Build bar above the Build thread in chat ─────────────────────────
  /** Project and computer for the Build thread. Called when the thread opens and whenever the overview changes. */
  function renderBar() {
    const host = $('build-bar');
    if (!host) return;
    const on = shell().activeThread?.() === 'build';
    host.hidden = !on;
    if (!on) return;
    const ov = B.ov;
    if (!ov) { loadOverview({ quiet: true }); host.replaceChildren(); return; }
    if (!ov.entitled) { host.replaceChildren(); return; }
    const a = ov.agent || { state: 'none' };
    const list = (ov.projects || []).filter((p) => p.freshness !== 'unavailable');
    const picked = shell().buildProject?.() || '';
    const sel = h('select', { 'aria-label': 'Project', onchange: (e) => shell().setBuildProject?.(e.target.value) },
      h('option', { value: '' }, list.length ? 'Pick a project' : 'No projects yet'),
      list.map((p) => h('option', { value: p.id, selected: p.id === picked }, p.name)));
    if (picked && list.some((p) => p.id === picked)) sel.value = picked;
    const dot = a.state === 'online' ? 'ok' : a.state === 'offline' ? 'warn' : 'none';
    const text = a.state === 'online' ? (a.deviceName || 'Online') : a.state === 'offline' ? `${a.deviceName || 'Computer'} offline` : 'No computer';
    const la = localAgent();
    const local = B.local;
    const useLocal = !!(la && local?.available);
    const add = a.state === 'none'
      ? (useLocal ? btn('Set up this Mac', { cls: 'small', icon: 'laptop', onclick: () => openNativeSetup() }) : btn('Connect', { cls: 'small', icon: 'laptop', onclick: () => openPairing() }))
      : (useLocal ? btn('Add folder…', { cls: 'small', icon: 'plus', disabled: a.state !== 'online', onclick: () => addFolderFlow() }) : btn('Add project', { cls: 'small', icon: 'plus', disabled: a.state !== 'online', onclick: () => openDiscover({}) }));
    const attention = (ov.tasks || []).filter((t) => t.needsAttention).length;
    host.replaceChildren(
      h('span', { class: `bp-computer-label ${dot}` }, h('i', { class: 'bp-banner-dot', 'aria-hidden': 'true' }), text),
      sel, add,
      h('span', { class: 'bp-spacer' }),
      btn(attention ? `Tasks · ${attention} need you` : 'Tasks', { cls: `small${attention ? ' primary' : ''}`, onclick: () => shell().switchView('build') }));
  }

  // ───────────────────────── connect a computer ─────────────────────────
  function openPairing() {
    let stopCountdown = null; let stopPoll = null;
    const stopAll = () => { if (stopCountdown) stopCountdown(); if (stopPoll) stopPoll(); stopCountdown = stopPoll = null; };
    const d = dialog({ title: 'Connect a computer', wide: true, onClose: stopAll });
    const known = new Set((B.ov?.devices || []).map((x) => x.id));
    const host = h('div', { class: 'bp-stack' });
    d.body.append(host);

    const isMac = /Mac/i.test(navigator.platform || '') || /Macintosh/i.test(navigator.userAgent || '');
    const native = nativeBridge();
    const isIos = native?.platform === 'ios';
    const intro = () => {
      if (localAgent()) {
        const others = h('details', { class: 'bp-more' },
          h('summary', null, 'Use a different computer'),
          h('div', { class: 'bp-actions left' }, btn('Get a code', { onclick: create })));
        host.replaceChildren(
          h('p', { class: 'bp-lede' }, 'Build runs on this Mac. Let Chalk set up the helper, connect this Mac to your account, and choose a folder to work in.'),
          h('div', { class: 'bp-actions left' }, btn('Set up this Mac', { cls: 'primary', icon: 'laptop', onclick: () => { d.close(); openNativeSetup(); } })),
          others);
        return;
      }
      if (isIos) {
        host.replaceChildren(
          h('p', { class: 'bp-lede' }, 'Build runs on your computer, not your phone. On your Mac, open Chalk and choose Set up this Mac in Build, or create a one-time code here and run it on another computer.'),
          h('div', { class: 'bp-actions left' }, btn('Get a code', { cls: 'primary', onclick: create })));
        return;
      }
      const others = h('details', { class: 'bp-more', open: isMac ? null : '' },
        h('summary', null, isMac ? 'Another computer' : 'Without Chalk for Mac'),
        h('div', { class: 'bp-actions left' }, btn('Get a code', { cls: isMac ? '' : 'primary', onclick: create })));
      host.replaceChildren(
        isMac ? h('ol', { class: 'bp-steps' },
          h('li', null, h('div', null, h('p', null, 'Open Chalk for Mac.'))),
          h('li', null, h('div', null, h('p', null, 'Go to Build and choose Connect a computer.')))) : null,
        isMac ? h('div', { class: 'bp-actions left' }, h('a', { class: 'btn primary', href: '/download/chalk-mac.zip', download: '' }, 'Download Chalk for Mac')) : null,
        others);
    };

    async function create() {
      host.replaceChildren(h('div', { class: 'bp-wait' }, h('span', { class: 'bp-spin' }), 'Getting a code…'));
      try {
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
      const status = h('div', { class: 'bp-wait', role: 'status', 'aria-live': 'polite' }, h('span', { class: 'bp-spin' }), 'Waiting for your computer…');
      host.replaceChildren(
        h('p', { class: 'bp-lede' }, 'Paste this into a terminal on that computer:'),
        commandBox(r.command || `chalk-agent pair ${r.code}`),
        h('p', { class: 'bp-small' }, 'Expires in ', left),
        status);
      let expired = false;
      const tick = () => {
        const s = Math.max(0, Math.floor(expires - nowSec()));
        left.textContent = `${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')}`;
        if (s === 0 && !expired) {
          expired = true;
          if (stopPoll) stopPoll();
          status.className = 'bp-wait bad';
          status.replaceChildren('This code expired. ', btn('Get a new one', { cls: 'small', onclick: create }));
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
              btn('Add projects', { cls: 'primary', icon: 'plus', onclick: () => { d.close(); openDiscover({ deviceId: fresh.id }); } }),
              btn('Done', { cls: 'ghost', onclick: () => d.close() })));
            loadOverview();
          }
        } catch { /* keep waiting; the next tick tries again */ }
      }, 3000, { every: true });
    }
    intro();
  }

  // ───────────────────────── set up this Mac (native helper) ─────────────────────────
  function openNativeSetup() {
    const la = localAgent();
    if (!la) { openPairing(); return; }
    const d = dialog({ title: 'Set up this Mac', wide: true });
    const host = h('div', { class: 'bp-stack' });
    d.body.append(host);

    async function idle(message) {
      await refreshLocalAgent();
      const local = B.local || {};
      fill(host,
        h('p', { class: 'bp-lede' }, 'Chalk will get its helper ready, connect this Mac to your account, let it look in one folder you pick, and start it at login.'),
        local.hasGit ? null : h('p', { class: 'bp-small' }, 'git isn’t installed yet. You can set up now and install Apple’s developer tools after.'),
        message ? h('p', { class: 'bp-form-error', role: 'alert' }, message) : null,
        h('div', { class: 'bp-actions left' },
          btn('Choose folder…', { cls: 'primary', icon: 'folder', onclick: async () => {
            let folder = null;
            try { folder = await la.pickFolder(); } catch (e) { idle(nativeError(e)); return; }
            if (!folder) return;
            run(folder);
          } }),
          local.hasGit ? null : btn('Install developer tools', { cls: 'ghost', onclick: () => la.installDevTools().then(() => toast('Opening the developer tools installer…', 'info')).catch((e) => toast(nativeError(e), 'error')) }),
          btn('Cancel', { cls: 'ghost', onclick: () => d.close() })));
    }

    async function run(folder) {
      const text = h('span', null, 'Getting Chalk’s helper ready…');
      host.replaceChildren(h('div', { class: 'bp-wait', role: 'status', 'aria-live': 'polite' }, h('span', { class: 'bp-spin' }), text));
      const stage = (value) => { text.textContent = `${value}…`; };
      try {
        stage('Getting Chalk’s helper ready');
        await la.install();
        let status = await la.status();
        let deviceId = status.deviceId;
        let known = [];
        try { known = (await api(`${BASE}/devices`)).devices || []; } catch { /* ignore */ }
        if (deviceId && !known.some((x) => x.id === deviceId)) deviceId = null;
        if (!deviceId) {
          stage('Connecting this Mac to your Chalk account');
          const pairing = await api(`${BASE}/devices/pair`, { method: 'POST', body: {} });
          const server = (nativeBridge()?.info?.server || '').replace(/\/$/, '');
          status = await la.pair(pairing.code, server);
          deviceId = status.deviceId;
        }
        if (folder) {
          stage(`Letting Chalk look in ${folder.split('/').pop() || folder}`);
          await la.addFolder(folder);
        }
        stage('Starting Chalk’s helper');
        await la.installService();
        stage('Waiting for it to come online');
        if (deviceId) {
          for (let i = 0; i < 20; i++) {
            try {
              const devices = (await api(`${BASE}/devices`)).devices || [];
              if (devices.some((x) => x.id === deviceId && x.online)) break;
            } catch { /* keep waiting */ }
            await new Promise((r) => setTimeout(r, 1500));
          }
        }
        await refreshLocalAgent();
        d.close();
        await loadOverview();
        if (deviceId) {
          toast('This Mac is connected.', 'success');
          openDiscover({ deviceId });
        } else {
          toast('This Mac is set up.', 'success');
        }
      } catch (e) {
        host.replaceChildren(
          h('p', { class: 'bp-form-error', role: 'alert' }, nativeError(e)),
          h('div', { class: 'bp-actions left' },
            btn('Try again', { cls: 'primary', onclick: () => idle() }),
            btn('Close', { cls: 'ghost', onclick: () => d.close() })));
      }
    }

    idle();
  }

  async function addFolderFlow() {
    const la = localAgent();
    if (!la) return;
    let folder = null;
    try { folder = await la.pickFolder(); } catch (e) { toast(nativeError(e), 'error'); return; }
    if (!folder) return;
    try {
      toast('Allowing that folder…', 'info', 1800);
      await la.addFolder(folder);
      const status = await la.status();
      let devices = [];
      try { devices = (await api(`${BASE}/devices`)).devices || []; } catch { /* ignore */ }
      const dev = devices.find((x) => x.id === status.deviceId) || devices.find((x) => x.online);
      await refreshLocalAgent();
      await loadOverview();
      if (dev) openDiscover({ deviceId: dev.id });
      else toast('Folder added.', 'success');
    } catch (e) {
      toast(nativeError(e), 'error');
    }
  }

  // ───────────────────────── add a project / find one again ─────────────────────────
  function openDiscover({ deviceId, relocate } = {}) {
    let cancelPoll = null;
    const d = dialog({
      title: relocate ? `Find ${relocate.name}` : 'Add a project',
      wide: true,
      onClose: () => { if (cancelPoll) cancelPoll(); },
    });
    const host = h('div', { class: 'bp-stack' });
    d.body.append(host);
    const online = (B.ov?.devices || []).filter((x) => x.online && !x.revokedAt);

    function pickDevice() {
      if (relocate) return start(relocate.deviceId);
      if (deviceId) return start(deviceId);
      if (online.length === 1) return start(online[0].id);
      if (!online.length) {
        host.replaceChildren(
          h('div', { class: 'bp-note warn' }, 'Your computer is offline.'),
          h('div', { class: 'bp-actions' }, btn('Close', { cls: 'ghost', onclick: () => d.close() }), btn('Check again', { onclick: async () => { await loadOverview(); d.close(); openDiscover({ deviceId, relocate }); } })));
        return null;
      }
      const sel = h('select', { 'aria-label': 'Computer' }, online.map((x) => h('option', { value: x.id }, x.name)));
      host.replaceChildren(h('label', { class: 'bp-field' }, h('span', { class: 'bp-label' }, 'Computer'), sel),
        h('div', { class: 'bp-actions' }, btn('Look', { cls: 'primary', onclick: () => start(sel.value) })));
      return null;
    }

    async function start(devId) {
      const dev = (B.ov?.devices || []).find((x) => x.id === devId);
      if (dev && !dev.online) {
        host.replaceChildren(h('div', { class: 'bp-note warn' }, `${dev.name || 'That computer'} is offline.`));
        return;
      }
      host.replaceChildren(h('div', { class: 'bp-wait', role: 'status' }, h('span', { class: 'bp-spin' }), 'Looking for projects…'));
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
        if (tries >= 30) return fail('Your computer didn’t answer. Make sure Chalk is running on it.', devId);
        cancelPoll = later(poll, 1500);
      };
      cancelPoll = later(poll, 1200);
    }

    function fail(message, devId) {
      host.replaceChildren(h('div', { class: 'bp-note bad', role: 'alert' }, message),
        h('div', { class: 'bp-actions' }, btn('Close', { cls: 'ghost', onclick: () => d.close() }), btn('Try again', { onclick: () => start(devId) })));
    }

    function showCandidates(cands, devId) {
      const kids = [];
      const connected = new Set(projects().map((p) => `${p.deviceId}|${p.displayPath}`));
      if (relocate) {
        const sorted = [...cands].sort((a, b) => (b.matchesProject === relocate.id) - (a.matchesProject === relocate.id));
        if (!sorted.length) kids.push(h('div', { class: 'bp-note' }, 'Not found.'));
        sorted.forEach((c) => kids.push(candidateRow(c, {
          match: c.matchesProject === relocate.id, label: 'Use this',
          action: async (b) => {
            b.disabled = true;
            try {
              await api(`${BASE}/projects/${enc(relocate.id)}/relocate`, { method: 'POST', body: { candidateId: c.candidateId } });
              toast('Reconnecting…', 'success');
              d.close();
              later(() => loadOverview(), 1500);
              later(() => loadOverview({ quiet: true }), 5000);
            } catch (e) { toast(errText(e), 'error'); b.disabled = false; }
          },
        })));
      } else {
        if (!cands.length) kids.push(h('div', { class: 'bp-note' }, 'No projects found.'));
        cands.forEach((c) => {
          const already = connected.has(`${devId}|${c.displayPath}`);
          kids.push(candidateRow(c, {
            label: 'Add', done: already,
            action: async (b, rowEl) => {
              b.disabled = true;
              try {
                await api(`${BASE}/devices/${enc(devId)}/connect`, { method: 'POST', body: { candidateId: c.candidateId } });
                b.replaceChildren(h('span', { class: 'bp-spin' }), 'Adding…');
                waitForProject(devId, c, b, rowEl);
              } catch (e) { toast(errText(e), 'error'); b.disabled = false; }
            },
          }));
        });
      }
      kids.push(h('div', { class: 'bp-actions' }, btn('Search again', { cls: 'ghost', icon: 'refresh', onclick: () => start(devId) }), btn('Done', { cls: 'primary', onclick: () => d.close() })));
      host.replaceChildren(...kids);
    }

    function candidateRow(c, { match, label, action, done }) {
      const b = btn(done ? 'Added' : label, { cls: `small ${done || (relocate && !match) ? '' : 'primary'}`, disabled: !!done });
      const row = h('div', { class: `bp-cand${match ? ' match' : ''}` },
        h('div', null,
          h('strong', null, c.name),
          h('span', { class: 'bp-path' }, c.displayPath)),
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
            b.replaceChildren(ic('check', 14), 'Added');
            row.classList.add('match');
            loadOverview();
            return;
          }
        } catch { /* try again */ }
        if (tries < 12) later(check, 1500);
        else { b.replaceChildren('Add'); b.disabled = false; toast('Your computer hasn’t confirmed yet.', 'info'); }
      };
      later(check, 1200);
    }

    pickDevice();
  }

  function renameDevice(d) {
    const dlg = dialog({ title: 'Rename computer' });
    const input = h('input', { type: 'text', maxlength: '60', value: d.name || '', 'aria-label': 'Computer name' });
    const err = h('p', { class: 'bp-form-error', role: 'alert' });
    const save = btn('Save', { cls: 'primary', type: 'submit' });
    const form = h('form', { class: 'bp-stack', onsubmit: async (e) => {
      e.preventDefault();
      const name = input.value.trim();
      if (!name) { err.textContent = 'Enter a name.'; return; }
      save.disabled = true;
      try {
        await api(`${BASE}/devices/${enc(d.id)}`, { method: 'PATCH', body: { name } });
        dlg.close();
        loadOverview();
      } catch (ex) { err.textContent = errText(ex); save.disabled = false; }
    } }, h('label', { class: 'bp-field' }, h('span', { class: 'bp-label' }, 'Name'), input), err,
    h('div', { class: 'bp-actions' }, btn('Cancel', { cls: 'ghost', onclick: () => dlg.close() }), save));
    dlg.body.append(form);
    input.focus(); input.select();
  }

  async function revokeDevice(d) {
    const ok = await confirmDialog({
      title: `Disconnect ${d.name || 'this computer'}?`,
      body: ['Running tasks stop. Nothing on the computer is deleted.'],
      confirmLabel: 'Disconnect', danger: true,
    });
    if (!ok) return;
    try {
      await api(`${BASE}/devices/${enc(d.id)}`, { method: 'DELETE' });
      loadOverview();
    } catch (e) { toast(errText(e), 'error'); }
  }

  async function disconnectProject(p) {
    const ok = await confirmDialog({
      title: `Remove ${p.name}?`,
      body: ['Chalk stops working in this project. Your files and git history are not touched.'],
      confirmLabel: 'Remove', danger: true,
    });
    if (!ok) return;
    try {
      await api(`${BASE}/projects/${enc(p.id)}/disconnect`, { method: 'POST', body: {} });
      later(() => loadOverview(), 1500);
    } catch (e) { toast(errText(e), 'error'); }
  }

  const closeDialogs = () => document.querySelectorAll('dialog.bp-dialog[open]').forEach((d) => d.close());

  // ───────────────────────── task: state + stream ─────────────────────────
  function newTask(id) {
    return {
      id, task: null, loadErr: null, fetching: false, refetchAgain: false, fetchedAt: 0, elapsedBase: null,
      items: [], newItems: [], dirty: new Set(), trimmed: false,
      count: 0, lastSeq: 0, replayed: false, conn: 'connecting',
      pending: [], files: new Map(), activity: null, outcome: null, plan: [],
      version: 0, busy: new Set(), abort: null, reconnect: null, backoff: 1000,
      safety: null, tick: null, refetchTimer: null,
      dom: null, composer: null, diffKey: '', pinned: true,
      initialAdded: false, sending: false,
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
      const prev = T.task;
      const justFinished = isFinal(fresh.state) && prev && !isFinal(prev.state);
      const justReopened = prev && isFinal(prev.state) && !isFinal(fresh.state);
      T.task = fresh; T.loadErr = null; T.fetchedAt = Date.now();
      if (justFinished) loadOverview({ quiet: true }); // the rail dot and project cards should not lag behind
      if (justReopened) {
        T.outcome = null; T.files = new Map(); T.plan = []; T.pending = []; T.activity = null;
        T.diffKey = ''; T.rebuild = true;
      }
      T.elapsedBase = { secs: Number(fresh.elapsedSecs) || 0, at: Date.now() };
      if (fresh.outcome) {
        T.outcome = fresh.outcome;
        const lastFin = [...T.items].reverse().find((it) => it.kind === 'finished');
        if (lastFin) { lastFin.outcome = fresh.outcome; T.dirty.add(lastFin); }
      }
      if (Array.isArray(fresh.plan)) T.plan = fresh.plan;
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
      // The replay may have carried the answers to old approvals; pick up what is still open.
      scheduleRefetch(T, 150);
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
        if (Array.isArray(ev.plan) && ev.plan.length) { T.plan = ev.plan; T.dirty.add('plan'); }
        const last = T.items[T.items.length - 1];
        if (!(last && last.kind === 'activity' && last.label === ev.label && last.tool === ev.tool)) addItem(T, { kind: 'activity', at, label: ev.label, tool: ev.tool, detail: ev.detail });
        T.dirty.add('now');
        break;
      }
      case 'log': {
        const text = String(ev.text ?? '');
        if (!text) break;
        if (ENGINE_NOTE.has(ev.stream)) {
          const lastSay = T.items[T.items.length - 1];
          if (lastSay && lastSay.kind === 'say' && lastSay.stream === ev.stream) {
            lastSay.text = `${lastSay.text}${text}`;
            T.dirty.add(lastSay);
          } else {
            addItem(T, { kind: 'say', at, stream: ev.stream, text });
          }
          break;
        }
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
        // During the initial replay old requests and their answers both arrive; the current task
        // fetch carries the ones that are really still waiting, so avoid a flash of old cards.
        if (T.replayed && ev.approval && !T.pending.some((a) => a.id === ev.approval.id)) T.pending.push(ev.approval);
        addItem(T, { kind: 'approval', at, approval: ev.approval, resolution: null });
        if (T.replayed && T.task && T.task.state !== 'paused') { T.task.state = 'waiting_approval'; T.task.stateLabel = undefined; }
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
      case 'user_message':
        addItem(T, { kind: 'user', at, text: String(ev.text || '') });
        T.dirty.add('all');
        break;
      case 'retry':
        addItem(T, { kind: 'retry', at, attempt: Number(ev.attempt) || 1, maxAttempts: ev.maxAttempts ?? null, reason: String(ev.reason || ''), delaySecs: ev.delaySecs ?? null });
        T.dirty.add('now');
        break;
      case 'notice':
        addItem(T, { kind: 'notice', at, text: ev.text });
        break;
      default:
        break;
    }
  }

  // ───────────────────────── task page: an OpenCode-style chat ─────────────────────────
  function toolIcon(tool) {
    const t = String(tool || '').toLowerCase();
    if (['read', 'view', 'cat', 'open'].includes(t)) return 'folder';
    if (['grep', 'glob', 'search', 'codesearch', 'list', 'ls', 'find'].includes(t)) return 'search';
    if (['edit', 'write', 'patch', 'multiedit', 'apply_patch', 'create', 'delete', 'remove', 'move', 'rename'].includes(t)) return 'plus';
    if (['shell', 'bash', 'execute'].includes(t)) return 'play';
    if (['webfetch', 'websearch'].includes(t)) return 'globe';
    if (['question'].includes(t)) return 'chat';
    if (['todowrite', 'todoread', 'plan', 'todo'].includes(t)) return 'check';
    return 'spark';
  }

  function ensureInitialItem(T) {
    const t = T.task;
    if (!t || T.initialAdded) return;
    T.initialAdded = true;
    T.items.unshift({
      kind: 'user',
      at: Number(t.createdAt) || Math.floor(Date.now() / 1000),
      text: String(t.instruction || ''),
      initial: true,
    });
    T.rebuild = true;
  }

  function taskComposer(T) {
    const input = h('textarea', { class: 'bp-nt-input', rows: '1', placeholder: 'Message Build…', 'aria-label': 'Message Build', enterkeyhint: 'send' });
    const send = h('button', { type: 'submit', class: 'bp-nt-send', 'aria-label': 'Send message', title: 'Send' }, iconSvg('arrowUp', 18));
    const stop = h('button', { type: 'button', class: 'bp-stop-btn', 'aria-label': 'Stop task', title: 'Stop task', hidden: true, onclick: () => cancelTask(T) }, iconSvg('stop', 13));
    const hint = h('p', { class: 'bp-composer-hint' });
    const form = h('form', { class: 'bp-nt-composer bp-new-composer', autocomplete: 'off', onsubmit: (e) => { e.preventDefault(); sendTaskMessage(T); } },
      input,
      h('div', { class: 'bp-composer-bar' },
        h('span', { class: 'bp-agent-tag' }, iconSvg('cpu', 13), h('span', null, 'Build')),
        h('span', { class: 'bp-spacer' }), stop, send));
    input.addEventListener('input', () => { autoGrow(input); updateTaskComposer(T); });
    input.addEventListener('keydown', (e) => {
      if (e.key === 'Enter' && !e.shiftKey && !e.isComposing) { e.preventDefault(); sendTaskMessage(T); }
    });
    T.composer = { input, send, stop, form, hint };
    updateTaskComposer(T);
    return h('div', { class: 'bp-composer-wrap' }, h('div', { class: 'bp-composer-inner' }, form, hint));
  }

  function updateTaskComposer(T) {
    const c = T.composer;
    if (!c) return;
    const t = T.task;
    const live = t && !isFinal(t.state);
    const state = t?.state || '';
    let placeholder = 'Message Build…';
    if (live) placeholder = 'Message Build to steer it while it works…';
    else if (state === 'failed' || state === 'interrupted' || state === 'rejected') placeholder = 'Ask for a fix, or send a message to try again…';
    else if (state === 'cancelled') placeholder = 'Send a message to continue where it left off…';
    else if (state === 'succeeded' || state === 'completed_unverified') placeholder = 'Ask for a follow-up or change…';
    c.input.placeholder = placeholder;
    c.input.setAttribute('aria-label', placeholder);
    c.send.disabled = !!T.sending || !c.input.value.trim();
    c.stop.hidden = !live;
    c.stop.disabled = state === 'cancelling';
    c.hint.textContent = live
      ? 'Enter to send · your message steers the assistant before its next step · Shift+Enter for a new line'
      : 'Enter to send · Shift+Enter for a new line · Chalk keeps this conversation, its session and its work tree';
  }

  async function sendTaskMessage(T, overrideText) {
    const c = T.composer;
    if (!c || T.sending) return;
    const text = String(overrideText !== undefined ? overrideText : (c.input?.value || '')).trim();
    if (!text) return;
    const hadInput = overrideText === undefined;
    if (hadInput) { c.input.value = ''; autoGrow(c.input); }
    T.sending = true;
    updateTaskComposer(T);
    try {
      let r;
      try {
        r = await api(`${BASE}/tasks/${enc(T.id)}/messages`, { method: 'POST', body: { message: text } });
      } catch (e) {
        if (e?.body?.code === 'agent_offline' && isFinal(T.task?.state)) {
          const ok = await confirmDialog({
            title: 'Your computer is offline',
            body: `${e.body?.error || 'Build can’t reach your computer.'} Send this message when your computer is back (within 30 minutes)?`,
            confirmLabel: 'Send when it’s back',
          });
          if (!ok) { if (hadInput) { c.input.value = text; autoGrow(c.input); } return; }
          try {
            r = await api(`${BASE}/tasks/${enc(T.id)}/messages`, { method: 'POST', body: { message: text, queueIfOffline: true } });
          } catch (e2) {
            if (hadInput) { c.input.value = text; autoGrow(c.input); }
            throw e2;
          }
        } else {
          if (hadInput) { c.input.value = text; autoGrow(c.input); }
          throw e;
        }
      }
      const prev = T.task;
      if (r?.task) {
        T.version += 1;
        T.task = r.task;
        if (prev && isFinal(prev.state) && !isFinal(r.task.state)) {
          T.outcome = null; T.files = new Map(); T.plan = []; T.pending = []; T.activity = null;
          T.diffKey = ''; T.rebuild = true; T.pinned = true;
        }
      }
      if (!isFinal(T.task?.state)) {
        if (!T.abort) startTask(T);
        else { setConn(T, T.replayed ? 'live' : 'replaying'); scheduleRefetch(T, 250); }
      }
      if (B.T === T && B.visible) renderTaskParts(T);
    } catch (e) {
      toast(errText(e), 'error');
    } finally {
      T.sending = false;
      updateTaskComposer(T);
      if (B.T === T && B.visible) T.composer?.input?.focus();
    }
  }

  function retryTask(T) {
    sendTaskMessage(T, 'Retry the last request from where you left off. Check what went wrong last time, keep any work that is already done, and finish the task.');
  }

  function renderTaskPage(host) {
    const T = B.T;
    if (!T) { openNewTask(); return; }
    T.dom = {
      main: host,
      head: h('div', { class: 'bp-thread-head' }),
      now: h('div', { class: 'bp-now-line', role: 'status', 'aria-live': 'polite' }),
      plan: h('section', { class: 'bp-plan-host', 'aria-label': 'Plan' }),
      notes: h('div', { class: 'bp-notes' }),
      approvals: h('div', { class: 'bp-approvals', 'aria-live': 'polite' }),
      outcome: h('div'),
      files: h('section', { class: 'bp-files-host', 'aria-label': 'Changed files' }),
      diff: h('section', { class: 'bp-diff-host', 'aria-label': 'Changes' }),
      conn: h('span', { class: 'bp-conn' }),
      timeline: h('div', { class: 'bp-chat-list' }),
      scroll: null,
    };
    T.dom.scroll = h('div', { class: 'bp-chat-scroll', id: 'bp-chat-scroll', tabindex: '0', role: 'region', 'aria-label': 'Conversation' },
      h('div', { class: 'bp-chat' },
        T.dom.notes,
        T.dom.plan,
        T.dom.timeline,
        T.dom.approvals,
        h('details', { class: 'bp-changes' },
          h('summary', null, iconSvg('sliders', 15), h('span', { class: 'bp-advanced-title' }, 'Changes & details'), T.dom.conn),
          h('div', { class: 'bp-changes-body' }, T.dom.files, T.dom.diff))));
    T.dom.scroll.addEventListener('scroll', () => { const s = T.dom.scroll; T.pinned = s.scrollHeight - s.scrollTop - s.clientHeight < 90; });
    T.diffKey = '';
    T.rebuild = true;
    const header = h('header', { class: 'bp-main-head', 'data-tauri-drag-region': 'deep' },
      h('button', { type: 'button', class: 'bp-iconbtn bp-side-toggle', 'aria-label': 'Open chats', title: 'Chats', onclick: () => setDrawer(true) }, iconSvg('chat', 18)),
      T.dom.head,
      h('button', { type: 'button', class: 'bp-iconbtn', 'aria-label': 'New chat', title: 'New chat', onclick: () => openNewTask() }, iconSvg('plus', 18)));
    host.replaceChildren(header, T.dom.now, T.dom.scroll, taskComposer(T));
    renderTaskParts(T);
    flushTimeline(T);
  }

  function refreshTaskLinks() { const T = B.T; if (T?.dom) { renderHeader(T); updateTaskComposer(T); } }

  function renderTaskParts(T) {
    if (!T.dom) return;
    if (T.loadErr && !T.task) { renderTaskError(T); return; }
    ensureInitialItem(T);
    renderHeader(T);
    renderNow(T);
    renderPlan(T);
    renderNotes(T);
    renderApprovals(T);
    renderFiles(T);
    renderDiff(T);
    renderConn(T);
    updateTaskComposer(T);
    updateChangesVisibility(T);
    flushTimeline(T);
  }

  function renderTaskError(T) {
    const e = T.loadErr;
    const pro = e.status === 403;
    const main = T.dom?.main;
    if (!main) return;
    const card = h('div', { class: 'bp-error-wrap' },
      h('div', { class: 'bp-card bp-stack', role: 'alert' },
        h('h3', null, pro ? 'Build Pro isn’t available on your account' : e.status === 404 ? 'That chat isn’t available' : 'Couldn’t load this chat'),
        h('p', { class: 'bp-lede' }, pro ? (e.body?.error || INVITE) : e.status === 404 ? 'It may belong to a different account, or it may have been removed.' : errText(e)),
        h('div', { class: 'bp-actions left' }, btn('New chat', { onclick: () => openNewTask() }), pro ? null : btn('Try again', { icon: 'refresh', onclick: () => { T.loadErr = null; renderTaskPage(main); refreshTask(T); } }))));
    main.replaceChildren(
      h('header', { class: 'bp-main-head', 'data-tauri-drag-region': 'deep' }, h('button', { type: 'button', class: 'bp-iconbtn bp-side-toggle', 'aria-label': 'Open chats', onclick: () => setDrawer(true) }, iconSvg('chat', 18))),
      card);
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
    if (!t) { host.replaceChildren(h('div', { class: 'skeleton skeleton-line medium', 'aria-busy': 'true', style: 'width:220px' })); return; }
    const live = !isFinal(t.state);
    const p = projectById(t.projectId);
    const title = clip(oneLine(t.instruction) || 'Chat', 90);
    const actions = h('div', { class: 'bp-head-actions' });
    if (!live && ['failed', 'interrupted', 'rejected', 'cancelled'].includes(t.state)) {
      actions.append(btn('Retry', { cls: 'small', icon: 'refresh', onclick: () => retryTask(T) }));
    }
    const metaBits = [
      t.projectName ? h('span', null, iconSvg('folder', 12), t.projectName) : null,
      (t.branch || T.outcome?.branch) ? h('span', null, iconSvg('branch', 12), t.branch || T.outcome.branch, t.headBefore ? ` · ${short(t.headBefore)}${t.headAfter && t.headAfter !== t.headBefore ? ` → ${short(t.headAfter)}` : ''}` : '') : null,
      t.deviceName ? h('span', null, iconSvg('laptop', 12), t.deviceName) : null,
      h('span', null, iconSvg('clock', 12), h('span', { 'data-elapsed': '' }, fmtDur(elapsedNow(T)))),
      Number(t.turnCount) > 1 ? h('span', null, `${t.turnCount} turns`) : null,
      Number(t.commandsRun) ? h('span', null, plural(Number(t.commandsRun), 'command', 'commands')) : null,
    ].filter(Boolean);
    fill(host,
      h('div', { class: 'bp-thread-title-row' },
        h('h2', { class: 'bp-thread-title', title: t.instruction || '' }, title),
        stateChip(t),
        p && p.online === false && live ? h('span', { class: 'bp-chip bp-tone-sun' }, 'Computer offline') : null,
        h('span', { class: 'bp-spacer' }),
        actions),
      h('div', { class: 'bp-thread-meta' }, metaBits));
  }

  function nowText(T) {
    const t = T.task;
    if (!t) return null;
    const act = T.activity?.label || t.activity?.label;
    const tool = T.activity?.tool || t.activity?.tool;
    switch (t.state) {
      case 'queued': return { text: t.offlineNote || 'Waiting for your computer.', tone: 'sun' };
      case 'preflight': return { text: 'Checking the repository before touching anything…', tone: 'mint' };
      case 'running': return { text: act ? `${act}${tool ? ` · ${tool}` : ''}` : 'Working…', tone: 'mint' };
      case 'waiting_approval': return { text: 'Waiting for your OK.', tone: 'sun' };
      case 'paused': return { text: 'Paused. The repository changed underneath it.', tone: 'sun' };
      case 'cancelling': return { text: 'Stopping…', tone: 'muted' };
      default: return null;
    }
  }

  function renderNow(T) {
    const n = nowText(T);
    if (!n) { T.dom.now.hidden = true; T.dom.now.replaceChildren(); T.dom.now.className = 'bp-now-line'; return; }
    T.dom.now.hidden = false;
    T.dom.now.className = 'bp-now-line';
    T.dom.now.replaceChildren(h('i', { class: `bp-pulse${n.tone === 'sun' ? ' sun' : ''}`, 'aria-hidden': 'true' }), h('span', { class: 'txt' }, n.text));
  }

  // ── the coding agent's checklist ──
  const PLAN_ICON = {
    done: ['✓', 'mint'],
    skipped: ['–', 'muted'],
    in_progress: ['●', 'sun'],
    pending: ['○', 'faint'],
  };

  function renderPlan(T) {
    const steps = Array.isArray(T.plan) ? T.plan : [];
    const host = T.dom.plan;
    if (!steps.length) { host.replaceChildren(); host.hidden = true; return; }
    host.hidden = false;
    const done = steps.filter((s) => s.status === 'done' || s.status === 'skipped').length;
    const pct = Math.round((done / steps.length) * 100);
    const rows = steps.map((s) => {
      const m = PLAN_ICON[s.status] || PLAN_ICON.pending;
      return h('li', { class: `bp-plan-step ${s.status || 'pending'}` },
        h('span', { class: `bp-plan-mark tone-${m[1]}`, 'aria-hidden': 'true' }, m[0]),
        h('span', { class: 'bp-plan-text' }, s.title || 'Step'));
    });
    const live = T.task && !isFinal(T.task.state);
    host.replaceChildren(
      h('details', { class: 'bp-planbox', open: live ? '' : null },
        h('summary', null,
          h('span', { class: 'bp-planbox-title' }, iconSvg('check', 14), 'Plan'),
          h('span', { class: 'bp-plan-count' }, `${done} of ${steps.length} done`),
          h('span', { class: 'bp-plan-progress' }, h('i', { style: `width:${pct}%` }))),
        h('ul', { class: 'bp-plan-list' }, rows)));
  }

  function renderNotes(T) {
    const t = T.task;
    const kids = [];
    if (t?.offlineNote && t.state !== 'queued') kids.push(h('div', { class: 'bp-note warn' }, t.offlineNote));
    if (t?.state === 'paused' && !T.pending.length) {
      kids.push(h('div', { class: 'bp-note warn' }, h('b', null, 'The repository changed underneath this task. '), 'Nothing was overwritten.'));
    }
    T.dom.notes.replaceChildren(...kids);
    T.dom.notes.hidden = !kids.length;
  }

  // ── approvals ──
  function allowAlways(a) {
    if (typeof a.canAlwaysAllow === 'boolean') return a.canAlwaysAllow;
    return !!a.capability && ALWAYS_OK_KINDS.has(a.kind);
  }

  function renderApprovals(T) {
    // A finished task cannot be waiting on anyone, whatever a stale response says.
    const list = isFinal(T.task?.state) ? [] : T.pending;
    const sig = list.map((a) => `${a.id}:${T.busy.has(a.id) ? 1 : 0}`).join('|');
    if (T.approvalSig === sig && T.dom.approvals.childElementCount === list.length) return;
    T.approvalSig = sig;
    T.dom.approvals.replaceChildren(...list.map((a) => approvalCard(T, a)));
  }

  function approvalCard(T, a) {
    const meta = APPROVAL[a.kind] || APPROVAL.other;
    const busy = T.busy.has(a.id);
    const card = h('article', { class: `bp-approval kind-${a.kind || 'other'} bp-tone-${meta.tone}`, 'aria-label': `Approval needed: ${a.title}` });
    card.append(
      h('div', { class: 'bp-row' }, h('span', { class: `bp-chip bp-tone-${meta.tone}` }, ic(meta.icon, 12), meta.label)),
      h('h3', null, a.title || 'Chalk needs your OK'));
    if (a.detail) card.append(h('p', null, a.detail));
    if (meta.warn) card.append(h('p', { class: 'bp-small', style: 'margin:0;color:var(--coral)' }, meta.warn));
    if (a.kind === 'external_change') card.append(h('div', { class: 'bp-note' }, h('b', null, 'Nothing was overwritten. '), 'The repository changed while this ran. Approve to continue from its current state, or deny to stop.'));
    if (a.command) card.append(h('pre', { class: 'bp-code', tabindex: '0', 'aria-label': 'Exact command' }, a.command));
    if ((a.paths || []).length) card.append(h('ul', { class: 'bp-paths', 'aria-label': 'Files involved' }, a.paths.map((p) => h('li', null, h('code', null, p)))));
    if (a.kind === 'question' && Array.isArray(a.form?.fields) && a.form.fields.length) {
      card.append(questionForm(T, a));
      return card;
    }
    const acts = h('div', { class: 'bp-actions' });
    acts.append(btn('Approve', { cls: 'primary', disabled: busy, onclick: () => decide(T, a, 'approve') }));
    if (allowAlways(a)) acts.append(btn('Always allow in this project', { disabled: busy, onclick: () => decide(T, a, 'approve_always') }));
    acts.append(btn(a.kind === 'external_change' ? 'Deny and stop' : 'Deny', { cls: 'danger', disabled: busy, onclick: () => decide(T, a, 'deny') }));
    card.append(acts);
    return card;
  }

  /** The fields of a question approval, with a small form and a Send answer button. */
  function questionForm(T, a) {
    const busy = T.busy.has(a.id);
    const wrap = h('div', { class: 'bp-question' });
    const fields = a.form.fields.map((f) => {
      const box = h('div', { class: 'bp-field' });
      box.append(h('label', { class: 'bp-field-label' }, f.label || f.key));
      if (f.description) box.append(h('p', { class: 'bp-small', style: 'margin:0' }, f.description));
      const options = Array.isArray(f.options) ? f.options : [];
      const id = uid('q');
      const key = String(f.key || '');
      const kind = f.kind || 'string';
      if (kind === 'boolean') {
        const input = h('input', { type: 'checkbox' });
        if (f.default === true) input.checked = true;
        box.append(h('label', { class: 'bp-check' }, input, h('span', null, 'Yes')));
        return { f, el: box, read: () => !!input.checked };
      }
      if (kind === 'multiselect' || (kind === 'string' && options.length && f.multiple)) {
        const boxes = options.map((o, i) => {
          const input = h('input', { type: 'checkbox', value: o.value });
          if (Array.isArray(f.default) && f.default.includes(o.value)) input.checked = true;
          const opt = h('label', { class: 'bp-check', title: o.description || '' }, input, h('span', null, o.label || o.value));
          box.append(opt);
          return input;
        });
        let custom = null;
        if (f.custom) {
          custom = h('input', { type: 'text', class: 'bp-input', placeholder: 'Type your own answer', 'aria-label': `${f.label || key} custom answer` });
          box.append(custom);
        }
        return {
          f,
          el: box,
          read: () => {
            const vals = boxes.filter((b) => b.checked).map((b) => b.value);
            const extra = custom ? custom.value.trim() : '';
            if (extra) vals.push(extra);
            return vals.length ? vals : undefined;
          },
        };
      }
      if (kind === 'string' && options.length) {
        const name = uid('radio');
        const radios = options.map((o) => {
          const input = h('input', { type: 'radio', name, value: o.value });
          if (f.default === o.value) input.checked = true;
          box.append(h('label', { class: 'bp-check', title: o.description || '' }, input, h('span', null, o.label || o.value)));
          return input;
        });
        let custom = null;
        if (f.custom) {
          custom = h('input', { type: 'text', class: 'bp-input', placeholder: 'Type your own answer', 'aria-label': `${f.label || key} custom answer` });
          box.append(custom);
        }
        return {
          f,
          el: box,
          read: () => {
            const extra = custom ? custom.value.trim() : '';
            if (extra) return extra;
            const hit = radios.find((r) => r.checked);
            return hit ? hit.value : undefined;
          },
        };
      }
      if (kind === 'number' || kind === 'integer') {
        const input = h('input', { type: 'number', class: 'bp-input', step: kind === 'integer' ? '1' : 'any' });
        if (typeof f.default === 'number') input.value = String(f.default);
        box.append(input);
        return {
          f,
          el: box,
          read: () => {
            if (input.value === '') return undefined;
            const n = Number(input.value);
            return Number.isFinite(n) ? (kind === 'integer' ? Math.trunc(n) : n) : undefined;
          },
        };
      }
      const input = h('input', { type: 'text', class: 'bp-input', placeholder: f.custom ? 'Type your answer' : '' });
      if (typeof f.default === 'string') input.value = f.default;
      box.append(input);
      return { f, el: box, read: () => input.value.trim() || undefined };
    });
    wrap.append(...fields.map((x) => x.el));
    const send = () => {
      const answer = {};
      for (const x of fields) {
        const v = x.read();
        if (x.f.required && (v === undefined || v === null || v === '' || (Array.isArray(v) && !v.length))) {
          toast(`Please answer: ${x.f.label || x.f.key}`, 'error');
          return;
        }
        if (v !== undefined) answer[x.f.key || x.f.label] = v;
      }
      decide(T, a, 'approve', answer);
    };
    wrap.append(h('div', { class: 'bp-actions' },
      btn('Send answer', { cls: 'primary', disabled: busy, onclick: send }),
      btn('Decline', { cls: 'danger', disabled: busy, onclick: () => decide(T, a, 'deny') })));
    return wrap;
  }

  async function decide(T, a, decision, answer) {
    T.busy.add(a.id);
    renderApprovals(T);
    try {
      const body = { decision };
      if (answer !== undefined) body.answer = answer;
      const r = await api(`${BASE}/tasks/${enc(T.id)}/approvals/${enc(a.id)}`, { method: 'POST', body });
      T.version += 1;
      if (r?.task) { T.task = r.task; T.pending = r.task.pendingApprovals || []; }
      else T.pending = T.pending.filter((x) => x.id !== a.id);
      toast(decision === 'deny' ? 'Denied.' : a.kind === 'question' ? 'Answer sent.' : decision === 'approve_always' ? 'Approved, and Chalk won’t ask again for this in the project.' : 'Approved.', 'success', 2200);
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
      body: ['Changes made so far stay on your computer.'],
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

  /** A follow-up task that continues this one (same project, its summary as background). */
  function talkAboutTask(t) {
    openNewTask({ project: t.projectId, parent: t.id, parentTitle: clip(oneLine(t.instruction), 80) });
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
          f.redacted ? h('span', { class: 'bp-chip bp-tone-muted', title: 'May hold secrets. Its contents stay on your computer.' }, ic('shield', 12), 'content hidden')
            : h('span', { class: 'bp-meta' }, h('span', { class: 'bp-add' }, `+${f.additions || 0}`), h('span', { class: 'bp-del' }, `−${f.deletions || 0}`)),
          f.hadPriorChanges ? h('span', { class: 'bp-chip bp-tone-lilac', title: 'You already had uncommitted edits in this file.' }, 'already had your uncommitted changes') : null);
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
    if (d.truncated) kids.push(h('div', { class: 'bp-note warn', style: 'margin-bottom:10px' }, 'Shortened because it was large. The full changes are in your repository.'));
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
    const detail = c.status === 'not_available' ? `No ${label.toLowerCase()} command found.` : c.status === 'not_run' ? 'Not run.' : null;
    const row = h('div', { class: 'bp-check-row' },
      h('span', { class: `bp-${m[1] === 'mint' ? 'ok' : m[1] === 'coral' ? 'bad' : 'muted'}` }, ic(m[2], 16)),
      h('div', null, h('strong', null, label), c.command ? h('code', null, c.command) : null, detail ? h('span', { class: 'bp-small', style: 'margin:0' }, detail) : null,
        c.outputTail ? h('details', { open: c.status === 'failed' }, h('summary', { class: 'bp-small' }, 'Last lines of output'), h('pre', null, c.outputTail)) : null),
      h('span', { class: `bp-chip bp-tone-${m[1]}` }, m[0]));
    return row;
  }

  /** One finished turn rendered inside the chat feed (past and present turns). */
  function outcomeCard(T, o, kind) {
    if (!o) return null;
    const t = T.task || {};
    const state = o.state || t.state || 'failed';
    const v = o.verification || null;
    const meta = STATE[state] || { tone: 'muted', label: o.state || 'Finished' };
    const FRAMES = {
      succeeded: ['check', 'Succeeded — verified', 'The checks that ran passed.'],
      completed_unverified: ['alert', 'Completed — not verified', 'Nothing could confirm the result. Review the changes.'],
      failed: ['x', 'Failed', 'Details below.'],
      interrupted: ['pause', 'Interrupted', 'The connection dropped. Work so far is kept in a separate copy of your project.'],
      cancelled: ['stop', 'Cancelled', 'You stopped it. Work so far is kept in a separate copy of your project.'],
      rejected: ['shield', 'Rejected', 'Nothing was changed.'],
    };
    let [icon, title, blurb] = FRAMES[state] || ['info', meta.label || state, ''];
    const passed = [v?.build, v?.tests].some((c) => c?.status === 'passed');
    if (state === 'succeeded' && kind === 'inspect') {
      title = 'Inspection finished';
      blurb = 'Nothing was changed.';
    } else if (state === 'succeeded' && v && !passed) {
      blurb = 'No build or test result confirms it. Review the changes.';
    }
    const kids = [h('div', { class: 'bp-outcome-top' }, h('span', { class: 'bp-outcome-ic' }, ic(icon, 17)), h('div', null, h('h3', null, title), blurb ? h('p', null, blurb) : null))];
    if (o.summary) kids.push(h('p', { class: 'bp-prose' }, o.summary));
    if (o.error) kids.push(h('div', { class: 'bp-note bad', role: 'alert' }, h('b', null, state === 'rejected' ? 'Why: ' : 'Error: '), o.error));
    if (v) {
      const rows = [checkRow('Build', v.build), checkRow('Tests', v.tests)].filter(Boolean);
      if ((state === 'succeeded' || state === 'completed_unverified' || state === 'failed') && kind !== 'inspect' && rows.length) {
        kids.push(h('div', { class: 'bp-checks' }, rows));
      }
      if (v.engineExitOk === false && state !== 'succeeded') kids.push(h('p', { class: 'bp-small', style: 'margin:0' }, 'The coding engine ended with an error.'));
      if ((v.notes || []).length) kids.push(h('ul', { class: 'bp-list' }, v.notes.map((n) => h('li', null, n))));
      const ext = v.externalChanges || []; const und = v.undeclaredChanges || [];
      if (ext.length) kids.push(h('div', { class: 'bp-note warn' }, h('b', null, 'Changed outside this task: '), ext.join(', ')));
      if (und.length) kids.push(h('div', { class: 'bp-note warn' }, h('b', null, 'Also changed beyond the files you listed: '), und.join(', '), '.'));
    }
    const stats = [];
    const dur = o.durationSecs;
    if (dur !== undefined && dur !== null) stats.push(['Took', fmtDur(dur)]);
    const cmds = o.commandsRun;
    if (cmds !== undefined && cmds !== null) stats.push(['Commands', String(cmds)]);
    const branch = o.branch;
    if (branch) stats.push(['Branch', branch]);
    const hb = o.headBefore; const ha = o.headAfter;
    if (hb) stats.push(['Commit', ha && ha !== hb ? `${short(hb)} → ${short(ha)}` : `${short(hb)} (unchanged)`]);
    if (stats.length) kids.push(h('div', { class: 'bp-stats' }, stats.map(([k, val]) => h('span', null, `${k}: `, h('b', null, val)))));
    return h('section', { class: `bp-outcome bp-tone-${meta.tone}`, 'aria-label': 'Outcome' }, kids);
  }

  // ── chat timeline ──
  const STREAM_LABEL = { stdout: 'Command output', stderr: 'Warnings and errors' };

  function approvalLine(it) {
    const r = it.resolution;
    const word = r === 'approve' ? 'You approved' : r === 'approve_always' ? 'You approved, and chose always allow for' : r === 'deny' ? 'You denied' : 'Asked for your OK:';
    return [h('b', null, word), ' ', it.approval?.title || ''];
  }

  function tlEl(T, it) {
    switch (it.kind) {
      case 'user':
        return h('div', { class: 'bp-msg user' }, h('div', { class: 'bp-bubble' }, it.text || ''));
      case 'say': {
        const md = shell().renderMarkdown;
        const body = h('div', { class: 'bp-md' });
        if (md) body.innerHTML = md(it.text || ''); // shell renderer escapes everything else
        else body.textContent = it.text || '';
        it.el = h('div', { class: 'bp-msg assistant' }, h('div', { class: 'bp-bubble' }, body));
        return it.el;
      }
      case 'activity':
        return h('div', { class: 'bp-toolrow' },
          h('span', { class: 'bp-tool-ic' }, iconSvg(toolIcon(it.tool), 13)),
          h('span', { class: 'bp-tool-label' }, it.label || 'Working'),
          it.tool ? h('code', { class: 'bp-tool-name' }, it.tool) : null,
          it.detail ? h('span', { class: 'bp-tool-detail', title: it.detail }, clip(oneLine(it.detail), 140)) : null);
      case 'file': {
        const f = it.change || {};
        const k = CHANGE[f.kind] || ['?', 'muted', 'Changed'];
        const hasDiff = !!T.outcome?.diff?.patch;
        const row = h('div', { class: `bp-editrow bp-tone-${k[1]}` },
          h('span', { class: 'bp-file-kind', title: k[2] }, k[0]),
          hasDiff && !f.redacted
            ? h('button', { type: 'button', class: 'bp-file-path', onclick: () => jumpToDiff(T, f.path) }, f.path || '')
            : h('span', { class: 'bp-file-path' }, f.path || ''),
          f.redacted ? h('span', { class: 'bp-small', style: 'margin:0' }, 'content hidden')
            : h('span', { class: 'bp-meta', style: 'display:inline-flex' }, h('span', { class: 'bp-add' }, `+${f.additions || 0}`), h('span', { class: 'bp-del' }, `−${f.deletions || 0}`)));
        it.el = row;
        return row;
      }
      case 'approval': {
        const box = h('div', { class: 'bp-tl-main' }, approvalLine(it));
        it.el = h('div', { class: 'bp-approvalrow' }, box);
        return it.el;
      }
      case 'finished':
        it.el = outcomeCard(T, it.outcome, T.task?.kind || 'edit');
        return it.el;
      case 'retry':
        return h('div', { class: 'bp-retryrow' },
          iconSvg('refresh', 13),
          h('span', null, `Retrying${it.maxAttempts ? ` (${it.attempt}/${it.maxAttempts})` : it.attempt ? ` (${it.attempt})` : ''}${it.reason ? ` · ${clip(oneLine(it.reason), 150)}` : ''}`));
      case 'notice':
        return h('div', { class: 'bp-noticerow' }, it.text || '');
      case 'state':
        if (['failed', 'interrupted', 'rejected', 'cancelled'].includes(it.state)) {
          return h('div', { class: `bp-noticerow${['failed', 'rejected'].includes(it.state) ? ' bad' : ''}` }, `${STATE[it.state]?.label || it.state}${it.message ? ` — ${it.message}` : ''}`);
        }
        return null;
      case 'accepted':
        return null;
      case 'out': {
        const pre = h('pre', { class: it.stream === 'stderr' ? 'err' : '' }, it.text);
        it.pre = pre;
        it.sum = h('summary', null, `${STREAM_LABEL[it.stream] || 'Output'} · ${plural(it.lines, 'line', 'lines')}`);
        it.el = h('details', { class: 'bp-outrow' }, it.sum, pre);
        return it.el;
      }
      default:
        return null;
    }
  }

  function flushTimeline(T) {
    const d = T.dom;
    if (!d) return;
    if (T.rebuild) {
      T.rebuild = false;
      const frag = document.createDocumentFragment();
      if (T.trimmed) frag.append(h('div', { class: 'bp-noticerow' }, 'Older steps are hidden to keep this page fast.'));
      T.items.forEach((it) => { const el = tlEl(T, it); if (el) frag.append(el); });
      d.timeline.replaceChildren(frag);
      T.newItems = [];
    } else if (T.newItems.length) {
      if (d.timeline.firstElementChild?.classList.contains('bp-chat-placeholder')) d.timeline.replaceChildren();
      const frag = document.createDocumentFragment();
      T.newItems.forEach((it) => { const el = tlEl(T, it); if (el) frag.append(el); });
      d.timeline.append(frag);
      T.newItems = [];
    }
    if (!d.timeline.children.length) {
      d.timeline.replaceChildren(h('div', { class: 'bp-chat-placeholder' }, T.replayed || isFinal(T.task?.state) ? 'No steps were recorded for this chat.' : 'Waiting for the first update from your computer…'));
    }
    for (const x of [...T.dirty]) {
      if (!x || typeof x === 'string') continue;
      if (x.kind === 'out' && x.pre) {
        x.pre.textContent = x.text;
        if (x.sum) x.sum.textContent = `${STREAM_LABEL[x.stream] || 'Output'} · ${plural(x.lines, 'line', 'lines')}`;
      }
      if (x.kind === 'say' && x.el) {
        const body = x.el.querySelector('.bp-md');
        if (body) {
          const md = shell().renderMarkdown;
          if (md) body.innerHTML = md(x.text || ''); // shell renderer escapes everything else
          else body.textContent = x.text || '';
        }
      }
      if (x.kind === 'approval' && x.el) x.el.querySelector('.bp-tl-main')?.replaceChildren(...[].concat(approvalLine(x)));
      if (x.kind === 'finished' && x.el) {
        const next = outcomeCard(T, x.outcome, T.task?.kind || 'edit');
        if (next) { x.el.replaceWith(next); x.el = next; }
      }
    }
    const flags = [...T.dirty].filter((x) => typeof x === 'string');
    T.dirty.clear();
    if (flags.includes('now') || flags.includes('all')) renderNow(T);
    if (flags.includes('plan') || flags.includes('all')) renderPlan(T);
    if (flags.includes('approvals') || flags.includes('all')) { renderApprovals(T); renderNow(T); }
    if (flags.includes('files') || flags.includes('all')) { renderFiles(T); renderDiff(T); }
    if (flags.includes('header') || flags.includes('all')) { renderHeader(T); updateTaskComposer(T); }
    if (flags.includes('files') || flags.includes('all')) updateChangesVisibility(T);
    if (T.pinned) d.scroll.scrollTop = d.scroll.scrollHeight;
  }

  function updateChangesVisibility(T) {
    const det = T.dom?.scroll?.querySelector('.bp-changes');
    if (!det) return;
    const hasFiles = !!T.dom.files?.children?.length;
    const hasDiff = !!T.dom.diff?.children?.length;
    det.hidden = !hasFiles && !hasDiff;
  }

  function renderConn(T) {
    const el = T.dom?.conn;
    if (!el) return;
    const final = isFinal(T.task?.state);
    const m = final ? ['Finished', 'mint', false]
      : { live: ['Live', 'mint', true], replaying: ['Loading history…', 'muted', true], connecting: ['Connecting…', 'muted', true], reconnecting: ['Reconnecting…', 'sun', true], paused: ['Paused', 'muted', false], error: ['Can’t follow live updates', 'coral', false], done: ['Finished', 'mint', false] }[T.conn] || ['', 'muted', false];
    fill(el, m[2] ? h('span', { class: 'bp-pulse', style: m[1] === 'sun' ? 'background:var(--sun)' : null, 'aria-hidden': 'true' }) : null, m[0]);
  }

  // ───────────────────────── new task: an empty sub-chat ─────────────────────────
  // A task starts as an empty conversation inside the Build tab. The person describes the change,
  // then picks "Build it" (start now) or "Talk it through" (plan it with Chalk first, in a fresh
  // context). The agreed plan comes back as a card with a "Build it" button that starts the task.
  const P = {
    project: '', msgs: [], mode: 'idle', first: '', busy: false, abort: null, prefill: '', dom: null,
    parent: '', parentTitle: '', planStarted: false, starting: false,
  };

  const usableProjects = () => (B.ov?.projects || []).filter((p) => p.freshness !== 'unavailable');
  const projectName = (id) => (B.ov?.projects || []).find((p) => p.id === id)?.name || '';

  function stopPlanStream() {
    if (P.abort) { try { P.abort.abort(); } catch { /* already done */ } }
    P.abort = null;
    P.busy = false;
  }

  /** Open an empty new-task conversation, optionally in a project and with text typed in. */
  function openNewTask({ project = '', prefill = '', parent = '', parentTitle = '' } = {}) {
    closeDialogs();
    stopPlanStream();
    const list = usableProjects();
    const keep = P.project && list.some((p) => p.id === P.project) ? P.project : '';
    P.project = project || keep || (list.length === 1 ? list[0].id : '');
    P.msgs = [];
    P.mode = 'idle';
    P.first = '';
    P.prefill = prefill;
    P.parent = parent;
    P.parentTitle = parentTitle;
    P.planStarted = false;
    P.starting = false;
    go({ page: 'new' });
  }

  function fillProjectOptions(sel) {
    if (!sel) return;
    const list = usableProjects();
    if (!P.project) { if (list.length === 1) P.project = list[0].id; }
    else if (B.ov && !list.some((p) => p.id === P.project)) P.project = list.length === 1 ? list[0].id : '';
    sel.replaceChildren(
      h('option', { value: '' }, list.length ? 'Pick a project' : 'No projects yet'),
      ...list.map((p) => h('option', { value: p.id, selected: p.id === P.project }, p.name)));
    sel.value = P.project || '';
  }

  // Project data can arrive after the screen opened (the chat jumps straight here):
  // update the screen then, without losing what was typed or an in-flight plan.
  function refreshNewTask() {
    if (P.busy || P.starting) return;
    const sh = B.shell;
    if (!sh || B.route.page === 'task' || !sh.main) return;
    if (P.dom?.input?.isConnected && P.dom.host === sh.main) {
      fillProjectOptions(P.dom.sel);
      if (!P.msgs.length) paintSub();
      paintComposer();
      return;
    }
    const typed = P.dom?.input?.isConnected ? P.dom.input.value : '';
    const hadFocus = P.dom?.input?.isConnected && document.activeElement === P.dom.input;
    if (!P.prefill && typed) P.prefill = typed;
    renderNewTask(sh.main);
    if (hadFocus) P.dom?.input?.focus();
  }

  function renderNewTask(host) {
    stopTaskActivity();
    const list = usableProjects();
    if (P.project && B.ov && !list.some((p) => p.id === P.project)) P.project = list.length === 1 ? list[0].id : '';
    const header = h('header', { class: 'bp-main-head', 'data-tauri-drag-region': 'deep' },
      h('button', { type: 'button', class: 'bp-iconbtn bp-side-toggle', 'aria-label': 'Open chats', title: 'Chats', onclick: () => setDrawer(true) }, iconSvg('chat', 18)),
      h('div', { class: 'bp-thread-head' },
        h('div', { class: 'bp-thread-title-row' },
          h('h2', { class: 'bp-thread-title' }, P.mode === 'talk' ? 'Plan with Chalk' : 'New chat'),
          h('span', { class: 'bp-thread-meta' }, P.parent ? `Continues “${clip(P.parentTitle || 'an earlier task', 60)}”` : 'Describe a change in plain words'))));
    const feed = h('div', { class: 'bp-new-feed', role: 'log', 'aria-live': 'polite' });
    const scroll = h('div', { class: 'bp-chat-scroll', id: 'bp-chat-scroll' }, h('div', { class: 'bp-chat bp-new-chat' }, feed));
    const sel = h('select', { class: 'bp-nt-project', 'aria-label': 'Project', onchange: (e) => { P.project = e.target.value; paintComposer(); } });
    fillProjectOptions(sel);
    const input = h('textarea', { class: 'bp-nt-input', rows: '1', placeholder: P.mode === 'talk' ? 'Reply…' : 'Describe what you want built or changed…', 'aria-label': 'Message Build', enterkeyhint: 'send' });
    input.value = P.prefill || '';
    P.prefill = '';
    const send = h('button', { type: 'submit', class: 'bp-nt-send', 'aria-label': 'Send', title: 'Send' }, iconSvg('arrowUp', 18));
    const planToggle = h('button', { type: 'button', class: 'bp-mode-btn', title: 'Talk it through with Chalk first, then build', 'aria-pressed': P.mode === 'talk' ? 'true' : 'false', onclick: togglePlanMode }, iconSvg('spark', 14), h('span', null, 'Plan first'));
    const form = h('form', { class: 'bp-nt-composer bp-new-composer', autocomplete: 'off', onsubmit: (e) => { e.preventDefault(); submitSub(); } },
      input,
      h('div', { class: 'bp-composer-bar' }, sel, planToggle, h('span', { class: 'bp-spacer' }), send));
    input.addEventListener('input', () => { autoGrow(input); paintComposer(); });
    input.addEventListener('keydown', (e) => {
      if (e.key === 'Enter' && !e.shiftKey && !e.isComposing) { e.preventDefault(); submitSub(); }
    });
    P.dom = { host, sel, input, send, feed, scroll, planToggle, header };
    host.replaceChildren(header, scroll, h('div', { class: 'bp-composer-wrap' }, h('div', { class: 'bp-composer-inner' }, form,
      h('p', { class: 'bp-composer-hint' }, P.mode === 'talk' ? 'Talking it through only plans — tap Build it on a plan card to start.' : 'Enter to send · Shift+Enter for a new line'))));
    paintSub();
    autoGrow(input);
    paintComposer();
    window.requestAnimationFrame(() => input.focus());
  }

  function togglePlanMode() {
    if (P.busy || P.starting) return;
    P.mode = P.mode === 'talk' ? 'idle' : 'talk';
    P.planStarted = false;
    if (P.dom?.header) {
      const title = P.dom.header.querySelector('.bp-thread-title');
      if (title) title.textContent = P.mode === 'talk' ? 'Plan with Chalk' : 'New chat';
    }
    paintSub();
    paintComposer();
    P.dom?.input?.focus();
  }

  function autoGrow(t) { t.style.height = 'auto'; t.style.height = `${Math.min(t.scrollHeight, 200)}px`; }

  function paintComposer() {
    const d = P.dom;
    if (!d?.input?.isConnected) return;
    const offline = (B.ov?.agent?.state || 'none') === 'none';
    const talk = P.mode === 'talk';
    d.input.disabled = P.busy || P.starting || offline;
    d.send.disabled = P.busy || P.starting || offline || !d.input.value.trim();
    if (d.planToggle) {
      d.planToggle.disabled = P.busy || P.starting;
      d.planToggle.classList.toggle('active', talk);
      d.planToggle.setAttribute('aria-pressed', talk ? 'true' : 'false');
    }
    d.input.placeholder = talk ? 'Talk it through with Chalk…' : 'Describe what you want built or changed…';
    d.input.setAttribute('aria-label', d.input.placeholder);
    const hint = d.host?.querySelector('.bp-composer-hint');
    if (hint) hint.textContent = talk ? 'Talking it through only plans — tap Build it on a plan card to start.' : 'Enter to send · Shift+Enter for a new line';
  }

  function paintSub() {
    const d = P.dom;
    if (!d?.feed?.isConnected) return;
    if (!P.msgs.length) { fill(d.feed, emptySub()); return; }
    fill(d.feed, P.msgs.map((m) => (m.el = msgEl(m))));
    scrollSub();
  }

  function scrollSub() {
    const f = $('bp-chat-scroll');
    if (f) window.requestAnimationFrame(() => { f.scrollTop = f.scrollHeight; });
  }

  function emptySub() {
    const ov = B.ov;
    const state = ov?.agent?.state || 'none';
    const list = usableProjects();
    const hints = ['Fix a bug where…', 'Add a way to…', 'Explain how … works'];
    let note = null;
    if (ov && !ov.entitled) note = h('p', { class: 'bp-lede' }, ov.message || INVITE);
    else if (state === 'none') note = h('div', { class: 'bp-row', style: 'justify-content:center' }, btn('Set up your computer', { cls: 'primary small', icon: 'laptop', onclick: () => openComputerSetup() }));
    else if (!list.length) note = h('div', { class: 'bp-row', style: 'justify-content:center' }, btn('Add project', { cls: 'primary small', icon: 'plus', disabled: state !== 'online', onclick: () => openComputerSetup() }));
    else if (state === 'offline') note = h('p', { class: 'bp-small' }, `${ov.agent.deviceName || 'Your computer'} is offline. You can still plan with Chalk; building starts when it is back.`);
    if (P.mode === 'talk') {
      return h('div', { class: 'bp-welcome bp-welcome-plan' },
        h('div', { class: 'bp-nt-mark', 'aria-hidden': 'true' }, iconSvg('spark', 24)),
        h('h2', null, 'Let’s plan it together'),
        h('p', null, 'Explain what you want in plain words. Chalk will ask a question or two, then write a plan card you can hand to Build.'),
        note || null);
    }
    return h('div', { class: 'bp-welcome' },
      h('div', { class: 'bp-nt-mark', 'aria-hidden': 'true' }, iconSvg('spark', 26)),
      h('h2', null, P.parent ? 'What next?' : 'What are we building?'),
      P.parent ? h('p', { class: 'bp-nt-follow' }, `Continues “${P.parentTitle || 'an earlier task'}”`) : null,
      h('p', null, 'Ask Build to fix, add or explain something in one of your projects. It works on your own computer, in a separate copy, and you can steer it while it runs or keep chatting after it finishes.'),
      note || h('div', { class: 'bp-nt-hints' }, hints.map((t) => h('button', {
        type: 'button', class: 'bp-nt-hint',
        onclick: () => { const i = P.dom?.input; if (!i) return; i.value = t.replace('…', ' '); autoGrow(i); paintComposer(); i.focus(); },
      }, t))));
  }

  function msgEl(m) {
    if (m.role === 'user') return h('div', { class: 'bp-msg user' }, h('div', { class: 'bp-bubble' }, m.text));
    if (m.role === 'choice') {
      const done = !!m.picked;
      return h('div', { class: 'bp-msg assistant' },
        h('div', { class: 'bp-bubble' },
          h('p', null, 'Should I build this now, or talk it through and plan it with you first?'),
          h('div', { class: 'bp-choice' },
            btn('Build it', { cls: `primary${m.picked === 'build' ? ' picked' : ''}`, icon: 'play', disabled: done, onclick: () => choose(m, 'build') }),
            btn('Talk it through', { cls: m.picked === 'talk' ? 'picked' : '', icon: 'chat', disabled: done, onclick: () => choose(m, 'talk') }))));
    }
    const body = h('div', { class: 'bp-bubble' });
    if (m.text) {
      const md = shell().renderMarkdown;
      const t = h('div', { class: 'bp-md' });
      if (md) t.innerHTML = md(m.text); // the shell's renderer escapes everything it does not format
      else t.textContent = m.text;
      body.append(t);
    }
    if (m.status && !m.text) body.append(h('span', { class: 'bp-typing' }, h('i'), h('i'), h('i'), h('span', { class: 'bp-typing-label' }, m.status)));
    else if (m.status) body.append(h('span', { class: 'bp-nt-status' }, m.status));
    for (const a of m.artifacts || []) body.append(a.kind === 'build_plan' ? planCard(a) : taskChip(a));
    for (const q of m.asks || []) {
      body.append(h('div', { class: 'bp-choice' }, (q.options || []).filter(Boolean).map((o) =>
        btn(o, { cls: 'small', disabled: P.busy || m !== P.msgs[P.msgs.length - 1], onclick: () => sendSub(o) }))));
    }
    if (m.error) body.append(h('p', { class: 'bp-nt-error', role: 'alert' }, m.error));
    return h('div', { class: 'bp-msg assistant' }, body);
  }

  function taskChip(a) {
    return h('button', { type: 'button', class: 'bp-task-chip', onclick: () => openTask(a.id) },
      ic('cpu', 14), h('span', null, a.title || 'Build task'), h('span', { class: 'bp-small' }, a.subtitle || ''));
  }

  /** The plan Chalk proposes, with the button that hands it to Build. Shared with the main chat. */
  function planCard(a) {
    const steps = h('div', { class: 'bp-plan-body' });
    const md = shell().renderMarkdown;
    if (md) steps.innerHTML = md(a.plan || ''); else steps.textContent = a.plan || '';
    const more = h('button', { type: 'button', class: 'bp-plan-more', onclick: () => { card.classList.toggle('open'); more.textContent = card.classList.contains('open') ? 'Show less' : 'Show the whole plan'; } }, 'Show the whole plan');
    const go = btn('Build it', { cls: 'primary', icon: 'play' });
    const status = h('span', { class: 'bp-small', role: 'status' });
    const card = h('div', { class: 'bp-plan-card' },
      h('div', { class: 'bp-plan-top' },
        h('span', { class: 'bp-plan-ic', 'aria-hidden': 'true' }, ic('spark', 15)),
        h('span', { class: 'bp-plan-titles' }, h('strong', null, a.title || 'Plan'), h('span', { class: 'bp-small' }, a.subtitle || projectName(a.projectId) || ''))),
      steps,
      (a.plan || '').length > 320 ? more : null,
      h('div', { class: 'bp-row' }, go, status));
    const started = sessionStorage.getItem(`bp-plan:${a.id}`);
    if (started) {
      go.textContent = 'Open task';
      go.onclick = () => openTask(started);
      status.textContent = 'Building';
    } else {
      go.onclick = async () => {
        go.disabled = true;
        status.textContent = 'Starting…';
        const id = await startTask2(a.projectId, a.plan, a.title);
        if (id) {
          sessionStorage.setItem(`bp-plan:${a.id}`, id);
          openTask(id);
        } else {
          go.disabled = false;
          status.textContent = '';
        }
      };
    }
    return card;
  }

  /** Start a Build task. Returns its id, or '' after telling the person why not. */
  async function startTask2(projectId, instruction, title = '') {
    if (!projectId) { toast('Pick a project first.', 'info'); P.dom?.sel?.focus(); return ''; }
    try {
      const parentTaskId = P.parent && P.project === projectId ? P.parent : undefined;
      const r = await api(`${BASE}/tasks`, { method: 'POST', body: { projectId, instruction, kind: 'edit', parentTaskId } });
      later(() => loadOverview({ quiet: true }), 800);
      return r?.task?.id || '';
    } catch (e) {
      if (e?.body?.code === 'agent_offline') {
        const ok = await confirmDialog({ title: 'Your computer is offline', body: `${e.body?.error || 'Build can’t reach your computer.'} Start it when your computer is back (within 30 minutes)?`, confirmLabel: 'Start when it’s back' });
        if (ok) {
          try {
            const parentTaskId = P.parent && P.project === projectId ? P.parent : undefined;
            const r = await api(`${BASE}/tasks`, { method: 'POST', body: { projectId, instruction, kind: 'edit', queueIfOffline: true, parentTaskId } });
            return r?.task?.id || '';
          } catch (e2) { toast(errText(e2), 'error'); }
        }
        return '';
      }
      toast(errText(e), 'error');
      return '';
    }
  }

  function submitSub() {
    const i = P.dom?.input;
    const text = (i?.value || '').trim();
    if (!text || P.busy || P.starting) return;
    if (P.mode === 'talk') {
      i.value = '';
      autoGrow(i);
      sendSub(text);
      return;
    }
    if (!P.project) { toast('Pick a project first.', 'info'); P.dom?.sel?.focus(); return; }
    i.value = '';
    autoGrow(i);
    startBuild(text);
  }

  async function startBuild(text) {
    if (P.starting || P.busy) return;
    P.starting = true;
    paintComposer();
    const id = await startTask2(P.project, text);
    P.starting = false;
    paintComposer();
    if (id) {
      P.msgs = [];
      P.mode = 'idle';
      P.planStarted = false;
      openTask(id);
    } else if (P.dom?.input && !P.dom.input.value) {
      P.dom.input.value = text;
      autoGrow(P.dom.input);
      paintComposer();
    }
  }

  function sendSub(text) {
    if (P.mode === 'talk') {
      P.msgs.push({ role: 'user', text });
      paintSub();
      const prefix = P.planStarted ? '' : "(Let's talk this through and plan it before building.)\n\n";
      P.planStarted = true;
      const run = async () => {
        if (prefix) {
          try { await api('/api/threads/build', { method: 'PATCH', body: { project: P.project, reset: true } }); }
          catch (e) { P.msgs.push({ role: 'assistant', error: errText(e) }); paintSub(); return; }
        }
        planTurn(`${prefix}${text}`);
      };
      run();
      return;
    }
    if (!P.project) { toast('Pick a project first.', 'info'); P.dom?.sel?.focus(); return; }
    startBuild(text);
  }

  // Kept for the old choice bubbles in case an older message is rendered.
  async function choose(m, how) {
    if (m.picked) return;
    if (how === 'talk') {
      m.picked = 'talk';
      paintSub();
      P.mode = 'talk';
      P.planStarted = true;
      paintComposer();
      try { await api('/api/threads/build', { method: 'PATCH', body: { project: P.project, reset: true } }); }
      catch (e) { P.msgs.push({ role: 'assistant', error: errText(e) }); paintSub(); return; }
      planTurn(`${P.first}\n\n(Let's talk this through and plan it before building.)`);
      return;
    }
    m.picked = 'build';
    paintSub();
    startBuild(P.first);
  }

  async function planTurn(text) {
    const m = { role: 'assistant', text: '', status: 'Thinking', artifacts: [], asks: [] };
    P.msgs.push(m);
    P.busy = true;
    paintSub();
    paintComposer();
    const turnId = `turn_${Date.now().toString(36)}${Math.random().toString(36).slice(2, 12)}`;
    const ctrl = new AbortController();
    P.abort = ctrl;
    const repaint = () => { if (m.el?.isConnected) { const n = msgEl(m); m.el.replaceWith(n); m.el = n; scrollSub(); } };
    try {
      const started = await api('/api/chat', { method: 'POST', body: { message: text, thread: 'build', images: [], turnId } });
      const res = await fetch(`/api/chat/turn/${enc(started?.turnId || turnId)}?offset=0`, { credentials: 'same-origin', signal: ctrl.signal });
      if (!res.ok) throw Object.assign(new Error('stream'), { status: res.status });
      let dirty = false;
      await readNdjson(res.body, (line) => {
        let ev;
        try { ev = JSON.parse(line); } catch { return; }
        switch (ev.type) {
          case 'content': if (ev.text) { m.text += ev.text; m.status = ''; dirty = true; } break;
          case 'reset': m.text = ''; dirty = true; break;
          case 'tool': m.status = ev.state === 'running' ? (ev.label || 'Working') : m.status; dirty = true; break;
          case 'artifact': m.artifacts.push(ev); dirty = true; break;
          case 'ask': m.asks.push(ev); if (ev.question && !m.text.includes(ev.question)) m.text += `${m.text ? '\n\n' : ''}${ev.question}`; dirty = true; break;
          case 'error': m.error = ev.error || 'Something went wrong.'; dirty = true; break;
          default: break;
        }
      }, () => { if (dirty) { dirty = false; repaint(); } });
    } catch (e) {
      if (e.name !== 'AbortError') m.error = m.error || errText(e);
    } finally {
      if (P.abort === ctrl) { P.abort = null; P.busy = false; }
      m.status = '';
      if (!m.text && !m.artifacts.length && !m.error) m.error = 'No reply came back. Try again.';
      repaint();
      paintComposer();
      if (!P.busy) P.dom?.input?.focus();
    }
  }

  // ───────────────────────── public surface ─────────────────────────
  window.ChalkBuildPro = { show, hide, init, openTask, newTask: openNewTask, planCard, renderBar, refresh: () => loadOverview({ quiet: true }) };
})();
