/* Chalk — client application (core).

   One page, two panes, centred on the Chalk agent:
     • Agent pane   — the student states a goal; Chalk acts with tools; the UI shows what Chalk DID
                      (task cards with live steps and outcome cards), not a chat transcript.
     • Library pane — everything Chalk can study from: what's up next, decks/quizzes, class materials.
   Overlays (Plan, Study, Document, What Chalk knows) live in overlays.js and plug in through
   window.Chalk.overlay.register(). The server owns all data; this file renders it and sends actions.

   The whole file is wrapped in a function so overlays.js can use its own top-level names freely. */
(() => {
'use strict';

// ──────────────────────────────── tiny helpers ────────────────────────────────

const $ = (id) => document.getElementById(id);
const $$ = (sel, root = document) => Array.from(root.querySelectorAll(sel));
/** Build one element from an HTML string. */
function el(html) {
  const t = document.createElement('template');
  t.innerHTML = String(html).trim();
  return t.content.firstElementChild;
}
const wait = (ms) => new Promise((r) => setTimeout(r, ms));
const nextFrame = () => new Promise((r) => requestAnimationFrame(() => r()));
function lsGet(key) { try { return localStorage.getItem(key); } catch { return null; } }
function lsSet(key, value) { try { if (value == null) localStorage.removeItem(key); else localStorage.setItem(key, value); } catch { /* storage can be unavailable */ } }
function reducedMotion() { return !!(window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches); }
function isNarrow() { return window.matchMedia('(max-width: 860px)').matches; }

const ICON_PATHS = {
  sun: '<circle cx="12" cy="12" r="4"/><path d="M12 2v2M12 20v2M4.9 4.9l1.4 1.4M17.7 17.7l1.4 1.4M2 12h2M20 12h2M4.9 19.1l1.4-1.4M17.7 6.3l1.4-1.4"/>',
  spark: '<path d="M12 3l1.7 5.3L19 10l-5.3 1.7L12 17l-1.7-5.3L5 10l5.3-1.7L12 3z"/><path d="M19 16l.7 2.3L22 19l-2.3.7L19 22l-.7-2.3L16 19l2.3-.7L19 16z"/>',
  plus: '<path d="M12 5v14M5 12h14"/>',
  calendar: '<rect x="3" y="5" width="18" height="16" rx="2"/><path d="M16 3v4M8 3v4M3 10h18"/>',
  timer: '<circle cx="12" cy="13" r="8"/><path d="M12 9v4l2.5 2.5M9 2h6"/>',
  brain: '<path d="M9.5 4.5A3 3 0 0 0 6.5 7v.5A3.5 3.5 0 0 0 5 14a3.5 3.5 0 0 0 4 5.5A3 3 0 0 0 12 21V7a3 3 0 0 0-2.5-2.5z"/><path d="M14.5 4.5A3 3 0 0 1 17.5 7v.5A3.5 3.5 0 0 1 19 14a3.5 3.5 0 0 1-4 5.5A3 3 0 0 1 12 21V7a3 3 0 0 1 2.5-2.5z"/>',
  chart: '<path d="M4 20V10M10 20V4M16 20v-7M22 20H2"/>',
  flask: '<path d="M9 3h6M10 3v6L4.5 18.5A2 2 0 0 0 6.2 21h11.6a2 2 0 0 0 1.7-2.5L14 9V3"/><path d="M7 15h10"/>',
  settings: '<circle cx="12" cy="12" r="3"/><path d="M19.4 15a1.7 1.7 0 0 0 .3 1.9l.1.1-2.7 2.7-.1-.1a1.7 1.7 0 0 0-1.9-.3 1.7 1.7 0 0 0-1 1.6V21h-3.8v-.1a1.7 1.7 0 0 0-1.1-1.6 1.7 1.7 0 0 0-1.9.3l-.1.1L4.5 17l.1-.1a1.7 1.7 0 0 0 .3-1.9 1.7 1.7 0 0 0-1.6-1H3v-3.8h.3a1.7 1.7 0 0 0 1.6-1.1 1.7 1.7 0 0 0-.3-1.9L4.5 7l2.7-2.7.1.1a1.7 1.7 0 0 0 1.9.3A1.7 1.7 0 0 0 10.2 3V3h3.8v.1a1.7 1.7 0 0 0 1 1.6 1.7 1.7 0 0 0 1.9-.3l.1-.1L19.7 7l-.1.1a1.7 1.7 0 0 0-.3 1.9 1.7 1.7 0 0 0 1.6 1h.1v3.8h-.1a1.7 1.7 0 0 0-1.5 1.2z"/>',
  logout: '<path d="M9 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h4M16 17l5-5-5-5M21 12H9"/>',
  menu: '<path d="M4 6h16M4 12h16M4 18h16"/>',
  x: '<path d="M6 6l12 12M18 6L6 18"/>',
  send: '<path d="M22 2L11 13M22 2l-7 20-4-9-9-4 20-7z"/>',
  arrowup: '<path d="M12 19V5M5 12l7-7 7 7"/>',
  left: '<path d="M15 18l-6-6 6-6"/>',
  right: '<path d="M9 18l6-6-6-6"/>',
  chevron: '<path d="M6 9l6 6 6-6"/>',
  sync: '<path d="M21 12a9 9 0 0 1-15.5 6.2M3 12a9 9 0 0 1 15.5-6.2"/><path d="M3 4v5h5M21 20v-5h-5"/>',
  download: '<path d="M12 3v12M7 10l5 5 5-5M4 21h16"/>',
  upload: '<path d="M12 16V4M7 9l5-5 5 5M4 20h16"/>',
  edit: '<path d="M12 20h9"/><path d="M16.5 3.5a2.1 2.1 0 0 1 3 3L7 19l-4 1 1-4 12.5-12.5z"/>',
  trash: '<path d="M3 6h18M8 6V4h8v2M19 6l-1 15H6L5 6M10 11v6M14 11v6"/>',
  check: '<path d="M20 6L9 17l-5-5"/>',
  play: '<path d="M8 5v14l11-7L8 5z"/>',
  pause: '<path d="M9 5v14M15 5v14"/>',
  stop: '<rect x="6" y="6" width="12" height="12" rx="2.5" fill="currentColor" stroke="none"/>',
  arrow: '<path d="M5 12h14M13 6l6 6-6 6"/>',
  book: '<path d="M4 19.5A2.5 2.5 0 0 1 6.5 17H20M4 19.5V5a2 2 0 0 1 2-2h14v18H6.5A2.5 2.5 0 0 0 4 19.5z"/>',
  clock: '<circle cx="12" cy="12" r="9"/><path d="M12 7v5l3 2"/>',
  flag: '<path d="M5 21V4M5 4h11l-2 4 2 4H5"/>',
  target: '<circle cx="12" cy="12" r="8"/><circle cx="12" cy="12" r="4"/><circle cx="12" cy="12" r="1"/>',
  quote: '<path d="M9 11H5a4 4 0 0 1 4-4M19 11h-4a4 4 0 0 1 4-4M9 11v5a2 2 0 0 1-2 2H5M19 11v5a2 2 0 0 1-2 2h-2"/>',
  alert: '<path d="M12 3L2 21h20L12 3z"/><path d="M12 9v5M12 17h.01"/>',
  link: '<path d="M10 13a5 5 0 0 0 7.5.5l2-2a5 5 0 0 0-7-7l-1 1"/><path d="M14 11a5 5 0 0 0-7.5-.5l-2 2a5 5 0 0 0 7 7l1-1"/>',
  folder: '<path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V7z"/>',
  file: '<path d="M14 3H6a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V9l-6-6z"/><path d="M14 3v6h6"/>',
  note: '<path d="M5 4h14v16H5z"/><path d="M8 9h8M8 13h8M8 17h5"/>',
  deck: '<rect x="4" y="6" width="13" height="15" rx="2"/><path d="M8 3h9a2 2 0 0 1 2 2v12"/>',
  quiz: '<circle cx="12" cy="12" r="9"/><path d="M9.5 9a2.5 2.5 0 1 1 4.3 1.8c-.8.8-1.8 1.2-1.8 2.7M12 17h.01"/>',
  dismiss: '<path d="M18 6L6 18M6 6l12 12"/>',
  expand: '<path d="M15 3h6v6M9 21H3v-6M21 3l-7 7M3 21l7-7"/>',
  collapse: '<path d="M4 14h6v6M20 10h-6V4M14 10l7-7M3 21l7-7"/>',
  paperclip: '<path d="M21 11l-9 9a5 5 0 0 1-7-7l9-9a3.5 3.5 0 0 1 5 5l-9 9a2 2 0 0 1-3-3l8-8"/>',
  library: '<rect x="3" y="4" width="4" height="16" rx="1"/><rect x="9" y="4" width="4" height="16" rx="1"/><path d="M15.2 6.2l3.7-1 3 12.8-3.7 1z"/>',
  search: '<circle cx="11" cy="11" r="7"/><path d="M20 20l-3.5-3.5"/>',
  user: '<circle cx="12" cy="8" r="4"/><path d="M4 21a8 8 0 0 1 16 0"/>',
  cap: '<path d="M2 9l10-5 10 5-10 5z"/><path d="M6 11v5c0 1.5 3 3 6 3s6-1.5 6-3v-5"/>',
  bolt: '<path d="M13 2L4 14h7l-1 8 9-12h-7z"/>',
  layers: '<path d="M12 3l9 5-9 5-9-5z"/><path d="M3 13l9 5 9-5"/>',
  external: '<path d="M14 4h6v6M20 4l-9 9M18 14v5a1 1 0 0 1-1 1H5a1 1 0 0 1-1-1V7a1 1 0 0 1 1-1h5"/>',
  info: '<circle cx="12" cy="12" r="9"/><path d="M12 8h.01M11 12h1v5h1"/>',
  more: '<circle cx="5" cy="12" r="1.3" fill="currentColor"/><circle cx="12" cy="12" r="1.3" fill="currentColor"/><circle cx="19" cy="12" r="1.3" fill="currentColor"/>',
  hash: '<path d="M5 9h14M5 15h14M10 4L8 20M16 4l-2 16"/>',
  eye: '<path d="M2 12s4-7 10-7 10 7 10 7-4 7-10 7S2 12 2 12z"/><circle cx="12" cy="12" r="3"/>',
};

function icon(name, size = 18) {
  const p = ICON_PATHS[name] || ICON_PATHS.spark;
  return `<svg viewBox="0 0 24 24" width="${size}" height="${size}" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">${p}</svg>`;
}
/** Replace every `<span data-ic="name">` under root with the inline SVG. */
function paintIcons(root = document) {
  $$('[data-ic]', root).forEach((node) => {
    node.innerHTML = icon(node.dataset.ic);
    node.removeAttribute('data-ic');
  });
}
function esc(value) {
  return String(value ?? '')
    .replaceAll('&', '&amp;').replaceAll('<', '&lt;').replaceAll('>', '&gt;')
    .replaceAll('"', '&quot;').replaceAll("'", '&#39;');
}
function initials(name) {
  const parts = String(name || '?').trim().split(/\s+/).filter(Boolean);
  return ((parts[0]?.[0] || '?') + (parts.length > 1 ? parts[parts.length - 1][0] : '')).toUpperCase();
}
function plural(n, one, many) { return `${n} ${n === 1 ? one : many || one + 's'}`; }
function clamp(n, a, b) { return Math.max(a, Math.min(b, n)); }
function pct(n) { return n == null || Number.isNaN(Number(n)) ? '—' : Math.round(Number(n) * 100) + '%'; }
const readText = (v) => String(v ?? '').trim();
const capitalize = (s) => s ? s[0].toUpperCase() + s.slice(1) : s;

// ──────────────────────────────── dates & numbers ────────────────────────────────

function parseISO(str) {
  if (!str) return null;
  const d = new Date(`${str}T12:00:00`);
  return Number.isNaN(d.getTime()) ? null : d;
}
function isoDate(d) {
  const x = new Date(d);
  return `${x.getFullYear()}-${String(x.getMonth() + 1).padStart(2, '0')}-${String(x.getDate()).padStart(2, '0')}`;
}
/** Date (or ISO string) + n days → Date. */
function addDays(date, days) {
  const d = typeof date === 'string' ? (parseISO(date) || new Date()) : new Date(date);
  d.setDate(d.getDate() + days);
  return d;
}
function todayISO() { return isoDate(new Date()); }
function fmtDate(str, opts = {}) {
  const d = parseISO(str);
  return d ? d.toLocaleDateString(undefined, { month: 'short', day: 'numeric', ...opts }) : '';
}
function fmtDateLong(str) {
  const d = parseISO(str);
  return d ? d.toLocaleDateString(undefined, { weekday: 'long', month: 'long', day: 'numeric' }) : '';
}
function fmtTime(t) {
  if (!t) return '';
  const [h, m] = String(t).split(':').map(Number);
  if (Number.isNaN(h)) return t;
  const d = new Date(); d.setHours(h, m || 0, 0, 0);
  return d.toLocaleTimeString(undefined, { hour: 'numeric', minute: '2-digit' });
}
function fmtTs(ts) {
  if (!ts) return '';
  const d = new Date(ts * 1000);
  const time = d.toLocaleTimeString(undefined, { hour: 'numeric', minute: '2-digit' });
  if (isoDate(d) === todayISO()) return time;
  const days = Math.round((new Date().setHours(12, 0, 0, 0) - new Date(d).setHours(12, 0, 0, 0)) / 86400000);
  if (days < 7 && days > 0) return `${d.toLocaleDateString(undefined, { weekday: 'short' })} ${time}`;
  return `${d.toLocaleDateString(undefined, { month: 'short', day: 'numeric' })}, ${time}`;
}
function dayDiff(date) {
  const d = parseISO(date), t = parseISO(todayISO());
  return d && t ? Math.round((d - t) / 86400000) : 0;
}
function relativeDay(date) {
  const d = dayDiff(date);
  if (d === 0) return 'Today';
  if (d === 1) return 'Tomorrow';
  if (d === -1) return 'Yesterday';
  if (d > 1 && d < 7) return parseISO(date)?.toLocaleDateString(undefined, { weekday: 'long' }) || '';
  return fmtDate(date);
}
function clock(seconds) {
  const s = Math.max(0, Math.floor(seconds));
  const h = Math.floor(s / 3600), m = Math.floor((s % 3600) / 60), sec = s % 60;
  return h > 0 ? `${h}:${String(m).padStart(2, '0')}:${String(sec).padStart(2, '0')}` : `${m}:${String(sec).padStart(2, '0')}`;
}
function minutesLabel(sec) {
  const m = Math.round((sec || 0) / 60);
  return m < 1 ? '<1 min' : `${m} min`;
}
function fileSize(n) {
  if (!n) return '';
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${Math.round(n / 1024)} KB`;
  return `${(n / 1024 / 1024).toFixed(1)} MB`;
}
const fmt = {
  todayISO, isoDate, parseISO, addDays, dayDiff, fileSize, initials,
  date: fmtDate, dateLong: fmtDateLong, time: fmtTime, ts: fmtTs,
  relativeDay, clock, minutes: minutesLabel, plural, pct,
};

// ──────────────────────────────── API ────────────────────────────────

/** JSON in/out, cookies included. Throws Error(server message). A 401 shows the sign-in screen. */
async function api(path, { method = 'GET', body, headers = {}, ...rest } = {}) {
  const opts = { method, headers: { ...headers }, credentials: 'same-origin', ...rest };
  if (body !== undefined) {
    opts.headers['Content-Type'] = 'application/json';
    opts.body = JSON.stringify(body);
  }
  let res;
  try { res = await fetch(path, opts); }
  catch (e) {
    if (e.name === 'AbortError') throw e;
    throw new Error('Chalk can’t reach its server. Check that it is still running.');
  }
  const text = await res.text();
  let data = null;
  try { data = text ? JSON.parse(text) : null; } catch { data = null; }
  if (res.status === 401) {
    showAuth();
    throw Object.assign(new Error('Please log in again.'), { status: 401 });
  }
  if (!res.ok) {
    const err = new Error((data && data.error) || (text && text.length < 300 ? text : '') || `Request failed (${res.status}).`);
    err.status = res.status;
    err.data = data;
    throw err;
  }
  return data;
}

// ──────────────────────────────── state ────────────────────────────────

const S = {
  user: null,            // { username, display_name, name }
  profile: {},
  settings: {},
  canvas: { connected: false },
  onboardingCompleted: false,
  subjects: [],          // active classes
  allSubjects: [],       // including archived
  stats: null,
  week: null,            // /api/week
  library: null,         // normalised /api/library
  libraryLoaded: false,
  model: null,           // /api/models payload (or a read-only fallback built from /api/status)
  status: null,          // /api/status
  scope: 'all',          // 'all' | subjectId
  focus: false,
  libOpen: false,
  setup: false,          // first-run setup is showing in the empty state
  threads: new Map(),    // scope key → thread (see getThread)
  drafts: {},            // scope key → composer text
  importJob: null,
  ui: { showAllStudy: false, showAllFiles: false, fileQuery: '', dismissedNotices: new Set() },
};

const subject = (id) => (S.allSubjects || []).find((s) => s.id === id) || (S.subjects || []).find((s) => s.id === id) || null;
const subjectName = (id) => subject(id)?.name || '';
const scopeSubject = () => (S.scope === 'all' ? null : subject(S.scope));
const DEFAULT_COLOR = '#1e6a59';
const subjectColor = (id) => subject(id)?.color || DEFAULT_COLOR;
function subjectOptions(selected, includeEmpty = true) {
  const opts = includeEmpty ? ['<option value="">No class</option>'] : [];
  for (const s of S.subjects || []) opts.push(`<option value="${esc(s.id)}" ${s.id === selected ? 'selected' : ''}>${esc(s.name)}</option>`);
  return opts.join('');
}
function firstName() {
  const n = readText(S.user?.name || S.user?.display_name || '');
  return n.split(/\s+/)[0] || '';
}

// ──────────────────────────────── toasts ────────────────────────────────

/** Re-promote the toast stack to the top layer so it stays above modal dialogs. */
function promoteToasts() {
  const root = $('toasts');
  try {
    if (!root.hasAttribute('popover')) root.setAttribute('popover', 'manual');
    if (root.matches(':popover-open')) root.hidePopover();
    root.showPopover();
  } catch { /* browsers without the popover API just use the fixed layer */ }
}
function toast(message, kind = 'info', timeout = 3800) {
  if (!message) return;
  const root = $('toasts');
  const node = el(`<div class="toast ${kind === 'error' ? 'error' : kind === 'success' ? 'success' : ''}"><div class="ic">${icon(kind === 'error' ? 'alert' : kind === 'success' ? 'check' : 'spark', 12)}</div><div class="tx"></div></div>`);
  node.querySelector('.tx').textContent = message;
  root.appendChild(node);
  promoteToasts();
  while (root.children.length > 4) root.firstElementChild.remove();
  const life = kind === 'error' ? Math.max(timeout, 6000) : timeout;
  setTimeout(() => { node.classList.add('out'); setTimeout(() => node.remove(), 200); }, life);
}

// ──────────────────────────────── modal dialogs ────────────────────────────────

/** modal({title, sub, html|node, actions:[{label, kind, onClick}], wide, onClose}) → {el, body, close(), setBusy(b)}.
    An action's onClick may return false (or a promise of false) to keep the dialog open. */
function modal({ title = '', sub = '', html = '', node = null, actions = [], wide = false, onClose = null } = {}) {
  const dlg = document.createElement('dialog');
  if (wide) dlg.className = 'wide';
  dlg.innerHTML = `<div class="dlg-head"><div style="flex:1;min-width:0"><h2></h2><div class="sub" hidden></div></div><button type="button" class="icon-btn quiet" data-x aria-label="Close">${icon('x')}</button></div><div class="dlg-body"></div><div class="dlg-foot" hidden></div>`;
  dlg.querySelector('h2').textContent = title;
  const subEl = dlg.querySelector('.sub');
  if (sub) { subEl.textContent = sub; subEl.hidden = false; }
  const body = dlg.querySelector('.dlg-body');
  if (node) body.appendChild(node); else body.innerHTML = html;
  const foot = dlg.querySelector('.dlg-foot');
  const buttons = [];
  let busy = false;
  const ctl = {
    el: dlg, body,
    close() { if (dlg.open) dlg.close(); },
    setBusy(b) { busy = b; buttons.forEach((x) => { x.disabled = b; }); },
  };
  for (const a of actions) {
    const b = el(`<button type="${a.kind === 'primary' ? 'submit' : 'button'}" class="btn ${a.kind || ''}"></button>`);
    b.textContent = a.label;
    if (a.align === 'left') b.style.marginRight = 'auto';
    b.addEventListener('click', async (e) => {
      e.preventDefault();
      if (busy) return;
      const r = a.onClick ? await a.onClick(ctl) : undefined;
      if (r !== false) ctl.close();
    });
    foot.appendChild(b);
    buttons.push(b);
    foot.hidden = false;
  }
  const primary = foot.querySelector('.btn.primary');
  dlg.addEventListener('submit', (e) => { e.preventDefault(); if (primary && !busy) primary.click(); });
  dlg.querySelector('[data-x]').addEventListener('click', () => ctl.close());
  dlg.addEventListener('mousedown', (e) => { if (e.target === dlg) ctl.close(); });
  dlg.addEventListener('close', () => { dlg.remove(); if (onClose) onClose(); });
  document.body.appendChild(dlg);
  paintIcons(dlg);
  dlg.showModal();
  promoteToasts();
  const focusTarget = dlg.querySelector('[data-autofocus]') || dlg.querySelector('input:not([type=hidden]), textarea, select');
  if (focusTarget) setTimeout(() => focusTarget.focus(), 30);
  return ctl;
}

function confirmDialog(message, { title = 'Are you sure?', confirmLabel = 'Confirm', danger = false } = {}) {
  return new Promise((resolve) => {
    let answered = false;
    modal({
      title, html: `<p class="muted">${esc(message)}</p>`,
      actions: [
        { label: 'Cancel', kind: 'ghost', onClick: () => { answered = true; resolve(false); } },
        { label: confirmLabel, kind: danger ? 'danger' : 'primary', onClick: () => { answered = true; resolve(true); } },
      ],
      onClose: () => { if (!answered) resolve(false); },
    });
  });
}

// ──────────────────────────────── popover menus ────────────────────────────────

let activeMenu = null;
function closeMenu() {
  if (!activeMenu) return;
  const m = activeMenu;
  activeMenu = null;
  m.el.remove();
  m.anchor?.setAttribute('aria-expanded', 'false');
  document.removeEventListener('pointerdown', m.onDown, true);
  document.removeEventListener('keydown', m.onKey, true);
  window.removeEventListener('resize', m.onResize);
  m.onClose?.();
}
/** openMenu(anchor, build(menuEl, close), {align, onClose}) — a small popover under `anchor`. */
function openMenu(anchor, build, { align = 'left', onClose, className = '' } = {}) {
  if (activeMenu && activeMenu.anchor === anchor) { closeMenu(); return null; }
  closeMenu();
  const menu = el(`<div class="menu ${className}" role="menu"></div>`);
  const m = { el: menu, anchor, onClose };
  build(menu, closeMenu);
  paintIcons(menu);
  $('menu-root').appendChild(menu);
  const place = () => {
    const r = anchor.getBoundingClientRect();
    const w = menu.offsetWidth, hgt = menu.offsetHeight, pad = 8;
    let left = align === 'right' ? r.right - w : r.left;
    left = clamp(left, pad, Math.max(pad, window.innerWidth - w - pad));
    let top = r.bottom + 6;
    if (top + hgt > window.innerHeight - pad && r.top - hgt - 6 > pad) top = r.top - hgt - 6;
    menu.style.left = `${left}px`;
    menu.style.top = `${Math.max(pad, top)}px`;
  };
  place();
  m.place = place;
  m.onResize = place;
  m.onDown = (e) => { if (!menu.contains(e.target) && !anchor.contains(e.target)) closeMenu(); };
  m.onKey = (e) => {
    if (e.key === 'Escape') { e.stopPropagation(); e.preventDefault(); const a = anchor; closeMenu(); a.focus?.(); return; }
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      const items = $$('.menu-item, .model-row, .runtime-pick button', menu).filter((x) => !x.disabled);
      if (!items.length) return;
      e.preventDefault();
      const i = items.indexOf(document.activeElement);
      const next = e.key === 'ArrowDown' ? (i < 0 ? 0 : Math.min(items.length - 1, i + 1)) : (i < 0 ? items.length - 1 : Math.max(0, i - 1));
      items[next].focus();
    }
  };
  document.addEventListener('pointerdown', m.onDown, true);
  document.addEventListener('keydown', m.onKey, true);
  window.addEventListener('resize', m.onResize);
  anchor.setAttribute('aria-expanded', 'true');
  activeMenu = m;
  return { el: menu, close: closeMenu, place };
}

// ──────────────────────────────── markdown ────────────────────────────────

function inlineMD(text) {
  let x = esc(text);
  const keep = [];
  const hold = (html) => { keep.push(html); return `\u0000${keep.length - 1}\u0000`; };
  x = x.replace(/`([^`]+)`/g, (_, c) => hold(`<code>${c}</code>`));
  x = x.replace(/\[([^\]]+)\]\((https?:\/\/[^\s)]+)\)/g, (_, t, u) => hold(`<a href="${u}" target="_blank" rel="noopener noreferrer">${t}</a>`));
  x = x.replace(/(https?:\/\/[^\s<]+[^\s<.,;:!?)\]'"])/g, (u) => hold(`<a href="${u}" target="_blank" rel="noopener noreferrer">${u}</a>`));
  x = x.replace(/\*\*([^*]+)\*\*/g, '<strong>$1</strong>');
  x = x.replace(/(^|[\s(])\*([^*\s][^*]*)\*(?=[\s.,;:!?)]|$)/g, '$1<em>$2</em>');
  return x.replace(/\u0000(\d+)\u0000/g, (_, i) => keep[Number(i)]);
}

/** Safe markdown → HTML (everything is escaped first). Supports headings, lists, tables, quotes, code, links. */
function renderMarkdown(md) {
  const lines = String(md || '').replace(/\r/g, '').split('\n');
  const out = [];
  let list = null;
  let para = [];
  const closeList = () => { if (list) { out.push(`</${list}>`); list = null; } };
  const flush = () => { if (para.length) { out.push(`<p>${para.join('<br>')}</p>`); para = []; } };
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    const trimmed = line.trim();
    if (!trimmed) { flush(); closeList(); continue; }
    if (/^```/.test(trimmed)) {
      flush(); closeList();
      const code = [];
      i++;
      while (i < lines.length && !/^```/.test(lines[i].trim())) code.push(lines[i++]);
      out.push(`<pre><code>${esc(code.join('\n'))}</code></pre>`);
      continue;
    }
    if (trimmed.startsWith('|') && lines[i + 1]?.includes('---')) {
      flush(); closeList();
      const rows = [];
      while (i < lines.length && lines[i].trim().startsWith('|')) rows.push(lines[i++].trim());
      i--;
      const cells = (row) => row.replace(/^\||\|$/g, '').split('|').map((c) => c.trim());
      const head = cells(rows[0]);
      const body = rows.slice(2).map(cells);
      out.push(`<table><thead><tr>${head.map((c) => `<th>${inlineMD(c)}</th>`).join('')}</tr></thead><tbody>${body.map((r) => `<tr>${r.map((c) => `<td>${inlineMD(c)}</td>`).join('')}</tr>`).join('')}</tbody></table>`);
      continue;
    }
    const hd = trimmed.match(/^(#{1,4})\s+(.*)$/);
    if (hd) { flush(); closeList(); const n = hd[1].length; out.push(`<h${n + 1}>${inlineMD(hd[2])}</h${n + 1}>`); continue; }
    if (/^[-*•]\s+/.test(trimmed)) {
      flush();
      if (list !== 'ul') { closeList(); out.push('<ul>'); list = 'ul'; }
      out.push(`<li>${inlineMD(trimmed.replace(/^[-*•]\s+/, ''))}</li>`);
      continue;
    }
    if (/^\d+[.)]\s+/.test(trimmed)) {
      flush();
      if (list !== 'ol') { closeList(); out.push('<ol>'); list = 'ol'; }
      out.push(`<li>${inlineMD(trimmed.replace(/^\d+[.)]\s+/, ''))}</li>`);
      continue;
    }
    if (/^>\s?/.test(trimmed)) { flush(); closeList(); out.push(`<blockquote>${inlineMD(trimmed.replace(/^>\s?/, ''))}</blockquote>`); continue; }
    if (/^---+$/.test(trimmed)) { flush(); closeList(); out.push('<hr>'); continue; }
    closeList();
    para.push(inlineMD(trimmed));
  }
  flush(); closeList();
  return out.join('\n');
}

// ──────────────────────────────── auth ────────────────────────────────

let authMode = 'login';
function setAuthMode(mode) {
  authMode = mode;
  const signup = mode === 'signup';
  $('auth-title').textContent = signup ? 'Create your account' : 'Welcome back';
  $('auth-sub').textContent = signup ? 'A private study workspace on this Chalk server.' : 'Log in to pick up where you left off.';
  $('auth-submit').textContent = signup ? 'Create account' : 'Log in';
  $('auth-pass').autocomplete = signup ? 'new-password' : 'current-password';
  $('auth-hint').hidden = !signup;
  $('auth-switch-text').textContent = signup ? 'Already have an account?' : 'New here?';
  $('auth-switch').textContent = signup ? 'Log in' : 'Create an account';
  $('auth-msg').textContent = '';
}

function showAuth() {
  abortAllStreams();
  stopTimers();
  closeMenu();
  closeOverlay(null, { silent: true });
  $$('dialog[open]').forEach((d) => d.close());
  $('app').hidden = true;
  $('auth-screen').hidden = false;
  $('auth-msg').textContent = '';
  setAuthMode('login');
  setTimeout(() => $('auth-user').focus(), 40);
}
function showApp() {
  $('auth-screen').hidden = true;
  $('app').hidden = false;
}

function bindAuth() {
  $('auth-switch').onclick = (e) => { e.preventDefault(); setAuthMode(authMode === 'login' ? 'signup' : 'login'); };
  $('auth-form').onsubmit = async (e) => {
    e.preventDefault();
    const btn = $('auth-submit');
    btn.disabled = true;
    $('auth-msg').textContent = '';
    try {
      const res = await fetch(authMode === 'signup' ? '/api/signup' : '/api/login', {
        method: 'POST', headers: { 'Content-Type': 'application/json' }, credentials: 'same-origin',
        body: JSON.stringify({ username: $('auth-user').value, password: $('auth-pass').value }),
      });
      const text = await res.text();
      let data = null; try { data = text ? JSON.parse(text) : null; } catch { /* not JSON */ }
      if (!res.ok) throw new Error(data?.error || `Could not ${authMode === 'signup' ? 'create the account' : 'log in'} (${res.status}).`);
      $('auth-pass').value = '';
      await boot();
    } catch (err) { $('auth-msg').textContent = err.message; }
    finally { btn.disabled = false; }
  };
}

async function logout() {
  abortAllStreams();
  try { await fetch('/api/logout', { method: 'POST', credentials: 'same-origin' }); } catch { /* ignore */ }
  resetState();
  showAuth();
}

// ──────────────────────────────── loading state ────────────────────────────────

function applyBootstrap(bs) {
  S.user = { ...(bs.user || {}), name: readText(bs.profile?.preferredName) || bs.user?.display_name || bs.user?.username || 'Student' };
  S.profile = bs.profile || {};
  S.settings = bs.settings || {};
  S.canvas = bs.canvas || { connected: false };
  S.onboardingCompleted = !!bs.onboardingCompleted;
  S.subjects = bs.subjects || [];
  S.allSubjects = bs.allSubjects || bs.subjects || [];
  S.stats = bs.stats || null;
}

function resetState() {
  S.user = null; S.profile = {}; S.settings = {}; S.canvas = { connected: false };
  S.subjects = []; S.allSubjects = []; S.week = null; S.library = null; S.libraryLoaded = false;
  S.model = null; S.status = null; S.scope = 'all'; S.setup = false; S.importJob = null;
  S.drafts = {};
  S.ui = { showAllStudy: false, showAllFiles: false, fileQuery: '', dismissedNotices: new Set() };
  for (const th of S.threads.values()) th.el.remove();
  S.threads.clear();
  $('composer-input').value = '';
  $('empty-slot').innerHTML = '';
  $('suggest-slot').innerHTML = '';
  $('notice-slot').innerHTML = '';
  $('lib-body').innerHTML = '';
}

/** Coalesced loader: one request in flight per key, resolves with its result. */
const inflight = new Map();
function once(key, fn) {
  if (inflight.has(key)) return inflight.get(key);
  const p = (async () => { try { return await fn(); } finally { inflight.delete(key); } })();
  inflight.set(key, p);
  return p;
}

async function loadSubjects() {
  return once('subjects', async () => {
    const bs = await api('/api/bootstrap', { cache: 'no-store' });
    applyBootstrap(bs);
    if (S.scope !== 'all' && !S.subjects.some((s) => s.id === S.scope)) { S.scope = 'all'; lsSet(`chalk.scope.${S.user.username}`, 'all'); showThread(getThread('all')); }
    renderChrome();
    renderLibrary();
    renderEmpty();
    renderNotice();
    return bs;
  });
}

async function loadWeek() {
  return once('week', async () => {
    try { S.week = await api('/api/week', { cache: 'no-store' }); }
    catch (e) { if (e.status === 401) throw e; /* keep the previous snapshot */ }
    renderLibrary();
    renderEmpty();
    renderNotice();
    return S.week;
  });
}

async function boot() {
  abortAllStreams();
  try {
    resetState();
    // /api/me answers 200 either way, so a signed-out visit doesn't log a failed request to the console.
    try {
      const me = await (await fetch('/api/me', { cache: 'no-store', credentials: 'same-origin' })).json();
      if (!me.logged_in) { showAuth(); return; }
    } catch { /* fall through to bootstrap, which reports the real problem */ }
    const res = await fetch('/api/bootstrap', { cache: 'no-store', credentials: 'same-origin' });
    if (res.status === 401) { showAuth(); return; }
    if (!res.ok) throw new Error('Could not load your Chalk workspace.');
    const bs = await res.json();
    if (!bs.logged_in) { showAuth(); return; }
    applyBootstrap(bs);
    S.scope = validScope(lsGet(`chalk.scope.${S.user.username}`));
    S.setup = S.subjects.length === 0;
    showApp();
    setFocus(lsGet('chalk.focus') === '1', { silent: true });
    renderChrome();
    getThread(S.scope); showThread(getThread(S.scope));
    renderEmpty();
    renderLibrary();
    // Local server: this normally takes a few milliseconds. Don't hold the screen for more than a moment.
    await Promise.race([
      Promise.allSettled([loadWeek(), loadLibrary(), loadModelInfo(), loadThread(S.scope)]),
      wait(2500),
    ]);
    renderAll();
    startTimers();
    maybeSetupHint();
  } catch (e) {
    showAuth();
    $('auth-msg').textContent = e.message || 'Could not reach the Chalk server.';
  }
}

/** Re-render every pane from state. */
function renderAll() {
  renderChrome();
  renderEmpty();
  renderNotice();
  renderLibrary();
  renderModelPill();
  updateComposerState();
}

/** Public: refetch data and repaint. Targets: 'week' | 'library' | 'subjects' | 'all' (and notification-only
    hints like 'calendar', 'study', 'memory', 'files', 'settings'). Resolves when done. */
async function refresh(...targets) {
  const raw = targets.flat().filter(Boolean);
  const want = new Set(raw.length ? raw : ['all']);
  if (want.has('all')) { want.add('week'); want.add('library'); want.add('subjects'); }
  if (want.has('calendar')) want.add('week');
  if (want.has('files') || want.has('study')) want.add('library');
  if (want.has('settings')) want.add('subjects');
  const jobs = [];
  if (want.has('subjects')) jobs.push(loadSubjects());
  if (want.has('week')) jobs.push(loadWeek());
  if (want.has('library')) jobs.push(loadLibrary());
  await Promise.allSettled(jobs);
  window.dispatchEvent(new CustomEvent('chalk:refresh', { detail: { targets: Array.from(want), requested: raw } }));
}

// ──────────────────────────────── chrome: top bar, header ────────────────────────────────

function validScope(key) {
  return key && key !== 'all' && key !== 'general' && S.subjects.some((s) => s.id === key) ? key : 'all';
}

function renderChrome() {
  renderChips();
  renderAgentHeader();
  const name = S.user?.name || 'Student';
  $('avatar-initials').textContent = initials(name);
  $('avatar-btn').title = name;
  $('canvas-dot').hidden = !S.canvas?.connected;
  renderModelPill();
}

function renderChips() {
  const items = [{ id: 'all', name: 'All classes' }, ...S.subjects];
  $('chips').innerHTML = items.map((s) => `<button class="scope-chip" type="button" data-scope="${esc(s.id)}" aria-current="${S.scope === s.id}">${s.id === 'all' ? '' : `<span class="cdot" style="background:${esc(s.color || DEFAULT_COLOR)}"></span>`}${esc(s.name)}</button>`).join('')
    + `<button class="scope-chip add" type="button" data-scope-add aria-label="Add a class" title="Add a class">${icon('plus')}</button>`;
  const cur = $('chips').querySelector('[aria-current=true]');
  if (cur && cur.scrollIntoView) cur.scrollIntoView({ inline: 'nearest', block: 'nearest' });
}

function renderAgentHeader() {
  const subj = scopeSubject();
  $('agent-title').textContent = subj ? `${subj.name} tutor` : 'Chalk';
  $('agent-sub').innerHTML = subj
    ? `Teaches from your ${esc(subj.name)} files · <a data-act="edit-class" role="button" tabindex="0">Edit class</a>`
    : 'Tell Chalk a goal and it gets it done';
  $('scope-switch-label').textContent = subj ? subj.name : 'All classes';
  $('lib-scope').textContent = subj ? subj.name : 'All classes';
  const hint = subj ? `${subj.name} tutor` : 'Chalk';
  $('composer-hint').textContent = `${hint} · Enter to send, Shift+Enter for a new line`;
}

function bindChips() {
  $('chips').addEventListener('click', (e) => {
    if (e.target.closest('[data-scope-add]')) { openSubjectDialog(null); return; }
    const b = e.target.closest('[data-scope]');
    if (b) setScope(b.dataset.scope);
  });
  $('agent-sub').addEventListener('click', (e) => { if (e.target.closest('[data-act=edit-class]')) openSubjectDialog(scopeSubject()); });
  $('agent-sub').addEventListener('keydown', (e) => { if (e.key === 'Enter' && e.target.closest('[data-act=edit-class]')) openSubjectDialog(scopeSubject()); });
  $('scope-switch').addEventListener('click', (e) => {
    openMenu(e.currentTarget, (m, close) => {
      m.innerHTML = [{ id: 'all', name: 'All classes' }, ...S.subjects].map((s) => `<button class="menu-item" role="menuitemradio" aria-checked="${S.scope === s.id}" data-scope="${esc(s.id)}">${s.id === 'all' ? icon('layers') : `<span class="cdot" style="background:${esc(s.color || DEFAULT_COLOR)}"></span>`}<span class="grow">${esc(s.name)}</span></button>`).join('')
        + `<div class="menu-sep"></div><button class="menu-item" data-scope-add>${icon('plus')}<span class="grow">Add a class</span></button>`;
      m.addEventListener('click', (ev) => {
        const add = ev.target.closest('[data-scope-add]');
        const b = ev.target.closest('[data-scope]');
        close();
        if (add) openSubjectDialog(null); else if (b) setScope(b.dataset.scope);
      });
    });
  });
}

/** Switch the class scope: chips, tutor, both panes. */
async function setScope(key, { force = false } = {}) {
  key = validScope(key);
  if (key === S.scope && !force) return;
  S.drafts[S.scope] = $('composer-input').value;
  S.scope = key;
  if (S.user) lsSet(`chalk.scope.${S.user.username}`, key);
  S.ui.fileQuery = ''; S.ui.showAllFiles = false; S.ui.showAllStudy = false;
  const th = getThread(key);
  showThread(th);
  $('composer-input').value = S.drafts[key] || '';
  autosize($('composer-input'));
  renderChrome();
  renderLibrary();
  renderEmpty();
  renderNotice();
  updateComposerState();
  if (!th.loaded) { await loadThread(key); renderEmpty(); showThread(th); }
}

// ──────────────────────────────── model pill + menu ────────────────────────────────

function modelCanSwitch() {
  const m = S.model;
  if (m && !m.fallback && Array.isArray(m.providers) && m.providers.length) return true;
  return !!(m && !m.fallback && /ollama/i.test(String(m.provider || '')) && Array.isArray(m.models) && m.models.length);
}
function modelLabel(m, id) {
  const hit = (m?.models || []).find((x) => x.id === id);
  return hit?.label || id || 'Model';
}
function anyInstalling() { return (S.model?.models || []).some((x) => x.installing || x.loading); }
function engineBusy() { return !!(S.model?.starting || S.model?.prefetching || S.model?.engine?.busy || anyInstalling()); }

/** The "Runs with" switch shown in the model menu and Settings. */
function runtimeSwitchHTML({ heading = true } = {}) {
  const providers = (S.model?.providers || []).filter((p) => p.id !== 'openai' || p.current);
  if (providers.length < 2) return '';
  const buttons = providers.map((p) => `<button type="button" data-provider="${esc(p.id)}" class="${p.current ? 'active' : ''}" aria-pressed="${p.current}" ${(p.available === false || p.id === 'openai') ? 'disabled' : ''}>${esc(p.label)}</button>`).join('');
  const head = heading ? '<div class="menu-head"><strong>Runs with</strong><span>The engine that runs the model. Your data stays put.</span></div>' : '';
  return `${head}<div class="segmented runtime-pick" role="group" aria-label="Model engine">${buttons}</div>`;
}

async function selectProvider(id) {
  const label = (S.model?.providers || []).find((p) => p.id === id)?.label || id;
  try {
    const r = await api('/api/models/provider', { method: 'POST', body: { provider: id } });
    if (r && Array.isArray(r.models)) { S.model = r; modelChanged(); }
    toast(`Now running with ${label}.`, 'success', 4200);
  } catch (e) { toast(e.message, 'error', 7000); }
  await loadModelInfo().catch(() => {});
  renderSettingsIfOpen();
}

async function selectModel(id) {
  try {
    // The server answers with the same listing as GET /api/models plus `ready`.
    const r = await api('/api/models/select', { method: 'POST', body: { model: id } });
    if (r && Array.isArray(r.models)) { S.model = r; modelChanged(); }
    const label = modelLabel(S.model, id);
    const engine = S.model?.providerId;
    if (r && r.ready === false) {
      toast(engine === 'mistralrs'
        ? `Loading ${label} in mistral.rs. The first run downloads it into ./models.`
        : `Installing ${label}. Chalk uses the current model until it is ready.`, 'success', 5200);
    } else {
      toast(`Now using ${label}.`, 'success', 4200);
    }
  } catch (e) { toast(e.message, 'error', 7000); }
  await loadModelInfo().catch(() => {});
}

function renderModelPill() {
  const pill = $('model-pill');
  const m = S.model, st = S.status;
  if (!m && !st) {
    $('model-name').textContent = 'Model offline';
    $('model-dot').className = 'dot bad';
    pill.dataset.static = '1';
    pill.title = 'Chalk can’t read the model status.';
    return;
  }
  const active = m?.active || st?.model;
  $('model-name').textContent = modelLabel(m, active);
  const installing = anyInstalling();
  const busy = installing || !!m?.starting;
  const reachable = m && typeof m.reachable === 'boolean' ? m.reachable : st?.reachable;
  const installed = st ? st.modelInstalled !== false : true;
  const dotCls = reachable === undefined ? '' : (reachable && installed ? 'ok' : reachable ? 'warn' : 'bad');
  $('model-dot').outerHTML = busy ? '<span class="spin" id="model-dot"></span>' : `<span class="dot ${dotCls}" id="model-dot"></span>`;
  if (modelCanSwitch()) pill.removeAttribute('data-static'); else pill.dataset.static = '1';
  const parts = [`${m?.providerLabel || m?.provider || st?.providerLabel || 'Model'}: ${modelLabel(m, active) || active || 'unknown'}`];
  if (reachable !== undefined) parts.push(reachable ? (installed ? 'reachable' : 'reachable, model not installed') : 'unreachable');
  if (installing) parts.push(m?.providerId === 'mistralrs' ? 'loading…' : 'installing…');
  if (m?.phase === 'downloading') parts.push('downloading model…');
  if (S.canvas?.connected) parts.push('Canvas connected');
  pill.title = parts.join(' · ');
}

async function loadModelInfo() {
  return once('model', async () => {
    const [m, st] = await Promise.allSettled([api('/api/models'), api('/api/status')]);
    S.status = st.status === 'fulfilled' ? st.value : null;
    if (m.status === 'fulfilled' && m.value && Array.isArray(m.value.models)) S.model = m.value;
    else if (S.status) S.model = { active: S.status.model, provider: S.status.provider || S.status.providerLabel, models: [], canInstall: false, fallback: true };
    else S.model = null;
    renderModelPill();
    modelChanged();
    return S.model;
  });
}

/** Repaint everything that shows models, and keep polling while a download runs. */
let modelPollTimer = null;
const modelHosts = new Set(); // elements (settings) that render the model list
function modelChanged() {
  renderModelPill();
  if (activeMenu?.el.classList.contains('model-menu')) buildModelMenu(activeMenu.el);
  for (const h of modelHosts) { if (h.isConnected) fillModelList(h); else modelHosts.delete(h); }
  clearTimeout(modelPollTimer);
  if (engineBusy()) modelPollTimer = setTimeout(() => { loadModelInfo().catch(() => {}); }, 2000);
}

/** One row per model: state + progress. Shared by the model menu and Settings. */
function modelRowsHTML() {
  const m = S.model;
  if (!m?.models?.length) return '';
  return m.models.map((x) => {
    const active = x.id === m.active;
    const inst = x.installing;
    const loading = x.loading;
    let state = '';
    if (loading) state = '<span class="spin"></span>';
    else if (inst) state = `<span class="spin"></span>${esc(String(Math.round(inst.percent || 0)))}%`;
    else if (active && m.reachable !== false && m.starting !== true) state = `<span style="color:var(--accent)">${icon('check', 16)}</span>`;
    else if (active && (m.reachable === false || m.starting)) state = m.providerId === 'mistralrs' ? 'Not ready' : '';
    else if (x.installed) state = '';
    else state = m.canInstall === false ? 'Not installed' : (x.installError ? 'Retry' : (m.providerId === 'mistralrs' ? 'Download' : 'Install'));
    const sub = [x.sizeGb ? `${Number(x.sizeGb).toFixed(1).replace(/\.0$/, '')} GB` : '', x.note || ''].filter(Boolean).join(' · ');
    const failedInstall = !inst && x.installError ? `<span class="mr-sub" style="color:var(--danger)">Install failed: ${esc(x.installError)}</span>` : '';
    return `<button type="button" class="model-row" role="menuitemradio" aria-checked="${active}" data-model="${esc(x.id)}" ${!x.installed && m.canInstall === false && !loading ? 'disabled' : ''}>
      <span class="mr-main"><span class="mr-name">${esc(x.label || x.id)}${x.recommended ? '<span class="badge accent">Recommended</span>' : ''}</span>
      ${sub ? `<span class="mr-sub">${esc(sub)}</span>` : ''}${failedInstall}
      ${loading ? `<span class="mr-sub">${esc(loading.status || 'Loading…')}</span>` : ''}
      ${inst ? `<span class="progress" role="progressbar" aria-valuenow="${Math.round(inst.percent || 0)}" aria-valuemin="0" aria-valuemax="100"><span style="width:${clamp(inst.percent || 0, 2, 100)}%"></span></span><span class="mr-sub">${esc(inst.status || 'Installing…')}</span>` : ''}</span>
      <span class="mr-state">${state}</span></button>`;
  }).join('');
}
function fillModelList(host) {
  host.innerHTML = modelRowsHTML();
}
function buildModelMenu(menu) {
  menu.classList.add('model-menu');
  const reachable = typeof S.model?.reachable === 'boolean' ? S.model.reachable : S.status?.reachable;
  const engine = S.model?.providerLabel || S.model?.provider || 'the model';
  const head = reachable === false && !engineBusy()
    ? `<div class="menu-note" style="color:var(--danger)">${S.model?.providerId === 'mistralrs'
      ? `Chalk is still getting the model ready and retries on its own.${S.model?.error ? ` (${esc(String(S.model.error).slice(0, 160))})` : ''} If this stays, close a few memory-heavy apps.`
      : `Chalk can’t reach ${esc(engine)}. Start Ollama, then try again.`}</div>` : '';
  const loadingNote = S.model?.starting
    ? `<div class="menu-note">mistral.rs is ${S.model.phase === 'downloading' ? 'downloading' : 'loading'} ${esc(modelLabel(S.model, S.model.active))}. The first run takes a while; this page updates automatically.</div>`
    : '';
  const downloadNote = S.model?.prefetching
    ? `<div class="menu-note">Downloading missing models for offline use: ${esc(modelLabel(S.model, S.model.downloading))}${Number(S.model.downloadTotal) ? ` (${Math.min(Number(S.model.downloadDone) + 1, Number(S.model.downloadTotal))}/${S.model.downloadTotal})` : ''}…</div>`
    : S.model?.downloadError
      ? `<div class="menu-note" style="color:var(--danger)">Couldn’t download a model: ${esc(S.model.downloadError)}</div>`
      : '';
  const note = S.model?.providerId === 'mistralrs'
    ? `Models are kept in <code>./models</code> and reused from Ollama when they already exist there.${Number(S.model?.imported || 0) ? ` ${S.model.imported} model${S.model.imported === 1 ? '' : 's'} imported so far.` : ''}`
    : 'Thinking is set to the maximum for every model.';
  menu.innerHTML = `${runtimeSwitchHTML()}
    <div class="menu-head"><strong>Model</strong><span>Runs on this machine</span></div>${head}${loadingNote}${downloadNote}${modelRowsHTML()}
    <div class="menu-sep"></div><div class="menu-note">${note}</div>`;
  menu.onclick = (e) => {
    const p = e.target.closest('[data-provider]');
    if (p) { selectProvider(p.dataset.provider); closeMenu(); return; }
    const b = e.target.closest('[data-model]');
    if (!b) return;
    const stale = S.model?.providerId === 'mistralrs' && S.model?.reachable === false && !engineBusy();
    if (b.dataset.model !== S.model?.active || stale) selectModel(b.dataset.model);
    else closeMenu();
  };
  activeMenu?.place?.();
}
function bindModelPill() {
  $('model-pill').addEventListener('click', (e) => {
    if (!modelCanSwitch()) {
      const st = S.status;
      toast(st ? `${st.providerLabel || 'Model'} · ${st.model}. ${st.reachable ? 'Reachable.' : 'Not reachable right now.'}` : 'Chalk can’t read the model status.', st && !st.reachable ? 'error' : 'info');
      return;
    }
    loadModelInfo().catch(() => {});
    openMenu(e.currentTarget, (m) => buildModelMenu(m), { align: 'right', className: 'model-menu' });
  });
}

// ──────────────────────────────── account menu ────────────────────────────────

function bindAvatar() {
  $('avatar-btn').addEventListener('click', (e) => {
    openMenu(e.currentTarget, (m, close) => {
      const canvas = S.canvas?.connected ? `Canvas connected` : 'Canvas not connected';
      m.innerHTML = `<div class="menu-head"><strong>${esc(S.user?.name || 'Student')}</strong><span>${esc(S.user?.username || '')} · ${esc(canvas)}</span></div><div class="menu-sep"></div>
        <button class="menu-item" data-go="knows">${icon('brain')}<span class="grow">What Chalk knows</span></button>
        <button class="menu-item" data-go="plan">${icon('calendar')}<span class="grow">Plan</span></button>
        <button class="menu-item" data-go="settings">${icon('settings')}<span class="grow">Settings</span></button>
        <div class="menu-sep"></div>
        <button class="menu-item danger" data-go="logout">${icon('logout')}<span class="grow">Log out</span></button>`;
      m.addEventListener('click', (ev) => {
        const b = ev.target.closest('[data-go]');
        if (!b) return;
        close();
        const go = b.dataset.go;
        if (go === 'logout') logout(); else openOverlay(go);
      });
    }, { align: 'right' });
  });
}

// ════════════════════════════════ AGENT PANE ════════════════════════════════
//
// A "task" is one request and everything Chalk did about it. Live (streamed NDJSON) and persisted
// (GET /api/thread, assistant messages with `actions`) tasks go through the same TaskView, so a reloaded
// timeline looks exactly like the live one.

const TOOL_LABELS = {
  search_memory: ['Searching your memory', 'Searched your memory'],
  remember: ['Saving this to memory', 'Saved to memory'],
  update_memory: ['Correcting your memory', 'Updated your memory'],
  forget_memory: ['Archiving a memory', 'Archived a memory'],
  get_student_context: ['Reading your study context', 'Read your study context'],
  list_calendar_events: ['Checking your calendar', 'Checked your calendar'],
  create_calendar_event: ['Adding to your calendar', 'Added to your calendar'],
  update_calendar_event: ['Updating your calendar', 'Updated your calendar'],
  delete_calendar_event: ['Removing from your calendar', 'Removed from your calendar'],
  propose_calendar_change: ['Preparing a calendar change', 'Calendar change ready to review'],
  create_study_session: ['Planning a study session', 'Planned a study session'],
  list_due_reviews: ['Finding your due flashcards', 'Found your due flashcards'],
  create_review_item: ['Creating a flashcard', 'Created a flashcard'],
  plan_study_week: ['Planning your study week', 'Planned your study week'],
  get_progress: ['Reading your progress', 'Read your progress'],
  get_week_overview: ['Checking what’s coming up', 'Checked what’s coming up'],
  get_study_materials: ['Looking at your study materials', 'Looked at your study materials'],
  generate_study_materials: ['Building flashcards and a quiz', 'Built flashcards and a quiz'],
  read_document: ['Reading a document', 'Read a document'],
  prepare_exam_or_workflow: ['Getting you ready', 'Got you ready'],
  get_canvas_assignments: ['Checking Canvas', 'Checked Canvas'],
  list_canvas_courses: ['Reading your Canvas classes', 'Read your Canvas classes'],
  import_canvas_course: ['Importing from Canvas', 'Imported from Canvas'],
  search_library: ['Searching your files', 'Searched your files'],
  queue_background_work: ['Queueing background work', 'Queued background work'],
};
function humanizeTool(name) {
  const t = String(name || 'working').replaceAll('_', ' ').trim();
  return t ? t[0].toUpperCase() + t.slice(1) : 'Working';
}
function stepLabel(name, state, label) {
  if (label) return label;
  const pair = TOOL_LABELS[name];
  if (pair) return state === 'running' ? pair[0] : pair[1];
  return humanizeTool(name);
}

/** Map any server error text to something a student can act on. */
function explainError(raw, status) {
  const t = String(raw || '').trim();
  const low = t.toLowerCase();
  // The server words a 503 (model installing, nothing can run) in plain language already.
  if (status === 503 && t) return { text: t, detail: '' };
  if (/mistral\.rs is still (loading|downloading)|mistral\.rs is (loading|downloading)/.test(low)) {
    return { text: t, detail: '' };
  }
  if (/still (installing|downloading|pulling)|is installing|installing the model|downloading (the )?model|pulling|loading model/.test(low)) {
    return { text: 'The model is still loading. Chalk can start as soon as it finishes; you can watch progress in the model menu at the top.', detail: t };
  }
  if (/(model|tag).{0,40}(not found|isn’t installed|isn't installed|not installed|not available)|no such model|try pulling|pull .{0,30}first/.test(low)) {
    return { text: 'The selected model isn’t available yet. Pick it in the model menu to download or import it, then try again.', detail: t };
  }
  if (/unreachable|connection refused|error sending request|could not connect|couldn’t connect|connect(ion)? error|timed out|timeout|dns|failed to fetch|econn|not running|offline|can’t reach|cannot reach|network/.test(low)) {
    const engine = S.model?.providerLabel || S.model?.provider || 'the model engine';
    if (S.model?.providerId === 'mistralrs') {
      return { text: 'The model took too long or isn’t ready yet. Chalk keeps retrying in the background; open the model menu to watch it, then send your message again.', detail: t };
    }
    return { text: `Chalk can’t reach ${engine} right now. Start Ollama (open the Ollama app, or run ollama serve), then retry.`, detail: t };
  }
  if (/too long/.test(low)) return { text: 'That message is too long. Try asking for one thing at a time.', detail: '' };
  return { text: t || 'Something went wrong.', detail: '' };
}

/** Accept both the live `artifact` event and the persisted `{kind:'artifact', …}` action shapes. */
function normArtifact(a) {
  let kind = a.artifactKind || a.artifact_kind || a.itemKind || a.subtype || a.artifactType;
  if (!kind) kind = a.kind && a.kind !== 'artifact' ? a.kind : (a.type && a.type !== 'artifact' ? a.type : 'file');
  kind = String(kind).toLowerCase();
  const map = { flashcards: 'deck', flashcard_deck: 'deck', practice_quiz: 'quiz', study_session: 'session', calendar_event: 'event', assignment: 'event', exam: 'event', calendar_proposal: 'proposal', document: 'file', doc: 'file', canvas_course: 'course' };
  kind = map[kind] || kind;
  return {
    kind, id: a.id ?? a.ref ?? '', title: a.title || a.name || '', subtitle: a.subtitle || a.detail || '',
    subjectId: a.subjectId ?? a.subject_id ?? null, date: a.date || null,
  };
}
const ARTIFACT_ICON = { deck: 'deck', quiz: 'quiz', session: 'timer', event: 'calendar', proposal: 'calendar', file: 'file', note: 'note', course: 'cap' };
const ARTIFACT_CTA = { deck: 'Study', quiz: 'Take quiz', session: 'Start', event: 'Open', proposal: 'Review', file: 'Open', note: 'Open', course: 'View' };

function openArtifact(a) {
  const k = a.kind;
  if (k === 'deck' || k === 'quiz' || k === 'session') return openOverlay('study', { kind: k, id: a.id, subjectId: a.subjectId });
  if (k === 'event') return openOverlay('plan', { eventId: a.id, date: a.date || undefined });
  if (k === 'proposal') return openOverlay('plan', { proposalId: a.id, date: a.date || undefined });
  if (k === 'course') { revealLibrary(a.subjectId); return undefined; }
  return openOverlay('doc', { id: a.id });
}

/** Bring the library pane into view (scroll/highlight; opens the drawer where the pane is tucked away). */
function revealLibrary(subjectId) {
  if (subjectId && subject(subjectId) && S.scope !== subjectId) setScope(subjectId);
  if (drawerMode()) setLibOpen(true);
  setTimeout(() => {
    const sec = $('lib-body').querySelector('[data-sec=materials]');
    if (!sec) return;
    sec.scrollIntoView({ block: 'start', behavior: reducedMotion() ? 'auto' : 'smooth' });
    sec.animate?.([{ background: 'var(--accent-soft)' }, { background: 'transparent' }], { duration: 1400 });
  }, 120);
}

// ──────────────────────────────── threads ────────────────────────────────

function getThread(key) {
  key = key || 'all';
  let th = S.threads.get(key);
  if (!th) {
    const host = el(`<div class="thread" data-scope="${esc(key)}" hidden></div>`);
    $('threads').appendChild(host);
    th = {
      key, el: host, loaded: false, loading: null, tasks: [], hasMore: false, start: 0,
      streaming: false, controller: null, queue: [], isTutor: key !== 'all',
      turnId: null, activeTurn: null,
      changed() { if (this.key === S.scope) scrollEnd(); },
    };
    S.threads.set(key, th);
  }
  return th;
}
const currentThread = () => getThread(S.scope);

function showThread(th) {
  for (const t of S.threads.values()) t.el.hidden = t !== th;
  $('agent').classList.toggle('is-empty', th.tasks.length === 0);
  scrollEnd(true);
}

async function loadThread(key, { force = false } = {}) {
  const th = getThread(key);
  if (th.streaming) return th;
  if (th.loaded && !force) return th;
  if (th.loading) return th.loading;
  th.loading = (async () => {
    try {
      const data = await api(`/api/thread?tutor=${encodeURIComponent(key === 'all' ? 'general' : key)}&limit=60`);
      th.start = data.start || 0;
      th.hasMore = !!data.hasMore;
      th.activeTurn = data.activeTurn?.id || null;
      th.loaded = true;
      renderThread(th, data.messages || []);
    } catch (e) {
      th.loaded = true; // an unreadable history must not block starting a new task
    } finally { th.loading = null; }
    return th;
  })();
  return th.loading;
}

/** Group a flat message list into tasks: a user request plus the assistant reply that answered it. */
function groupMessages(msgs) {
  const tasks = [];
  let cur = null;
  for (const m of msgs) {
    if (m.role === 'user') { cur = { user: m, assistant: null }; tasks.push(cur); }
    else if (cur && !cur.assistant) cur.assistant = m;
    else { cur = { user: null, assistant: m }; tasks.push(cur); }
  }
  return tasks;
}

function makePersistedView(th, g, isLast) {
  const v = new TaskView(th, { request: g.user?.content || '', at: g.user?.at || g.assistant?.at, proactive: !!g.assistant?.proactive && !g.user });
  v.loadPersisted(g.assistant, isLast);
  return v;
}

function renderThread(th, messages) {
  th.el.innerHTML = '';
  th.tasks = [];
  if (th.hasMore) th.el.appendChild(loadEarlierButton(th));
  const groups = groupMessages(messages);
  const activeTurn = th.activeTurn || null;
  th.activeTurn = null;
  // The last task is still running on the server, so render it as a live card and attach
  // instead of showing the (possibly stale) persisted reply underneath.
  let pending = null;
  groups.forEach((g, i) => {
    if (activeTurn && i === groups.length - 1) { pending = g; return; }
    const v = makePersistedView(th, g, i === groups.length - 1);
    th.tasks.push(v);
    th.el.appendChild(v.el);
  });
  if (th === currentThread()) $('agent').classList.toggle('is-empty', th.tasks.length === 0 && !activeTurn);
  if (activeTurn) {
    const v = addTask(th, pending?.user?.content || '');
    if (pending?.user?.at) { v.at = pending.user.at; v.el.querySelector('.t').textContent = fmtTs(v.at); }
    attachTurn(th, v, activeTurn);
  }
  scrollEnd(true);
}

function loadEarlierButton(th) {
  const b = el(`<button type="button" class="btn ghost small load-earlier">Show earlier tasks</button>`);
  b.onclick = async () => {
    b.disabled = true;
    try {
      const data = await api(`/api/thread?tutor=${encodeURIComponent(th.key === 'all' ? 'general' : th.key)}&limit=60&before=${th.start}`);
      th.start = data.start || 0;
      th.hasMore = !!data.hasMore;
      const sc = $('timeline-scroll');
      const before = sc.scrollHeight - sc.scrollTop;
      const groups = groupMessages(data.messages || []);
      const anchor = th.tasks[0]?.el || null;
      const views = groups.map((g) => makePersistedView(th, g, false));
      for (const v of views) th.el.insertBefore(v.el, anchor);
      th.tasks = views.concat(th.tasks);
      if (!th.hasMore) b.remove(); else b.disabled = false;
      sc.scrollTop = sc.scrollHeight - before;
    } catch (e) { toast(e.message, 'error'); b.disabled = false; }
  };
  return b;
}

// ──────────────────────────────── task card ────────────────────────────────

const STEP_ICON = {
  running: '<span class="spin"></span>',
  done: icon('check', 16),
  error: icon('dismiss', 16),
  warn: icon('alert', 16),
};

class TaskView {
  constructor(th, { request = '', at = 0, proactive = false } = {}) {
    this.th = th;
    this.request = request;
    this.proactive = proactive;
    this.at = at || Math.floor(Date.now() / 1000);
    this.el = el(`<article class="task is-running is-idle ${th.isTutor ? 'is-tutor' : ''} ${proactive ? 'is-proactive' : ''}">
      <div class="task-req"><span class="who"></span><div class="q"></div><span class="t"></span><button type="button" class="btn ghost small" data-stop hidden>${icon('stop', 12)}Stop</button></div>
      <div class="task-body">
        <div class="steps" role="list" aria-live="polite" aria-relevant="additions text" aria-label="What Chalk is doing"></div>
        <div class="outcomes"></div>
        <div class="result md"></div>
        <div class="ask"></div>
        <div class="tail"><span class="spin"></span><span class="tail-text">Thinking…</span></div>
        <details class="think" hidden><summary>Show thinking</summary><div class="think-text"></div></details>
        <div class="task-error" role="alert"></div>
      </div>
    </article>`);
    this.q = this.el.querySelector('.q');
    this.bodyEl = this.el.querySelector('.task-body');
    this.stepsEl = this.el.querySelector('.steps');
    this.outcomesEl = this.el.querySelector('.outcomes');
    this.resultEl = this.el.querySelector('.result');
    this.askEl = this.el.querySelector('.ask');
    this.thinkEl = this.el.querySelector('details.think');
    this.thinkText = this.el.querySelector('.think-text');
    this.errEl = this.el.querySelector('.task-error');
    this.stopBtn = this.el.querySelector('[data-stop]');
    // A reply with no request of its own: Chalk started it (proactive) or it continues an earlier task.
    this.q.textContent = request || (proactive ? 'Chalk started this for you' : 'Follow-up');
    this.el.querySelector('.who').textContent = request ? 'You' : 'Chalk';
    this.el.querySelector('.t').textContent = fmtTs(this.at);
    this.stopBtn.onclick = () => stopThread(this.th);
    this.thinkEl.addEventListener('toggle', () => { if (this.thinkEl.open) this.thinkText.textContent = this.thinking; });
    this.reset();
  }

  /** Clear everything (also used by Retry) and go back to the running state. */
  reset() {
    this.steps = new Map();
    this.artifacts = new Map();
    this.seq = 0;
    this.raw = '';
    this.thinking = '';
    this.state = 'running';
    this.error = '';
    this.el.querySelectorAll('.task-banner, .task-note').forEach((n) => n.remove());
    this.stepsEl.innerHTML = '';
    this.outcomesEl.innerHTML = '';
    this.resultEl.innerHTML = '';
    this.resultEl.classList.remove('clamped');
    this.el.querySelector('.result-more')?.remove();
    this.askEl.innerHTML = '';
    this.askEl.className = 'ask';
    this.errEl.innerHTML = '';
    this.thinkEl.hidden = true;
    this.thinkEl.open = false;
    this.thinkText.textContent = '';
    this.setState('running');
  }

  setState(state) {
    this.state = state;
    const c = this.el.classList;
    c.toggle('is-running', state === 'running');
    c.toggle('is-done', state === 'done');
    c.toggle('is-error', state === 'error');
    c.toggle('is-stopped', state === 'stopped');
    this.stopBtn.hidden = state !== 'running';
    this.updateIdle();
  }
  updateIdle() {
    const runningSteps = this.stepsEl.querySelector('.step.running');
    this.el.classList.toggle('is-idle', this.state === 'running' && !runningSteps && !this.raw);
  }

  begin() { this.setState('running'); }

  // ── events ──
  handle(ev) {
    switch (ev.type) {
      case 'thinking': this.addThinking(ev.text); break;
      case 'tool': this.tool(ev); break;
      case 'artifact': this.artifact(ev); break;
      case 'content': this.addContent(ev.text); break;
      case 'ask': this.setAsk(ev, true); break;
      case 'reset': this.discardText(); break;
      case 'notice': this.addNote(ev.text); break;
      case 'start': if (ev.note) this.addBanner(ev.note); break;
      case 'error': this.error = ev.error || 'Chalk ran into an error.'; break;
      default: break;
    }
  }

  tool(ev) {
    const state = ev.state === 'running' ? 'running' : ev.state === 'error' ? 'error' : ev.state === 'warning' ? 'warn' : 'done';
    let key = ev.id ? String(ev.id) : '';
    let step = key ? this.steps.get(key) : null;
    if (!step && state !== 'running') {
      // Older servers send no id: finish the most recent running step with the same name.
      const running = Array.from(this.steps.values()).filter((s) => s.state === 'running' && s.name === ev.name);
      step = running[running.length - 1] || null;
    }
    if (!step) {
      key = key || `s${++this.seq}`;
      const node = el(`<div class="step" role="listitem"><span class="step-ic"></span><div class="step-text"><span class="step-label"></span><span class="step-detail"></span></div></div>`);
      step = { key, name: ev.name, node, state: 'running' };
      this.steps.set(key, step);
      this.stepsEl.appendChild(node);
    }
    step.state = state;
    step.node.className = `step ${state}`;
    step.node.querySelector('.step-ic').innerHTML = STEP_ICON[state] || STEP_ICON.done;
    step.node.querySelector('.step-label').textContent = stepLabel(ev.name, state, ev.label);
    const detail = step.node.querySelector('.step-detail');
    detail.textContent = state === 'running' ? '' : readText(ev.detail);
    detail.hidden = !detail.textContent;
    step.node.setAttribute('aria-busy', state === 'running' ? 'true' : 'false');
    this.updateIdle();
    this.th.changed();
  }

  artifact(ev) {
    const a = normArtifact(ev);
    const k = `${a.kind}:${a.id}`;
    let node = this.artifacts.get(k);
    const html = `<span class="oc-ic">${icon(ARTIFACT_ICON[a.kind] || 'file', 19)}</span><span class="oc-main"><span class="oc-title"></span><span class="oc-sub"></span></span><span class="oc-cta"><span class="t">${esc(ARTIFACT_CTA[a.kind] || 'Open')}</span>${icon('arrow', 15)}</span>`;
    if (!node) {
      node = el(`<button type="button" class="outcome" data-kind="${esc(a.kind)}"></button>`);
      this.artifacts.set(k, node);
      this.outcomesEl.appendChild(node);
    }
    node.innerHTML = html;
    node.querySelector('.oc-title').textContent = a.title || capitalize(a.kind);
    const sub = [a.subtitle, a.subjectId && S.scope === 'all' ? subjectName(a.subjectId) : ''].filter(Boolean).join(' · ');
    node.querySelector('.oc-sub').textContent = sub;
    node.querySelector('.oc-sub').hidden = !sub;
    node.setAttribute('aria-label', `${ARTIFACT_CTA[a.kind] || 'Open'}: ${a.title}`);
    node.onclick = () => openArtifact(a);
    this.th.changed();
  }

  /** `reset`: the model chose tools after streaming some text; that text is not the answer. */
  discardText() {
    this.raw = '';
    if (this._raf) { cancelAnimationFrame(this._raf); this._raf = 0; }
    this.resultEl.innerHTML = '';
    this.updateIdle();
  }
  /** A quiet system note (e.g. the model can't call tools). */
  addNote(text) {
    text = readText(text);
    if (!text) return;
    const n = el('<div class="task-note"></div>');
    n.textContent = text;
    this.bodyEl.insertBefore(n, this.stepsEl);
  }
  /** `start.note`: e.g. "Qwen is installing (43%). Using gemma until it's ready." */
  addBanner(text) {
    text = readText(text);
    if (!text) return;
    this.el.querySelector('.task-banner')?.remove();
    const n = el(`<div class="task-banner">${icon('info', 15)}<span></span></div>`);
    n.querySelector('span').textContent = text;
    this.bodyEl.insertBefore(n, this.stepsEl);
  }
  addThinking(text) {
    if (!text) return;
    this.thinking += text;
    this.thinkEl.hidden = false;
    this.queueRender();
  }
  addContent(text) {
    if (!text) return;
    this.raw += text;
    this.updateIdle();
    this.queueRender();
  }
  queueRender() {
    if (this._raf) return;
    this._raf = requestAnimationFrame(() => { this._raf = 0; this.paintText(); this.th.changed(); });
  }
  paintText() {
    if (this._raf) { cancelAnimationFrame(this._raf); this._raf = 0; }
    if (this.raw) this.resultEl.innerHTML = renderMarkdown(this.raw);
    // Long max-effort reasoning: only paint it while the student is actually reading it.
    if (this.thinking && this.thinkEl.open && this.thinkText.textContent.length !== this.thinking.length) this.thinkText.textContent = this.thinking;
  }

  setAsk(ev, active) {
    const options = Array.isArray(ev.options) ? ev.options.filter(Boolean).map(String) : [];
    this.ask = { question: ev.question || ev.text || '', options, action: ev.action || '' };
    this.askActive = !!active;
    this.askEl.className = 'ask';
    // `action: connect_canvas` replaces the answer chips with a button that opens the Canvas dialog.
    if (ev.action === 'connect_canvas') {
      this.askEl.innerHTML = `<div class="a-q"></div>${active ? `<div class="a-opts"><button type="button" class="btn primary small" data-connect>${icon('link')}Connect Canvas</button></div>` : ''}`;
      this.askEl.querySelector('.a-q').textContent = this.ask.question;
      const cb = this.askEl.querySelector('[data-connect]');
      if (cb) cb.onclick = () => openCanvasDialog();
      if (!active) this.askEl.classList.add('answered');
      this.th.changed();
      return;
    }
    this.askEl.innerHTML = `<div class="a-q"></div>${active ? `<div class="a-opts"></div><form class="a-free"><input type="text" placeholder="${options.length ? 'Or type your own answer…' : 'Type your answer…'}" aria-label="Your answer" autocomplete="off"><button type="submit" class="btn primary small">Answer</button></form>` : ''}`;
    this.askEl.querySelector('.a-q').textContent = this.ask.question;
    if (active) {
      const opts = this.askEl.querySelector('.a-opts');
      if (options.length) for (const o of options) {
        const b = el('<button type="button" class="a-opt"></button>');
        b.textContent = o;
        b.onclick = () => this.answer(o);
        opts.appendChild(b);
      } else opts.remove();
      this.askEl.querySelector('form').onsubmit = (e) => {
        e.preventDefault();
        const v = readText(this.askEl.querySelector('input').value);
        if (v) this.answer(v);
      };
    } else this.askEl.classList.add('answered');
    this.th.changed();
  }
  /** A newer task started: an unanswered question from this one becomes read-only. */
  deactivateAsk() {
    if (this.askActive && this.ask) this.setAsk(this.ask, false);
  }
  answer(text) {
    this.askActive = false;
    this.askEl.className = 'ask answered';
    this.askEl.innerHTML = `<div class="a-q"></div><div class="a-done"></div>`;
    this.askEl.querySelector('.a-q').textContent = this.ask?.question || '';
    this.askEl.querySelector('.a-done').textContent = `You answered: ${text}`;
    sendMessage(text, this.th);
  }

  // ── end states ──
  settleSteps(to) {
    for (const s of this.steps.values()) {
      if (s.state !== 'running') continue;
      s.state = to;
      s.node.className = `step ${to}`;
      s.node.querySelector('.step-ic').innerHTML = STEP_ICON[to];
      s.node.setAttribute('aria-busy', 'false');
      if (to === 'warn') { const d = s.node.querySelector('.step-detail'); d.textContent = 'Stopped'; d.hidden = false; }
    }
  }
  finishText() {
    this.paintText();
    // In the general (action) scope the text is a footnote: keep long ones tidy.
    if (!this.th.isTutor && this.raw.length > 420 && !this.resultEl.classList.contains('clamped') && !this.el.querySelector('.result-more')) {
      this.resultEl.classList.add('clamped');
      const more = el('<button type="button" class="link-btn quiet result-more">Show more</button>');
      more.onclick = () => { const c = this.resultEl.classList.toggle('clamped'); more.textContent = c ? 'Show more' : 'Show less'; };
      this.resultEl.after(more);
    }
  }
  finish() {
    this.settleSteps('done');
    this.finishText();
    this.setState('done');
    this.thinkEl.querySelector('summary').textContent = 'Show thinking';
    if (!this.steps.size && !this.artifacts.size && !this.raw && !this.ask) {
      this.errEl.innerHTML = '';
      this.resultEl.innerHTML = '<p class="muted">Chalk finished but had nothing to report.</p>';
    }
    this.th.changed();
  }
  stopped() {
    this.settleSteps('warn');
    this.finishText();
    this.setState('stopped');
    if (!this.el.querySelector('.task-note')) this.errEl.insertAdjacentHTML('beforebegin', '<div class="task-note">Stopped.</div>');
    this.th.changed();
  }
  fail(message, status) {
    this.settleSteps('error');
    this.finishText();
    this.setState('error');
    const { text, detail } = explainError(message, status);
    this.errEl.innerHTML = `<span class="e-ic">${icon('alert', 17)}</span><div class="e-main"></div><button type="button" class="btn small" data-retry>Retry</button>`;
    this.errEl.querySelector('.e-main').textContent = text;
    if (detail && detail !== text) {
      const sm = document.createElement('small');
      sm.textContent = detail;
      this.errEl.querySelector('.e-main').appendChild(sm);
    }
    this.errEl.querySelector('[data-retry]').onclick = () => retryTask(this);
    this.th.changed();
  }

  // ── persisted messages ──
  loadPersisted(m, isLast) {
    this.settleSteps('done');
    if (!m) { this.setState('done'); this.el.classList.remove('is-idle'); return; }
    if (m.thinking) { this.thinking = String(m.thinking); this.thinkEl.hidden = false; this.thinkText.textContent = this.thinking; }
    let lastAsk = null;
    for (const a of m.actions || []) {
      const kind = a.type || a.kind; // actions are the same objects the stream sent (`type`); older rows used `kind`
      if (kind === 'tool') this.tool({ ...a, state: a.state === 'running' ? 'done' : a.state });
      else if (kind === 'artifact') this.artifact(a);
      else if (kind === 'ask') lastAsk = a;
    }
    this.raw = m.content || '';
    this.finishText();
    if (lastAsk) this.setAsk(lastAsk, isLast);
    this.setState(m.stopped ? 'stopped' : 'done');
    if (m.stopped) this.errEl.insertAdjacentHTML('beforebegin', '<div class="task-note">Stopped.</div>');
    this.el.classList.remove('is-idle', 'is-running');
  }
}

// Thread-level change notification: keep the newest content in view if the student is at the bottom.
const stickState = { v: true };
function scrollEnd(force = false) {
  const sc = $('timeline-scroll');
  if (!sc) return;
  if (force || stickState.v) sc.scrollTop = sc.scrollHeight;
}
function bindScroll() {
  const sc = $('timeline-scroll');
  sc.addEventListener('scroll', () => { stickState.v = sc.scrollHeight - sc.scrollTop - sc.clientHeight < 140; }, { passive: true });
}

// ──────────────────────────────── running a task ────────────────────────────────

function sessionForSend(th) {
  const a = S.week?.activeSession;
  if (!a) return null;
  if (th.key === 'all') return a.subjectId ? null : a.id;
  return a.subjectId === th.key ? a.id : null;
}

function addTask(th, text) {
  th.tasks.forEach((t) => t.deactivateAsk());
  const v = new TaskView(th, { request: text });
  th.tasks.push(v);
  th.el.appendChild(v.el);
  if (th.key === S.scope) $('agent').classList.remove('is-empty');
  stickState.v = true;
  scrollEnd(true);
  return v;
}

async function sendMessage(text, th = currentThread(), { fromComposer = false } = {}) {
  text = readText(text);
  if (!text) return;
  if (th.streaming) {
    if (fromComposer) { toast('Chalk is still working on the last task. Stop it or wait a moment.'); return; }
    th.queue.push(text);
    return;
  }
  S.setup = false;
  if (!th.loaded) await loadThread(th.key);
  if (fromComposer && th === currentThread()) {
    $('composer-input').value = '';
    S.drafts[th.key] = '';
    autosize($('composer-input'));
  }
  const view = addTask(th, text);
  await runTask(th, view);
}

function retryTask(view) {
  if (view.th.streaming) return;
  view.reset();
  if (view.attachedTurn) attachTurn(view.th, view, view.attachedTurn);
  else runTask(view.th, view);
}

function newTurnId() {
  const raw = crypto.randomUUID?.() || `${Date.now().toString(36)}${Math.random().toString(36).slice(2)}`;
  return `turn_${raw.replace(/[^a-zA-Z0-9_-]/g, '')}`.slice(0, 60);
}

/** Stop means stop on the server too — aborting the local stream only detaches it now. */
function stopThread(th) {
  const id = th.turnId;
  th.turnId = null;
  if (id) {
    fetch('/api/chat/stop', {
      method: 'POST', headers: { 'Content-Type': 'application/json' }, credentials: 'same-origin',
      body: JSON.stringify({ turn: id }),
    }).catch(() => {});
  }
  try { th.controller?.abort(); } catch { /* already finished */ }
}
/** Page unload only detaches; the server keeps the turn running. */
function abortAllStreams() { for (const th of S.threads.values()) { try { th.controller?.abort(); } catch { /* already finished */ } } }

let refreshTimer = null;
const pendingRefresh = new Set();
function queueRefresh(...targets) {
  targets.forEach((t) => pendingRefresh.add(t));
  clearTimeout(refreshTimer);
  refreshTimer = setTimeout(() => { const t = Array.from(pendingRefresh); pendingRefresh.clear(); refresh(...t).catch(() => {}); }, 350);
}
const UI_REFRESH = { library: 'library', files: 'library', study: 'library', week: 'week', calendar: 'calendar', settings: 'subjects', memory: 'memory', profile: 'subjects' };

/** Read an NDJSON response, one event per line. */
async function readNdjson(res, onLine) {
  const reader = res.body.getReader();
  const decoder = new TextDecoder();
  let buf = '';
  for (;;) {
    const { value, done } = await reader.read();
    if (done) break;
    buf += decoder.decode(value, { stream: true });
    let nl;
    while ((nl = buf.indexOf('\n')) >= 0) { onLine(buf.slice(0, nl)); buf = buf.slice(nl + 1); }
  }
  buf += decoder.decode();
  onLine(buf);
}

function readFailure(e) {
  if (e.name === 'AbortError') return { aborted: true, failed: '', status: 0 };
  return { aborted: false, failed: e.message || String(e), status: e.status || 0 };
}

function resetThreadUi(th) {
  th.streaming = false;
  th.controller = null;
  th.turnId = null;
  if (th.key === S.scope) { updateComposerState(); if (!$('composer-input').disabled && document.activeElement === document.body) $('composer-input').focus(); }
}

async function runTask(th, view) {
  th.streaming = true;
  th.controller = new AbortController();
  th.turnId = newTurnId();
  view.begin();
  if (th.key === S.scope) updateComposerState();
  let failed = '';
  let failedStatus = 0;
  let aborted = false;
  let accepted = false;
  let networkFailed = false;
  let turnId = th.turnId;
  const targets = new Set(['week', 'library']);
  try {
    const body = { message: view.request, tutor: th.key === 'all' ? null : th.key, turnId: th.turnId };
    const sid = sessionForSend(th);
    if (sid) body.sessionId = sid;
    const res = await fetch('/api/chat', {
      method: 'POST', headers: { 'Content-Type': 'application/json' }, credentials: 'same-origin',
      body: JSON.stringify(body), signal: th.controller.signal,
    });
    if (res.status === 401) { showAuth(); throw new Error('Please log in again.'); }
    if (!res.ok) {
      let msg = await res.text();
      try { msg = JSON.parse(msg).error || msg; } catch { /* plain text */ }
      throw Object.assign(new Error(msg || `HTTP ${res.status}`), { status: res.status });
    }
    accepted = true;
    const assigned = res.headers.get('x-chalk-turn');
    if (assigned) th.turnId = assigned;
    turnId = th.turnId;
    await readNdjson(res, (line) => {
      line = line.trim();
      if (!line) return;
      let ev;
      try { ev = JSON.parse(line); } catch { return; }
      if (ev.type === 'ui') { handleUiEvent(ev.event, targets); return; }
      if (ev.type === 'artifact') queueRefresh('library');
      view.handle(ev);
    });
  } catch (e) {
    ({ aborted, failed, status: failedStatus } = readFailure(e));
    networkFailed = accepted && !aborted && !failedStatus;
  } finally {
    resetThreadUi(th);
    if (networkFailed && turnId) {
      // The server accepted the turn and is still running it: follow it instead of failing.
      view.reset();
      attachTurn(th, view, turnId);
      return;
    }
    if (!failed && !aborted && view.error) failed = view.error;
    if (failed) view.fail(failed, failedStatus);
    else if (aborted) view.stopped();
    else view.finish();
    refresh(...targets).catch(() => {});
    const next = th.queue.shift();
    if (next) setTimeout(() => sendMessage(next, th), 150);
  }
}

/** After a reload: replay the running turn and follow it live until it finishes. */
async function attachTurn(th, view, turnId) {
  if (th.streaming) return;
  th.streaming = true;
  th.controller = new AbortController();
  th.turnId = turnId;
  view.attachedTurn = turnId;
  view.begin();
  if (th.key === S.scope) updateComposerState();
  let failed = '';
  let failedStatus = 0;
  let aborted = false;
  let gone = false;
  let live = false;
  const targets = new Set(['week', 'library']);
  try {
    const res = await fetch(`/api/chat/turn/${encodeURIComponent(turnId)}`, {
      cache: 'no-store', credentials: 'same-origin', signal: th.controller.signal,
    });
    if (res.status === 401) { showAuth(); throw new Error('Please log in again.'); }
    if (res.status === 404 || res.status === 410) { gone = true; return; }
    if (!res.ok) {
      let msg = await res.text();
      try { msg = JSON.parse(msg).error || msg; } catch { /* plain text */ }
      throw Object.assign(new Error(msg || `HTTP ${res.status}`), { status: res.status });
    }
    await readNdjson(res, (line) => {
      line = line.trim();
      if (!line) return;
      let ev;
      try { ev = JSON.parse(line); } catch { return; }
      if (ev.type === 'resume') { live = true; return; }
      if (ev.type === 'ui') { handleUiEvent(ev.event, targets, { quiet: !live }); return; }
      if (ev.type === 'artifact') queueRefresh('library');
      view.handle(ev);
    });
  } catch (e) {
    ({ aborted, failed, status: failedStatus } = readFailure(e));
  } finally {
    resetThreadUi(th);
    if (gone) {
      // It finished while we were away; the saved reply is already in the history.
      loadThread(th.key, { force: true }).catch(() => {});
    } else {
      if (!failed && !aborted && view.error) failed = view.error;
      if (failed) view.fail(failed, failedStatus);
      else if (aborted) view.stopped();
      else view.finish();
      refresh(...targets).catch(() => {});
      const next = th.queue.shift();
      if (next) setTimeout(() => sendMessage(next, th), 150);
    }
  }
}

function handleUiEvent(event, targets, { quiet = false } = {}) {
  if (!event || !event.type) return;
  if (event.type === 'refresh' && event.target) { targets.add(UI_REFRESH[event.target] || event.target); queueRefresh(UI_REFRESH[event.target] || event.target); }
  else if (!quiet && event.type === 'toast' && event.text) toast(event.text, event.kind === 'error' ? 'error' : 'info', 4200);
  else if (!quiet && event.type === 'celebration') toast(`${event.title || 'Nice work'}${event.detail ? ' · ' + event.detail : ''}`, 'success', 5200);
  window.dispatchEvent(new CustomEvent('chalk:ui', { detail: event }));
}

// ──────────────────────────────── composer ────────────────────────────────

function autosize(ta) {
  ta.style.height = 'auto';
  ta.style.height = `${Math.min(ta.scrollHeight, 200)}px`;
}
function focusComposer() {
  const ta = $('composer-input');
  ta.focus();
  const len = ta.value.length;
  try { ta.setSelectionRange(len, len); } catch { /* not focusable yet */ }
}
function updateComposerState() {
  const th = currentThread();
  const busy = th.streaming;
  const btn = $('send-btn');
  btn.classList.toggle('stop', busy);
  btn.innerHTML = icon(busy ? 'stop' : 'arrowup', 17);
  btn.setAttribute('aria-label', busy ? 'Stop' : 'Send');
  btn.title = busy ? 'Stop (Esc)' : 'Send (Enter)';
  if (busy) btn.removeAttribute('data-empty');
  else btn.toggleAttribute('data-empty', !readText($('composer-input').value));
  $('composer-input').placeholder = busy ? 'Chalk is working…' : 'Tell Chalk what to do…';
}

function bindComposer() {
  const ta = $('composer-input');
  ta.addEventListener('input', () => { autosize(ta); updateComposerState(); S.drafts[S.scope] = ta.value; });
  ta.addEventListener('keydown', (e) => {
    if (e.key === 'Enter' && !e.shiftKey && !e.isComposing) {
      e.preventDefault();
      $('composer').requestSubmit();
    }
  });
  $('composer').addEventListener('submit', (e) => {
    e.preventDefault();
    const th = currentThread();
    if (th.streaming) { stopThread(th); return; }
    sendMessage(ta.value, th, { fromComposer: true });
  });
  $('attach-btn').onclick = () => pickFiles();
  $('btn-new').onclick = () => {
    const sc = $('timeline-scroll');
    if (!$('agent').classList.contains('is-empty')) { stickState.v = true; scrollEnd(true); }
    sc.scrollTop = sc.scrollHeight;
    focusComposer();
  };
}

/** Public: put text in the composer (and send it unless send:false). Optionally switch class first. */
async function ask(text, { tutor, send = true } = {}) {
  text = readText(text);
  if (tutor !== undefined && tutor !== null) await setScope(tutor === 'general' ? 'all' : tutor);
  else if (tutor === null) await setScope('all');
  if (overlayOpen() && (OV.modal || isNarrow())) closeOverlay();
  if (drawerMode() && S.libOpen) setLibOpen(false);
  if (!text) { focusComposer(); return; }
  const th = currentThread();
  if (!send || th.streaming) {
    const ta = $('composer-input');
    ta.value = text; S.drafts[th.key] = text;
    autosize(ta); updateComposerState(); focusComposer();
    if (send && th.streaming) toast('Chalk is still working. Press Enter when it finishes.');
    return;
  }
  await sendMessage(text, th);
}

// ──────────────────────────────── empty state + suggestions ────────────────────────────────

function greeting() {
  const h = new Date().getHours();
  const part = h < 5 ? 'Still up' : h < 12 ? 'Good morning' : h < 18 ? 'Good afternoon' : 'Good evening';
  const n = firstName();
  return n ? `${part}, ${n}` : part;
}

/** Everything in /api/week that has a date, deduped, in server priority order. */
function weekItems() {
  const w = S.week;
  if (!w) return [];
  const seen = new Set();
  const out = [];
  for (const list of [w.priority, w.exams, w.assignments, w.sessions, w.todayItems]) {
    for (const it of list || []) {
      if (!it || it.requiresInput || it.type === 'job') continue;
      const k = `${it.type}:${it.id}:${it.date || ''}`;
      if (seen.has(k)) continue;
      seen.add(k);
      out.push(it);
    }
  }
  return out;
}
const inScope = (subjectId) => S.scope === 'all' || subjectId === S.scope;
const byDate = (a, b) => String(a.date || '9999').localeCompare(String(b.date || '9999')) || String(a.startTime || '').localeCompare(String(b.startTime || ''));

/** Relative due text: "Today 3:00 PM", "Tomorrow", "Fri", "Dec 12", "Overdue · Nov 29". */
function dueText(it) {
  if (!it.date) return '';
  const d = dayDiff(it.date);
  const time = it.startTime ? ` ${fmtTime(it.startTime)}` : '';
  if (d < 0) return `Overdue · ${fmtDate(it.date)}`;
  if (d === 0) return `Today${time}`;
  if (d === 1) return `Tomorrow${time}`;
  if (d < 7) return `${parseISO(it.date).toLocaleDateString(undefined, { weekday: 'short' })}${time}`;
  return fmtDate(it.date);
}
function inDays(it) {
  const d = dayDiff(it.date);
  return d === 0 ? 'today' : d === 1 ? 'tomorrow' : d > 1 ? `in ${d} days` : 'overdue';
}

function libFilesFor(subjectId) { return (S.library?.files || []).filter((f) => !subjectId || f.subjectId === subjectId); }
function readyFiles(files) { return files.filter((f) => fileStatus(f) === 'ready'); }

function dueCardCount(subjectId) {
  const lib = S.library;
  if (lib) {
    const decks = (lib.decks || []).filter((d) => !subjectId || d.subjectId === subjectId);
    const n = decks.reduce((a, d) => a + (d.due || 0), 0);
    if (n || decks.length) return n;
  }
  if (!subjectId) return S.week?.stats?.dueReviews || 0;
  return subject(subjectId)?.due || 0;
}

function buildSuggestions() {
  const subj = scopeSubject();
  const out = [];
  const push = (s) => { if (out.length < 6 && !out.some((o) => o.id === s.id)) out.push(s); };
  const cls = (it) => (S.scope === 'all' && it.subjectId ? subjectName(it.subjectId) : '');
  const items = weekItems().filter((it) => inScope(it.subjectId));
  const events = items.filter((it) => it.type === 'event');

  events.filter((it) => it.kind === 'exam' && dayDiff(it.date) >= 0 && dayDiff(it.date) <= 14).sort(byDate).slice(0, 2).forEach((it) => push({
    id: `exam:${it.id}`, ic: 'target', tone: 'gold', title: `Get me ready for ${it.title}`,
    sub: [cls(it), `${capitalize(it.kind)} ${inDays(it)}`].filter(Boolean).join(' · '), send: `Get me ready for ${it.title}`,
  }));
  events.filter((it) => it.kind === 'assignment' && dayDiff(it.date) <= 7).sort(byDate).slice(0, 2).forEach((it) => push({
    id: `asg:${it.id}`, ic: 'flag', tone: 'clay', title: `Break down ${it.title}`,
    sub: [cls(it), dueText(it)].filter(Boolean).join(' · '), send: `Break down ${it.title} into steps and schedule time for it`,
  }));
  const due = dueCardCount(subj?.id);
  if (due > 0) push({
    id: 'due', ic: 'sync', tone: 'blue', title: `Review ${plural(due, 'due card')}`,
    sub: subj ? subj.name : 'Spaced repetition', send: `Review my ${plural(due, 'due flashcard')}${subj ? ` in ${subj.name}` : ''}`,
  });

  const lib = S.library;
  const classes = subj ? [subj] : S.subjects;
  const stat = (c) => ({
    c,
    decks: (lib?.decks || []).filter((d) => d.subjectId === c.id).length,
    quizzes: (lib?.quizzes || []).filter((q) => q.subjectId === c.id).length,
    files: readyFiles(libFilesFor(c.id)).length,
    allFiles: libFilesFor(c.id).length,
  });
  const stats = classes.map(stat);
  const quizzable = stats.filter((s) => s.decks + s.quizzes > 0).sort((a, b) => (b.decks + b.quizzes) - (a.decks + a.quizzes))[0];
  if (quizzable) push({
    id: `quiz:${quizzable.c.id}`, ic: 'quiz', tone: 'purple', title: `Quiz me on ${quizzable.c.name}`,
    sub: [quizzable.decks ? plural(quizzable.decks, 'deck') : '', quizzable.quizzes ? plural(quizzable.quizzes, 'quiz', 'quizzes') : ''].filter(Boolean).join(' · ') + ' ready',
    send: `Quiz me on ${quizzable.c.name}`,
  });
  const makeFor = stats.find((s) => s.files > 0 && s.decks + s.quizzes === 0);
  if (makeFor) push({
    id: `make:${makeFor.c.id}`, ic: 'layers', title: `Make flashcards and a quiz from my ${makeFor.c.name} files`,
    sub: plural(makeFor.files, 'file') + ' ready', send: `Make flashcards and a quiz from my ${makeFor.c.name} files`,
  });
  const emptyClass = stats.find((s) => s.allFiles === 0);
  if (emptyClass) {
    if (S.canvas?.connected) push({ id: `imp:${emptyClass.c.id}`, ic: 'download', tone: 'blue', title: `Import my ${emptyClass.c.name} materials from Canvas`, sub: 'Syllabus, modules, pages and files', send: `Import my ${emptyClass.c.name} materials from Canvas` });
    else push({ id: `notes:${emptyClass.c.id}`, ic: 'upload', title: `Add notes for ${emptyClass.c.name}`, sub: 'Drop in files so Chalk can teach from them', action: () => pickFiles(emptyClass.c.id) });
  }
  if (S.subjects.length) {
    push({ id: 'plan', ic: 'calendar', title: subj ? `Plan my ${subj.name} study this week` : 'Plan my week', sub: 'Schedules sessions around what’s due', send: subj ? `Plan my ${subj.name} study this week` : 'Plan my week' });
    push({ id: 'whatsdue', ic: 'clock', title: subj ? `What’s due in ${subj.name}?` : 'What’s due this week?', sub: 'Assignments, exams and sessions', send: subj ? `What's due in ${subj.name}?` : "What's due this week?" });
  }
  return out;
}

const PRESET_CLASSES = ['Math', 'Biology', 'Chemistry', 'Physics', 'English', 'History', 'Computer Science', 'Spanish'];

function setupHTML() {
  const have = new Set(S.subjects.map((s) => s.name.toLowerCase()));
  const presets = PRESET_CLASSES.filter((p) => !have.has(p.toLowerCase()));
  const added = S.subjects.length
    ? `<div class="added-classes">${S.subjects.map((s) => `<span class="chip"><span class="cdot" style="background:${esc(s.color || DEFAULT_COLOR)}"></span><strong>${esc(s.name)}</strong></span>`).join('')}</div>` : '';
  const canvas = S.canvas?.connected
    ? `<div class="setup-card"><h3>${icon('download')}Pull my classes from Canvas</h3><p>Chalk reads your Canvas classes, assignments and materials. Read-only.</p><div class="setup-actions"><button type="button" class="btn primary small" data-setup="canvas-pull">Pull my classes</button></div></div>`
    : `<div class="setup-card"><h3>${icon('link')}Connect Canvas</h3><p>Optional. Chalk can pull in your classes, due dates and course files for you. Read-only.</p><div class="setup-actions"><button type="button" class="btn small" data-setup="canvas-connect">Connect Canvas</button></div></div>`;
  return `<div class="setup">
    <div class="setup-card"><h3>${icon('cap')}Add your classes</h3><p>Each class gets its own tutor that teaches from your files.</p>
      <form class="setup-add" data-setup-form><input type="text" placeholder="e.g. AP Government" aria-label="Class name" maxlength="60" autocomplete="off"><button type="submit" class="btn primary">Add</button></form>
      ${presets.length ? `<div class="setup-presets">${presets.map((p) => `<button type="button" class="preset" data-preset="${esc(p)}">+ ${esc(p)}</button>`).join('')}</div>` : ''}
      ${added}
    </div>
    ${canvas}
    <div class="setup-card"><h3>${icon('upload')}Drop in your notes</h3><p>Drag files anywhere on this page, or choose them. Chalk turns them into flashcards and quizzes.</p><div class="setup-actions"><button type="button" class="btn small" data-setup="files">Choose files</button>${S.subjects.length ? '<button type="button" class="btn ghost small" data-setup="done">I’m done setting up</button>' : ''}</div></div>
  </div>`;
}

function renderEmpty({ force = false } = {}) {
  const th = currentThread();
  const empty = th.tasks.length === 0;
  $('agent').classList.toggle('is-empty', empty);
  if (!empty) return;
  const subj = scopeSubject();
  const setup = S.setup && !subj;
  const sugg = (setup && !S.subjects.length) ? [] : buildSuggestions();
  const sig = JSON.stringify([S.scope, setup, S.subjects.map((s) => s.id + s.name), S.canvas?.connected, sugg.map((s) => s.id + s.title + (s.sub || '')), new Date().getHours() < 12, firstName()]);
  if ($('empty-slot').dataset.sig === sig) return;
  // Don't wipe the setup field while the student is typing in it.
  if (!force && setup && $('suggest-slot').contains(document.activeElement) && document.activeElement.matches('input')) return;
  $('empty-slot').dataset.sig = sig;
  $('empty-slot').innerHTML = subj
    ? `<div class="empty-hero"><div class="kicker">${esc(subj.name)} tutor</div><h2>What should we work on in ${esc(subj.name)}?</h2><p>I teach and quiz you from your own ${esc(subj.name)} files and notes.</p></div>`
    : setup
      ? `<div class="empty-hero"><div class="kicker">${esc(greeting())}</div><h2>Let’s set up your classes.</h2><p>No wizard. Add a class, connect Canvas, or just drop in your notes. Chalk takes it from there.</p></div>`
      : `<div class="empty-hero"><div class="kicker">${esc(greeting())}</div><h2>What should I get done?</h2><p>Tell me a goal. I’ll read your classes, build what you need from your own files, and show you exactly what I did.</p></div>`;
  const grid = sugg.length ? `<div class="suggest-title">${setup ? 'Or try' : 'Suggested'}</div><div class="suggest-grid">${sugg.map((s, i) => `<button type="button" class="suggest" data-i="${i}" ${s.tone ? `data-tone="${s.tone}"` : ''}><span class="s-ic">${icon(s.ic || 'spark')}</span><span class="s-main"><span class="s-title">${esc(s.title)}</span>${s.sub ? `<span class="s-sub">${esc(s.sub)}</span>` : ''}</span></button>`).join('')}</div>` : '';
  $('suggest-slot').innerHTML = (setup ? setupHTML() : '') + (setup && grid ? '<div style="height:18px"></div>' : '') + grid;
  $('suggest-slot')._items = sugg;
}

function bindSuggestions() {
  $('suggest-slot').addEventListener('click', async (e) => {
    const pre = e.target.closest('[data-preset]');
    if (pre) { quickAddClass(pre.dataset.preset); return; }
    const st = e.target.closest('[data-setup]');
    if (st) {
      const a = st.dataset.setup;
      if (a === 'files') pickFiles();
      else if (a === 'canvas-connect') openCanvasDialog();
      else if (a === 'canvas-pull') ask('Pull my classes from Canvas and set each one up');
      else if (a === 'done') { S.setup = false; renderEmpty(); }
      return;
    }
    const b = e.target.closest('.suggest');
    if (!b) return;
    const s = $('suggest-slot')._items?.[Number(b.dataset.i)];
    if (!s) return;
    if (s.action) s.action(); else ask(s.send);
  });
  $('suggest-slot').addEventListener('submit', (e) => {
    const f = e.target.closest('[data-setup-form]');
    if (!f) return;
    e.preventDefault();
    const input = f.querySelector('input');
    const name = readText(input.value);
    if (name) { input.value = ''; quickAddClass(name); }
  });
}

async function quickAddClass(name) {
  try {
    await api('/api/subjects', { method: 'POST', body: { name } });
    await loadSubjects();
    toast(`Added ${name}. Its tutor is ready.`, 'success', 2600);
    $('empty-slot').dataset.sig = '';
    renderEmpty({ force: true });
    $('suggest-slot').querySelector('[data-setup-form] input')?.focus();
  } catch (e) { toast(e.message, 'error'); }
}

function maybeSetupHint() { /* first-run lives in the empty state; nothing to pop up */ }

// ──────────────────────────────── "Chalk noticed" strip ────────────────────────────────

const ACTION_LABEL = { open_tutor: 'Open', start_session: 'Start', open_files: 'Add files', open_event: 'View', open_calendar: 'Open plan', open_quiz: 'Take quiz', open_deck: 'Study' };

function runAction(kind, ref, subjectId, fallbackText) {
  switch (kind) {
    case 'open_tutor': setScope(ref || subjectId || 'all').then(focusComposer); break;
    case 'start_session': if (ref) openOverlay('study', { kind: 'session', id: ref, subjectId }); else if (fallbackText) ask(fallbackText); break;
    case 'open_files': pickFiles(subjectId || (subject(ref) ? ref : '')); break;
    case 'open_event': openOverlay('plan', ref ? { eventId: ref } : {}); break;
    case 'open_calendar': openOverlay('plan'); break;
    case 'open_quiz': openOverlay('study', { kind: 'quiz', id: ref, subjectId }); break;
    case 'open_deck': openOverlay('study', { kind: 'deck', id: ref, subjectId }); break;
    default: if (fallbackText) ask(fallbackText);
  }
}

function noticeItems() {
  const w = S.week;
  if (!w) return [];
  const ok = (subjectId) => (S.scope === 'all' ? true : subjectId === S.scope);
  const out = [];
  for (const j of w.queue?.jobs || []) {
    if (j.requiresInput && j.question && ok(j.subjectId) && !S.ui.dismissedNotices.has(`job:${j.id}`)) out.push({ type: 'job', id: j.id, key: `job:${j.id}`, text: j.question, why: j.objective, subjectId: j.subjectId });
  }
  for (const r of w.recommendations || []) {
    if (ok(r.subjectId) && !S.ui.dismissedNotices.has(`rec:${r.id}`)) out.push({ type: 'rec', id: r.id, key: `rec:${r.id}`, text: r.title, why: r.reason, kind: r.actionKind, ref: r.actionRef, subjectId: r.subjectId });
  }
  for (const n of w.notifications || []) {
    if (n.read || !ok(n.subjectId) || S.ui.dismissedNotices.has(`note:${n.id}`)) continue;
    out.push({ type: 'note', id: n.id, key: `note:${n.id}`, text: n.title, why: n.body, kind: n.actionKind, ref: n.actionRef, label: n.actionLabel, subjectId: n.subjectId });
  }
  return out.slice(0, isNarrow() ? 1 : 2); // one is plenty on a phone
}

function renderNotice() {
  const slot = $('notice-slot');
  const items = noticeItems();
  const sig = JSON.stringify(items.map((i) => i.key + i.text));
  if (slot.dataset.sig === sig) return;
  if (slot.contains(document.activeElement) && document.activeElement.matches('input')) return; // typing an answer
  slot.dataset.sig = sig;
  if (!items.length) { slot.innerHTML = ''; return; }
  slot.innerHTML = `<div class="notice" role="region" aria-label="Chalk noticed">${items.map((it) => {
    const kicker = it.type === 'job' ? 'Chalk has a question' : 'Chalk noticed';
    const act = it.type === 'job'
      ? ''
      : `<div class="n-act"><button type="button" class="btn small primary" data-n-accept>${esc(it.label || ACTION_LABEL[it.kind] || 'Do it')}</button><button type="button" class="icon-btn quiet" data-n-dismiss aria-label="Dismiss">${icon('x', 16)}</button></div>`;
    const answer = it.type === 'job'
      ? `<form class="n-answer" data-n-answer><input type="text" placeholder="Your answer…" aria-label="Your answer" autocomplete="off"><button type="submit" class="btn small primary">Answer</button></form>` : '';
    return `<div class="notice-item" data-key="${esc(it.key)}"><span class="n-ic">${icon(it.type === 'job' ? 'quiz' : 'spark')}</span><div class="n-main"><div class="n-kicker">${kicker}</div><div class="n-text">${esc(it.text)}</div>${it.why ? `<div class="n-why">${esc(it.why)}</div>` : ''}${answer}</div>${act}</div>`;
  }).join('')}</div>`;
  slot._items = items;
}

function bindNotice() {
  $('notice-slot').addEventListener('click', async (e) => {
    const node = e.target.closest('.notice-item');
    if (!node) return;
    const it = (($('notice-slot')._items) || []).find((x) => x.key === node.dataset.key);
    if (!it) return;
    try {
      if (e.target.closest('[data-n-dismiss]')) {
        S.ui.dismissedNotices.add(it.key);
        if (it.type === 'rec') await api(`/api/recommendations/${encodeURIComponent(it.id)}/dismiss`, { method: 'POST', body: {} });
        else if (it.type === 'note') await api(`/api/notifications/${encodeURIComponent(it.id)}/read`, { method: 'POST', body: {} });
        renderNotice();
        loadWeek().catch(() => {});
      } else if (e.target.closest('[data-n-accept]')) {
        S.ui.dismissedNotices.add(it.key);
        if (it.type === 'rec') {
          const r = await api(`/api/recommendations/${encodeURIComponent(it.id)}/accept`, { method: 'POST', body: {} });
          const rec = r?.recommendation || {};
          runAction(rec.actionKind || it.kind, rec.actionRef || it.ref, rec.subjectId || it.subjectId, it.text);
        } else {
          await api(`/api/notifications/${encodeURIComponent(it.id)}/read`, { method: 'POST', body: {} });
          runAction(it.kind, it.ref, it.subjectId, it.kind ? '' : it.text);
        }
        renderNotice();
        loadWeek().catch(() => {});
      }
    } catch (err) { toast(err.message, 'error'); }
  });
  $('notice-slot').addEventListener('submit', async (e) => {
    const f = e.target.closest('[data-n-answer]');
    if (!f) return;
    e.preventDefault();
    const node = f.closest('.notice-item');
    const it = (($('notice-slot')._items) || []).find((x) => x.key === node.dataset.key);
    const answer = readText(f.querySelector('input').value);
    if (!it || !answer) return;
    try {
      await api(`/api/jobs/${encodeURIComponent(it.id)}/answer`, { method: 'POST', body: { answer, subjectId: it.subjectId || '' } });
      toast('Got it. Chalk is using that now.', 'success');
      S.ui.dismissedNotices.add(it.key);
      renderNotice();
      loadWeek().catch(() => {});
    } catch (err) { toast(err.message, 'error'); }
  });
}

// ════════════════════════════════ LIBRARY PANE ════════════════════════════════
//
// Everything Chalk can study from, scoped by the class chip: what's up next, decks and quizzes that are
// ready, and the class materials (files, notes, Canvas imports). Sections with nothing useful are hidden.

const normFile = (f) => ({
  id: f.id, subjectId: f.subjectId ?? null, title: f.title || f.fileName || 'Untitled', fileName: f.fileName || '',
  kind: f.kind || '', source: f.source || f.sourceKind || '', docType: f.docType || '',
  status: f.status || f.processingStatus || '', chars: f.chars ?? f.textChars ?? null, pages: f.pages ?? null,
  size: f.size || 0, addedAt: f.addedAt ?? f.createdAt ?? 0, url: f.url || '',
});
const normDeck = (d) => ({ id: d.id, subjectId: d.subjectId ?? null, title: d.title || 'Flashcards', cards: d.cards ?? d.cardCount ?? 0, due: d.due ?? d.dueCount ?? 0, updatedAt: d.updatedAt || 0 });
const normQuiz = (q) => {
  const attempts = q.attempts ?? 0;
  return {
    id: q.id, subjectId: q.subjectId ?? null, title: q.title || 'Quiz',
    questions: Array.isArray(q.questions) ? q.questions.length : (q.questions ?? q.questionCount ?? 0),
    attempts: Array.isArray(attempts) ? attempts.length : attempts,
    lastScore: q.lastScore ?? (attempts ? q.bestScore ?? null : null), updatedAt: q.updatedAt || 0,
  };
};

/** ready | processing | needs (needs notes). */
function fileStatus(f) {
  const s = String(f.status || '').toLowerCase();
  if (['pending', 'processing', 'queued', 'reading', 'extracting'].includes(s)) return 'processing';
  if (['failed', 'error', 'needs_text', 'needs_notes', 'needs-notes', 'empty'].includes(s)) return 'needs';
  if ((s === 'ready' || s === '') && f.chars === 0) return 'needs';
  return 'ready';
}

/** Older servers: build the library payload from /api/files + /api/materials. */
async function synthLibrary() {
  const [f, m] = await Promise.allSettled([api('/api/files'), api('/api/materials')]);
  return {
    files: f.status === 'fulfilled' ? (f.value?.documents || []) : [],
    decks: m.status === 'fulfilled' ? (m.value?.decks || []) : [],
    quizzes: m.status === 'fulfilled' ? (m.value?.quizzes || []) : [],
  };
}

async function loadLibrary() {
  return once('library', async () => {
    let lib = null;
    try { lib = await api('/api/library'); }
    catch (e) {
      if (e.status === 401) throw e;
      try { lib = await synthLibrary(); } catch { lib = { files: [], decks: [], quizzes: [] }; }
    }
    S.library = {
      subjects: lib?.subjects || [],
      files: (lib?.files || []).map(normFile),
      decks: (lib?.decks || []).map(normDeck),
      quizzes: (lib?.quizzes || []).map(normQuiz),
    };
    S.libraryLoaded = true;
    renderLibrary();
    renderEmpty();
    pollLibrary();
    return S.library;
  });
}

let libPollTimer = null;
let libPollCount = 0;
/** While files are still being read, check back every few seconds (for about two minutes). */
function pollLibrary(reset = false) {
  if (reset) libPollCount = 0;
  clearTimeout(libPollTimer);
  const busy = (S.library?.files || []).some((f) => fileStatus(f) === 'processing');
  if (!busy || libPollCount > 40) return;
  libPollCount++;
  libPollTimer = setTimeout(() => { loadLibrary().catch(() => {}); }, 3000);
}

// ── rendering ──

const FILE_ICON = (f) => {
  if (f.source === 'canvas') return 'link';
  if (/syllabus/i.test(f.docType)) return 'book';
  if (/note/i.test(f.docType) || /note/i.test(f.kind)) return 'note';
  return 'file';
};
const DOC_LABEL = { syllabus: 'Syllabus', review_guide: 'Review guide', assignment: 'Assignment', worksheet: 'Worksheet', slides: 'Slides', notes: 'Notes', reading: 'Reading' };

function classTag(subjectId) {
  return subjectId && S.scope === 'all' ? `<span class="cdot" style="background:${esc(subjectColor(subjectId))}"></span><span>${esc(subjectName(subjectId))}</span>` : '';
}

function upNextItems() {
  return weekItems()
    .filter((it) => (it.type === 'event' || it.type === 'session') && !it.completed && inScope(it.subjectId))
    .slice(0, 3)
    .sort(byDate);
}

function upNextHTML() {
  const items = upNextItems();
  if (!items.length) return '';
  const rows = items.map((it) => {
    const d = dayDiff(it.date);
    const soon = d <= 2;
    const exam = it.kind === 'exam';
    const session = it.type === 'session';
    const ic = session ? 'timer' : exam ? 'target' : 'flag';
    const cls = session ? 'session' : exam ? 'exam' : 'due';
    const kindLabel = session ? 'Study session' : capitalize(it.kind || 'event');
    const tag = classTag(it.subjectId);
    return `<div class="row" role="button" tabindex="0" data-act="open-item" data-type="${esc(it.type)}" data-id="${esc(it.id)}" data-date="${esc(it.date || '')}" data-sid="${esc(it.subjectId || '')}">
      <span class="r-ic ${cls}">${icon(ic)}</span>
      <span class="r-main"><span class="r-title">${esc(it.title)}</span>
        <span class="r-sub">${tag}${tag ? '<span class="sep">·</span>' : ''}<span>${esc(kindLabel)}</span><span class="sep">·</span><span class="when ${d < 0 ? 'overdue' : soon ? 'soon' : ''}">${esc(dueText(it))}</span></span></span>
      <span class="r-end"><button type="button" class="btn soft small" data-act="${session ? 'start-session' : 'prepare'}" data-id="${esc(it.id)}" data-sid="${esc(it.subjectId || '')}" data-title="${esc(it.title)}">${session ? 'Start' : 'Prepare'}</button></span>
    </div>`;
  }).join('');
  return `<section class="lib-sec" data-sec="upnext"><div class="lib-sec-head"><h3>Up next</h3><button type="button" class="link-btn" data-act="see-plan">See plan${icon('right')}</button></div>${rows}</section>`;
}

function studyItems() {
  const lib = S.library;
  if (!lib) return [];
  const decks = lib.decks.filter((d) => inScope(d.subjectId)).map((d) => ({ ...d, type: 'deck' }));
  const quizzes = lib.quizzes.filter((q) => inScope(q.subjectId)).map((q) => ({ ...q, type: 'quiz' }));
  return decks.concat(quizzes).sort((a, b) => (b.due || 0) - (a.due || 0) || (b.updatedAt || 0) - (a.updatedAt || 0));
}

function studyHTML() {
  const subj = scopeSubject();
  const items = studyItems();
  const due = dueCardCount(subj?.id);
  const files = readyFiles(libFilesFor(subj?.id));
  // Offer the one-tap build when materials exist but nothing has been made from them yet.
  let make = '';
  if (!items.length && files.length) {
    const target = subj || S.subjects.find((c) => readyFiles(libFilesFor(c.id)).length) || null;
    const name = target ? target.name : '';
    make = `<button type="button" class="make-card" data-act="make-materials" data-name="${esc(name)}"><span class="mk-ic">${icon('layers')}</span><span><strong>Make flashcards + quiz from my files</strong><span class="d">${esc(plural(files.length, 'file'))} ready${name ? ` in ${esc(name)}` : ''}. Chalk builds them in a minute.</span></span></button>`;
  }
  if (!items.length && !due && !make) return '';
  const show = S.ui.showAllStudy ? items : items.slice(0, 4);
  const rows = show.map((x) => {
    const tag = classTag(x.subjectId);
    const meta = x.type === 'deck'
      ? `<span>${esc(plural(x.cards, 'card'))}</span>${x.due ? `<span class="sep">·</span><span class="when soon">${esc(x.due)} due</span>` : ''}`
      : `<span>${esc(plural(x.questions, 'question'))}</span>${x.lastScore != null ? `<span class="sep">·</span><span>last ${esc(pct(x.lastScore))}</span>` : ''}`;
    return `<button type="button" class="row" data-act="open-study" data-kind="${x.type}" data-id="${esc(x.id)}" data-sid="${esc(x.subjectId || '')}">
      <span class="r-ic ${x.type}">${icon(x.type === 'deck' ? 'deck' : 'quiz')}</span>
      <span class="r-main"><span class="r-title">${esc(x.title)}</span><span class="r-sub">${tag}${tag ? '<span class="sep">·</span>' : ''}${meta}</span></span>
    </button>`;
  }).join('');
  const dueRow = due > 0 ? `<button type="button" class="row" data-act="due-review"><span class="r-ic due">${icon('sync')}</span><span class="r-main"><span class="r-title">Review ${esc(plural(due, 'due card'))}</span><span class="r-sub"><span>Spaced repetition${subj ? ` · ${esc(subj.name)}` : ''}</span></span></span></button>` : '';
  const more = items.length > 4 ? `<button type="button" class="link-btn quiet" data-act="show-all-study" style="margin-top:4px">${S.ui.showAllStudy ? 'Show fewer' : `Show all ${items.length}`}</button>` : '';
  return `<section class="lib-sec" data-sec="study"><div class="lib-sec-head"><h3>Ready to study<span class="count">${items.length || ''}</span></h3></div>${dueRow}${rows}${more}${make}</section>`;
}

function fileRowsHTML() {
  const subj = scopeSubject();
  let files = libFilesFor(subj?.id).sort((a, b) => (b.addedAt || 0) - (a.addedAt || 0));
  const q = S.ui.fileQuery.trim().toLowerCase();
  if (q) files = files.filter((f) => `${f.title} ${f.fileName} ${f.docType}`.toLowerCase().includes(q));
  if (!files.length) return q ? `<div class="lib-empty">No files match “${esc(S.ui.fileQuery)}”.</div>` : '';
  const show = S.ui.showAllFiles || q ? files : files.slice(0, 6);
  const rows = show.map((f) => {
    const st = fileStatus(f);
    const tag = classTag(f.subjectId);
    const meta = [DOC_LABEL[f.docType] || (f.source === 'canvas' ? 'Canvas' : ''), f.pages ? plural(f.pages, 'page') : '', f.size ? fileSize(f.size) : ''].filter(Boolean).join(' · ');
    const status = st === 'processing' ? `<span class="fstat processing"><span class="spin"></span>Reading</span>`
      : st === 'needs' ? `<span class="fstat needs" title="Chalk couldn’t read any text in this file. Add notes or a text version.">${icon('alert', 13)}Needs notes</span>`
        : '';
    return `<button type="button" class="row" data-act="open-doc" data-id="${esc(f.id)}"><span class="r-ic">${icon(FILE_ICON(f))}</span>
      <span class="r-main"><span class="r-title">${esc(f.title)}</span><span class="r-sub">${tag}${tag && meta ? '<span class="sep">·</span>' : ''}${meta ? `<span>${esc(meta)}</span>` : ''}</span></span>
      <span class="r-end">${status}</span></button>`;
  }).join('');
  const more = !q && files.length > 6 ? `<button type="button" class="link-btn quiet" data-act="show-all-files" style="margin-top:4px">${S.ui.showAllFiles ? 'Show fewer' : `Show all ${files.length}`}</button>` : '';
  return rows + more;
}

function importBarHTML() {
  const j = S.importJob;
  if (!j || !j.running) return '';
  return `<div class="import-bar" role="status"><strong>Importing from Canvas</strong> ${j.message ? `· ${esc(j.message)}` : ''}${j.percent != null ? `<div class="progress"><span style="width:${clamp(j.percent, 3, 100)}%"></span></div>` : '<div class="progress"><span style="width:35%"></span></div>'}</div>`;
}

function materialsHTML() {
  const subj = scopeSubject();
  const all = libFilesFor(subj?.id);
  const canvas = !!S.canvas?.connected;
  const head = `<div class="lib-sec-head"><h3>Class materials<span class="count">${all.length || ''}</span></h3>
    ${canvas && all.length ? `<button type="button" class="link-btn" data-act="import-canvas">${icon('download')}Import</button>` : ''}
    <button type="button" class="link-btn" data-act="add-files">${icon('plus')}Add files</button></div>`;
  const search = all.length > 3 ? `<div class="lib-search">${icon('search')}<input id="file-search" type="search" placeholder="Search files" aria-label="Search files" value="${esc(S.ui.fileQuery)}"></div>` : '';
  let body;
  if (!all.length) {
    const who = subj ? `your ${esc(subj.name)} class` : 'your classes';
    body = `<button type="button" class="dropzone big" data-act="add-files">${icon('upload')}<strong>Drop notes, slides or a syllabus here</strong><span>Chalk reads them and teaches from them for ${who}. Or click to choose files.</span></button>`;
  } else {
    body = `<div id="file-rows">${fileRowsHTML()}</div><button type="button" class="dropzone" data-act="add-files">${icon('upload')}<span><strong>Drop files here</strong> or click to browse</span></button>`;
  }
  const foot = canvas ? '' : `<div class="lib-foot"><button type="button" class="link-btn quiet" data-act="connect-canvas">${icon('link')}Connect Canvas</button><span>to pull in classes and course files</span></div>`;
  const impEmpty = canvas && !all.length ? `<div class="lib-actions"><button type="button" class="btn small" data-act="import-canvas">${icon('download')}Import from Canvas</button></div>` : '';
  return `<section class="lib-sec" data-sec="materials">${head}${importBarHTML()}${search}${body}${impEmpty}${foot}</section>`;
}

function renderLibrary() {
  const host = $('lib-body');
  if (!S.user || !host) return;
  // Never rebuild under a field the student is typing in; catch up on blur.
  const ae = document.activeElement;
  if (host.contains(ae) && ae.matches('input')) { host.dataset.dirty = '1'; return; }
  delete host.dataset.dirty;
  const sc = $('lib-scroll');
  const top = sc.scrollTop;
  if (!S.libraryLoaded && !S.week) { host.innerHTML = '<div class="skeleton" style="width:55%"></div><div class="skeleton"></div><div class="skeleton" style="width:80%"></div>'; return; }
  const parts = [upNextHTML(), studyHTML(), materialsHTML()];
  host.innerHTML = parts.join('');
  paintIcons(host);
  sc.scrollTop = top;
}

function bindLibrary() {
  const host = $('lib-body');
  host.addEventListener('focusout', () => { if (host.dataset.dirty) setTimeout(renderLibrary, 0); });
  host.addEventListener('keydown', (e) => {
    if ((e.key === 'Enter' || e.key === ' ') && e.target.matches('.row[role=button]')) { e.preventDefault(); e.target.click(); }
  });
  host.addEventListener('input', (e) => {
    if (e.target.id !== 'file-search') return;
    S.ui.fileQuery = e.target.value;
    const rows = $('file-rows');
    if (rows) { rows.innerHTML = fileRowsHTML(); paintIcons(rows); }
  });
  host.addEventListener('click', (e) => {
    const t = e.target.closest('[data-act]');
    if (!t) return;
    const d = t.dataset;
    e.stopPropagation();
    switch (d.act) {
      case 'see-plan': openOverlay('plan'); break;
      case 'prepare': ask(`Get me ready for ${d.title}`); break;
      case 'start-session': openOverlay('study', { kind: 'session', id: d.id, subjectId: d.sid || undefined }); break;
      case 'open-item': {
        if (d.type === 'session') openOverlay('study', { kind: 'session', id: d.id, subjectId: d.sid || undefined });
        else openOverlay('plan', { eventId: d.id, date: d.date || undefined });
        break;
      }
      case 'open-study': openOverlay('study', { kind: d.kind, id: d.id, subjectId: d.sid || undefined }); break;
      case 'due-review': { const s = scopeSubject(); const n = dueCardCount(s?.id); ask(`Review my ${plural(n, 'due flashcard')}${s ? ` in ${s.name}` : ''}`); break; }
      case 'make-materials': ask(`Make flashcards and a quiz from my ${d.name ? d.name + ' ' : ''}files`); break;
      case 'add-files': pickFiles(); break;
      case 'import-canvas': openImportDialog(); break;
      case 'connect-canvas': openCanvasDialog(); break;
      case 'open-doc': openOverlay('doc', { id: d.id }); break;
      case 'show-all-study': S.ui.showAllStudy = !S.ui.showAllStudy; renderLibrary(); break;
      case 'show-all-files': S.ui.showAllFiles = !S.ui.showAllFiles; renderLibrary(); break;
      default: break;
    }
  });
  // Drag files onto any dropzone in the pane.
  host.addEventListener('dragover', (e) => { const z = e.target.closest('.dropzone'); if (z && e.dataTransfer?.types?.includes('Files')) { e.preventDefault(); z.classList.add('drag'); } });
  host.addEventListener('dragleave', (e) => { e.target.closest?.('.dropzone')?.classList.remove('drag'); });
  host.addEventListener('drop', (e) => {
    const z = e.target.closest('.dropzone');
    if (!z) return;
    e.preventDefault(); e.stopPropagation();
    z.classList.remove('drag');
    $('drop-overlay').classList.remove('on'); dragDepth = 0;
    uploadFiles(e.dataTransfer.files);
  });
}

// ──────────────────────────────── uploads ────────────────────────────────

let fileTarget;
function pickFiles(subjectId) {
  fileTarget = subjectId;
  const input = $('file-input');
  input.value = '';
  input.click();
}

async function uploadFiles(fileList, { subjectId, tell = true } = {}) {
  const list = Array.from(fileList || []).filter(Boolean);
  if (!list.length) return [];
  const sid = subjectId !== undefined ? subjectId : (S.scope !== 'all' ? S.scope : '');
  const done = [];
  for (const file of list) {
    try {
      const res = await fetch('/api/files/upload', {
        method: 'POST', credentials: 'same-origin',
        headers: {
          'Content-Type': file.type || 'application/octet-stream',
          'X-File-Name': encodeURIComponent(file.name),
          ...(sid ? { 'X-Subject-Id': encodeURIComponent(sid) } : {}),
        },
        body: file,
      });
      let data = null;
      try { data = await res.json(); } catch { /* empty body */ }
      if (res.status === 401) { showAuth(); return done; }
      if (!res.ok) throw new Error(data?.error || `Upload failed (${res.status}).`);
      done.push({ file, data });
      if (data?.duplicate) toast(data.message || `“${file.name}” is already in your library.`, 'info', 4500);
    } catch (e) { toast(`${file.name}: ${e.message}`, 'error', 6500); }
  }
  const fresh = done.filter((d) => !d.data?.duplicate);
  if (fresh.length) toast(`Added ${plural(fresh.length, 'file')}. Chalk is reading ${fresh.length === 1 ? 'it' : 'them'}.`, 'success', 4200);
  await refresh('library');
  pollLibrary(true);
  if (tell && fresh.length) tellChalk(fresh, sid);
  return done.map((d) => d.data);
}

/** After a file lands in the library, tell Chalk so it can read it and offer what to make from it. */
function tellChalk(items, sid) {
  const cname = sid ? subjectName(sid) : '';
  const names = items.map((i) => `“${i.data?.document?.title || i.file.name}”`);
  const list = names.length <= 3 ? names.join(', ') : `${names.slice(0, 3).join(', ')} and ${names.length - 3} more`;
  const text = items.length === 1
    ? `I added ${list}${cname ? ` to ${cname}` : ''}.`
    : `I added ${items.length} files${cname ? ` to ${cname}` : ''}: ${list}.`;
  const th = getThread(sid && subject(sid) ? sid : 'all');
  if (th.key !== S.scope && S.scope === 'all') setScope(th.key);
  sendMessage(text, th);
}

let dragDepth = 0;
function bindDrop() {
  const overlay = $('drop-overlay');
  const hasFiles = (e) => e.dataTransfer?.types?.includes('Files');
  window.addEventListener('dragenter', (e) => {
    if (!hasFiles(e) || !S.user) return;
    dragDepth++;
    const subj = scopeSubject();
    $('drop-target-text').textContent = subj ? `Chalk will add it to ${subj.name} and read it.` : 'Chalk will add it to your library and read it.';
    overlay.classList.add('on');
  });
  window.addEventListener('dragleave', () => { dragDepth = Math.max(0, dragDepth - 1); if (!dragDepth) overlay.classList.remove('on'); });
  window.addEventListener('dragover', (e) => { if (hasFiles(e)) e.preventDefault(); });
  window.addEventListener('drop', (e) => {
    if (!e.dataTransfer?.files?.length) return;
    e.preventDefault();
    dragDepth = 0;
    overlay.classList.remove('on');
    if (S.user) uploadFiles(e.dataTransfer.files);
  });
  $('file-input').addEventListener('change', async (e) => {
    const files = e.target.files;
    const target = fileTarget;
    fileTarget = undefined;
    if (files?.length) await uploadFiles(files, target === undefined ? {} : { subjectId: target });
    e.target.value = '';
  });
}

// ──────────────────────────────── Canvas ────────────────────────────────

function openCanvasDialog() {
  const c = S.canvas || { connected: false };
  const node = el(`<div>
    <label class="field"><span>Canvas address</span><input id="cv-url" type="text" placeholder="https://yourschool.instructure.com" spellcheck="false" autocomplete="off" data-autofocus></label>
    <label class="field"><span>Access token ${c.connected ? `<span class="faint">(saved ${esc(c.token_hint || '')})</span>` : ''}</span><input id="cv-token" type="password" placeholder="${c.connected ? 'Leave blank to keep the saved token' : 'Paste your token'}" spellcheck="false" autocomplete="off"></label>
    <p class="hint" style="margin-top:10px">In Canvas: Account → Settings → Approved Integrations → “+ New Access Token”. The token stays on your Chalk server and is never sent back to the browser.</p>
    <p class="form-error" id="cv-msg" role="alert"></p></div>`);
  node.querySelector('#cv-url').value = c.base_url || '';
  const msg = node.querySelector('#cv-msg');
  const actions = [];
  if (c.connected) actions.push({ label: 'Disconnect', kind: 'danger', align: 'left', onClick: async () => { const ok = await confirmDialog('Remove the saved Canvas address and token from Chalk? Imported files stay in your library.', { title: 'Disconnect Canvas?', confirmLabel: 'Disconnect', danger: true }); if (ok) await disconnectCanvas(); return ok; } });
  actions.push({ label: 'Cancel', kind: 'ghost' });
  actions.push({
    label: c.connected ? 'Update' : 'Connect', kind: 'primary',
    onClick: async (m) => {
      msg.className = 'form-error'; msg.textContent = 'Checking with Canvas…';
      m.setBusy(true);
      try {
        const r = await api('/api/canvas', { method: 'POST', body: { baseUrl: node.querySelector('#cv-url').value, token: node.querySelector('#cv-token').value } });
        await loadSubjects().catch(() => {});
        toast(`Canvas connected${r?.canvas_user ? ` as ${r.canvas_user}` : ''}. Chalk only ever reads.`, 'success', 4800);
        renderSettingsIfOpen();
        return true;
      } catch (e) { msg.textContent = e.message; return false; }
      finally { m.setBusy(false); }
    },
  });
  modal({ title: c.connected ? 'Canvas' : 'Connect Canvas', sub: 'Read-only. Chalk never submits, edits or deletes anything in Canvas.', node, actions });
}
async function disconnectCanvas() {
  try {
    await api('/api/canvas', { method: 'DELETE' });
    await loadSubjects().catch(() => {});
    toast('Canvas disconnected. The token was deleted from this server.');
    renderSettingsIfOpen();
  } catch (e) { toast(e.message, 'error'); }
}

function normImport(j) {
  if (!j || typeof j !== 'object') return null;
  const status = String(j.status || j.state || '').toLowerCase();
  const running = j.running ?? j.active ?? j.inProgress ?? ['running', 'pending', 'queued', 'importing', 'working', 'active'].includes(status);
  const total = j.total ?? j.totalItems ?? null;
  const done = j.done ?? j.completed ?? j.processed ?? null;
  const percent = j.percent ?? j.progress ?? (total ? Math.round((100 * (done || 0)) / total) : null);
  return {
    running: !!running, percent: percent == null ? null : (percent <= 1 && percent > 0 ? percent * 100 : percent),
    message: j.message || j.detail || j.current || j.step || '', error: j.error || (status === 'failed' || status === 'error' ? (j.message || 'The import failed.') : ''),
    imported: j.imported ?? j.count ?? j.items ?? done ?? null,
  };
}

let importTimer = null;
async function pollImport(first = false) {
  clearTimeout(importTimer);
  const was = !!S.importJob?.running || first;
  let j = null;
  try { j = normImport(await api('/api/canvas/import')); } catch { j = null; }
  S.importJob = j;
  renderLibrary();
  if (j?.running) { importTimer = setTimeout(pollImport, 1500); return; }
  if (was) {
    if (j?.error) toast(j.error, 'error');
    else toast(j?.imported ? `Imported ${plural(j.imported, 'item')} from Canvas.` : 'Canvas import finished.', 'success', 4800);
    await refresh('library', 'subjects');
    pollLibrary(true);
  }
}

async function startImport(courseId) {
  try {
    await api('/api/canvas/import', { method: 'POST', body: courseId ? { courseId } : {} });
    S.importJob = { running: true, message: '', percent: null };
    renderLibrary();
    if (drawerMode() && !S.libOpen) setLibOpen(true);
    pollImport(true);
  } catch (e) { toast(e.message, 'error'); }
}

async function openImportDialog() {
  if (!S.canvas?.connected) { openCanvasDialog(); return; }
  const node = el('<div><div class="ov-loading" style="padding:18px 0"><span class="spin"></span>Reading your Canvas classes…</div></div>');
  const m = modal({ title: 'Import from Canvas', sub: 'Chalk imports each class’s syllabus, modules, pages and files into your library.', node, actions: [{ label: 'Close', kind: 'ghost' }] });
  try {
    let courses = await api('/api/canvas/courses');
    if (courses && !Array.isArray(courses)) courses = courses.courses || [];
    courses = courses || [];
    if (!courses.length) { node.innerHTML = '<p class="muted">Canvas didn’t return any active classes.</p>'; return; }
    node.innerHTML = `${courses.map((c) => `<div class="course-pick"><div class="cp-main"><div class="cp-name">${esc(c.name)}</div><div class="cp-sub">${esc([c.code, c.term].filter(Boolean).join(' · '))}${c.imported ? `${c.code || c.term ? ' · ' : ''}Imported` : ''}</div></div><button type="button" class="btn ${c.imported ? '' : 'soft'} small" data-course="${esc(c.id)}">${c.imported ? 'Update' : 'Import'}</button></div>`).join('')}
      ${courses.length > 1 ? `<div class="lib-actions"><button type="button" class="btn primary small" data-course="">Import all ${courses.length}</button></div>` : ''}`;
    node.addEventListener('click', (e) => {
      const b = e.target.closest('[data-course]');
      if (!b) return;
      m.close();
      startImport(b.dataset.course);
    });
  } catch (e) {
    node.innerHTML = `<p class="form-error" style="margin:0">${esc(e.message)}</p><div class="lib-actions"><button type="button" class="btn primary small" data-course="">Import everything</button></div>`;
    node.querySelector('[data-course]').onclick = () => { m.close(); startImport(''); };
  }
}

// ──────────────────────────────── classes (subjects) ────────────────────────────────

const PALETTE = ['#2f6fed', '#7c5cff', '#0f9d8a', '#d9822b', '#d6457a', '#5b8c2a', '#1e6a59', '#b5683f'];

function openSubjectDialog(s = null) {
  let color = s?.color || PALETTE[S.allSubjects.length % PALETTE.length];
  const node = el(`<div>
    <label class="field" style="margin-top:4px"><span>Class name</span><input id="sj-name" type="text" maxlength="60" placeholder="e.g. AP Government" autocomplete="off" data-autofocus></label>
    <div class="field" style="margin-top:14px"><span class="label">Color</span><div class="swatches" role="radiogroup" aria-label="Class color">${PALETTE.map((c) => `<button type="button" class="swatch" role="radio" aria-checked="${c === color}" aria-label="${c}" data-color="${c}" style="background:${c}"></button>`).join('')}</div></div>
    <details class="more"><summary>Tutor notes (optional)</summary>
      <label class="field"><span>What is this class about?</span><textarea id="sj-desc" rows="2" maxlength="400" placeholder="Course topic, teacher, anything that helps"></textarea></label>
      <label class="field"><span>How should the tutor teach you?</span><textarea id="sj-notes" rows="2" maxlength="800" placeholder="e.g. Use plenty of examples. Quiz me before explaining."></textarea></label></details>
    <p class="form-error" id="sj-msg" role="alert"></p></div>`);
  node.querySelector('#sj-name').value = s?.name || '';
  node.querySelector('#sj-desc').value = s?.description || '';
  node.querySelector('#sj-notes').value = s?.tutorNotes || '';
  if (s?.description || s?.tutorNotes) node.querySelector('details').open = true;
  node.querySelector('.swatches').addEventListener('click', (e) => {
    const b = e.target.closest('[data-color]');
    if (!b) return;
    color = b.dataset.color;
    $$('.swatch', node).forEach((x) => x.setAttribute('aria-checked', String(x === b)));
  });
  const msg = node.querySelector('#sj-msg');
  const actions = [];
  if (s) actions.push({
    label: s.archived ? 'Restore class' : 'Archive class', kind: s.archived ? 'ghost' : 'danger', align: 'left',
    onClick: async () => {
      const ok = s.archived || await confirmDialog(`Archive ${s.name}? Its files and flashcards stay safe, and you can restore it from Settings.`, { title: 'Archive this class?', confirmLabel: 'Archive', danger: true });
      if (!ok) return false;
      try {
        await api(`/api/subjects/${encodeURIComponent(s.id)}`, { method: 'PATCH', body: { archived: !s.archived } });
        await loadSubjects();
        if (!s.archived && S.scope === s.id) await setScope('all');
        toast(s.archived ? `${s.name} restored.` : `${s.name} archived.`, 'success');
        renderSettingsIfOpen();
        return true;
      } catch (e) { msg.textContent = e.message; return false; }
    },
  });
  actions.push({ label: 'Cancel', kind: 'ghost' });
  actions.push({
    label: s ? 'Save' : 'Add class', kind: 'primary',
    onClick: async (m) => {
      const name = readText(node.querySelector('#sj-name').value);
      if (!name) { msg.textContent = 'A class needs a name.'; return false; }
      const body = { name, color, description: readText(node.querySelector('#sj-desc').value), tutorNotes: readText(node.querySelector('#sj-notes').value) };
      m.setBusy(true);
      try {
        let sid = s?.id;
        if (s) await api(`/api/subjects/${encodeURIComponent(s.id)}`, { method: 'PATCH', body });
        else { const r = await api('/api/subjects', { method: 'POST', body }); sid = r?.subject?.id; }
        await loadSubjects();
        toast(s ? 'Class saved.' : `${name} added. Its tutor is ready.`, 'success');
        renderSettingsIfOpen();
        if (!s && sid) await setScope(sid);
        return true;
      } catch (e) { msg.textContent = e.message; return false; }
      finally { m.setBusy(false); }
    },
  });
  modal({ title: s ? 'Edit class' : 'Add a class', sub: s ? '' : 'Each class gets its own tutor that teaches from your files.', node, actions });
}

// ════════════════════════════════ SETTINGS (overlay) ════════════════════════════════

let settingsHost = null;
function renderSettingsIfOpen() { if (settingsHost?.isConnected) renderSettings(settingsHost); }

async function saveSetting(patch) {
  try {
    const r = await api('/api/settings', { method: 'PATCH', body: patch });
    S.settings = r?.settings || { ...S.settings, ...patch };
    toast('Saved.', 'success', 1500);
    return S.settings;
  } catch (e) { toast(e.message, 'error'); throw e; }
}

function setRow(title, desc, control, cls = '') {
  return `<div class="set-row ${cls}"><div class="st"><strong>${title}</strong><span>${desc}</span></div><div class="sc">${control}</div></div>`;
}

function renderSettings(host) {
  const st = S.settings || {};
  const m = S.model;
  const canvas = S.canvas || {};
  const classes = (S.allSubjects || []).slice().sort((a, b) => Number(a.archived) - Number(b.archived) || a.name.localeCompare(b.name));
  const engineSwitch = runtimeSwitchHTML({ heading: false });
  const modelBlock = modelCanSwitch()
    ? `<div class="set-row stack"><div class="st"><strong>Runs with</strong><span>The engine that runs the model. Switching keeps your conversations, memory and study data.</span></div>${engineSwitch}</div>
       <div class="set-row stack"><div class="st"><strong>Model</strong><span>The AI that runs Chalk on this machine. Thinking is set to the maximum for every model.</span></div><div class="model-list" role="radiogroup" aria-label="Model"></div></div>`
    : setRow('Model', `The model is set on the server${m?.active ? `: ${esc(modelLabel(m, m.active))}` : ''}. Thinking is set to the maximum for every model.`, '');
  const sw = (id, on) => `<input class="switch" type="checkbox" id="${id}" role="switch" ${on ? 'checked' : ''}>`;
  host.innerHTML = `<div class="set">
    <section class="set-group"><h3>You</h3>
      ${setRow('Your name', 'What Chalk calls you.', `<input type="text" id="st-name" value="${esc(S.user?.name || '')}" maxlength="40" style="width:170px" aria-label="Your name"><button type="button" class="btn small" id="st-name-save">Save</button>`)}
      ${setRow('Signed in as', esc(S.user?.username || ''), '<button type="button" class="btn small" id="st-logout">Log out</button>')}
      ${setRow('Export my data', 'Download everything Chalk stores about you as one file.', '<a class="btn small" href="/api/export" download="chalk-export.json">Download</a>')}
    </section>
    <section class="set-group"><h3>Chalk and Canvas</h3>
      ${modelBlock}
      ${setRow('Canvas', canvas.connected ? `Connected${canvas.base_url ? ` to ${esc(canvas.base_url)}` : ''}. Chalk only ever reads.` : 'Optional. Lets Chalk pull in your classes, due dates and course files. Read-only.', `<button type="button" class="btn small" id="st-canvas">${canvas.connected ? 'Manage' : 'Connect Canvas'}</button>`)}
      ${setRow('Let Chalk edit my calendar', 'On: Chalk can add and move study sessions itself. Off: it suggests changes and you approve them.', sw('st-cal', st.aiCalendarWrite))}
      ${setRow('Reply length', 'How much detail your tutors give by default.', `<select id="st-style" aria-label="Reply length">${[['concise', 'Short'], ['balanced', 'Balanced'], ['detailed', 'Detailed']].map(([v, l]) => `<option value="${v}" ${st.tutorStyle === v ? 'selected' : ''}>${l}</option>`).join('')}</select>`)}
    </section>
    <section class="set-group"><h3>Reminders and suggestions</h3>
      ${setRow('Reminders', 'Show a notification a little before a class, exam or session starts.', sw('st-rem', st.remindersEnabled))}
      ${setRow('Suggestions from Chalk', 'Chalk may point out something useful, like an exam coming up, without being asked.', sw('st-pro', st.proactiveEnabled !== false))}
      ${setRow('Quiet hours', 'Chalk stays silent between these times.', `<span class="quiet-times"><input type="time" id="st-qs" value="${esc(st.quietStart || '21:00')}" aria-label="Quiet hours start"> to <input type="time" id="st-qe" value="${esc(st.quietEnd || '07:30')}" aria-label="Quiet hours end"></span>`)}
      ${setRow('Celebrate milestones', 'A small cheer when you finish something big.', sw('st-cel', st.celebrations !== false))}
    </section>
    <section class="set-group"><h3>Classes and data</h3>
      <div class="set-row stack" style="border-bottom:0;padding-bottom:4px"><div class="st"><strong>Your classes</strong><span>Rename, recolor or archive. Each class has its own tutor.</span></div>
        <div>${classes.length ? classes.map((c) => `<div class="class-row ${c.archived ? 'archived' : ''}"><span class="cdot" style="background:${esc(c.color || DEFAULT_COLOR)}"></span><div class="cr-main"><div class="cr-name">${esc(c.name)}${c.archived ? ' <span class="badge">archived</span>' : ''}</div><div class="cr-sub">${esc(plural(c.cards || 0, 'card'))}${c.due ? ` · ${esc(c.due)} due` : ''}</div></div><button type="button" class="btn small ghost" data-edit-class="${esc(c.id)}">Edit</button></div>`).join('') : '<div class="hint">No classes yet.</div>'}</div>
        <div><button type="button" class="btn small" id="st-add-class">${icon('plus')}Add a class</button></div></div>
      ${setRow('Week starts on', 'Used by the plan and the week view.', `<select id="st-week" aria-label="Week starts on"><option value="0" ${Number(st.weekStart ?? 0) === 0 ? 'selected' : ''}>Sunday</option><option value="1" ${Number(st.weekStart) === 1 ? 'selected' : ''}>Monday</option></select>`)}
    </section>
  </div>`;
  paintIcons(host);
  const list = host.querySelector('.model-list');
  if (list) { fillModelList(list); modelHosts.add(list); }
  settingsHost = host;
}

function bindSettings(host) {
  host.addEventListener('click', async (e) => {
    const t = e.target;
    const id = t.closest('button, a')?.id;
    if (id === 'st-logout') { closeOverlay(); logout(); }
    else if (id === 'st-canvas') openCanvasDialog();
    else if (id === 'st-add-class') openSubjectDialog(null);
    else if (id === 'st-name-save') {
      const name = readText($('st-name').value);
      if (!name) return;
      try { await api('/api/profile', { method: 'PATCH', body: { preferredName: name } }); await loadSubjects(); toast('Saved.', 'success', 1500); } catch (err) { toast(err.message, 'error'); }
    } else if (t.closest('[data-edit-class]')) openSubjectDialog(subject(t.closest('[data-edit-class]').dataset.editClass));
    else if (t.closest('[data-provider]')) selectProvider(t.closest('[data-provider]').dataset.provider);
    else if (t.closest('[data-model]')) {
      const mid = t.closest('[data-model]').dataset.model;
      const stale = S.model?.providerId === 'mistralrs' && S.model?.reachable === false && !engineBusy();
      if (mid !== S.model?.active || stale) selectModel(mid);
    }
  });
  host.addEventListener('change', async (e) => {
    const t = e.target;
    try {
      if (t.id === 'st-cal') await saveSetting({ aiCalendarWrite: t.checked });
      else if (t.id === 'st-style') await saveSetting({ tutorStyle: t.value });
      else if (t.id === 'st-pro') {
        if (t.checked && 'Notification' in window && Notification.permission === 'default') Notification.requestPermission().catch(() => {});
        await saveSetting({ proactiveEnabled: t.checked });
      } else if (t.id === 'st-cel') await saveSetting({ celebrations: t.checked });
      else if (t.id === 'st-qs') await saveSetting({ quietStart: t.value });
      else if (t.id === 'st-qe') await saveSetting({ quietEnd: t.value });
      else if (t.id === 'st-week') { await saveSetting({ weekStart: Number(t.value) }); refresh('week'); }
      else if (t.id === 'st-rem') {
        if (t.checked) {
          if (!('Notification' in window)) { t.checked = false; toast('This browser doesn’t support notifications.', 'error'); return; }
          let perm = Notification.permission;
          if (perm === 'default') perm = await Notification.requestPermission();
          if (perm !== 'granted') { t.checked = false; toast('Notifications are blocked for this site, so reminders stay off. Allow them in your browser settings.', 'error', 7000); return; }
        }
        await saveSetting({ remindersEnabled: t.checked });
      }
    } catch { /* saveSetting already toasted */ }
  });
  host.addEventListener('keydown', (e) => { if (e.key === 'Enter' && e.target.id === 'st-name') $('st-name-save').click(); });
}

function openSettings(params, ctx) {
  ctx.setTitle('Settings');
  const host = ctx.root;
  host.innerHTML = '';
  const inner = document.createElement('div');
  host.appendChild(inner);
  renderSettings(inner);
  if (!inner._bound) { bindSettings(inner); inner._bound = true; }
  loadModelInfo().catch(() => {}).finally(() => renderSettingsIfOpen());
}

// ════════════════════════════════ OVERLAY SHELL ════════════════════════════════
//
// One sheet, created once inside #overlay-root. Overlays (plan, study, doc, knows, settings) register an
// implementation and render into the body element we hand them.

const OV = { impls: new Map(), current: null, modal: false, shell: null, prevFocus: null, retried: false };

function ovShell() {
  if (OV.shell) return OV.shell;
  const root = $('overlay-root');
  root.innerHTML = `<div class="ov-scrim"></div>
    <aside class="ov-sheet" role="dialog" aria-modal="false" aria-labelledby="ov-title" tabindex="-1">
      <header class="ov-head"><h2 class="ov-title" id="ov-title"></h2><div class="ov-actions"></div><button type="button" class="icon-btn quiet" data-ov-close aria-label="Close">${icon('x')}</button></header>
      <div class="ov-body"></div>
    </aside>`;
  OV.shell = {
    root, scrim: root.querySelector('.ov-scrim'), sheet: root.querySelector('.ov-sheet'),
    title: root.querySelector('.ov-title'), actions: root.querySelector('.ov-actions'), body: root.querySelector('.ov-body'),
  };
  OV.shell.scrim.addEventListener('click', () => closeOverlay());
  root.querySelector('[data-ov-close]').addEventListener('click', () => closeOverlay());
  return OV.shell;
}

function registerOverlay(name, impl) { OV.impls.set(name, impl); }
const overlayOpen = () => !!OV.current;
const OVERLAY_TITLES = { plan: 'Plan', study: 'Study', doc: 'Document', knows: 'What Chalk knows', settings: 'Settings' };

/** Decide whether the open sheet blocks the page (scrim, inert background) or sits beside a focused agent. */
function layoutOverlay() {
  const sh = OV.shell;
  if (!sh || !OV.current) return;
  const narrow = isNarrow();
  const wide = sh.sheet.classList.contains('wide');
  const w = sh.sheet.offsetWidth;
  const push = S.focus && !narrow && !wide && window.innerWidth - w >= 440;
  OV.modal = !push;
  sh.scrim.classList.toggle('on', OV.modal && !narrow);
  $('app').classList.toggle('ov-push', push);
  $('app').style.setProperty('--ov-pad', push ? `${w}px` : '0px');
  syncInert();
}

async function openOverlay(name, params = {}) {
  let impl = OV.impls.get(name);
  if (!impl) {
    toast('Loading…', 'info', 1400);
    await new Promise((r) => (document.readyState === 'loading' ? document.addEventListener('DOMContentLoaded', r, { once: true }) : setTimeout(r, 160)));
    await wait(40);
    impl = OV.impls.get(name);
    if (!impl) { toast('That view isn’t available yet. Try again in a moment.', 'error'); return undefined; }
  }
  closeMenu();
  const sh = ovShell();
  if (OV.current) closeOverlay(null, { swap: true });
  else OV.prevFocus = document.activeElement;
  sh.body.innerHTML = '';
  sh.actions.innerHTML = '';
  sh.sheet.classList.remove('wide');
  sh.title.textContent = OVERLAY_TITLES[name] || capitalize(name);
  const mine = {};
  const ctx = {
    root: sh.body,
    setTitle: (t) => { if (OV.current === mine) sh.title.textContent = t; },
    setActions: (x) => { if (OV.current !== mine) return; if (typeof x === 'string') sh.actions.innerHTML = x; else { sh.actions.replaceChildren(); if (x) sh.actions.appendChild(x); } paintIcons(sh.actions); },
    close: () => { if (OV.current === mine) closeOverlay(name); },
    wide: (b = true) => { sh.sheet.classList.toggle('wide', !!b); layoutOverlay(); },
  };
  Object.assign(mine, { name, impl, ctx });
  OV.current = mine;
  sh.sheet.classList.add('open');
  layoutOverlay();
  setTimeout(() => { if (OV.current === mine && !sh.sheet.contains(document.activeElement)) sh.sheet.focus({ preventScroll: true }); }, 30);
  try { return await impl.open(params || {}, ctx); }
  catch (e) {
    console.error(`overlay "${name}" failed to open`, e);
    toast(e?.message || 'Something went wrong opening that.', 'error');
    if (OV.current === mine) closeOverlay(name);
    return undefined;
  }
}

function closeOverlay(name, { silent = false, swap = false } = {}) {
  const cur = OV.current;
  if (!cur) return;
  if (name && cur.name !== name) return;
  OV.current = null;
  try { cur.impl.close?.(); } catch (e) { console.error(e); }
  const sh = OV.shell;
  if (swap) return;
  sh.sheet.classList.remove('open', 'wide');
  sh.scrim.classList.remove('on');
  $('app').classList.remove('ov-push');
  OV.modal = false;
  syncInert();
  setTimeout(() => { if (!OV.current) { sh.body.innerHTML = ''; sh.actions.innerHTML = ''; } }, 320);
  if (!silent) {
    const back = OV.prevFocus;
    OV.prevFocus = null;
    if (back && back.isConnected && back.focus) setTimeout(() => back.focus({ preventScroll: true }), 0);
  }
}

// ════════════════════════════════ FOCUS MODE + DRAWER ════════════════════════════════

const drawerMode = () => S.focus || isNarrow();

/** One place that decides what is inert, so keyboard focus never lands behind a scrim. */
function syncInert() {
  $('app').inert = !!OV.modal;
  document.querySelector('.topbar').inert = S.focus || S.libOpen;
  $('agent').inert = S.libOpen;
}

function setFocus(on, { silent = false } = {}) {
  S.focus = !!on;
  $('app').classList.toggle('is-focus', S.focus);
  const b = $('btn-focus');
  b.setAttribute('aria-pressed', String(S.focus));
  b.title = S.focus ? 'Exit full screen (Esc or Ctrl/Cmd+Shift+F)' : 'Full screen (Ctrl/Cmd+Shift+F)';
  b.innerHTML = `${icon(S.focus ? 'collapse' : 'expand')}<span class="lbl">${S.focus ? 'Exit focus' : 'Focus'}</span>`;
  if (S.libOpen && !drawerMode()) setLibOpen(false);
  lsSet('chalk.focus', S.focus ? '1' : '0');
  syncInert();
  if (!silent) { layoutOverlay(); if (!S.libOpen) focusComposer(); }
}

function setLibOpen(on) {
  S.libOpen = !!on && drawerMode();
  $('app').classList.toggle('lib-open', S.libOpen);
  syncInert();
  if (S.libOpen) setTimeout(() => $('lib-close').offsetParent ? $('lib-close').focus() : $('library').focus?.(), 60);
}

function bindFocusUi() {
  $('btn-focus').onclick = () => setFocus(!S.focus);
  $('btn-library').onclick = () => setLibOpen(!S.libOpen);
  $('lib-close').onclick = () => setLibOpen(false);
  $('lib-scrim').onclick = () => setLibOpen(false);
  window.addEventListener('resize', () => {
    if (S.libOpen && !drawerMode()) setLibOpen(false);
    layoutOverlay();
  });
}

// ════════════════════════════════ KEYBOARD ════════════════════════════════

const isTyping = (t) => !!t && (t.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(t.tagName));

function bindKeys() {
  document.addEventListener('keydown', (e) => {
    if (!S.user || $('app').hidden) return;
    const mod = e.metaKey || e.ctrlKey;
    if (mod && e.shiftKey && e.key.toLowerCase() === 'f') { e.preventDefault(); setFocus(!S.focus); return; }
    if (e.key === '/' && !mod && !e.altKey && !isTyping(e.target) && !document.querySelector('dialog[open]')) {
      e.preventDefault();
      if (OV.modal) closeOverlay();
      if (S.libOpen) setLibOpen(false);
      focusComposer();
      return;
    }
    if (e.key === 'Escape') {
      if (activeMenu || document.querySelector('dialog[open]')) return; // they close themselves
      if (OV.current) { e.preventDefault(); closeOverlay(); return; }
      if (S.libOpen) { e.preventDefault(); setLibOpen(false); return; }
      if (S.focus) { e.preventDefault(); setFocus(false); }
    }
  });
}

// ════════════════════════════════ TIMERS + REMINDERS ════════════════════════════════

let timers = [];
let lastRefreshAt = 0;
function startTimers() {
  stopTimers();
  lastRefreshAt = Date.now();
  timers.push(setInterval(() => {
    if (document.hidden || !S.user) return;
    lastRefreshAt = Date.now();
    refresh('week', 'library').catch(() => {});
    loadModelInfo().catch(() => {});
  }, 60000));
  timers.push(setInterval(() => { if (!document.hidden && S.user) reminderTick().catch(() => {}); }, 120000));
}
function stopTimers() {
  timers.forEach(clearInterval);
  timers = [];
  [libPollTimer, importTimer, modelPollTimer, refreshTimer].forEach((t) => clearTimeout(t));
}

async function reminderTick() {
  if (!('Notification' in window) || Notification.permission !== 'granted') return;
  for (const n of S.week?.notifications || []) {
    const key = `chalk_note_${n.id}`;
    if (lsGet(key)) continue;
    try { new Notification(n.title, { body: n.body, tag: key }); } catch { /* ignore */ }
    lsSet(key, '1');
  }
  if (!S.settings.remindersEnabled) return;
  let today = null;
  try { today = await api('/api/today'); } catch { return; }
  for (const r of today?.reminders || []) {
    if (r.startsInMinutes < 0 || r.startsInMinutes > r.reminderMinutes) continue;
    const key = `chalk_reminder_${r.eventId}_${r.date}_${r.startTime || ''}`;
    if (lsGet(key)) continue;
    const title = `Coming up: ${r.title}`;
    const body = `${r.kind} · ${r.startsInMinutes <= 1 ? 'now' : `in ${r.startsInMinutes} min`}`;
    try { new Notification(title, { body, tag: key }); } catch { /* ignore */ }
    toast(`${title} — ${body}`, 'info', 5000);
    lsSet(key, '1');
  }
}

// ════════════════════════════════ PUBLIC API ════════════════════════════════

window.Chalk = {
  S, api, esc, icon, paintIcons, toast, renderMarkdown, fmt,
  subject, subjectName, subjectOptions,
  refresh, ask, modal,
  overlay: { register: registerOverlay, open: openOverlay, close: (name) => closeOverlay(name) },
  // Extras that other modules may find handy.
  confirm: confirmDialog,
  setScope,
  openSettings: () => openOverlay('settings'),
};

// ════════════════════════════════ START ════════════════════════════════

function init() {
  paintIcons(document);
  bindAuth();
  bindChips();
  bindModelPill();
  bindAvatar();
  bindComposer();
  bindSuggestions();
  bindNotice();
  bindLibrary();
  bindDrop();
  bindScroll();
  bindFocusUi();
  bindKeys();
  registerOverlay('settings', { open: openSettings, close() { settingsHost = null; } });
  window.addEventListener('beforeunload', abortAllStreams);
  document.addEventListener('visibilitychange', () => {
    if (!document.hidden && S.user && Date.now() - lastRefreshAt > 30000) { lastRefreshAt = Date.now(); refresh('week', 'library').catch(() => {}); }
  });
  boot();
}
init();
})();
