/* Chalk — client application.
   The server owns conversations, memory, sessions, calendar and progress.
   This file only renders that state and sends explicit user actions. */

'use strict';

// ---- tiny helpers ---------------------------------------------------------------------

const $ = (id) => document.getElementById(id);
const $$ = (sel, root = document) => Array.from(root.querySelectorAll(sel));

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
  left: '<path d="M15 18l-6-6 6-6"/>',
  right: '<path d="M9 18l6-6-6-6"/>',
  sync: '<path d="M21 12a9 9 0 0 1-15.5 6.2M3 12a9 9 0 0 1 15.5-6.2"/><path d="M3 4v5h5M21 20v-5h-5"/>',
  download: '<path d="M12 3v12M7 10l5 5 5-5M4 21h16"/>',
  edit: '<path d="M12 20h9"/><path d="M16.5 3.5a2.1 2.1 0 0 1 3 3L7 19l-4 1 1-4 12.5-12.5z"/>',
  trash: '<path d="M3 6h18M8 6V4h8v2M19 6l-1 15H6L5 6M10 11v6M14 11v6"/>',
  check: '<path d="M20 6L9 17l-5-5"/>',
  play: '<path d="M8 5v14l11-7L8 5z"/>',
  pause: '<path d="M9 5v14M15 5v14"/>',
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
  deck: '<rect x="4" y="6" width="13" height="15" rx="2"/><path d="M8 3h9a2 2 0 0 1 2 2v12"/>',
  quiz: '<circle cx="12" cy="12" r="9"/><path d="M9.5 9a2.5 2.5 0 1 1 4.3 1.8c-.8.8-1.8 1.2-1.8 2.7M12 17h.01"/>',
  dismiss: '<path d="M18 6L6 18M6 6l12 12"/>',
};

function icon(name, size = 18) {
  const p = ICON_PATHS[name] || ICON_PATHS.spark;
  return `<svg viewBox="0 0 24 24" width="${size}" height="${size}" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">${p}</svg>`;
}
function paintIcons(root = document) {
  $$('[data-ic]', root).forEach((el) => {
    el.innerHTML = icon(el.dataset.ic);
    el.removeAttribute('data-ic');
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
function plural(n, one, many) { return `${n} ${n === 1 ? one : many}`; }
function clamp(n, a, b) { return Math.max(a, Math.min(b, n)); }
function pct(n) { return n == null ? '—' : Math.round(n * 100) + '%'; }
function showDialog(id) {
  const d = typeof id === 'string' ? $(id) : id;
  if (d && !d.open) d.showModal();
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

function parseISO(str) {
  if (!str) return null;
  const d = new Date(`${str}T12:00:00`);
  return Number.isNaN(d.getTime()) ? null : d;
}
function isoDate(d) {
  const x = new Date(d);
  return `${x.getFullYear()}-${String(x.getMonth() + 1).padStart(2, '0')}-${String(x.getDate()).padStart(2, '0')}`;
}
function addDays(date, days) {
  const d = new Date(date);
  d.setDate(d.getDate() + days);
  return d;
}
function todayISO() { return isoDate(new Date()); }
function fmtDate(str, opts = {}) {
  const d = parseISO(str);
  if (!d) return '';
  return d.toLocaleDateString(undefined, { month: 'short', day: 'numeric', ...opts });
}
function fmtDateLong(str) {
  const d = parseISO(str);
  if (!d) return '';
  return d.toLocaleDateString(undefined, { weekday: 'long', month: 'long', day: 'numeric' });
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
  const today = new Date();
  if (isoDate(d) === isoDate(today)) return 'Today ' + d.toLocaleTimeString(undefined, { hour: 'numeric', minute: '2-digit' });
  return d.toLocaleDateString(undefined, { month: 'short', day: 'numeric' }) + ' · ' + d.toLocaleTimeString(undefined, { hour: 'numeric', minute: '2-digit' });
}
function dayDiff(date) {
  const d = parseISO(date);
  if (!d) return 0;
  const t = parseISO(todayISO());
  return Math.round((d - t) / 86400000);
}
function relativeDay(date) {
  const d = dayDiff(date);
  if (d === 0) return 'Today';
  if (d === 1) return 'Tomorrow';
  if (d === -1) return 'Yesterday';
  if (d > 1 && d < 7) return parseISO(date)?.toLocaleDateString(undefined, { weekday: 'long' }) || '';
  return fmtDate(date);
}
function sessionElapsed(s) {
  if (!s) return 0;
  return (s.accumulatedSecs || 0) + (s.lastResumedAt ? Math.max(0, Date.now() / 1000 - s.lastResumedAt) : 0);
}
function readText(value) { return String(value ?? '').trim(); }
function splitCSV(value) {
  return String(value || '').split(/[,;\n]/).map((x) => x.trim()).filter(Boolean);
}

// ---- API ------------------------------------------------------------------------------

async function api(path, { method = 'GET', body, headers = {}, ...rest } = {}) {
  const opts = { method, headers: { ...headers }, ...rest };
  if (body !== undefined) {
    opts.headers['Content-Type'] = 'application/json';
    opts.body = JSON.stringify(body);
  }
  const res = await fetch(path, opts);
  const text = await res.text();
  let data = null;
  try { data = text ? JSON.parse(text) : null; } catch { data = null; }
  if (res.status === 401) {
    showAuth();
    throw new Error('Please log in again.');
  }
  if (!res.ok) {
    const err = new Error((data && data.error) || text || `Request failed (${res.status}).`);
    err.status = res.status;
    err.data = data;
    throw err;
  }
  return data;
}

// ---- state ----------------------------------------------------------------------------

const S = {
  bootstrap: null,
  me: null,
  settings: {},
  subjects: [],
  allSubjects: [],
  view: 'week',
  week: null,
  materials: null,
  files: null,
  railTab: 'chat',
  quiz: null,
  deck: null,
  document: null,
  today: null,
  status: null,
  authMode: 'login',
  obStep: 1,
  timersStarted: false,
  chat: {
    tutor: 'general', loadedTutor: null, messages: [], total: 0, start: 0,
    hasMore: false, summary: '', streaming: false, controller: null, sessionId: null,
  },
  cal: { year: new Date().getFullYear(), month: new Date().getMonth(), data: null, loading: false },
  study: { data: null, active: null, reviewFilter: 'due', polling: null },
  memory: { data: null, profile: null, onboarding: null, tab: 'core', showArchived: false, search: '' },
  progress: null,
  research: null,
  settingsOpen: false,
};

function subject(id) { return (S.subjects || []).find((s) => s.id === id) || null; }
function subjectName(id) { return subject(id)?.name || ''; }
function activeSession() { return S.study.active || S.week?.activeSession || S.today?.activeSession || null; }

// ---- toasts / celebration ------------------------------------------------------------

function toast(message, kind = 'info', timeout = 3800) {
  const el = document.createElement('div');
  el.className = 'toast ' + (kind === 'error' ? 'error' : '');
  const ic = document.createElement('div');
  ic.className = 'ic'; ic.innerHTML = icon(kind === 'error' ? 'alert' : kind === 'success' ? 'check' : 'spark', 13);
  const text = document.createElement('div');
  text.textContent = message;
  el.append(ic, text);
  $('toasts').appendChild(el);
  while ($('toasts').children.length > 4) $('toasts').firstElementChild.remove();
  setTimeout(() => { el.style.opacity = '0'; el.style.transform = 'translateY(-4px)'; setTimeout(() => el.remove(), 180); }, timeout);
}

function reducedMotion() {
  return window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches;
}

function launchConfetti() {
  if (reducedMotion()) return;
  const canvas = $('confetti');
  const ctx = canvas.getContext('2d');
  const dpr = Math.min(2, window.devicePixelRatio || 1);
  const w = window.innerWidth, h = window.innerHeight;
  canvas.width = w * dpr; canvas.height = h * dpr;
  canvas.style.width = w + 'px'; canvas.style.height = h + 'px';
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  const colors = ['#1e6a59', '#2b8b74', '#b5683f', '#f0c96a', '#3c6fbe', '#e7e1d2'];
  const parts = Array.from({ length: 110 }, () => ({
    x: w * (0.25 + Math.random() * 0.5), y: h * (0.2 + Math.random() * 0.1),
    vx: (Math.random() - 0.5) * 9, vy: (Math.random() - 0.8) * 7,
    size: 4 + Math.random() * 5, color: colors[Math.floor(Math.random() * colors.length)],
    rot: Math.random() * Math.PI, vr: (Math.random() - 0.5) * 0.3, life: 0,
  }));
  const start = performance.now();
  function frame(now) {
    const age = now - start;
    ctx.clearRect(0, 0, w, h);
    for (const p of parts) {
      p.vy += 0.16; p.x += p.vx; p.y += p.vy; p.vx *= 0.995; p.rot += p.vr;
      ctx.save(); ctx.translate(p.x, p.y); ctx.rotate(p.rot);
      ctx.globalAlpha = Math.max(0, 1 - age / 2600);
      ctx.fillStyle = p.color; ctx.fillRect(-p.size / 2, -p.size / 4, p.size, p.size / 2);
      ctx.restore();
    }
    if (age < 2600) requestAnimationFrame(frame);
    else ctx.clearRect(0, 0, w, h);
  }
  requestAnimationFrame(frame);
}

function showCelebration(title, detail, confetti = true) {
  if (confetti && S.settings.celebrations !== false) launchConfetti();
  $('celebrate-body').innerHTML = `<div class="celebration"><div class="mark">${icon('spark', 30)}</div><h2>${esc(title)}</h2><p>${esc(detail || '')}</p></div>`;
  const dlg = $('dialog-celebration');
  if (!dlg.open) dlg.showModal();
}

// ---- auth ----------------------------------------------------------------------------

function setAuthMode(mode) {
  S.authMode = mode;
  const signup = mode === 'signup';
  $('auth-title').textContent = signup ? 'Create your account' : 'Welcome back';
  $('auth-sub').textContent = signup ? 'A private study workspace on this Chalk server.' : 'Log in to your study workspace.';
  $('auth-submit').textContent = signup ? 'Create account' : 'Log in';
  $('auth-pass').autocomplete = signup ? 'new-password' : 'current-password';
  $('auth-hint').hidden = !signup;
  $('auth-switch-text').textContent = signup ? 'Already have an account?' : 'New here?';
  $('auth-switch').textContent = signup ? 'Log in' : 'Create an account';
  $('auth-msg').textContent = '';
}

function showAuth() {
  document.querySelectorAll('dialog[open]').forEach((d) => d.close());
  $('shell').hidden = true;
  $('auth-screen').hidden = false;
  $('auth-msg').textContent = '';
  setAuthMode('login');
  setTimeout(() => $('auth-user').focus(), 40);
}

function showShell() {
  $('auth-screen').hidden = true;
  $('shell').hidden = false;
}

function renderUser() {
  const name = S.bootstrap?.profile?.preferredName || S.bootstrap?.user?.display_name || 'Student';
  $('user-mini').innerHTML = `<div class="avatar">${esc(initials(name))}</div><div style="min-width:0"><div class="name">${esc(name)}</div><div class="sub">${esc(S.bootstrap?.user?.username || '')}</div></div>`;
  $('top-profile').textContent = initials(name);
}

// ---- boot / navigation ----------------------------------------------------------------

function resetLearnerState() {
  S.today = null;
  S.week = null;
  S.materials = null;
  S.files = null;
  S.quiz = null;
  S.deck = null;
  S.document = null;
  S.status = null;
  S.study = { data: null, active: null, reviewFilter: 'due', polling: null };
  S.memory = { data: null, profile: null, onboarding: null, tab: 'core', showArchived: false, search: '' };
  S.progress = null;
  S.research = null;
  S.cal = { year: new Date().getFullYear(), month: new Date().getMonth(), data: null, loading: false };
  S.chat = { tutor: 'general', loadedTutor: null, messages: [], total: 0, start: 0, hasMore: false, summary: '', streaming: false, controller: null, sessionId: null };
  const q = document.getElementById('memory-search'); if (q) q.value = '';
}

async function boot() {
  try {
    try { S.chat.controller?.abort(); } catch {}
    resetLearnerState();
    const res = await fetch('/api/bootstrap', { cache: 'no-store' });
    if (res.status === 401) { showAuth(); return; }
    if (!res.ok) throw new Error('Could not load your Chalk workspace.');
    const bs = await res.json();
    if (!bs.logged_in) { showAuth(); return; }
    S.bootstrap = bs; S.me = bs; S.settings = bs.settings || {}; S.subjects = bs.subjects || []; S.allSubjects = bs.allSubjects || bs.subjects || [];
    showShell(); renderUser(); renderSubjectNav();
    loadStatus();
    const route = routeFromHash();
    await navigate(route.view, route.tutor, { initial: true });
    if (!bs.onboardingCompleted && !sessionStorage.getItem('chalk_ob_dismissed')) {
      setTimeout(() => openOnboarding(), 320);
    }
    if (!S.timersStarted) { S.timersStarted = true; startTimers(); }
  } catch (e) {
    showAuth();
    $('auth-msg').textContent = e.message || 'Could not reach the Chalk server.';
  }
}

function routeFromHash() {
  const raw = (location.hash || '').replace(/^#/, '');
  if (!raw) return { view: 'week' };
  if (raw.startsWith('chat')) {
    const id = raw.split('/')[1];
    return { view: 'week', tutor: id || 'general' };
  }
  if (raw === 'today') return { view: 'week' };
  return { view: ['week', 'calendar', 'study', 'files', 'memory', 'progress', 'research'].includes(raw) ? raw : 'week' };
}

function updateHash(tutor) {
  const h = S.view === 'week' && S.chat.tutor && S.chat.tutor !== 'general' ? 'chat/' + encodeURIComponent(S.chat.tutor) : S.view;
  try { history.replaceState(null, '', '#' + h); } catch {}
}

function setTopbar(title, sub) {
  $('top-title').textContent = title;
  $('top-sub').textContent = sub || '';
}

function syncNavActive() {
  $$('.nav-item[data-nav]').forEach((el) => {
    el.classList.toggle('active', el.dataset.nav === S.view);
  });
  $$('#subject-nav .nav-item').forEach((el) => {
    el.classList.toggle('active', el.dataset.tutor === S.chat.tutor);
  });
}

function renderSubjectNav() {
  const host = $('subject-nav');
  host.innerHTML = '';
  const subs = S.subjects || [];
  if (!subs.length) {
    host.innerHTML = '<div class="hint" style="padding:2px 10px 8px">No subjects yet. Add your first one.</div>';
    return;
  }
  for (const s of subs) {
    const b = document.createElement('button');
    b.className = 'nav-item';
    b.dataset.tutor = s.id;
    b.innerHTML = `<span style="width:17px;text-align:center;flex:none;font-size:14px">${esc(s.emoji || '◆')}</span><span style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap">${esc(s.name)}</span>${s.due ? `<span class="count">${s.due}</span>` : ''}`;
    b.addEventListener('click', () => openTutor(s.id));
    host.appendChild(b);
  }
  syncNavActive();
}

async function navigate(view, tutor, opts = {}) {
  view = view || 'week';
  if (view === 'chat') { view = 'week'; tutor = tutor || S.chat.tutor || 'general'; }
  if (!['week', 'today', 'calendar', 'study', 'files', 'memory', 'progress', 'research'].includes(view)) view = 'week';
  if (S.chat.streaming && tutor && tutor !== S.chat.tutor) {
    try { S.chat.controller?.abort(); } catch {}
  }
  S.view = view;
  if (tutor) {
    if (tutor !== S.chat.tutor) {
      S.chat.loadedTutor = null;
      S.chat.messages = [];
      S.chat.sessionId = null;
    }
    S.chat.tutor = tutor;
  }
  $$('.view').forEach((el) => el.classList.toggle('active', el.id === 'view-' + view));
  syncNavActive();
  updateHash(S.chat.tutor);
  closeSidebar();
  const subj = S.chat.tutor !== 'general' ? subject(S.chat.tutor) : null;
  if (view === 'week') {
    setTopbar('This Week', 'Your academic week, with Chalk already working on it');
    await loadWeek();
  } else if (view === 'today') {
    setTopbar('Today', S.today?.dateLabel || 'Your real study state, in one place');
    await loadToday();
  } else if (view === 'calendar') {
    setTopbar('Calendar', 'Deadlines, commitments and study sessions');
    await loadCalendar(S.cal.year, S.cal.month);
  } else if (view === 'study') {
    setTopbar('Study', 'Sessions that adapt to what is actually due');
    await loadStudy();
  } else if (view === 'files') {
    setTopbar('Files', 'Upload once; connect it to subjects, tasks and study material');
    await loadFiles();
  } else if (view === 'memory') {
    setTopbar('Memory', 'Inspect, correct and own what Chalk remembers');
    await loadMemory();
  } else if (view === 'progress') {
    setTopbar('Progress', 'Real records, not streaks invented for motivation');
    await loadProgress();
  } else if (view === 'research') {
    setTopbar('Study science', 'Evidence, translated into tutoring decisions');
    await loadResearch();
  }
  renderRailTutors();
  if (S.chat.loadedTutor !== S.chat.tutor) await loadThread(true);
  else renderChatHeader();
  if (S.chat.tutor !== 'general' && opts.openRail) openRail();
}

function openTutor(tutor, sessionId) {
  const id = tutor || 'general';
  navigate(S.view === 'week' ? 'week' : S.view, id).then(() => {
    if (sessionId) { S.chat.sessionId = sessionId; renderChatSessionChip(); }
    openRail();
    $('chat-input')?.focus();
  });
}

async function openSessionById(id) {
  if (!S.study.data) await loadStudy();
  await navigate('study');
  setTimeout(() => {
    document.querySelector(`[data-session-row="${CSS.escape(id)}"]`)?.scrollIntoView({ behavior: 'smooth', block: 'center' });
  }, 120);
}

async function startSessionById(id) {
  try {
    await api(`/api/sessions/${encodeURIComponent(id)}/start`, { method: 'POST', body: {} });
    toast('Session started. The plan is ready.', 'success');
    await loadStudy();
    await navigate('study');
  } catch (e) {
    toast(e.message, 'error');
  }
}

function openSidebar() { $('sidebar').classList.add('open'); $('mobile-scrim').classList.add('open'); }
function closeSidebar() { $('sidebar').classList.remove('open'); $('mobile-scrim').classList.remove('open'); }

function openRail() {
  $('chalk-rail')?.classList.add('open');
  $('rail-close').style.display = window.matchMedia('(max-width: 1080px)').matches ? 'inline-flex' : 'none';
}
function closeRail() { $('chalk-rail')?.classList.remove('open'); }

function setRailTab(tab) {
  S.railTab = tab;
  $$('.rail-tab').forEach((b) => b.classList.toggle('active', b.dataset.railTab === tab));
  $('rail-chat').hidden = tab !== 'chat';
  $('rail-work').hidden = tab !== 'work';
  if (tab === 'work') renderRailWork();
}

function renderRailTutors() {
  const host = $('rail-tutors');
  if (!host) return;
  const items = [{ id: 'general', name: 'Chalk', emoji: 'C' }, ...(S.subjects || [])];
  host.innerHTML = items.map((s) => `<button class="rail-tutor ${S.chat.tutor === s.id ? 'active' : ''}" data-rail-tutor="${esc(s.id)}">${s.id === 'general' ? 'Chalk' : `${esc(s.emoji || '◆')} ${esc(s.name)}`}</button>`).join('');
  host.onclick = (e) => {
    const b = e.target.closest('[data-rail-tutor]');
    if (!b) return;
    openTutor(b.dataset.railTutor);
  };
}

function railStatusText() {
  const q = S.week?.queue;
  if (!q) return 'Your academic sidekick';
  if (q.idle) return 'Idle · everything prepared';
  if (q.running) return `${q.running} task${q.running === 1 ? '' : 's'} in progress`;
  if (q.waiting) return `${q.waiting} question${q.waiting === 1 ? '' : 's'} waiting`;
  if (q.pending) return `${q.pending} task${q.pending === 1 ? '' : 's'} queued`;
  return 'Watching for useful work';
}

function renderRailWork() {
  const q = S.week?.queue || {};
  const jobs = q.jobs || [];
  $('rail-queue').innerHTML = jobs.length ? jobs.map((j) => `<div class="rail-job">
    <div class="j-title">${esc(j.objective)}</div>
    <div class="j-reason">${esc(j.reason)}</div>
    <div class="j-actions"><span class="status-pill ${esc(j.status)}">${esc(j.status)}</span>${j.requiresInput ? `<button class="btn small soft" data-job-answer="${esc(j.id)}">Answer</button>` : ''}${j.status === 'pending' || j.status === 'waiting' ? `<button class="btn small ghost" data-job-cancel="${esc(j.id)}">Cancel</button>` : ''}</div>
  </div>`).join('') : `<div class="rail-empty">${q.idle ? esc(S.week?.idleSummary || 'No outstanding background tasks.') : 'Nothing active right now.'}</div>`;
  const prepared = S.week?.resources || { decks: [], quizzes: [] };
  $('rail-prepared').innerHTML = (prepared.decks?.length || prepared.quizzes?.length)
    ? [
      ...(prepared.decks || []).map((d) => `<div class="rail-job"><div class="j-title">${esc(d.title)}</div><div class="j-reason">${d.cardCount} cards · ${d.dueCount} due</div><div class="j-actions"><button class="btn small soft" data-deck="${esc(d.id)}">Review</button></div></div>`),
      ...(prepared.quizzes || []).map((x) => `<div class="rail-job"><div class="j-title">${esc(x.title)}</div><div class="j-reason">${x.questionCount} questions${x.attempts ? ` · best ${Math.round((x.bestScore || 0) * 100)}%` : ''}</div><div class="j-actions"><button class="btn small soft" data-quiz="${esc(x.id)}">Start quiz</button></div></div>`),
    ].join('')
    : '<div class="rail-empty">Nothing prepared yet. Chalk builds material from your own files.</div>';
  const notes = S.week?.notifications || [];
  $('rail-notifications').innerHTML = notes.length ? notes.slice(0, 4).map((n) => `<div class="rail-note" data-note-open="${esc(n.id)}"><div class="n-title">${esc(n.title)}</div><div class="n-body">${esc(n.body)}</div></div>`).join('') : '<div class="rail-empty">No unread updates.</div>';
  const agent = S.week?.agent || {};
  const methods = (agent.methodStats || []).map((m) => `${esc(m.method)}${m.accuracy == null ? '' : ' · ' + Math.round(m.accuracy * 100) + '%'}`).join('<br>');
  $('rail-learning').innerHTML = `<div class="rail-empty">Quiet hours ${esc(agent.quietStart || '21:00')}–${esc(agent.quietEnd || '07:30')} · ${agent.proactiveEnabled === false ? 'proactive messages off' : 'proactive messages on'}<br><br>${agent.acceptedRecommendations || 0} accepted · ${agent.dismissedRecommendations || 0} dismissed · preferred session ${agent.preferredSessionMinutes || 25} min<br>${methods ? '<br><b>Method evidence</b><br>' + methods : ''}<br><br>Chalk learns from outcomes and never changes its own permissions or code.</div>`;
  $('rail-queue').onclick = (e) => {
    const a = e.target.closest('[data-job-answer]');
    const c = e.target.closest('[data-job-cancel]');
    if (a) openJobAnswer(a.dataset.jobAnswer);
    if (c) cancelJob(c.dataset.jobCancel);
  };
  $('rail-prepared').onclick = (e) => {
    const d = e.target.closest('[data-deck]');
    const x = e.target.closest('[data-quiz]');
    if (d) openDeck(d.dataset.deck);
    if (x) openQuiz(x.dataset.quiz);
  };
  $('rail-notifications').onclick = (e) => {
    const n = e.target.closest('[data-note-open]');
    if (n) openNotification(n.dataset.noteOpen);
  };
  $('rail-job-count').hidden = !(q.active);
  $('rail-job-count').textContent = q.active || 0;
  $('rail-status').textContent = railStatusText();
}


async function loadStatus() {
  try {
    const st = await api('/api/status');
    S.status = st;
    const dot = $('model-dot');
    dot.className = 'dot ' + (st.reachable && st.modelInstalled ? 'ok' : st.reachable ? 'warn' : 'bad');
    $('model-label').textContent = st.reachable ? `${st.model} · ${st.providerLabel}` : 'model offline';
    $('model-pill').title = `${st.providerLabel} · ${st.model}\n${st.endpoint}${st.error ? '\n' + st.error : ''}`;
    if (S.settingsOpen) renderModelInfo();
  } catch {
    $('model-dot').className = 'dot bad';
    $('model-label').textContent = 'model offline';
  }
}

async function refreshBootstrap() {
  const bs = await api('/api/bootstrap');
  S.bootstrap = bs; S.me = bs; S.settings = bs.settings || {}; S.subjects = bs.subjects || []; S.allSubjects = bs.allSubjects || bs.subjects || [];
  renderUser(); renderSubjectNav();
  return bs;
}

// ---- today ----------------------------------------------------------------------------

async function loadToday() {
  if (S.view === 'week') { await loadWeek(); return; }
  try {
    S.today = await api('/api/today');
    renderToday();
    checkReminders();
    if (S.view === 'week') await loadWeek();
    if (S.view === 'today') {
      setTopbar('Today', S.today.dateLabel || 'Your real study state, in one place');
      syncNavActive();
    }
  } catch (e) {
    if (S.view === 'today') toast(e.message, 'error');
  }
}

function statTile(k, v, s = '') {
  return `<div class="stat"><div class="k">${esc(k)}</div><div class="v">${esc(v)}</div>${s ? `<div class="s">${esc(s)}</div>` : ''}</div>`;
}

function kindColor(kind) {
  return { assignment: 'var(--blue)', exam: 'var(--danger)', study: 'var(--accent)', commitment: 'var(--gold)', other: 'var(--muted)' }[kind] || 'var(--muted)';
}
function itemColor(item) {
  if (item.type === 'session' || item.kind === 'study') return 'var(--accent)';
  if (item.color) return item.color;
  const s = subject(item.subjectId);
  if (s?.color) return s.color;
  return kindColor(item.kind);
}
function sourceDot(source) {
  return `<span class="source-dot ${esc(source || 'user')}" title="Source: ${esc(source || 'user')}"></span>`;
}

function renderToday() {
  const t = S.today;
  if (!t) return;
  const name = t.name || 'there';
  const active = t.activeSession;
  const st = t.stats || {};
  $('today-hero').innerHTML = `<div class="hero">
    <div><h2>${esc(t.greeting)}, ${esc(name)}.</h2><div class="date">${esc(t.dateLabel)}</div></div>
    <div class="hero-actions">
      <button class="btn strong" id="today-start">${icon('play', 15)}Start a session</button>
      <button class="btn" id="today-plan">${icon('spark', 15)}Plan my week</button>
      <button class="btn" id="today-ask">${icon('spark', 15)}Ask Chalk</button>
    </div>
  </div>`;
  $('onboarding-banner').innerHTML = !t.onboardingCompleted ? `<div class="banner warn"><div class="b-icon">${icon('spark', 16)}</div><div><strong>Finish your setup</strong><p>Chalk works better with your subjects, goals and preferences. You can change all of it later.</p></div><button class="btn small" id="finish-setup">Finish setup</button></div>` : '';
  $('active-banner').innerHTML = active ? `<div class="banner" data-live-session data-acc="${active.accumulatedSecs || 0}" data-resumed="${active.lastResumedAt || ''}"><div class="b-icon">${icon('timer', 16)}</div><div><strong>${esc(active.title)}</strong><p>${active.status === 'paused' ? 'Paused' : 'Session in progress'} · <span class="timer-live" data-live-time>${clock(sessionElapsed(active))}</span> · ${plural(active.questionsAnswered || 0, 'question', 'questions')}</p></div><button class="btn small" id="today-resume">${active.status === 'paused' ? 'Resume' : 'Open session'}</button><button class="btn small ghost" id="today-finish">Finish</button></div>` : '';
  $('today-encouragement').innerHTML = t.encouragement ? `<div class="banner"><div class="b-icon">${icon('quote', 16)}</div><div><strong>A real next step</strong><p>${esc(t.encouragement)}</p></div></div>` : '';
  $('today-stats').innerHTML = [
    statTile('Day streak', st.streak || 0, st.streak === 1 ? 'one day at a time' : 'consecutive study days'),
    statTile('Last 7 days', `${st.last7Minutes || 0} min`, plural(st.last7Sessions || 0, 'completed session', 'completed sessions')),
    statTile('Due reviews', st.dueReviews || 0, `${st.cards || 0} ${st.cards === 1 ? 'card' : 'cards'} tracked`),
    statTile('Accuracy', st.accuracy == null ? '—' : pct(st.accuracy), st.sessions ? `${st.sessions} ${st.sessions === 1 ? 'session' : 'sessions'} recorded` : 'log answers in a session'),
  ].join('');

  const upcoming = t.upcoming || [];
  $('up-next').innerHTML = upcoming.length ? upcoming.map((it) => {
    const type = it.type === 'session' ? 'session' : 'event';
    const id = esc(it.id);
    const time = it.startTime ? fmtTime(it.startTime) : 'All day';
    const badges = [
      `<span class="badge ${it.kind === 'exam' ? 'danger' : it.kind === 'study' ? 'accent' : 'outline'}">${esc(it.kind)}</span>`,
      sourceDot(it.source),
      it.confirmed === false ? '<span class="badge gold">inferred</span>' : '',
    ].filter(Boolean).join('');
    return `<button class="list-row" data-type="${type}" data-id="${id}" data-date="${esc(it.date)}">
      <div class="when"><strong>${esc(relativeDay(it.date))}</strong>${esc(time)}</div>
      <div class="main"><div class="title">${esc(it.title)}</div><div class="sub">${esc(it.subjectName || 'No subject')}${it.type === 'session' ? ' · ' + plural(it.minutes || 0, 'minute', 'minutes') : ''}</div></div>
      <div class="right">${badges}</div>
    </button>`;
  }).join('') : `<div class="empty-state"><div class="big">${icon('calendar', 26)}</div>Nothing in the next ten days. Add an exam or a commitment so Chalk can plan around it.</div>`;

  const reviews = t.dueReviews || [];
  $('today-review-count').textContent = reviews.length ? `${reviews.length} due now` : 'nothing due';
  $('today-reviews').innerHTML = reviews.length ? reviews.map((r) => `<div class="list-row">
    <div class="when"><strong>${esc(r.subjectName || 'General')}</strong>${esc(fmtDate(r.due))}</div>
    <div class="main"><div class="title">${esc(r.topic)}</div><div class="sub">${esc(r.question)}</div></div>
    <button class="btn small soft" data-quick-review="${esc(r.subjectId)}">Review</button>
  </div>`).join('') : `<div class="empty-state"><div class="big">${icon('check', 26)}</div>No cards due. That is spaced practice working, not a reason to cram.</div>`;

  const goals = t.goals || [];
  $('today-goals').innerHTML = goals.length ? goals.map((g) => `<div class="list-row">
    <button class="icon-btn" data-goal-complete="${esc(g.id)}" title="Mark complete" style="width:28px;height:28px;flex:none">${icon('check', 14)}</button>
    <div class="main"><div class="title">${esc(g.text)}</div><div class="sub">${esc(g.category)}${g.targetDate ? ' · by ' + esc(fmtDate(g.targetDate)) : ''}</div></div>
  </div>`).join('') : `<div class="empty-state">No active goals. Add one you actually intend to finish.</div>`;

  const sug = t.suggestion;
  $('suggestion-card').innerHTML = sug ? `<div class="card-body">
    <div class="eyebrow">Suggested next</div>
    <h3>${esc(sug.title)}</h3>
    <div class="reason">${esc(sug.reason)} · ${plural(sug.minutes, 'minute', 'minutes')}</div>
    <div class="actions"><button class="btn primary small" id="suggestion-start">Start</button><button class="btn small" id="suggestion-tutor">Open tutor</button></div>
  </div>` : `<div class="card-body"><div class="eyebrow">Suggested next</div><h3>Start with one small thing</h3><div class="reason">Add a subject or a goal, then Chalk can build a real suggestion from your work.</div><div class="actions"><button class="btn small" id="suggestion-add">Add a subject</button></div></div>`;

  const proposals = t.proposals || [];
  $('proposal-count').textContent = proposals.length ? `${proposals.length} pending` : '';
  $('today-proposals').innerHTML = proposals.length ? proposals.map((p) => `<div class="proposal">
    <div class="p-title">${esc(p.summary)}</div><div class="p-reason">${esc(p.reason)}</div>
    <div class="p-actions"><button class="btn small soft" data-approve="${esc(p.id)}">Approve</button><button class="btn small ghost" data-decline="${esc(p.id)}">Not now</button></div>
  </div>`).join('') : `<div class="empty-state" style="padding:18px">No calendar changes waiting for approval.</div>`;

  const milestones = t.milestones || [];
  $('today-milestones').innerHTML = milestones.length ? milestones.slice(0, 4).map((m) => `<div class="milestone"><div class="mi">${icon('spark', 14)}</div><div><div class="mt">${esc(m.title)}</div><div class="md">${esc(fmtTs(m.earnedAt))}</div></div></div>`).join('') : '<div class="empty-state" style="padding:14px">Milestones appear only after real completed work.</div>';

  attachTodayEvents(t, active);
}

function attachTodayEvents(t, active) {
  $('today-start').onclick = () => { if (activeSession()) navigate('study'); else openSessionDialog(t.suggestion?.subjectId || '', t.suggestion?.title || '', t.suggestion?.minutes || 25); };
  $('today-plan').onclick = planWeek;
  $('today-ask').onclick = () => openTutor('general');
  if ($('finish-setup')) $('finish-setup').onclick = () => openOnboarding();
  if ($('today-resume')) $('today-resume').onclick = () => { if (active) { navigate('study', null, { focusSession: active.id }); } };
  if ($('today-finish')) $('today-finish').onclick = () => { if (active) { navigate('study').then(() => openReflection(active.id)); } };
  const up = $('up-next');
  up.onclick = (e) => {
    const row = e.target.closest('[data-type]');
    if (!row) return;
    if (row.dataset.type === 'session') openSessionById(row.dataset.id);
    else openEventById(row.dataset.id, row.dataset.date);
  };
  $('today-reviews').onclick = (e) => {
    const b = e.target.closest('[data-quick-review]');
    if (!b) return;
    quickReview(b.dataset.quickReview);
  };
  $('today-goals').onclick = (e) => {
    const b = e.target.closest('[data-goal-complete]');
    if (!b) return;
    completeGoal(b.dataset.goalComplete);
  };
  if ($('today-add-goal')) $('today-add-goal').onclick = () => openGoalDialog();
  if ($('suggestion-start')) $('suggestion-start').onclick = () => startStudy(t.suggestion.subjectId, t.suggestion.title, t.suggestion.minutes);
  if ($('suggestion-tutor') && t.suggestion) $('suggestion-tutor').onclick = () => openTutor(t.suggestion.subjectId);
  if ($('suggestion-add')) $('suggestion-add').onclick = () => openSubjectDialog();
  $('today-proposals').onclick = (e) => {
    const a = e.target.closest('[data-approve]');
    const d = e.target.closest('[data-decline]');
    if (a) approveProposal(a.dataset.approve);
    else if (d) declineProposal(d.dataset.decline);
  };
  paintIcons(document);
}

async function quickReview(subjectId) {
  try {
    const title = subjectId ? `Review: ${subjectName(subjectId)}` : 'Quick review';
    await startStudy(subjectId || null, title, 15);
  } catch (e) { toast(e.message, 'error'); }
}

async function startStudy(subjectId, title, minutes) {
  if (activeSession()) {
    toast('Finish or cancel the current session before starting another.', 'error');
    await navigate('study');
    return;
  }
  try {
    const r = await api('/api/sessions', { method: 'POST', body: { subjectId: subjectId || null, title: title || '', minutes: minutes || 25, date: todayISO() } });
    const sid = r.session.id;
    await api(`/api/sessions/${sid}/start`, { method: 'POST', body: {} });
    toast('Session started. The plan is built from what is actually due.', 'success');
    await loadStudy();
    await navigate('study');
  } catch (e) { toast(e.message, 'error'); }
}

async function planWeek() {
  try {
    const r = await api('/api/sessions/plan-week', { method: 'POST', body: { maxSessions: 4 } });
    toast(r.message, (r.created || []).length ? 'success' : 'info', 6000);
    await loadStudy(); await loadToday(); await loadCalendar(S.cal.year, S.cal.month);
  } catch (e) { toast(e.message, 'error'); }
}

async function completeGoal(id) {
  try {
    const r = await api(`/api/goals/${id}`, { method: 'PATCH', body: { status: 'completed' } });
    if (r.milestone && r.milestone.confetti) showCelebration(r.milestone.title, r.milestone.detail, true);
    else if (r.milestone) toast(`${r.milestone.title}. Recorded.`, 'success');
    else toast('Goal completed.', 'success');
    await refreshBootstrap(); await loadToday();
    if (S.view === 'memory') await loadMemory();
    if (S.view === 'progress') await loadProgress();
  } catch (e) { toast(e.message, 'error'); }
}

// ---- this week ------------------------------------------------------------------------

function shortDate(date) {
  if (!date) return '';
  try { return new Date(date + 'T12:00:00').toLocaleDateString(undefined, { weekday: 'short', month: 'short', day: 'numeric' }); }
  catch { return date; }
}

function fileSize(n) {
  if (!n) return '';
  if (n < 1024) return n + ' B';
  if (n < 1024 * 1024) return Math.round(n / 1024) + ' KB';
  return (n / 1024 / 1024).toFixed(1) + ' MB';
}

async function loadWeek() {
  try {
    S.week = await api('/api/week');
    renderWeek();
    renderRailTutors();
    renderRailWork();
    const q = S.week.queue || {};
    $('rail-status').textContent = railStatusText();
    const badge = $('nav-week-count');
    if (badge) { badge.hidden = !q.active; badge.textContent = q.active || ''; }
    if (S.view === 'week') setTopbar('This Week', S.week.dateLabel || 'Your academic week, with Chalk already working on it');
    checkWeekNotifications();
    checkReminders();
  } catch (e) {
    if (S.view === 'week') toast(e.message, 'error');
  }
}

function taskPriorityClass(kind) {
  return ['exam', 'assignment', 'study', 'job'].includes(kind) ? kind : '';
}

function taskDetailsHTML(it) {
  const bits = [];
  if (it.notes) bits.push(`<div><b>Notes:</b> ${esc(it.notes)}</div>`);
  if ((it.subtasks || []).length) {
    bits.push(`<div class="subtasks">${it.subtasks.map((s) => `<label class="subtask-row ${s.done ? 'done' : ''}"><input type="checkbox" data-subtask="${esc(s.id)}" data-event="${esc(it.eventId || it.id)}" ${s.done ? 'checked' : ''}><span>${esc(s.text)}</span></label>`).join('')}</div>`);
  }
  if ((it.documents || []).length) bits.push(`<div style="margin-top:6px"><b>Files:</b> ${it.documents.map((d) => `<button class="chip" data-doc-open="${esc(d.id)}" style="cursor:pointer">${esc(d.title)}</button>`).join(' ')}</div>`);
  if ((it.weakTopics || []).length) bits.push(`<div style="margin-top:6px"><b>Recent weak areas:</b> ${it.weakTopics.map(esc).join(', ')}</div>`);
  if (it.materials && (it.materials.deck || it.materials.quiz)) bits.push(`<div style="margin-top:6px"><b>Ready:</b> ${[it.materials.deck ? 'flashcards' : '', it.materials.quiz ? 'practice quiz' : ''].filter(Boolean).join(' · ')}</div>`);
  if (!bits.length) return '';
  return `<div class="task-expand" data-task-expand hidden>${bits.join('')}</div>`;
}

function taskRowHTML(it, forceDetails = false) {
  const kind = it.kind || it.type || 'other';
  const time = it.startTime ? fmtTime(it.startTime) : (it.type === 'session' ? 'flexible' : 'all day');
  const dateText = it.date ? relativeDay(it.date) : '';
  const sub = [it.subjectName, it.reason].filter(Boolean).join(' · ');
  const hasDetails = !!taskDetailsHTML(it);
  const actions = [];
  if (it.type === 'job' || it.requiresInput) actions.push(`<button class="btn small soft" data-task-action="answer" data-job="${esc(it.jobId || it.id)}">Answer</button>`);
  if (it.type === 'session' || it.sessionId) actions.push(`<button class="btn small primary" data-task-action="start" data-session="${esc(it.sessionId || it.id)}">Start</button>`);
  if ((it.type === 'event' || it.eventId) && it.subjectId) actions.push(`<button class="btn small soft" data-task-action="materials" data-event="${esc(it.eventId || it.id)}" data-subject="${esc(it.subjectId)}" data-topic="${esc(it.title)}">${icon('deck', 13)}Materials</button>`);
  if ((it.type === 'event' || it.eventId) && it.subjectId) actions.push(`<button class="btn small ghost" data-task-action="tutor" data-subject="${esc(it.subjectId)}" data-title="${esc(it.title)}">Tutor</button>`);
  if (hasDetails) actions.push(`<button class="btn small ghost" data-task-action="details">Details</button>`);
  return `<div class="task-row" data-task-row data-id="${esc(it.id)}">
    <div class="task-priority ${taskPriorityClass(kind)}"></div>
    <div class="task-when"><strong>${esc(dateText)}</strong>${esc(time)}</div>
    <div class="task-main">
      <div class="task-title">${esc(it.title || 'Untitled')}</div>
      ${sub ? `<div class="task-sub">${esc(sub)}</div>` : ''}
      <div class="task-badges">
        <span class="badge ${kind === 'exam' ? 'danger' : kind === 'study' ? 'accent' : kind === 'job' ? 'gold' : 'outline'}">${esc(kind)}</span>
        ${it.confirmed === false ? '<span class="badge gold">inferred</span>' : ''}
        ${it.overdue ? '<span class="badge danger">overdue</span>' : ''}
        ${it.requiresInput ? '<span class="badge gold">needs you</span>' : ''}
        ${it.materials?.deck ? '<span class="badge accent">flashcards ready</span>' : ''}
        ${it.materials?.quiz ? '<span class="badge accent">quiz ready</span>' : ''}
      </div>
      ${forceDetails ? `<div class="task-expand">${taskDetailsHTML(it).replace(/^<div class="task-expand" data-task-expand hidden>|<\/div>$/g, '')}</div>` : ''}
    </div>
    <div class="task-actions">${actions.join('')}</div>
  </div>${forceDetails ? '' : taskDetailsHTML(it)}`;
}

function renderWeek() {
  const w = S.week;
  if (!w) return;
  const stats = w.stats || {};
  const q = w.queue || {};
  $('week-hero').innerHTML = `<div class="week-hero">
    <div>
      <h2>${esc(w.greeting)}, ${esc(w.name)}.</h2>
      <div class="date">${esc(w.dateLabel)} · ${esc(shortDate(w.weekStart))} – ${esc(shortDate(w.weekEnd))}</div>
      <div class="week-stats">
        <div class="ws"><div class="k">Due reviews</div><div class="v">${stats.dueReviews || 0}</div></div>
        <div class="ws"><div class="k">Prepared</div><div class="v">${(stats.preparedDecks || 0) + (stats.preparedQuizzes || 0)}</div></div>
        <div class="ws"><div class="k">Study streak</div><div class="v">${stats.streak || 0} d</div></div>
        <div class="ws"><div class="k">Accuracy</div><div class="v">${stats.accuracy == null ? '—' : pct(stats.accuracy)}</div></div>
      </div>
    </div>
    <div class="hero-actions">
      <button class="btn strong" id="week-add-files">${icon('folder', 15)}Add files</button>
      <button class="btn" id="week-ask">${icon('spark', 15)}Ask Chalk</button>
      <button class="btn" id="week-plan">${icon('calendar', 15)}Plan week</button>
    </div>
  </div>`;
  const overload = (w.overloadedDays || [])[0];
  $('week-setup').innerHTML = w.onboardingCompleted === false
    ? `<div class="banner warn" style="margin-top:12px"><div class="b-icon">${icon('spark', 16)}</div><div><strong>Finish your setup</strong><p>Chalk can plan better with your subjects, goals and preferences. You can change all of it later.</p></div><button class="btn small" id="week-finish-setup">Finish setup</button></div>`
    : '';
  if ($('week-finish-setup')) $('week-finish-setup').onclick = () => openOnboarding();
  $('week-notifications').innerHTML = (w.notifications || []).length
    ? `<div class="week-note-strip"><span class="ic">${icon('spark', 15)}</span><div style="flex:1">${esc(w.notifications[0].title)} — ${esc(w.notifications[0].body)}</div>${w.notifications.length > 1 ? `<button class="btn small ghost" id="mark-notifications">Mark all read</button>` : `<button class="btn small ghost" id="dismiss-notification" data-note="${esc(w.notifications[0].id)}">Dismiss</button>`}</div>`
    : overload
      ? `<div class="week-note-strip"><span class="ic">${icon('alert', 15)}</span><div style="flex:1">${esc(overload.label)} has ${overload.count} items. Chalk will help you sequence the work rather than treat every deadline as equal.</div><button class="btn small ghost" id="week-ask-overload">Plan it</button></div>`
      : '';
  if ($('week-ask-overload')) $('week-ask-overload').onclick = () => askChalk(`My ${overload.label} has ${overload.count} academic items. Help me sequence them by urgency and effort, and make a realistic plan.`, 'general');
  $('week-active').innerHTML = w.activeSession ? `<div class="banner"><div class="b-icon">${icon('timer', 16)}</div><div><strong>${esc(w.activeSession.title)}</strong><p>${w.activeSession.status === 'paused' ? 'Paused' : 'Session in progress'} · <span class="timer-live" data-live-time>${clock(sessionElapsed(w.activeSession))}</span></p></div><button class="btn small" id="week-resume">Open session</button><button class="btn small ghost" id="week-finish">Finish</button></div>` : '';

  $('week-priority-count').textContent = (w.priority || []).length ? `${w.priority.length} prioritized` : '';
  $('week-priority').innerHTML = (w.priority || []).length ? w.priority.map((it) => taskRowHTML(it)).join('') : `<div class="week-empty">Nothing urgent. Chalk will keep watching assignments, exams, uploads and calendar changes.</div>`;
  $('week-range').textContent = `${shortDate(w.weekStart)} – ${shortDate(w.weekEnd)}`;
  $('week-days').innerHTML = (w.weekDays || []).map((d) => `<div class="week-day ${d.isToday ? 'today' : ''}">
    <div class="week-day-head"><span class="d">${esc(d.label)}</span><span class="n">${esc(shortDate(d.date).replace(/^[A-Za-z]+,?\s*/, ''))}</span>${d.isToday ? '<span class="today-pill">today</span>' : ''}<span class="hint" style="margin-left:auto">${(d.items || []).length ? `${d.items.length} item${d.items.length === 1 ? '' : 's'}` : ''}</span></div>
    ${(d.items || []).length ? d.items.map((it) => `<div class="day-item clickable" data-day-item="${esc(it.type)}" data-day-id="${esc(it.eventId || it.sessionId || it.id)}" data-day-date="${esc(it.date || '')}">
      <span class="source-dot ${esc(it.source || 'user')}" title="${esc(it.source || 'user')}"></span><span class="t">${esc(it.startTime ? fmtTime(it.startTime) : 'all day')}</span><span class="title" title="${esc(it.title)}">${esc(it.title)}</span><span class="badge ${it.kind === 'exam' ? 'danger' : it.kind === 'assignment' ? 'outline' : it.kind === 'study' ? 'accent' : ''}" style="margin-left:auto">${esc(it.kind || it.type)}</span>
    </div>`).join('') : '<div class="week-empty" style="padding:2px 0 4px">Nothing scheduled.</div>'}
  </div>`).join('');
  $('week-today-label').textContent = w.dateLabel || '';
  $('week-today').innerHTML = (w.todayItems || []).length ? w.todayItems.map((it) => taskRowHTML(it)).join('') : `<div class="week-empty">No events or sessions today. ${q.active ? 'Chalk is preparing work in the background.' : 'Nothing outstanding right now.'}</div>`;

  renderWeekResources(w);
  renderWeekDocuments(w);
  renderWeekRecommendations(w);
  renderWeekQueue(w);
  renderWeekTutors(w);
  renderWeekStats(w);
  $('week-prepared-count').textContent = `${(w.prepared?.decks || 0)} deck${w.prepared?.decks === 1 ? '' : 's'} · ${(w.prepared?.quizzes || 0)} quiz${w.prepared?.quizzes === 1 ? '' : 'zes'}`;
  const unread = (w.notifications || []).length;
  if ($('rail-unread-count')) { $('rail-unread-count').hidden = unread === 0; $('rail-unread-count').textContent = unread; }

  if ($('week-add-files')) $('week-add-files').onclick = () => openUploadDialog();
  if ($('week-ask')) $('week-ask').onclick = () => { openRail(); setRailTab('chat'); $('chat-input')?.focus(); };
  if ($('week-plan')) $('week-plan').onclick = planWeek;
  if ($('week-resume')) $('week-resume').onclick = () => openSessionById(w.activeSession.id);
  if ($('week-finish')) $('week-finish').onclick = () => navigate('study').then(() => openReflection(w.activeSession.id));
  if ($('mark-notifications')) $('mark-notifications').onclick = markAllNotificationsRead;
  if ($('dismiss-notification')) $('dismiss-notification').onclick = (e) => openNotification(e.target.dataset.note);
  if ($('week-open-files')) $('week-open-files').onclick = () => navigate('files');
  attachWeekEvents();
  paintIcons(document);
}

function renderWeekResources(w) {
  const decks = w.resources?.decks || [];
  const quizzes = w.resources?.quizzes || [];
  const cards = [
    ...decks.map((d) => `<div class="resource-card"><div class="r-title">${esc(d.title)}</div><div class="r-sub">${esc(d.subjectName || '')} · ${d.cardCount} cards · ${d.dueCount} due${d.sourceDocumentIds?.length ? ' · from your files' : ''}</div><div class="r-actions"><button class="btn small primary" data-deck="${esc(d.id)}">${icon('deck', 13)}Review</button>${d.eventId ? `<button class="btn small ghost" data-task-action="tutor" data-subject="${esc(d.subjectId)}" data-title="${esc(d.title)}">Tutor</button>` : ''}</div></div>`),
    ...quizzes.map((x) => `<div class="resource-card"><div class="r-title">${esc(x.title)}</div><div class="r-sub">${esc(x.subjectName || '')} · ${x.questionCount} questions${x.attempts ? ` · best ${Math.round((x.bestScore || 0) * 100)}%` : ''}</div><div class="r-actions"><button class="btn small primary" data-quiz="${esc(x.id)}">${icon('quiz', 13)}Start quiz</button><button class="btn small ghost" data-task-action="tutor" data-subject="${esc(x.subjectId)}" data-title="${esc(x.title)}">Review with tutor</button></div></div>`),
  ];
  $('week-resources').innerHTML = cards.length ? cards.join('') : `<div class="week-empty" style="padding:4px 0">Nothing prepared yet. Upload a review sheet or class notes and Chalk can build flashcards and a quiz from them.</div>`;
}

function docRowHTML(d) {
  const status = d.processingStatus || 'ready';
  return `<div class="doc-row">
    <div class="doc-icon">${esc((d.fileName || d.title || '?').split('.').pop().slice(0, 4))}</div>
    <div class="doc-main"><div class="t">${esc(d.title)}</div><div class="s">${esc(d.subjectName || 'Subject not set')} · ${esc(d.docType || d.kind || 'document')}${d.size ? ' · ' + fileSize(d.size) : ''} · <span class="status-pill ${status === 'ready' ? 'completed' : status === 'pending' ? 'pending' : 'failed'}">${esc(status)}</span>${d.textChars ? ` · ${d.textChars} chars read` : ''}</div></div>
    <div class="doc-actions">${status === 'ready' ? `<button class="btn small soft" data-doc-open="${esc(d.id)}">Open</button><button class="btn small ghost" data-doc-materials="${esc(d.id)}" data-subject="${esc(d.subjectId || '')}">Materials</button>` : ''}<button class="btn small ghost" data-doc-explain="${esc(d.id)}">Explain</button></div>
  </div>`;
}

function renderWeekDocuments(w) {
  const docs = w.documents || [];
  $('week-documents').innerHTML = docs.length ? docs.map(docRowHTML).join('') : `<div class="week-empty" style="padding:4px 0">No files yet. Drop a syllabus, review sheet or assignment instructions anywhere in Chalk.</div>`;
}

function recommendationHTML(r) {
  return `<div class="resource-card"><div class="r-title">${esc(r.title)}</div><div class="r-sub">${esc(r.reason)}</div><div class="r-actions"><button class="btn small primary" data-rec-accept="${esc(r.id)}">${esc(r.actionKind === 'start_session' ? 'Start session' : r.actionKind === 'open_tutor' ? 'Open tutor' : 'Open')}</button><button class="btn small ghost" data-rec-dismiss="${esc(r.id)}">Not now</button></div></div>`;
}

function renderWeekRecommendations(w) {
  const recs = w.recommendations || [];
  $('week-rec-count').textContent = recs.length ? `${recs.length} ready` : '';
  $('week-recommendations-card').hidden = recs.length === 0;
  $('week-recommendations').innerHTML = recs.length ? recs.map(recommendationHTML).join('') : '';
  $('week-focus-card').innerHTML = `<div class="card-body">
    <div class="eyebrow">${w.idle ? 'Chalk is idle' : 'Chalk recommends'}</div>
    <h3>${w.idle ? 'Everything useful is prepared.' : esc((w.priority || [])[0]?.title || 'Keep the week warm')}</h3>
    <div class="reason">${esc(w.idle ? (w.idleSummary || '') : ((w.priority || [])[0]?.reason || 'Chalk is watching for useful work.'))}</div>
    <div class="actions">${(w.priority || [])[0]?.type === 'session' ? `<button class="btn primary small" data-task-action="start" data-session="${esc(w.priority[0].sessionId)}">Start</button>` : `<button class="btn primary small" id="focus-ask">Ask Chalk</button>`}${(S.subjects || []).length ? `<button class="btn small" id="focus-files">Add material</button>` : `<button class="btn small" id="focus-subject">Add a subject</button>`}</div>
  </div>`;
  if ($('focus-ask')) $('focus-ask').onclick = () => { openRail(); setRailTab('chat'); $('chat-input').value = w.priority?.[0] ? `Help me make a plan for “${w.priority[0].title}”. I have about 30 minutes.` : 'What should I work on next?'; $('chat-input').focus(); autoGrow($('chat-input')); };
  if ($('focus-files')) $('focus-files').onclick = () => openUploadDialog();
  if ($('focus-subject')) $('focus-subject').onclick = () => openSubjectDialog();
}

function renderWeekQueue(w) {
  const q = w.queue || {};
  const jobs = q.jobs || [];
  $('week-queue-count').textContent = q.idle ? 'idle' : `${q.active || 0} active`;
  $('week-queue').innerHTML = (jobs.length ? jobs.map((j) => `<div class="queue-job">
    <div class="q-title">${esc(j.objective)}</div>
    <div class="q-sub">${esc(j.reason)}</div>
    <div class="q-actions"><span class="status-pill ${esc(j.status)}">${esc(j.status)}</span>${j.requiresInput ? `<button class="btn small soft" data-job-answer="${esc(j.id)}">Answer</button>` : ''}${j.status === 'pending' || j.status === 'waiting' ? `<button class="btn small ghost" data-job-cancel="${esc(j.id)}">Cancel</button>` : ''}</div>
  </div>`).join('') : `<div class="idle-box">${esc(w.idleSummary || 'No outstanding background tasks. Chalk is waiting for new assignments, uploads, calendar changes or quiz results.')}</div>`) +
  `<div style="display:flex;gap:6px;margin-top:9px;flex-wrap:wrap"><button class="btn small" id="week-run-now">${icon('spark', 13)}Look for work now</button><button class="btn small ghost" id="week-work-tab">Open activity</button></div>`;
  if ($('week-run-now')) $('week-run-now').onclick = runAgentNow;
  if ($('week-work-tab')) $('week-work-tab').onclick = () => { openRail(); setRailTab('work'); };
}

function renderWeekTutors(w) {
  const suggestions = w.tutorSuggestions || [];
  $('week-tutors').innerHTML = suggestions.length ? suggestions.map((s) => `<div class="resource-card"><div class="r-title">${esc(s.emoji || '◆')} ${esc(s.name)}</div><div class="r-sub">${esc(s.reason)}</div><div class="r-actions"><button class="btn small primary" data-open-tutor="${esc(s.subjectId)}">Open tutor</button><button class="btn small ghost" data-tutor-ask="${esc(s.subjectId)}" data-tutor-name="${esc(s.name)}">Ask first</button></div></div>`).join('') : '<div class="week-empty" style="padding:4px 0">No subject needs attention yet. Tutors share your core and working context.</div>';
}

function renderWeekStats(w) {
  const s = w.stats || {};
  const agent = w.agent || {};
  $('week-stats').innerHTML = `<div style="display:grid;grid-template-columns:1fr 1fr;gap:8px">
    <div class="resource-card"><div class="r-title">${s.streak || 0} day${s.streak === 1 ? '' : 's'}</div><div class="r-sub">study streak</div></div>
    <div class="resource-card"><div class="r-title">${s.minutes || 0} min</div><div class="r-sub">focused time</div></div>
    <div class="resource-card"><div class="r-title">${s.sessions || 0}</div><div class="r-sub">completed sessions</div></div>
    <div class="resource-card"><div class="r-title">${s.preparedDecks || 0} / ${s.preparedQuizzes || 0}</div><div class="r-sub">decks / quizzes</div></div>
    <div class="resource-card"><div class="r-title">${s.quizAttempts || 0}</div><div class="r-sub">quiz attempts${s.quizAccuracy == null ? '' : ' · ' + Math.round(s.quizAccuracy * 100) + '% avg'}</div></div>
    <div class="resource-card"><div class="r-title">${agent.preferredSessionMinutes || 25} min</div><div class="r-sub">learned session length</div></div>
  </div><div class="hint" style="margin-top:7px">${agent.acceptedRecommendations || 0} accepted · ${agent.dismissedRecommendations || 0} dismissed. Chalk adjusts the next recommendation from these outcomes.</div>`;
}

function attachWeekEvents() {
  const host = $('view-week');
  host.onclick = (e) => {
    const sub = e.target.closest('[data-subtask]');
    if (sub) { toggleSubtask(sub.dataset.event, sub.dataset.subtask); return; }
    const day = e.target.closest('[data-day-item]');
    if (day) { openDayItem(day.dataset.dayItem, day.dataset.dayId, day.dataset.dayDate); return; }
    const deck = e.target.closest('[data-deck]');
    if (deck) { openDeck(deck.dataset.deck); return; }
    const quiz = e.target.closest('[data-quiz]');
    if (quiz) { openQuiz(quiz.dataset.quiz); return; }
    const recA = e.target.closest('[data-rec-accept]');
    if (recA) { acceptRecommendation(recA.dataset.recAccept); return; }
    const recD = e.target.closest('[data-rec-dismiss]');
    if (recD) { dismissRecommendation(recD.dataset.recDismiss); return; }
    const docOpen = e.target.closest('[data-doc-open]');
    if (docOpen) { openDocument(docOpen.dataset.docOpen); return; }
    const docMat = e.target.closest('[data-doc-materials]');
    if (docMat) { generateMaterials(docMat.dataset.subject || '', '', '', [docMat.dataset.docMaterials]); return; }
    const docExp = e.target.closest('[data-doc-explain]');
    if (docExp) { openDocument(docExp.dataset.docExplain); return; }
    const jobA = e.target.closest('[data-job-answer]');
    if (jobA) { openJobAnswer(jobA.dataset.jobAnswer); return; }
    const jobC = e.target.closest('[data-job-cancel]');
    if (jobC) { cancelJob(jobC.dataset.jobCancel); return; }
    const tutor = e.target.closest('[data-open-tutor]');
    if (tutor) { openTutor(tutor.dataset.openTutor); return; }
    const tAsk = e.target.closest('[data-tutor-ask]');
    if (tAsk) { askChalk(`I need help with ${tAsk.dataset.tutorName}. What should I work on first?`, tAsk.dataset.tutorAsk); return; }
    const action = e.target.closest('[data-task-action]');
    if (!action) return;
    const row = action.closest('[data-task-row]');
    const kind = action.dataset.taskAction;
    if (kind === 'details') {
      let expand = row.querySelector('[data-task-expand]');
      const next = row.nextElementSibling;
      if (next && next.matches('[data-task-expand]')) expand = next;
      if (expand) expand.hidden = !expand.hidden;
      return;
    }
    if (kind === 'start') { startSessionById(action.dataset.session); return; }
    if (kind === 'answer') { openJobAnswer(action.dataset.job); return; }
    if (kind === 'tutor') { askChalk(`Help me with “${action.dataset.title}”. Use the material and context you already have, and tell me the first concrete step.`, action.dataset.subject); return; }
    if (kind === 'materials') { generateMaterials(action.dataset.subject, action.dataset.event, action.dataset.topic, []); return; }
  };
}

function openDayItem(type, id, date) {
  if (type === 'session') openSessionById(id);
  else openEventById(id, date);
}

async function toggleSubtask(eventId, subtaskId) {
  try {
    await api(`/api/events/${eventId}/subtasks/${subtaskId}`, { method: 'PATCH', body: {} });
    await loadWeek();
  } catch (e) { toast(e.message, 'error'); }
}

function askChalk(text, tutor) {
  const id = tutor || S.chat.tutor || 'general';
  if (id !== S.chat.tutor) {
    S.chat.loadedTutor = null;
    S.chat.messages = [];
  }
  S.chat.tutor = id;
  renderChatHeader(); renderRailTutors();
  openRail(); setRailTab('chat');
  const input = $('chat-input');
  if (input) { input.value = text || ''; input.focus(); autoGrow(input); }
}

async function generateMaterials(subjectId, eventId, topic, docIds) {
  if (!subjectId) {
    const answer = window.prompt('Which subject is this material for?', (S.subjects || [])[0]?.name || '');
    if (answer == null) return;
    subjectId = suggestSubjectId(answer);
    if (!subjectId) { toast('I could not match that subject. Choose one from the list.', 'error'); return; }
  }
  toast('Building materials from your course material…', 'info');
  try {
    const r = await api('/api/materials/generate', { method: 'POST', body: { subjectId, eventId: eventId || '', topic: topic || '', documentIds: docIds || [] } });
    if (r.needsInput) {
      toast(r.note || 'I need course material first.', 'info', 6000);
      await loadWeek();
      return;
    }
    toast(r.note || 'Study materials ready.', 'success', 6000);
    S.materials = null;
    await loadWeek();
    if (r.quiz?.id) openQuiz(r.quiz.id);
  } catch (e) { toast(e.message, 'error'); }
}

async function acceptRecommendation(id) {
  try {
    const r = await api(`/api/recommendations/${id}/accept`, { method: 'POST', body: {} });
    const rec = r.recommendation || {};
    if (rec.actionKind === 'open_tutor') openTutor(rec.actionRef || rec.subjectId || 'general');
    else if (rec.actionKind === 'start_session' && rec.actionRef) startSessionById(rec.actionRef);
    else if (rec.actionKind === 'open_files') openUploadDialog();
    else if (rec.actionKind === 'open_event' && rec.actionRef) openEventById(rec.actionRef, '');
    await loadWeek();
  } catch (e) { toast(e.message, 'error'); }
}

async function dismissRecommendation(id) {
  try { await api(`/api/recommendations/${id}/dismiss`, { method: 'POST', body: {} }); await loadWeek(); }
  catch (e) { toast(e.message, 'error'); }
}

async function runAgentNow() {
  try {
    const r = await api('/api/agent/run', { method: 'POST', body: {} });
    toast(r.message || 'Looking for useful work now.', 'info');
    setTimeout(() => loadWeek().catch(() => {}), 1200);
  } catch (e) { toast(e.message, 'error'); }
}

async function cancelJob(id) {
  try { await api(`/api/jobs/${id}/cancel`, { method: 'POST', body: {} }); toast('Background task cancelled.'); await loadWeek(); }
  catch (e) { toast(e.message, 'error'); }
}

async function markNotificationRead(id) {
  try { await api(`/api/notifications/${id}/read`, { method: 'POST', body: {} }); await loadWeek(); }
  catch (e) { toast(e.message, 'error'); }
}

async function openNotification(id) {
  const note = (S.week?.notifications || []).find((n) => n.id === id);
  await markNotificationRead(id);
  if (!note) return;
  if (note.actionKind === 'open_quiz' && note.actionRef) { openQuiz(note.actionRef); return; }
  if (note.actionKind === 'open_deck' && note.actionRef) { openDeck(note.actionRef); return; }
  if (note.actionKind === 'start_session' && note.actionRef) { startSessionById(note.actionRef); return; }
  if (note.actionKind === 'open_tutor') { openTutor(note.actionRef || note.subjectId || 'general'); return; }
  if (note.actionKind === 'open_files') { navigate('files'); return; }
  if (note.actionKind === 'open_calendar') { navigate('calendar'); return; }
  openRail(); setRailTab('chat');
}
async function markAllNotificationsRead() {
  try { await api('/api/notifications/read-all', { method: 'POST', body: {} }); await loadWeek(); }
  catch (e) { toast(e.message, 'error'); }
}

async function openJobAnswer(id) {
  const job = (S.week?.queue?.jobs || []).find((j) => j.id === id) || {};
  const q = job.question || 'What should I use for this?';
  const answer = window.prompt(q, '');
  if (answer == null) return;
  let subjectId = '';
  if (suggestSubjectId(answer)) subjectId = suggestSubjectId(answer);
  try {
    await api(`/api/jobs/${id}/answer`, { method: 'POST', body: { answer, subjectId } });
    toast('Got it. I’m using that now.', 'success');
    await loadWeek();
  } catch (e) { toast(e.message, 'error'); }
}

function suggestSubjectId(text) {
  const low = String(text || '').toLowerCase();
  const s = (S.subjects || []).find((x) => low.includes(x.name.toLowerCase()))
    || (S.subjects || []).find((x) => x.name.toLowerCase().split(/[^a-z0-9]+/).some((w) => w.length > 2 && low.includes(w)));
  return s?.id || '';
}

// ---- files, quizzes and decks ---------------------------------------------------------

function fillSubjectSelect(select, includeEmpty = true) {
  if (!select) return;
  select.innerHTML = (includeEmpty ? '<option value="">Let Chalk infer it</option>' : '') + (S.subjects || []).map((s) => `<option value="${esc(s.id)}">${esc(s.emoji || '◆')} ${esc(s.name)}</option>`).join('');
}

function openUploadDialog() {
  fillSubjectSelect($('upload-subject'));
  $('upload-msg').innerHTML = '';
  $('upload-files').value = '';
  showDialog('dialog-upload');
}

async function uploadFiles(files, subjectId = '') {
  const list = Array.from(files || []).filter(Boolean);
  if (!list.length) return [];
  const results = [];
  for (const file of list) {
    try {
      const res = await fetch('/api/files/upload', {
        method: 'POST',
        headers: {
          'Content-Type': file.type || 'application/octet-stream',
          'X-File-Name': encodeURIComponent(file.name),
          ...(subjectId ? { 'X-Subject-Id': encodeURIComponent(subjectId) } : {}),
        },
        body: file,
      });
      let data = null;
      try { data = await res.json(); } catch {}
      if (!res.ok) throw new Error(data?.error || `Upload failed (${res.status}).`);
      results.push(data);
      toast(data.duplicate ? data.message : `Uploaded “${file.name}”. Chalk is reading it.`, data.duplicate ? 'info' : 'success', 5000);
    } catch (e) {
      toast(`${file.name}: ${e.message}`, 'error', 6000);
    }
  }
  await loadWeek();
  if (S.view === 'files') await loadFiles();
  setTimeout(() => { loadWeek().catch(() => {}); if (S.view === 'files') loadFiles().catch(() => {}); }, 2200);
  setTimeout(() => { loadWeek().catch(() => {}); if (S.view === 'files') loadFiles().catch(() => {}); }, 6000);
  return results;
}

async function loadFiles() {
  try {
    S.files = await api('/api/files');
    renderFiles();
  } catch (e) {
    if (S.view === 'files') toast(e.message, 'error');
  }
}

function renderFiles() {
  const docs = S.files?.documents || [];
  $('files-count').textContent = docs.length ? `${docs.length} document${docs.length === 1 ? '' : 's'}` : '';
  $('files-list').innerHTML = docs.length ? docs.map(docRowHTML).join('') : `<div class="week-empty" style="padding:24px 12px;text-align:center">No files yet. Upload a syllabus, review sheet, assignment prompt or class notes.</div>`;
  $('files-list').onclick = (e) => {
    const open = e.target.closest('[data-doc-open]');
    const mat = e.target.closest('[data-doc-materials]');
    const exp = e.target.closest('[data-doc-explain]');
    if (open) openDocument(open.dataset.docOpen);
    if (exp) openDocument(exp.dataset.docExplain);
    if (mat) generateMaterials(mat.dataset.subject || '', '', '', [mat.dataset.docMaterials]);
  };
  if ($('files-upload-btn')) $('files-upload-btn').onclick = openUploadDialog;
  if ($('files-dropzone')) bindDropzone($('files-dropzone'));
  paintIcons(document);
}

async function openDocument(id) {
  let doc = (S.files?.documents || []).find((d) => d.id === id) || (S.week?.documents || []).find((d) => d.id === id);
  if (!doc) {
    try { S.files = await api('/api/files'); doc = (S.files.documents || []).find((d) => d.id === id); } catch {}
  }
  if (!doc) { toast('That document is no longer there.', 'error'); return; }
  S.document = doc;
  $('document-title').textContent = doc.title;
  $('document-sub').textContent = [doc.subjectName || 'Subject not set', doc.docType || doc.kind, doc.processingStatus, doc.size ? fileSize(doc.size) : ''].filter(Boolean).join(' · ');
  $('document-body').innerHTML = doc.processingStatus === 'pending'
    ? `<div class="empty-state">${icon('clock', 24)}Still reading this file. Chalk will connect it to your subjects and tasks when extraction finishes.</div>`
    : doc.content
      ? `<div style="white-space:pre-wrap;font-size:13px;line-height:1.55">${esc(doc.content.slice(0, 12000))}</div>`
      : `<div class="empty-state">${esc(doc.processingNote || 'No extracted text is available for this file.')}</div>`;
  $('document-materials').onclick = () => { $('dialog-document').close(); generateMaterials(doc.subjectId || '', '', doc.title, [doc.id]); };
  showDialog('dialog-document');
}

async function ensureMaterialsLoaded() {
  if (!S.materials) {
    try { S.materials = await api('/api/materials'); } catch { S.materials = { decks: [], quizzes: [] }; }
  }
  return S.materials;
}

async function findQuiz(id) {
  const fromWeek = (S.week?.resources?.quizzes || []).find((q) => q.id === id);
  if (fromWeek) return fromWeek;
  const data = await ensureMaterialsLoaded();
  return (data.quizzes || []).find((q) => q.id === id);
}

async function findDeck(id) {
  const fromWeek = (S.week?.resources?.decks || []).find((d) => d.id === id);
  if (fromWeek) return fromWeek;
  const data = await ensureMaterialsLoaded();
  return (data.decks || []).find((d) => d.id === id);
}

async function openQuiz(id) {
  let quiz = await findQuiz(id);
  if (!quiz) { toast('That quiz is no longer there.', 'error'); return; }
  if (!(quiz.questions || []).length) { toast('This quiz has no questions yet.', 'error'); return; }
  S.quiz = quiz;
  $('quiz-title').textContent = quiz.title;
  $('quiz-sub').textContent = [quiz.subjectName, `${quiz.questionCount || quiz.questions?.length || 0} questions`, quiz.sourceDocumentIds?.length ? 'from your course material' : 'from saved notes'].filter(Boolean).join(' · ');
  $('quiz-body').innerHTML = `<div class="quiz-q-list">${(quiz.questions || []).map((q, i) => {
    const source = q.sourceTitle ? `<div class="q-source">Source: ${esc(q.sourceTitle)}${q.sourceExcerpt ? ' · "' + esc(q.sourceExcerpt.slice(0, 160)) + '"' : ''}</div>` : '';
    if (q.kind === 'multiple_choice' && (q.options || []).length) {
      return `<div class="quiz-q" data-quiz-q="${esc(q.id)}"><div class="q-prompt">${i + 1}. ${esc(q.prompt)}</div>${source}<div class="quiz-options">${q.options.map((o) => `<label class="quiz-option"><input type="radio" name="q-${esc(q.id)}" value="${esc(o)}"> <span>${esc(o)}</span></label>`).join('')}</div></div>`;
    }
    return `<div class="quiz-q" data-quiz-q="${esc(q.id)}"><div class="q-prompt">${i + 1}. ${esc(q.prompt)}</div>${source}<textarea name="q-${esc(q.id)}" placeholder="Answer from memory, then check the explanation."></textarea></div>`;
  }).join('')}</div>`;
  $('quiz-submit').hidden = false;
  $('quiz-submit').textContent = 'Submit answers';
  $('quiz-submit').disabled = false;
  showDialog('dialog-quiz');
}

async function submitQuiz() {
  const quiz = S.quiz;
  if (!quiz) return;
  const answers = [];
  for (const q of quiz.questions || []) {
    const el = document.querySelector(`[data-quiz-q="${CSS.escape(q.id)}"]`);
    if (!el) continue;
    let response = '';
    if (q.kind === 'multiple_choice') response = el.querySelector('input[type=radio]:checked')?.value || '';
    else response = el.querySelector('textarea')?.value || '';
    if (response.trim()) answers.push({ questionId: q.id, response: response.trim(), confidence: 0.6 });
  }
  if (!answers.length) { toast('Answer at least one question.', 'error'); return; }
  $('quiz-submit').disabled = true;
  try {
    const r = await api(`/api/quizzes/${quiz.id}/submit`, { method: 'POST', body: { answers } });
    const pctScore = Math.round((r.score || 0) * 100);
    $('quiz-body').innerHTML = `<div class="quiz-result"><div class="score">${pctScore}%</div><div class="hint">${r.correct} of ${r.total} correct. ${r.weakTopics?.length ? 'Focus next on ' + r.weakTopics.map(esc).join(', ') + '.' : 'Strong recall on this set.'}</div></div>` +
      (r.review || []).map((a, i) => `<div class="quiz-answer ${a.correct ? 'correct' : 'wrong'}"><span class="mark">${a.correct ? '✓' : '✗'}</span> <b>${i + 1}.</b> ${esc(a.answer || '')}${a.response ? `<div class="hint" style="margin-top:2px">Your answer: ${esc(a.response)}</div>` : ''}${a.explanation ? `<div class="hint" style="margin-top:3px">${esc(a.explanation)}</div>` : ''}${a.sourceTitle ? `<div class="q-source">Source: ${esc(a.sourceTitle)}</div>` : ''}</div>`).join('') +
      `<div style="display:flex;gap:6px;margin-top:10px;flex-wrap:wrap"><button type="button" class="btn small" id="quiz-tutor-after">Review with tutor</button><button type="button" class="btn small ghost" id="quiz-again">Close</button></div>`;
    $('quiz-submit').hidden = true;
    if ($('quiz-tutor-after')) $('quiz-tutor-after').onclick = () => { $('dialog-quiz').close(); askChalk(`I scored ${pctScore}% on “${quiz.title}”. Quiz me on what I missed and explain the weak areas.`, quiz.subjectId); };
    if ($('quiz-again')) $('quiz-again').onclick = () => $('dialog-quiz').close();
    await loadWeek();
  } catch (e) {
    toast(e.message, 'error');
    $('quiz-submit').disabled = false;
  }
}

async function openDeck(id) {
  const deck = await findDeck(id);
  if (!deck) { toast('That deck is no longer there.', 'error'); return; }
  const cards = (deck.cards || []).slice().sort((a, b) => (a.due || '').localeCompare(b.due || ''));
  if (!cards.length) { toast('This deck has no cards yet.', 'error'); return; }
  S.deck = { deck, cards, index: 0, flipped: false };
  $('deck-title').textContent = deck.title;
  $('deck-sub').textContent = `${deck.subjectName || ''} · ${cards.length} cards · ${deck.dueCount || 0} due`;
  renderDeck();
  showDialog('dialog-deck');
}

function renderDeck() {
  const st = S.deck;
  if (!st) return;
  const card = st.cards[st.index];
  const pctDone = st.index / st.cards.length;
  $('deck-body').innerHTML = `<div class="deck-card ${st.flipped ? 'flipped' : ''}" id="deck-card">
    <div class="deck-q">${esc(card.question)}</div>
    <div class="deck-a"><b>${esc(card.answer)}</b>${card.explanation ? `<div class="hint" style="margin-top:6px">${esc(card.explanation)}</div>` : ''}${card.sourceTitle ? `<div class="deck-meta">Source: ${esc(card.sourceTitle)}</div>` : ''}</div>
    <div class="deck-meta">${esc(card.topic || '')} · card ${st.index + 1} of ${st.cards.length} · interval ${card.intervalDays || 0}d</div>
  </div>
  <div class="progress" style="margin-top:10px"><span style="width:${Math.round(pctDone * 100)}%"></span></div>
  ${st.flipped ? `<div class="deck-grade"><button class="btn small ghost" data-grade="again">Again</button><button class="btn small" data-grade="hard">Hard</button><button class="btn small soft" data-grade="good">Good</button><button class="btn small primary" data-grade="easy">Easy</button></div>` : `<div style="display:flex;gap:6px;margin-top:10px;flex-wrap:wrap"><button class="btn primary small" id="deck-flip">Show answer</button><button class="btn small ghost" id="deck-skip">Skip for now</button></div>`}`;
  if ($('deck-flip')) $('deck-flip').onclick = () => { st.flipped = true; renderDeck(); };
  if ($('deck-skip')) $('deck-skip').onclick = () => { st.index++; st.flipped = false; if (st.index >= st.cards.length) { $('deck-body').innerHTML = '<div class="empty-state">Deck review complete. The schedule is updated for the cards you graded.</div>'; } else renderDeck(); };
  $$('#deck-body [data-grade]').forEach((b) => { b.onclick = () => gradeDeckCard(b.dataset.grade); });
}

async function gradeDeckCard(grade) {
  const st = S.deck;
  if (!st) return;
  const card = st.cards[st.index];
  try {
    await api(`/api/reviews/${encodeURIComponent(card.id)}/grade`, { method: 'POST', body: { grade } });
    st.index++;
    st.flipped = false;
    if (st.index >= st.cards.length) {
      $('deck-body').innerHTML = '<div class="empty-state">Deck review complete. Cards you missed come back tomorrow; successful recall lengthens the interval.</div>';
      await loadWeek();
    } else {
      renderDeck();
    }
  } catch (e) { toast(e.message, 'error'); }
}

// ---- chat -----------------------------------------------------------------------------


const TOOL_LABELS = {
  search_memory: ['Searching your memory', 'Found relevant memories'],
  remember: ['Saving this to memory', 'Saved this to memory'],
  update_memory: ['Correcting your memory', 'Updated your memory'],
  forget_memory: ['Archiving that memory', 'Archived that memory'],
  get_student_context: ['Reading your study context', 'Identified your subjects and study setup'],
  add_hypothesis: ['Recording a study hypothesis', 'Recorded a study hypothesis'],
  update_hypothesis: ['Updating a study hypothesis', 'Updated a study hypothesis'],
  complete_goal: ['Recording your goal', 'Marked your goal complete'],
  list_calendar_events: ['Checking your calendar', 'Checked your calendar'],
  create_calendar_event: ['Adding this to your calendar', 'Added this to your calendar'],
  update_calendar_event: ['Updating your calendar', 'Updated your calendar'],
  delete_calendar_event: ['Removing this from your calendar', 'Removed this from your calendar'],
  propose_calendar_change: ['Preparing a calendar change', 'Calendar change ready for approval'],
  create_study_session: ['Planning a study session', 'Planned your study session'],
  list_due_reviews: ['Finding your due review cards', 'Found your due review cards'],
  create_review_item: ['Creating a review card', 'Created a review card'],
  grade_review_item: ['Updating the review schedule', 'Updated the review schedule'],
  log_attempt: ['Recording your answer', 'Recorded your answer'],
  plan_study_week: ['Planning your study week', 'Planned your study week'],
  get_progress: ['Reading your progress', 'Read your progress'],
  search_study_science: ['Searching the study-science library', 'Found a study method'],
  get_study_technique: ['Reading a study technique', 'Read a study technique'],
  celebrate: ['Recording your milestone', 'Recorded your milestone'],
  get_week_overview: ['Checking your upcoming work', 'Retrieved your upcoming assignments'],
  get_study_materials: ['Checking your prepared materials', 'Checked your prepared materials'],
  generate_study_materials: ['Generating flashcards and a practice quiz', 'Generated flashcards and a practice quiz'],
  read_document: ['Reading your document', 'Read your document'],
  share_tutor_context: ['Sharing context with your tutor', 'Shared context with your tutor'],
  prepare_exam_or_workflow: ['Preparing your exam review', 'Prepared your exam review'],
  list_background_jobs: ['Checking your background queue', 'Checked your background queue'],
  queue_background_work: ['Queueing background work', 'Queued background work'],
  cancel_background_job: ['Cancelling background work', 'Cancelled background work'],
  request_material: ['Asking for the missing material', 'Asked for the missing material'],
  get_canvas_assignments: ['Checking Canvas', 'Retrieved your Canvas assignments'],
};

const TOOL_DETAIL_NAMES = new Set([
  'prepare_exam_or_workflow',
  'generate_study_materials',
  'get_study_materials',
  'list_due_reviews',
  'get_canvas_assignments',
]);

function humanizeToolName(name) {
  const text = String(name || 'working').replaceAll('_', ' ').trim();
  return text ? text[0].toUpperCase() + text.slice(1) : 'Working';
}

function toolActivityLabel(name, state, args) {
  const pair = TOOL_LABELS[name] || [humanizeToolName(name), humanizeToolName(name)];
  const a = args && typeof args === 'object' && !Array.isArray(args) ? args : {};
  const argSubject = typeof a.subject === 'string' ? a.subject.trim() : '';
  const subject = argSubject || (typeof a.subject_id === 'string' ? subjectName(a.subject_id) : '') || (S.chat.tutor !== 'general' ? subjectName(S.chat.tutor) : '');
  const topic = typeof a.topic === 'string' && a.topic.trim() ? a.topic.trim() : subject;
  const title = typeof a.title === 'string' ? a.title.trim() : '';
  const running = state === 'running';
  if (name === 'generate_study_materials' && topic) {
    return running ? `Generating ${topic} flashcards and a practice quiz` : `Generated ${topic} flashcards and a practice quiz`;
  }
  if (name === 'prepare_exam_or_workflow') {
    let target = title || (subject ? `${subject} exam` : '');
    if (target && !/\breview\b/i.test(target)) target += ' review';
    if (target) return running ? `Preparing your ${target}` : `Prepared your ${target}`;
  }
  if (name === 'share_tutor_context' && subject) {
    return running ? `Sharing this with your ${subject} tutor` : `Shared this with your ${subject} tutor`;
  }
  return running ? pair[0] : pair[1];
}

function toolActivityDetail(name, state, detail) {
  if (!detail) return '';
  if (state === 'error') return detail;
  if (name === 'prepare_exam_or_workflow' || name === 'generate_study_materials') {
    const m = detail.match(/Prepared\s+(\d+)\s+cards?\s+and\s+(\d+)\s+questions?\./i);
    if (m) return `${m[1]} flashcards · ${m[2]} practice questions`;
  }
  if (name === 'list_due_reviews') {
    const m = detail.match(/^(\d+)\s+due$/i);
    if (m) return `${m[1]} ${m[1] === '1' ? 'card' : 'cards'} due`;
  }
  if (name === 'get_canvas_assignments') {
    const m = detail.match(/^(\d+)\s+due$/i);
    if (m) return `${m[1]} Canvas ${m[1] === '1' ? 'item' : 'items'} due`;
  }
  if (name === 'get_study_materials') {
    const m = detail.match(/(\d+)\s+deck\(s\),\s+(\d+)\s+quiz\(zes\)\./i);
    if (m) return `${m[1]} ${m[1] === '1' ? 'deck' : 'decks'} · ${m[2]} ${m[2] === '1' ? 'quiz' : 'quizzes'}`;
  }
  return TOOL_DETAIL_NAMES.has(name) ? detail : '';
}

function toolOutcomeActivity(name, args, detail) {
  const text = String(detail || '');
  if (name === 'prepare_exam_or_workflow' && /(?:preparation )?needs? material|no usable source/i.test(text)) {
    return { state: 'warning', label: 'Needs your course material to prepare', detail: '' };
  }
  if (name === 'generate_study_materials' && /material needed|no usable source|needs? (?:course )?material/i.test(text)) {
    return { state: 'warning', label: 'Needs your course material to generate questions', detail: '' };
  }
  if (name === 'read_document' && /no extracted text/i.test(text)) {
    return { state: 'warning', label: "Couldn't read that document", detail: text };
  }
  const neutral = text.replace(/\.$/, '');
  if (/^(?:No matching|No reviews due|No materials prepared|Calendar is clear|Nothing to plan)\b/i.test(neutral)) {
    return { state: 'done', label: neutral, detail: '' };
  }
  return { state: 'done', label: toolActivityLabel(name, 'done', args), detail: toolActivityDetail(name, 'done', text) };
}

function createActivityFeed(bubble) {
  const panel = bubble.querySelector('.activity-feed');
  const rows = bubble.querySelector('.activity-feed-rows');
  let active = null; // { el, name, kind, label, args }
  let hasTools = false;
  let contentStarted = false;

  const paint = (el, state, label, detail, name = '') => {
    el.className = 'activity-feed-row ' + state;
    if (name) el.dataset.tool = name;
    const glyph = state === 'running' ? '<span class="activity-feed-spinner"></span>' : icon((state === 'error' || state === 'warning') ? 'alert' : 'check', 12);
    const note = state === 'running' ? 'in progress' : state === 'error' ? 'failed' : state === 'warning' ? 'needs input' : 'done';
    el.innerHTML = `<span class="activity-feed-icon">${glyph}</span><span class="activity-feed-text"><span class="activity-feed-label">${esc(label)}</span>${detail ? `<span class="activity-feed-detail">${esc(detail)}</span>` : ''}</span>`;
    el.title = detail || '';
    el.setAttribute('aria-label', `${label} — ${note}`);
  };

  const start = (label, name, kind, args) => {
    panel.hidden = false;
    if (!active) {
      active = { el: document.createElement('div'), name, kind, label, args };
      rows.appendChild(active.el);
    } else {
      active.name = name;
      active.kind = kind;
      active.label = label;
      active.args = args;
    }
    paint(active.el, 'running', label, '', name);
  };

  const think = () => {
    if (active || contentStarted) return;
    start('Thinking', '', 'thinking', null);
  };

  const finish = (state, name, detail) => {
    if (!active) {
      if (!contentStarted) think();
      return;
    }
    if (active.kind === 'tool' && active.name === name) {
      const outcome = state === 'error'
        ? { state: 'error', label: active.label, detail }
        : toolOutcomeActivity(name, active.args, detail);
      paint(active.el, outcome.state, outcome.label, outcome.detail, name);
      active = null;
      if (!contentStarted) think();
      return;
    }
    if (!contentStarted) think();
  };

  return {
    initial() { think(); },
    toolStart(name, args) {
      hasTools = true;
      start(toolActivityLabel(name, 'running', args), name, 'tool', args);
    },
    toolDone(name, state, detail) { finish(state, name, detail); },
    contentStart() {
      contentStarted = true;
      if (active?.kind === 'thinking') {
        active.el.remove();
        active = null;
        if (!hasTools) panel.hidden = true;
      } else if (active?.kind === 'tool') {
        finish('done', active.name, '');
      }
    },
    end(failed) {
      if (active?.kind === 'tool') {
        paint(active.el, 'error', failed ? 'Stopped before finishing' : 'Interrupted', failed || '', active.name);
        active = null;
      } else if (active?.kind === 'thinking') {
        active.el.remove();
        active = null;
      }
      if (!hasTools) panel.hidden = true;
    },
  };
}

function renderChatHeader() {
  const subj = S.chat.tutor !== 'general' ? subject(S.chat.tutor) : null;
  $('chat-avatar').textContent = subj ? (subj.emoji || '◆') : 'C';
  $('chat-title').textContent = subj ? subj.name : 'Ask Chalk';
  $('chat-sub').textContent = subj
    ? `${subj.due ? plural(subj.due, 'review due', 'reviews due') + ' · ' : ''}Subject tutor, sharing core memory`
    : 'One continuous conversation — your memory follows you across subjects';
  $('chat-actions').innerHTML = `<button class="btn small" id="chat-start-session">${icon('timer', 14)}Study</button>${subj ? `<button class="btn small ghost" id="chat-edit-subject">Edit subject</button>` : ''}`;
  $('chat-start-session').onclick = () => {
    if (activeSession()) navigate('study');
    else openSessionDialog(subj?.id || '', subj ? `Study: ${subj.name}` : '', S.bootstrap?.profile?.sessionMinutes || 25);
  };
  if ($('chat-edit-subject')) $('chat-edit-subject').onclick = () => openSubjectDialog(subj);
  renderChatSessionChip();
}

async function loadThread(force = false) {
  const tutor = S.chat.tutor || 'general';
  if (!force && S.chat.loadedTutor === tutor) { renderChat(); return; }
  try {
    const data = await api(`/api/thread?tutor=${encodeURIComponent(tutor)}&limit=60`);
    S.chat.loadedTutor = tutor;
    S.chat.messages = data.messages || [];
    S.chat.total = data.total || 0;
    S.chat.start = data.start || 0;
    S.chat.hasMore = !!data.hasMore;
    S.chat.summary = data.summary || '';
    renderChat();
  } catch (e) {
    $('chat-messages').innerHTML = `<div class="empty-state">${esc(e.message)}</div>`;
  }
}

function renderChat() {
  const host = $('chat-messages');
  if (!host) return;
  const msgs = S.chat.messages || [];
  if (!msgs.length) {
    const subj = S.chat.tutor !== 'general' ? subject(S.chat.tutor) : null;
    const top = (S.week?.priority || []).find((it) => !subj || it.subjectId === subj.id) || S.week?.priority?.[0];
    const prompts = subj
      ? [top ? `Help me with “${top.title}”` : `Quiz me on what's due in ${subj.name}`, `Explain a ${subj.name} idea I'm stuck on`, `What should I review first?`, `Help me plan for my next ${subj.name} exam`]
      : [top ? `Help me plan “${top.title}”` : 'Quiz me on what is due', 'What should I work on next?', 'Help me plan this week', 'Explain the hardest idea from my last session'];
    host.innerHTML = `<div class="chat-empty">
      <div class="mark">${subj ? esc(subj.emoji || '◆') : 'C'}</div>
      <h2>${subj ? `Let's work on ${esc(subj.name)}.` : 'What are we working on?'}</h2>
      <p>${subj ? 'I have this subject’s context and your shared core memory.' : 'Ask, explain, quiz or plan. I will adapt from your actual work.'}</p>
      <div class="starter-grid">${prompts.map((p) => `<button class="starter" data-starter="${esc(p)}">${esc(p)}</button>`).join('')}</div>
    </div>`;
    host.onclick = (e) => {
      const b = e.target.closest('[data-starter]');
      if (!b) return;
      $('chat-input').value = b.dataset.starter;
      $('chat-input').focus();
      autoGrow($('chat-input'));
    };
    return;
  }
  const earlier = S.chat.hasMore ? `<button class="btn small ghost load-earlier" id="load-earlier">Load earlier messages</button>` : '';
  host.innerHTML = earlier + msgs.map((m) => messageHTML(m)).join('');
  if ($('load-earlier')) $('load-earlier').onclick = loadEarlier;
  scrollChat();
  renderChatSessionChip();
}

function messageHTML(m) {
  if (m.role === 'user') {
    return `<div class="msg-row user"><div class="msg-avatar">${esc(initials(S.bootstrap?.profile?.preferredName || S.bootstrap?.user?.display_name || 'You'))}</div><div class="msg-wrap"><div class="msg-bubble">${renderMarkdown(m.content)}</div><div class="msg-meta">${esc(fmtTs(m.at))}</div></div></div>`;
  }
  const proactive = m.proactive ? '<span class="badge gold" style="margin-right:5px">Chalk started</span>' : '';
  return `<div class="msg-row assistant"><div class="msg-avatar">C</div><div class="msg-wrap"><div class="msg-bubble">${renderMarkdown(m.content)}</div><div class="msg-meta">${proactive}Chalk${m.stopped ? ' · stopped' : ''} · ${esc(fmtTs(m.at))}</div></div></div>`;
}

async function loadEarlier() {
  if (!S.chat.hasMore || S.chat.streaming) return;
  try {
    const log = $('chat-log');
    const before = log.scrollHeight - log.scrollTop;
    const data = await api(`/api/thread?tutor=${encodeURIComponent(S.chat.tutor)}&limit=60&before=${S.chat.start}`);
    S.chat.messages = (data.messages || []).concat(S.chat.messages);
    S.chat.start = data.start || 0;
    S.chat.hasMore = !!data.hasMore;
    renderChat();
    log.scrollTop = log.scrollHeight - before;
  } catch (e) { toast(e.message, 'error'); }
}

function renderChatSessionChip() {
  const el = $('chat-session-chip');
  if (!el) return;
  const show = activeSession();
  if (!show) { el.hidden = true; el.innerHTML = ''; return; }
  el.hidden = false;
  const subjectLabel = show.subjectId ? subjectName(show.subjectId) : 'General';
  el.innerHTML = `<span class="dot ok"></span><span>In session: <strong>${esc(show.title)}</strong> · ${esc(subjectLabel)} · <span class="timer-live" id="chat-session-time">${clock(sessionElapsed(show))}</span></span><button class="btn small ghost" id="chat-finish-session">Finish</button><button class="btn small ghost" id="chat-open-session" style="margin-left:auto">Open session</button>`;
  $('chat-open-session').onclick = () => navigate('study');
  $('chat-finish-session').onclick = () => navigate('study').then(() => openReflection(show.id));
}

function scrollChat(force = false) {
  const log = $('chat-log');
  if (!log) return;
  const near = log.scrollHeight - log.scrollTop - log.clientHeight < 160;
  if (force || near) log.scrollTop = log.scrollHeight;
}

function autoGrow(el) {
  el.style.height = 'auto';
  el.style.height = Math.min(el.scrollHeight, 180) + 'px';
}

function setChatBusy(busy) {
  S.chat.streaming = busy;
  const b = $('chat-send');
  b.classList.toggle('stop', busy);
  b.innerHTML = icon(busy ? 'pause' : 'send');
  b.setAttribute('aria-label', busy ? 'Stop' : 'Send');
  $('chat-note').textContent = busy ? 'Generating… use Stop to interrupt.' : 'Your conversation is saved.';
  $('chat-input').disabled = false;
}

function chatSessionForSend() {
  const active = activeSession();
  if (S.chat.sessionId && active && active.id === S.chat.sessionId) return S.chat.sessionId;
  if (!active) return null;
  if (S.chat.tutor === 'general') return active.subjectId ? null : active.id;
  return active.subjectId === S.chat.tutor ? active.id : null;
}

async function sendChat() {
  if (S.chat.streaming) {
    try { S.chat.controller?.abort(); } catch {}
    return;
  }
  const input = $('chat-input');
  const text = readText(input.value);
  if (!text) return;
  input.value = '';
  autoGrow(input);
  const tutor = S.chat.tutor || 'general';
  if (S.chat.loadedTutor !== tutor) await loadThread(true);

  const host = $('chat-messages');
  host.querySelector('.chat-empty')?.remove();
  const userRow = document.createElement('div');
  userRow.className = 'msg-row user';
  userRow.innerHTML = `<div class="msg-avatar">${esc(initials(S.bootstrap?.profile?.preferredName || S.bootstrap?.user?.display_name || 'You'))}</div><div class="msg-wrap"><div class="msg-bubble">${renderMarkdown(text)}</div><div class="msg-meta">Just now</div></div>`;
  host.appendChild(userRow);

  const assistantRow = document.createElement('div');
  assistantRow.className = 'msg-row assistant streaming';
  assistantRow.innerHTML = `<div class="msg-avatar">C</div><div class="msg-wrap"><div class="msg-bubble"><div class="activity-feed" role="status" aria-live="polite" aria-label="Chalk activity" hidden><div class="activity-feed-rows"></div></div><div class="thinking" hidden><details><summary>Reasoning</summary><div></div></details></div><div class="stream-body"></div></div><div class="msg-meta">Chalk</div></div>`;
  host.appendChild(assistantRow);
  scrollChat(true);

  const bubble = assistantRow.querySelector('.msg-bubble');
  const streamBody = assistantRow.querySelector('.stream-body');
  const thinkingWrap = assistantRow.querySelector('.thinking');
  const thinkingBody = thinkingWrap.querySelector('div div');
  const activity = createActivityFeed(bubble);
  activity.initial();
  let raw = '', thinking = '', failed = null, toolCount = 0;
  S.chat.controller = new AbortController();
  setChatBusy(true);

  try {
    const res = await fetch('/api/chat', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ message: text, tutor, sessionId: chatSessionForSend() }),
      signal: S.chat.controller.signal,
    });
    if (res.status === 401) { showAuth(); throw new Error('Please log in again.'); }
    if (!res.ok) {
      let msg = await res.text();
      try { msg = JSON.parse(msg).error || msg; } catch {}
      throw new Error(msg || `HTTP ${res.status}`);
    }
    const reader = res.body.getReader();
    const decoder = new TextDecoder();
    let buf = '';
    const handle = (line) => {
      line = line.trim();
      if (!line) return;
      let obj;
      try { obj = JSON.parse(line); } catch { return; }
      if (obj.type === 'error') { failed = obj.error || 'The tutor ran into an error.'; return; }
      if (obj.type === 'done') return;
      if (obj.type === 'content') {
        activity.contentStart();
        raw += obj.text || '';
        streamBody.textContent = raw;
        streamBody.style.whiteSpace = 'pre-wrap';
        assistantRow.classList.add('has-content');
        assistantRow.querySelector('.msg-meta').textContent = 'Chalk · writing…';
        scrollChat();
        return;
      }
      if (obj.type === 'thinking') {
        thinking += obj.text || '';
        thinkingWrap.hidden = false;
        thinkingBody.textContent = thinking;
        scrollChat();
        return;
      }
      if (obj.type === 'tool') {
        if (obj.state === 'running') {
          toolCount++;
          activity.toolStart(obj.name, obj.args);
        } else {
          activity.toolDone(obj.name, obj.state === 'error' ? 'error' : 'done', obj.detail || '');
        }
        scrollChat();
        return;
      }
      if (obj.type === 'ui') handleUiEvent(obj.event);
    };
    for (;;) {
      const { value, done } = await reader.read();
      if (done) break;
      buf += decoder.decode(value, { stream: true });
      let nl;
      while ((nl = buf.indexOf('\n')) >= 0) {
        handle(buf.slice(0, nl));
        buf = buf.slice(nl + 1);
      }
    }
    handle(buf);
  } catch (e) {
    if (e.name !== 'AbortError') failed = e.message || String(e);
  } finally {
    S.chat.controller = null;
    activity.end(failed);
    assistantRow.classList.remove('streaming');
    if (raw.trim()) {
      streamBody.innerHTML = renderMarkdown(raw);
      streamBody.style.whiteSpace = '';
      S.chat.messages.push({ role: 'user', content: text, at: Math.floor(Date.now() / 1000) });
      S.chat.messages.push({ role: 'assistant', content: raw, at: Math.floor(Date.now() / 1000), stopped: false });
      S.chat.total += 2;
    } else {
      if (!toolCount) assistantRow.remove();
      else streamBody.insertAdjacentHTML('afterend', '<div class="hint" style="margin-top:6px">The tutor used tools but did not write a final answer.</div>');
      S.chat.loadedTutor = null; // next visit should reload the server's truth
    }
    if (failed) {
      const err = document.createElement('div');
      err.className = 'msg-row assistant';
      err.innerHTML = `<div class="msg-avatar" style="background:var(--danger-soft);color:var(--danger)">!</div><div class="msg-wrap"><div class="msg-bubble" style="border-color:var(--danger)">${esc(failed)}</div></div>`;
      host.appendChild(err);
      toast(failed, 'error', 6500);
    }
    assistantRow.querySelector('.msg-meta').textContent = raw.trim() ? 'Chalk · just now' : '';
    setChatBusy(false);
    scrollChat(true);
    queueTodayRefresh();
  }
}

function handleUiEvent(event) {
  if (!event || !event.type) return;
  if (event.type === 'toast' && event.text) toast(event.text, event.kind === 'error' ? 'error' : 'info', 4200);
  if (event.type === 'celebration') {
    showCelebration(event.title || 'Milestone', event.detail || '', event.confetti !== false);
  }
  if (event.type === 'refresh' && event.target) refreshTarget(event.target);
}

let todayRefreshTimer = null;
function queueTodayRefresh() {
  clearTimeout(todayRefreshTimer);
  todayRefreshTimer = setTimeout(() => { (S.view === 'week' ? loadWeek() : loadToday()).catch(() => {}); }, 220);
}

function refreshTarget(target) {
  if (target === 'today' || target === 'week') queueTodayRefresh();
  if (target === 'calendar' && S.view === 'calendar') loadCalendar(S.cal.year, S.cal.month);
  if (target === 'study' && S.view === 'study') loadStudy();
  if (target === 'files') loadFiles().catch(() => {});
  if (target === 'memory' && S.view === 'memory') loadMemory();
  if (target === 'profile') {
    refreshBootstrap().then(() => { if (S.view === 'memory') loadMemory(); }).catch(() => {});
  }
  queueTodayRefresh();
}

// ---- markdown -------------------------------------------------------------------------

function inlineMD(text) {
  let x = esc(text);
  x = x.replace(/`([^`]+)`/g, '<code>$1</code>');
  x = x.replace(/\*\*([^*]+)\*\*/g, '<strong>$1</strong>');
  x = x.replace(/(^|[\s(])\*([^*]+)\*(?=[\s.,;:!?)]|$)/g, '$1<em>$2</em>');
  x = x.replace(/(https?:\/\/[^\s<]+)/g, '<a href="$1" target="_blank" rel="noopener noreferrer">$1</a>');
  return x;
}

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
    const h = trimmed.match(/^(#{1,4})\s+(.*)$/);
    if (h) { flush(); closeList(); const n = h[1].length; out.push(`<h${n + 1}>${inlineMD(h[2])}</h${n + 1}>`); continue; }
    if (/^[-*]\s+/.test(trimmed)) {
      flush();
      if (list !== 'ul') { closeList(); out.push('<ul>'); list = 'ul'; }
      out.push(`<li>${inlineMD(trimmed.replace(/^[-*]\s+/, ''))}</li>`);
      continue;
    }
    if (/^\d+\.\s+/.test(trimmed)) {
      flush();
      if (list !== 'ol') { closeList(); out.push('<ol>'); list = 'ol'; }
      out.push(`<li>${inlineMD(trimmed.replace(/^\d+\.\s+/, ''))}</li>`);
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

// ---- calendar -------------------------------------------------------------------------

function startOfWeek(date, weekStart = 0) {
  const d = new Date(date);
  d.setHours(12, 0, 0, 0);
  const diff = (d.getDay() - weekStart + 7) % 7;
  d.setDate(d.getDate() - diff);
  return d;
}

function monthLabel(year, month) {
  return new Date(year, month, 1).toLocaleDateString(undefined, { month: 'long', year: 'numeric' });
}

function calendarError(e) { toast(e.message, 'error'); }

async function loadCalendar(year, month) {
  S.cal.year = year;
  S.cal.month = month;
  $('cal-label').textContent = monthLabel(year, month);
  const weekStart = Number(S.settings.weekStart || 0);
  const first = new Date(year, month, 1, 12);
  const start = startOfWeek(first, weekStart);
  const end = addDays(start, 41);
  S.cal.loading = true;
  try {
    const data = await api(`/api/calendar?from=${isoDate(start)}&to=${isoDate(end)}`);
    S.cal.data = data;
    renderCalendar();
  } catch (e) {
    calendarError(e);
    S.cal.data = { events: [], sessions: [], proposals: [] };
    renderCalendar();
  } finally { S.cal.loading = false; }
}

function renderCalendar() {
  const weekStart = Number(S.settings.weekStart || 0);
  const names = ['Sun', 'Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat'];
  $('cal-weekdays').innerHTML = names.slice(weekStart).concat(names.slice(0, weekStart)).map((n) => `<div>${n}</div>`).join('');
  const first = new Date(S.cal.year, S.cal.month, 1, 12);
  const start = startOfWeek(first, weekStart);
  const data = S.cal.data || { events: [], sessions: [], proposals: [] };
  const byDay = new Map();
  const add = (date, item) => {
    if (!byDay.has(date)) byDay.set(date, []);
    byDay.get(date).push(item);
  };
  for (const e of data.events || []) add(e.date, { ...e, itemType: 'event' });
  for (const s of data.sessions || []) {
    if (!s.scheduledDate) continue;
    add(s.scheduledDate, { ...s, itemType: 'session', title: s.title, kind: 'study', source: 'session', confirmed: s.createdBy !== 'ai', completed: s.status === 'completed', startTime: s.scheduledTime });
  }
  const colorFor = (it) => it.itemType === 'session' ? 'var(--accent)' : itemColor({ ...it, type: 'event' });
  const grid = $('cal-grid');
  const today = todayISO();
  let html = '';
  for (let i = 0; i < 42; i++) {
    const d = addDays(start, i);
    const date = isoDate(d);
    const outside = d.getMonth() !== S.cal.month;
    const items = (byDay.get(date) || []).sort((a, b) => (a.startTime || '00:00').localeCompare(b.startTime || '00:00'));
    const visible = items.slice(0, 3);
    const more = items.length - visible.length;
    html += `<div class="cal-cell${outside ? ' outside' : ''}${date === today ? ' today' : ''}" data-cal-date="${date}">
      <div class="cal-daynum">${d.getDate()}</div>
      <div class="cal-items">
        ${visible.map((it) => {
          const attrs = it.itemType === 'session'
            ? `data-cal-session="${esc(it.id)}"`
            : `data-cal-event="${esc(it.id)}" data-cal-event-date="${esc(date)}"`;
          return `<button class="cal-item ${it.itemType === 'session' ? 'session' : ''} ${it.confirmed === false ? 'unconfirmed' : ''} ${it.completed ? 'completed' : ''}" style="--item-color:${colorFor(it)}" ${attrs} title="${esc(it.title)}">
            ${it.itemType === 'session' ? '<span class="source-dot session"></span>' : `<span class="source-dot ${esc(it.source || 'user')}"></span>`}${it.startTime ? `<span class="t">${esc(fmtTime(it.startTime))}</span>` : ''}${it.recurrence && it.recurrence !== 'none' ? '↻ ' : ''}${esc(it.title)}
          </button>`;
        }).join('')}
        ${more > 0 ? `<button class="cal-more" data-cal-more="${date}">+${more} more</button>` : ''}
      </div>
    </div>`;
  }
  grid.innerHTML = html;
  grid.onclick = (e) => {
    const item = e.target.closest('[data-cal-event]');
    if (item) { openCalendarEvent(item.dataset.calEvent, item.dataset.calEventDate); return; }
    const ses = e.target.closest('[data-cal-session]');
    if (ses) { openSessionById(ses.dataset.calSession); return; }
    const more = e.target.closest('[data-cal-more]');
    if (more) { openDayDialog(more.dataset.calMore); return; }
    const cell = e.target.closest('[data-cal-date]');
    if (cell) openEventDialog(null, cell.dataset.calDate);
  };
  renderCalendarProposals();
  renderCanvasNote();
  paintIcons(document);
}

function renderCalendarProposals() {
  const proposals = (S.cal.data?.proposals || []).filter((p) => p.status === 'pending');
  $('cal-proposal-count').textContent = proposals.length ? `${proposals.length} pending` : '';
  $('cal-proposals').innerHTML = proposals.length ? proposals.map((p) => `<div class="proposal">
    <div class="p-title">${esc(p.summary)}</div><div class="p-reason">${esc(p.reason)}</div>
    <div class="p-actions"><button class="btn small soft" data-approve="${esc(p.id)}">Approve</button><button class="btn small ghost" data-decline="${esc(p.id)}">Decline</button></div>
  </div>`).join('') : `<div class="empty-state" style="padding:20px 14px">No proposals. Chalk only changes the calendar with permission, and anything significant waits here.</div>`;
  $('cal-proposals').onclick = (e) => {
    const a = e.target.closest('[data-approve]');
    const d = e.target.closest('[data-decline]');
    if (a) approveProposal(a.dataset.approve);
    else if (d) declineProposal(d.dataset.decline);
  };
}

function renderCanvasNote() {
  const connected = !!S.bootstrap?.canvas?.connected;
  $('cal-canvas-note').innerHTML = connected
    ? `<div style="font-size:12.5px;color:var(--muted)">Connected${S.bootstrap.canvas.base_url ? ` to <span class="mono" style="font-size:11px">${esc(S.bootstrap.canvas.base_url)}</span>` : ''}. Sync imports due work with inferred dates; confirm dates you trust.</div><button class="btn small" id="cal-sync-note" style="margin-top:9px">Sync ${esc(monthLabel(S.cal.year, S.cal.month))}</button>`
    : `<div style="font-size:12.5px;color:var(--muted)">Connect Canvas to import assignments. Dates are marked inferred until you confirm them.</div><button class="btn small" id="cal-connect" style="margin-top:9px">Connect Canvas</button>`;
  if ($('cal-connect')) $('cal-connect').onclick = openCanvasDialog;
  if ($('cal-sync-note')) $('cal-sync-note').onclick = syncCanvas;
}

function openCalendarEvent(id, date) {
  openEventById(id, date);
}

async function openEventById(id, date) {
  try {
    if (!id) return;
    const data = await api(`/api/calendar?from=${encodeURIComponent(date)}&to=${encodeURIComponent(date)}`);
    const e = (data.events || []).find((x) => x.id === id);
    if (e) openEventDialog(e);
    else toast('That event is no longer there.', 'error');
  } catch (e) { toast(e.message, 'error'); }
}

function openDayDialog(date) {
  const data = S.cal.data || { events: [], sessions: [] };
  const events = (data.events || []).filter((e) => e.date === date);
  const sessions = (data.sessions || []).filter((s) => s.scheduledDate === date);
  const all = [
    ...events.map((e) => ({ ...e, itemType: 'event' })),
    ...sessions.map((s) => ({ ...s, itemType: 'session', kind: 'study', title: s.title, startTime: s.scheduledTime, source: 'session', confirmed: s.createdBy !== 'ai' })),
  ].sort((a, b) => (a.startTime || '').localeCompare(b.startTime || ''));
  $('day-title').textContent = fmtDateLong(date);
  $('day-body').innerHTML = all.length ? `<div class="list">${all.map((it) => `<button class="list-row" data-day-type="${it.itemType}" data-day-id="${esc(it.id)}" data-day-date="${esc(date)}">
    <div class="when"><strong>${esc(it.startTime ? fmtTime(it.startTime) : 'All day')}</strong>${esc(it.kind)}</div>
    <div class="main"><div class="title">${esc(it.title)}</div><div class="sub">${esc(it.subjectName || subjectName(it.subjectId) || 'No subject')} · ${esc(it.source || '')}</div></div>
  </button>`).join('')}</div>` : '<div class="empty-state">Nothing on this day.</div>';
  $('day-body').onclick = (e) => {
    const b = e.target.closest('[data-day-type]');
    if (!b) return;
    $('dialog-day').close();
    if (b.dataset.dayType === 'session') openSessionById(b.dataset.dayId);
    else openEventById(b.dataset.dayId, b.dataset.dayDate);
  };
  showDialog('dialog-day');
}

function subjectOptions(selected, includeEmpty = true) {
  const opts = includeEmpty ? ['<option value="">No subject</option>'] : [];
  for (const s of S.subjects || []) opts.push(`<option value="${esc(s.id)}" ${s.id === selected ? 'selected' : ''}>${esc(s.name)}</option>`);
  return opts.join('');
}

function openEventDialog(event, date) {
  $('ev-id').value = event?.id || '';
  $('event-dlg-title').textContent = event ? 'Edit event' : 'New event';
  $('ev-title').value = event?.title || '';
  $('ev-date').value = event?.date || date || todayISO();
  $('ev-start').value = event?.startTime || '';
  $('ev-end').value = event?.endTime || '';
  $('ev-kind').value = event?.kind || 'assignment';
  $('ev-subject').innerHTML = subjectOptions(event?.subjectId || '');
  $('ev-notes').value = event?.notes || '';
  $('ev-recurrence').value = event?.recurrence || 'none';
  $('ev-until').value = event?.recurrenceUntil || '';
  $('ev-reminder').value = event?.reminderMinutes == null ? '' : String(event.reminderMinutes);
  $('ev-confirmed').checked = event ? !!event.confirmed : true;
  $('ev-completed').checked = event ? !!event.completed : false;
  $('ev-delete').hidden = !event;
  $('ev-conflict').innerHTML = '';
  const source = event?.source || 'user';
  const srcText = source === 'canvas' ? 'From Canvas · read-only source, date may be inferred' : source === 'ai' ? 'Suggested by Chalk · edit or confirm the details' : 'Added by you';
  $('event-source').textContent = event
    ? `${srcText}${event.recurrence && event.recurrence !== 'none' ? ' · repeating series (changes apply to all occurrences)' : ''}`
    : 'Choose a real date. You can confirm inferred dates later.';
  showDialog('dialog-event');
}

function eventPayload() {
  return {
    title: readText($('ev-title').value),
    date: $('ev-date').value,
    startTime: $('ev-start').value || '',
    endTime: $('ev-end').value || '',
    kind: $('ev-kind').value,
    subjectId: $('ev-subject').value || '',
    notes: readText($('ev-notes').value),
    recurrence: $('ev-recurrence').value,
    recurrenceUntil: $('ev-until').value || '',
    reminderMinutes: $('ev-reminder').value === '' ? null : Number($('ev-reminder').value),
    confirmed: $('ev-confirmed').checked,
    completed: $('ev-completed').checked,
    force: false,
  };
}

async function saveEvent(payload, force = false) {
  const id = $('ev-id').value;
  const body = { ...payload, force };
  try {
    if (id) await api(`/api/calendar/${encodeURIComponent(id)}`, { method: 'PATCH', body });
    else await api('/api/calendar', { method: 'POST', body });
    $('dialog-event').close();
    toast(id ? 'Event updated.' : 'Event added.', 'success');
    await loadCalendar(S.cal.year, S.cal.month);
    await loadToday();
  } catch (e) {
    if (e.status === 409 && e.data?.conflicts) {
      const list = e.data.conflicts.map((c) => `<li>${esc(c.title)} · ${esc(c.date)} ${esc(c.startTime ? fmtTime(c.startTime) : '')}</li>`).join('');
      $('ev-conflict').innerHTML = `<div class="error-box">${esc(e.data.error || 'Conflicts detected.')}<ul class="conflict-list">${list}</ul><button type="button" class="btn small danger" id="ev-force" style="margin-top:8px">Save anyway</button></div>`;
      $('ev-force').onclick = () => saveEvent(payload, true);
    } else {
      toast(e.message, 'error', 5500);
    }
  }
}

async function deleteEvent() {
  const id = $('ev-id').value;
  if (!id) return;
  if (!confirm('Delete this event?')) return;
  try {
    await api(`/api/calendar/${encodeURIComponent(id)}`, { method: 'DELETE' });
    $('dialog-event').close();
    toast('Event deleted.');
    await loadCalendar(S.cal.year, S.cal.month);
    await loadToday();
  } catch (e) { toast(e.message, 'error'); }
}

async function approveProposal(id, force = false) {
  try {
    await api(`/api/calendar/proposals/${encodeURIComponent(id)}/approve`, { method: 'POST', body: { force } });
    toast('Calendar updated.', 'success');
    await loadCalendar(S.cal.year, S.cal.month);
    await loadToday();
  } catch (e) {
    if (e.status === 409 && !force) {
      if (confirm(`${e.message}\n\nApprove it anyway?`)) return approveProposal(id, true);
    } else toast(e.message, 'error', 5500);
  }
}

async function declineProposal(id) {
  try {
    await api(`/api/calendar/proposals/${encodeURIComponent(id)}/decline`, { method: 'POST', body: {} });
    toast('Proposal declined.');
    await loadCalendar(S.cal.year, S.cal.month);
    await loadToday();
  } catch (e) { toast(e.message, 'error'); }
}

async function syncCanvas() {
  if (!S.bootstrap?.canvas?.connected) { openCanvasDialog(); return; }
  const month = `${S.cal.year}-${String(S.cal.month + 1).padStart(2, '0')}`;
  try {
    const r = await api(`/api/calendar/sync-canvas?month=${encodeURIComponent(month)}`, { method: 'POST', body: {} });
    toast(`Canvas sync: ${r.imported} imported, ${r.updated} updated. Dates are inferred until confirmed.`, 'success', 6500);
    await loadCalendar(S.cal.year, S.cal.month);
    await loadToday();
  } catch (e) { toast(e.message, 'error', 6500); }
}

// ---- study ----------------------------------------------------------------------------

async function loadStudy() {
  try {
    const data = await api('/api/sessions');
    S.study.data = data;
    S.study.active = (data.sessions || []).find((s) => s.status === 'active' || s.status === 'paused') || null;
    const dueBySubject = new Map();
    for (const w of data.reviews || []) {
      if (w.isDue) dueBySubject.set(w.review.subjectId, (dueBySubject.get(w.review.subjectId) || 0) + 1);
    }
    for (const s of S.subjects) s.due = dueBySubject.get(s.id) || 0;
    renderSubjectNav();
    renderStudy();
    renderChatSessionChip();
  } catch (e) {
    if (S.view === 'study') toast(e.message, 'error');
  }
}

function renderStudy() {
  const d = S.study.data;
  if (!d) return;
  const stats = d.reviewStats || {};
  $('study-stats').innerHTML = [
    `<span class="chip"><strong>${stats.due || 0}</strong> due cards</span>`,
    `<span class="chip"><strong>${stats.total || 0}</strong> tracked</span>`,
    `<span class="chip"><strong>${stats.mastered || 0}</strong> mastered</span>`,
    `<span class="chip"><strong>${stats.retention ? Math.round(stats.retention * 100) + '%' : '—'}</strong> retention estimate</span>`,
  ].join('');
  renderRunner();
  renderSessionList();
  renderReviewQueue();
  paintIcons(document);
}

function renderRunner() {
  const s = S.study.active;
  const host = $('runner');
  if (!s) {
    const sug = S.study.data?.suggestion;
    if (!sug) {
      host.innerHTML = `<section class="card" style="margin-bottom:16px"><div class="card-body" style="display:flex;gap:14px;align-items:center;flex-wrap:wrap"><div style="flex:1;min-width:220px"><h3>Start with one retrieval session</h3><p class="hint" style="margin-top:3px">There is no active session. Chalk will build the plan from due cards, weak areas and real exam dates.</p></div><button class="btn primary" id="runner-empty-start">${icon('play', 14)}Start a session</button></div></section>`;
      $('runner-empty-start').onclick = () => openSessionDialog();
      return;
    }
    host.innerHTML = `<section class="card suggestion" style="margin-bottom:16px"><div class="card-body">
      <div class="eyebrow">Suggested session</div>
      <h3>${esc(sug.title)}</h3>
      <div class="reason">${esc(sug.reason)} · ${plural(sug.minutes, 'minute', 'minutes')}</div>
      <div class="actions"><button class="btn primary small" id="runner-sug-start">Start now</button><button class="btn small" id="runner-sug-tutor">Ask the tutor</button></div>
    </div></section>`;
    $('runner-sug-start').onclick = () => startStudy(sug.subjectId, sug.title, sug.minutes);
    $('runner-sug-tutor').onclick = () => openTutor(sug.subjectId);
    return;
  }
  const elapsed = sessionElapsed(s);
  const active = s.status === 'active';
  const progress = clamp((elapsed / Math.max(1, s.plannedMinutes * 60)) * 100, 0, 100);
  const subj = subject(s.subjectId);
  const plan = (s.plan || []).map((step) => `<div class="plan-step ${step.done ? 'done' : ''}">
    <input class="step-check" type="checkbox" data-step="${esc(step.id)}" ${step.done ? 'checked' : ''} aria-label="Mark step done">
    <div style="min-width:0"><div class="step-title">${esc(step.title)} <span class="step-kind">${esc(step.kind)}</span>${step.technique ? `<button class="chip" data-technique-link="${esc(step.technique)}" style="cursor:pointer">${esc(step.technique.replaceAll('-', ' '))}</button>` : ''}</div><div class="step-desc">${esc(step.description)}</div><div class="hint" style="margin-top:3px">${plural(step.minutes, 'minute', 'minutes')}</div></div>
  </div>`).join('');
  const dueCards = reviewItemsForSession(s).slice(0, 2);
  host.innerHTML = `<section class="runner">
    <div class="runner-head">
      <div class="runner-title"><div class="eyebrow">${active ? 'Session in progress' : 'Session paused'}</div><h2>${esc(s.title)}</h2><div class="meta">${esc(subj?.name || 'General')} · ${plural(s.questionsAsked ?? s.questionsAnswered ?? 0, 'question', 'questions')} logged · ${plural(s.questionsCorrect || 0, 'correct', 'correct')}</div></div>
      <div class="runner-clock"><div class="time timer-live" id="runner-timer">${clock(elapsed)}</div><div class="status">${active ? 'Running' : 'Paused'} · ${s.plannedMinutes} min planned</div></div>
      <div class="runner-actions">
        <button class="btn small" id="runner-toggle">${icon(active ? 'pause' : 'play', 14)}${active ? 'Pause' : 'Resume'}</button>
        <button class="btn primary small" id="runner-finish">Finish</button>
        <button class="btn small ghost" id="runner-cancel">Cancel</button>
      </div>
    </div>
    <div class="runner-body">
      <div>
        <div class="mini-panel">
          <h4>Plan · ${Math.round(progress)}% of planned time</h4>
          <div class="progress" style="margin-bottom:9px"><span style="width:${progress}%"></span></div>
          ${plan || '<div class="hint">No plan steps were generated. Start with a retrieval question from the tutor.</div>'}
        </div>
        <div class="mini-panel" style="margin-top:12px">
          <h4>Log a question</h4>
          <form id="attempt-form" class="stack" style="gap:7px">
            <input id="attempt-topic" type="text" placeholder="Topic" maxlength="120">
            <input id="attempt-question" type="text" placeholder="Question or prompt" maxlength="500">
            <div style="display:flex;gap:6px;align-items:center;flex-wrap:wrap"><select id="attempt-correct" style="flex:1;min-width:120px"><option value="true">Correct</option><option value="false">Incorrect</option></select><input id="attempt-confidence" type="number" min="0" max="100" value="60" style="width:90px" title="Confidence %"><button class="btn soft small" type="submit">Log</button></div>
          </form>
          <div class="hint" style="margin-top:6px">Or <button class="btn small ghost" id="runner-quiz-tutor" style="padding:2px 6px">quiz with the tutor</button> — answers there are logged automatically.</div>
        </div>
      </div>
      <div class="runner-side">
        <div class="mini-panel">
          <h4>Due retrieval</h4>
          ${dueCards.length ? dueCards.map((w) => reviewCardHTML(w, { sessionId: s.id, compact: true })).join('') : '<div class="hint">No cards due in this subject. Use the tutor to generate a retrieval question instead.</div>'}
        </div>
        <div class="mini-panel">
          <h4>Session notes</h4>
          <div class="hint">Reflection is recorded when you finish. It updates subject memory and the next plan.</div>
          <div style="display:flex;gap:6px;margin-top:8px;flex-wrap:wrap"><span class="badge">${s.confidenceBefore != null ? 'Before: ' + Math.round(s.confidenceBefore * 100) + '%' : 'Confidence not set'}</span><span class="badge">${s.status}</span></div>
        </div>
      </div>
    </div>
  </section>`;
  $('runner-toggle').onclick = toggleSession;
  $('runner-finish').onclick = () => openReflection(s.id);
  $('runner-cancel').onclick = cancelSession;
  $('runner-quiz-tutor').onclick = () => openTutor(s.subjectId || 'general', s.id);
  $$('#runner [data-step]').forEach((cb) => { cb.onchange = () => toggleStep(s.id, cb.dataset.step, cb.checked); });
  $$('#runner [data-technique-link]').forEach((b) => { b.onclick = () => openTechnique(b.dataset.techniqueLink); });
  $('attempt-form').onsubmit = async (e) => {
    e.preventDefault();
    try {
      await api(`/api/sessions/${s.id}/attempts`, { method: 'POST', body: {
        topic: readText($('attempt-topic').value), question: readText($('attempt-question').value),
        correct: $('attempt-correct').value === 'true', confidence: Number($('attempt-confidence').value) / 100,
      } });
      $('attempt-topic').value = ''; $('attempt-question').value = '';
      toast('Answer logged.', 'success');
      await loadStudy(); await loadToday();
    } catch (err) { toast(err.message, 'error'); }
  };
  attachReviewActions(host, s.id);
  paintIcons(host);
}

function reviewItemsForSession(s) {
  const reviews = S.study.data?.reviews || [];
  return reviews.filter((w) => w.isDue && (!s.subjectId || w.review.subjectId === s.subjectId));
}

async function toggleSession() {
  const s = S.study.active;
  if (!s) return;
  try {
    const path = s.status === 'active' ? 'pause' : 'resume';
    await api(`/api/sessions/${s.id}/${path}`, { method: 'POST', body: {} });
    await loadStudy(); await loadToday();
  } catch (e) { toast(e.message, 'error'); }
}

async function cancelSession() {
  const s = S.study.active;
  if (!s) return;
  if (!confirm('Cancel this session? The time and attempts already logged will be kept, but it will not count as a completed session.')) return;
  try {
    await api(`/api/sessions/${s.id}`, { method: 'DELETE' });
    toast('Session cancelled.');
    await loadStudy(); await loadToday();
  } catch (e) { toast(e.message, 'error'); }
}

async function toggleStep(sessionId, stepId, done) {
  try { await api(`/api/sessions/${sessionId}/steps`, { method: 'POST', body: { stepId, done } }); await loadStudy(); }
  catch (e) { toast(e.message, 'error'); }
}

function sessionStatusBadge(s) {
  if (s.status === 'completed') return '<span class="badge ok">completed</span>';
  if (s.status === 'active') return '<span class="badge accent">active</span>';
  if (s.status === 'paused') return '<span class="badge gold">paused</span>';
  if (s.status === 'cancelled') return '<span class="badge">cancelled</span>';
  if (s.status === 'suggested') return '<span class="badge purple">suggested</span>';
  if (s.status === 'missed') return '<span class="badge danger">missed</span>';
  return '<span class="badge blue">scheduled</span>';
}

function renderSessionList() {
  const sessions = (S.study.data?.sessions || []).filter((s) => s.status !== 'active' && s.status !== 'paused');
  const scheduled = sessions.filter((s) => s.status === 'scheduled' || s.status === 'suggested').sort((a, b) => (a.scheduledDate || '').localeCompare(b.scheduledDate || ''));
  const completed = sessions.filter((s) => s.status === 'completed').sort((a, b) => (b.completedAt || 0) - (a.completedAt || 0));
  const missed = sessions.filter((s) => s.status === 'missed').sort((a, b) => (b.scheduledDate || '').localeCompare(a.scheduledDate || ''));
  const cancelled = sessions.filter((s) => s.status === 'cancelled').slice(0, 2);
  const list = [...scheduled, ...missed, ...completed.slice(0, 20), ...cancelled];
  $('session-count').textContent = `${scheduled.length} scheduled · ${completed.length} completed${missed.length ? ' · ' + missed.length + ' missed' : ''}`;
  const host = $('session-list');
  if (!list.length) {
    host.innerHTML = '<div class="empty-state"><div class="big">' + icon('timer', 26) + '</div>No sessions yet. A 15-minute retrieval session is a real start.</div>';
    return;
  }
  host.innerHTML = list.map((s) => {
    const subj = subject(s.subjectId);
    const elapsed = s.status === 'completed' ? s.accumulatedSecs : 0;
    const accuracy = s.questionsAnswered ? Math.round((s.questionsCorrect / s.questionsAnswered) * 100) : null;
    const reflection = s.reflection ? `<details style="margin-top:5px"><summary class="hint" style="cursor:pointer">Reflection</summary><div class="reflection-box">${s.reflection.wentWell ? '<b>Went well:</b> ' + esc(s.reflection.wentWell) : ''}${s.reflection.wasHard ? '<br><b>Hard:</b> ' + esc(s.reflection.wasHard) : ''}${s.reflection.strategyUsed ? '<br><b>Strategy:</b> ' + esc(s.reflection.strategyUsed) : ''}${s.reflection.confidenceAfter != null ? '<br><b>Confidence after:</b> ' + Math.round(s.reflection.confidenceAfter * 100) + '%' : ''}</div></details>` : '';
    return `<div class="session-row" data-session-row="${esc(s.id)}">
      <div class="s-main"><div class="s-title">${esc(s.title)}</div><div class="s-sub">${esc(subj?.name || 'General')} · ${esc(s.scheduledDate ? fmtDate(s.scheduledDate) : '')}${s.scheduledTime ? ' ' + fmtTime(s.scheduledTime) : ''} · ${s.plannedMinutes} min planned</div>
        ${s.status === 'completed' ? `<div class="s-sub">${minutesLabel(elapsed)} studied · ${s.questionsAnswered} logged · ${accuracy == null ? 'accuracy not logged' : accuracy + '% correct'}${s.confidenceAfter != null ? ' · confidence ' + Math.round(s.confidenceAfter * 100) + '%' : ''}${(s.coveredTopics || []).length ? ' · topics: ' + esc(s.coveredTopics.join(', ')) : ''}</div>${reflection}` : ''}
      </div>
      <div class="s-actions">${sessionStatusBadge(s)}${(s.status === 'scheduled' || s.status === 'suggested') ? `<button class="btn small soft" data-session-start="${esc(s.id)}">Start</button>` : ''}${(s.status === 'scheduled' || s.status === 'suggested') ? `<button class="btn small ghost" data-session-cancel="${esc(s.id)}">Cancel</button>` : ''}</div>
    </div>`;
  }).join('');
  host.onclick = (e) => {
    const st = e.target.closest('[data-session-start]');
    const ca = e.target.closest('[data-session-cancel]');
    if (st) startScheduled(st.dataset.sessionStart);
    if (ca) cancelScheduled(ca.dataset.sessionCancel);
  };
  paintIcons(host);
}

async function startScheduled(id) {
  try {
    await api(`/api/sessions/${encodeURIComponent(id)}/start`, { method: 'POST', body: {} });
    toast('Session started.', 'success');
    await loadStudy(); await loadToday();
    $('runner')?.scrollIntoView({ behavior: 'smooth', block: 'start' });
  } catch (e) { toast(e.message, 'error'); }
}

async function cancelScheduled(id) {
  if (!confirm('Cancel this scheduled session?')) return;
  try { await api(`/api/sessions/${encodeURIComponent(id)}`, { method: 'DELETE' }); await loadStudy(); await loadToday(); toast('Session cancelled.'); }
  catch (e) { toast(e.message, 'error'); }
}

function reviewDueLabel(w) {
  if (w.overdueDays > 0) return `overdue ${w.overdueDays}d`;
  if (w.isDue) return 'due now';
  return 'due ' + fmtDate(w.review.due);
}

function reviewCardHTML(w, opts = {}) {
  const r = w.review;
  const id = esc(r.id);
  return `<div class="review-card" data-review-card="${id}" style="${opts.compact ? 'margin-top:8px' : 'margin-bottom:10px'}">
    <div style="display:flex;gap:8px;align-items:flex-start"><div class="q" style="flex:1">${esc(r.question)}</div><span class="badge ${w.isDue ? 'accent' : 'outline'}">${esc(reviewDueLabel(w))}</span></div>
    <div class="hint" style="margin-top:3px">${esc(w.subjectName || '')} · ${esc(r.topic)}</div>
    <button class="btn small ghost" data-reveal="${id}" style="padding-left:0;margin-top:5px">Reveal answer</button>
    <div class="a" data-answer="${id}" hidden>${esc(r.answer)}</div>
    <div class="grade-row" data-grades="${id}" hidden>
      <button class="btn small danger" data-grade="again" data-review="${id}">Again</button>
      <button class="btn small" data-grade="hard" data-review="${id}">Hard</button>
      <button class="btn small soft" data-grade="good" data-review="${id}">Good</button>
      <button class="btn small soft" data-grade="easy" data-review="${id}">Easy</button>
    </div>
    ${opts.manage ? `<div style="display:flex;gap:4px;margin-top:6px"><button class="btn small ghost" data-review-edit="${id}">Edit</button><button class="btn small ghost" data-review-delete="${id}">Delete</button></div>` : ''}
  </div>`;
}

function attachReviewActions(root, sessionId) {
  root.querySelectorAll('[data-reveal]').forEach((b) => {
    b.onclick = () => {
      const ans = root.querySelector(`[data-answer="${CSS.escape(b.dataset.reveal)}"]`);
      const grades = root.querySelector(`[data-grades="${CSS.escape(b.dataset.reveal)}"]`);
      if (ans) ans.hidden = !ans.hidden;
      if (grades) grades.hidden = ans?.hidden ?? true;
      b.textContent = ans && !ans.hidden ? 'Hide answer' : 'Reveal answer';
    };
  });
  root.querySelectorAll('[data-grade]').forEach((b) => {
    b.onclick = () => gradeReview(b.dataset.review, b.dataset.grade, sessionId || null);
  });
  root.querySelectorAll('[data-review-edit]').forEach((b) => {
    b.onclick = () => {
      const w = (S.study.data?.reviews || []).find((x) => x.review.id === b.dataset.reviewEdit);
      if (w) openReviewDialog(w);
    };
  });
  root.querySelectorAll('[data-review-delete]').forEach((b) => {
    b.onclick = async () => {
      if (!confirm('Delete this review card? Its history will be removed.')) return;
      try { await api(`/api/reviews/${encodeURIComponent(b.dataset.reviewDelete)}`, { method: 'DELETE' }); toast('Card deleted.'); await loadStudy(); await loadToday(); }
      catch (e) { toast(e.message, 'error'); }
    };
  });
}

async function gradeReview(id, grade, sessionId) {
  try {
    await api(`/api/reviews/${encodeURIComponent(id)}/grade`, { method: 'POST', body: { grade, sessionId } });
    const messages = { again: 'Scheduled for tomorrow. The miss is useful data.', hard: 'Scheduled sooner. Keep it active.', good: 'Next review scheduled. Spacing is working.', easy: 'Pushed further out. Don’t lose it entirely.' };
    toast(messages[grade] || 'Review scheduled.', 'success');
    await loadStudy(); await loadToday(); await refreshBootstrap();
  } catch (e) { toast(e.message, 'error'); }
}

function renderReviewQueue() {
  const reviews = S.study.data?.reviews || [];
  const due = reviews.filter((w) => w.isDue);
  const shown = (S.study.reviewFilter === 'due' ? due : reviews).sort((a, b) => a.review.due.localeCompare(b.review.due));
  $$('#review-tabs button').forEach((b) => b.classList.toggle('active', b.dataset.reviewTab === S.study.reviewFilter));
  const host = $('review-queue');
  const header = `<div style="display:flex;align-items:center;gap:8px;padding:10px 14px 4px"><span class="hint" style="flex:1">${due.length} due · ${reviews.length} tracked</span><button class="btn small" id="review-add-inline">Add card</button></div>`;
  host.innerHTML = header + (shown.length ? `<div style="padding:6px 14px 14px">${shown.slice(0, 30).map((w) => reviewCardHTML(w, { manage: true })).join('')}</div>` : '<div class="empty-state">Nothing here. Add a card from something you actually want to remember.</div>');
  $('review-add-inline').onclick = () => openReviewDialog();
  attachReviewActions(host, null);
  paintIcons(host);
}

function openReviewDialog(wrapper) {
  const r = wrapper?.review || null;
  $('review-dlg-title').textContent = r ? 'Edit review card' : 'Add review card';
  $('rev-id').value = r?.id || '';
  $('rev-subject').innerHTML = subjectOptions(r?.subjectId || S.study.active?.subjectId || S.subjects[0]?.id || '', false);
  $('rev-topic').value = r?.topic || '';
  $('rev-question').value = r?.question || '';
  $('rev-answer').value = r?.answer || '';
  $('rev-due').value = r?.due || todayISO();
  $('rev-subject').disabled = !!r;
  $('rev-delete').hidden = !r;
  showDialog('dialog-review');
}

async function saveReviewCard() {
  const id = $('rev-id').value;
  const body = {
    subjectId: $('rev-subject').value, topic: readText($('rev-topic').value),
    question: readText($('rev-question').value), answer: readText($('rev-answer').value),
    due: $('rev-due').value || todayISO(),
  };
  if (!body.subjectId) { toast('Choose a subject for this card.', 'error'); return; }
  if (!body.question || !body.answer) { toast('A card needs both a question and an answer.', 'error'); return; }
  try {
    if (id) await api(`/api/reviews/${encodeURIComponent(id)}`, { method: 'PATCH', body: { topic: body.topic, question: body.question, answer: body.answer, due: body.due } });
    else await api('/api/reviews', { method: 'POST', body });
    $('dialog-review').close();
    toast(id ? 'Card updated.' : 'Review card added.', 'success');
    await loadStudy(); await loadToday();
  } catch (e) { toast(e.message, 'error'); }
}

async function deleteReviewCard() {
  const id = $('rev-id').value;
  if (!id || !confirm('Delete this review card?')) return;
  try { await api(`/api/reviews/${encodeURIComponent(id)}`, { method: 'DELETE' }); $('dialog-review').close(); toast('Card deleted.'); await loadStudy(); await loadToday(); }
  catch (e) { toast(e.message, 'error'); }
}

function openSessionDialog(subjectId = '', title = '', minutes = 25) {
  $('session-subject').innerHTML = subjectOptions(subjectId, true);
  $('session-title').value = title || '';
  $('session-minutes').value = minutes || S.bootstrap?.profile?.sessionMinutes || 25;
  $('session-date').value = todayISO();
  $('session-time').value = '';
  $('session-topics').value = '';
  showDialog('dialog-session');
  setTimeout(() => $('session-subject').focus(), 40);
}

async function createSession(startNow, force = false) {
  if (startNow && activeSession()) {
    toast('Finish or cancel the current session before starting another.', 'error');
    $('dialog-session').close();
    await navigate('study');
    return;
  }
  const subjectId = $('session-subject').value || null;
  const title = readText($('session-title').value);
  const minutes = Number($('session-minutes').value) || 25;
  const date = $('session-date').value || todayISO();
  const time = $('session-time').value || null;
  const topics = splitCSV($('session-topics').value);
  try {
    const r = await api('/api/sessions', { method: 'POST', body: { subjectId, title, minutes, date, time, topics, force } });
    $('dialog-session').close();
    if (startNow) {
      await api(`/api/sessions/${r.session.id}/start`, { method: 'POST', body: {} });
      toast('Session started.', 'success');
      await loadStudy(); await loadToday(); await navigate('study');
    } else {
      toast('Session scheduled.', 'success');
      await loadStudy(); await loadToday();
      if (S.view === 'calendar') await loadCalendar(S.cal.year, S.cal.month);
    }
  } catch (e) {
    if (e.status === 409 && !force) {
      if (confirm(`${e.message}\n\nSchedule it anyway?`)) return createSession(startNow, true);
      return;
    }
    toast(e.message, 'error');
  }
}

function openReflection(sessionId) {
  const s = S.study.active || (S.study.data?.sessions || []).find((x) => x.id === sessionId);
  if (!s) { toast('Start the session first.', 'error'); return; }
  $('ref-session').value = s.id;
  $('ref-well').value = '';
  $('ref-hard').value = '';
  $('ref-note').value = '';
  $('ref-strategy').value = 'Retrieval practice';
  $('ref-confidence').value = s.confidenceBefore != null ? Math.round(s.confidenceBefore * 100) : 60;
  $('ref-conf-label').textContent = $('ref-confidence').value + '%';
  showDialog('dialog-reflection');
}

async function submitReflection() {
  const id = $('ref-session').value;
  try {
    const r = await api(`/api/sessions/${encodeURIComponent(id)}/complete`, { method: 'POST', body: {
      wentWell: readText($('ref-well').value), wasHard: readText($('ref-hard').value),
      strategyUsed: $('ref-strategy').value, confidenceAfter: Number($('ref-confidence').value) / 100,
      note: readText($('ref-note').value),
    } });
    $('dialog-reflection').close();
    showCompletion(r.completion);
    await loadStudy(); await loadToday(); await refreshBootstrap();
    await loadMemory(); await loadProgress();
  } catch (e) { toast(e.message, 'error', 6000); }
}

function showCompletion(c) {
  if (!c) return;
  const s = c.session || {};
  const milestones = c.milestones || [];
  const accuracy = s.questionsAnswered ? Math.round((s.questionsCorrect / s.questionsAnswered) * 100) : null;
  $('completion-body').innerHTML = `<div style="display:flex;gap:10px;flex-wrap:wrap;margin-bottom:12px">
      <span class="badge accent">${Math.round((sessionElapsed(s)) / 60)} min</span>
      <span class="badge">${s.questionsAnswered || 0} logged</span>
      <span class="badge ${accuracy != null && accuracy >= 70 ? 'ok' : ''}">${accuracy == null ? 'accuracy not logged' : accuracy + '% correct'}</span>
    </div>
    <p style="font-size:14px;line-height:1.55">${esc(c.encouragement || '')}</p>
    ${milestones.length ? `<div style="margin-top:12px"><div class="label">Recorded milestones</div>${milestones.map((m) => `<div class="milestone"><div class="mi">${icon('spark', 14)}</div><div><div class="mt">${esc(m.title)}</div><div class="md">${esc(m.detail)}</div></div></div>`).join('')}</div>` : ''}
    <div class="review-note" style="margin-top:12px">Your reflection and answer log update subject memory, the profile hypotheses and the next plan. Nothing here is fabricated.</div>`;
  showDialog('dialog-completion');
  paintIcons($('completion-body'));
}

// ---- memory ---------------------------------------------------------------------------

async function loadMemory() {
  try {
    const [mem, prof] = await Promise.all([api('/api/memory'), api('/api/profile')]);
    S.memory.data = mem;
    S.memory.profile = prof.profile;
    S.memory.onboarding = prof.onboarding;
    renderMemory();
  } catch (e) {
    if (S.view === 'memory') toast(e.message, 'error');
  }
}

function renderMemory() {
  const m = S.memory.data;
  if (!m) return;
  $$('#memory-tabs button').forEach((b) => b.classList.toggle('active', b.dataset.memoryTab === S.memory.tab));
  $('memory-add').hidden = ['working', 'profile', 'threads'].includes(S.memory.tab);
  $('memory-add').innerHTML = icon('plus', 15) + (S.memory.tab === 'documents' ? 'Add note' : 'Add memory');
  $('memory-show-archived').checked = S.memory.showArchived;
  $('memory-show-archived').parentElement.style.display = S.memory.tab === 'documents' ? 'none' : 'flex';
  const host = $('memory-body');
  if (S.memory.tab === 'core' || S.memory.tab === 'subject' || S.memory.tab === 'episodic') {
    host.innerHTML = renderMemoryList(m[S.memory.tab] || []);
  } else if (S.memory.tab === 'working') {
    host.innerHTML = renderWorkingTab(m.working);
  } else if (S.memory.tab === 'profile') {
    host.innerHTML = renderProfileTab(S.memory.profile, S.memory.data);
  } else if (S.memory.tab === 'documents') {
    host.innerHTML = renderDocumentsTab(m.documents || []);
  } else if (S.memory.tab === 'threads') {
    host.innerHTML = renderThreadsTab(m.threads || []);
  }
  bindMemoryActions(host);
  paintIcons(host);
}

function memoryMatches(m) {
  const q = S.memory.search.toLowerCase();
  if (!q) return true;
  return `${m.title} ${m.text} ${m.category} ${m.tags?.join(' ') || ''}`.toLowerCase().includes(q);
}

function renderMemoryList(items) {
  const visible = items.filter((m) => (S.memory.showArchived || !m.archived) && memoryMatches(m));
  const archivedCount = items.filter((m) => m.archived).length;
  if (!visible.length) {
    return `<div class="card"><div class="empty-state"><div class="big">${icon('brain', 28)}</div>${S.memory.search ? 'No remembered items match that search.' : 'Nothing here yet. Chalk saves durable facts as you work.'}</div></div>`;
  }
  return `<div class="memory-grid">${visible.map((m) => {
    const source = m.provenance?.length ? m.provenance[m.provenance.length - 1] : null;
    const memSubject = m.subjectId ? subjectName(m.subjectId) : '';
    const prov = (m.provenance || []).map((p) => `<div>${esc(p.source)}${p.reference ? ' · ' + esc(p.reference) : ''}${p.note ? ' — ' + esc(p.note) : ''} · ${esc(fmtTs(p.at))}</div>`).join('');
    return `<article class="memory-card ${m.archived ? 'archived' : ''}">
      <div class="m-head"><div class="m-title">${esc(m.title || 'Untitled memory')}</div><div class="m-actions"><button class="icon-btn" data-mem-edit="${esc(m.id)}" title="Edit" style="width:28px;height:28px">${icon('edit', 13)}</button><button class="icon-btn" data-mem-del="${esc(m.id)}" title="Delete" style="width:28px;height:28px">${icon('trash', 13)}</button></div></div>
      <div class="m-text">${esc(m.text)}</div>
      <div class="conf"><span>confidence</span><div class="progress"><span style="width:${Math.round((m.confidence || 0) * 100)}%"></span></div><span>${Math.round((m.confidence || 0) * 100)}%</span></div>
      <div class="m-foot"><span class="badge">${esc(m.category || 'memory')}</span>${memSubject ? `<span class="badge outline">${esc(memSubject)}</span>` : ''}${source ? `<span class="source-dot ${esc(source.source)}"></span><span>${esc(source.source)}</span>` : ''}<span>· ${esc(fmtTs(m.updatedAt))}</span>${m.pinned ? '<span class="badge gold">pinned</span>' : ''}${m.archived ? '<span class="badge">archived</span>' : ''}</div>
      ${prov ? `<details style="margin-top:7px"><summary class="hint" style="cursor:pointer">Sources (${(m.provenance || []).length})</summary><div class="hint" style="margin-top:4px">${prov}</div></details>` : ''}
    </article>`;
  }).join('')}</div>${archivedCount && !S.memory.showArchived ? `<div class="hint" style="margin-top:10px">${archivedCount} archived item${archivedCount === 1 ? '' : 's'} hidden. Toggle “Archived” to inspect them.</div>` : ''}`;
}

function renderWorkingTab(w) {
  if (!w) return '<div class="empty-state">No working memory yet.</div>';
  const active = (S.study.data?.sessions || []).find((s) => s.id === w.activeSession);
  return `<div class="profile-panel">
    <section class="card"><div class="card-head"><h3>Current working memory</h3><span class="hint">maintained automatically</span></div><div class="card-body">
      <div class="profile-facts">
        <div class="fact"><div class="fk">Current tutor</div><div class="fv">${esc(w.currentSubject ? subjectName(w.currentSubject) : 'General')}</div></div>
        <div class="fact"><div class="fk">Active session</div><div class="fv">${active ? esc(active.title) : 'None'}</div></div>
        <div class="fact"><div class="fk">Last updated</div><div class="fv">${esc(fmtTs(w.updatedAt))}</div></div>
        <div class="fact"><div class="fk">Recent topics</div><div class="fv">${esc((w.recentTopics || []).join(' · ') || '—')}</div></div>
      </div>
      <label class="field"><span>Current focus</span><textarea id="working-focus" rows="3" maxlength="500">${esc(w.focus || '')}</textarea></label>
      <label class="field"><span>Open questions (one per line)</span><textarea id="working-questions" rows="4" maxlength="2000">${esc((w.openQuestions || []).join('\n'))}</textarea></label>
      <button class="btn primary small" id="working-save" style="margin-top:10px">Save working memory</button>
    </div></section>
    <section class="card"><div class="card-head"><h3>How this is used</h3></div><div class="card-body hint" style="font-size:12.5px;line-height:1.65">
      Working memory is the small, immediately relevant slice: the active tutor, the session you are in, your focus and unresolved questions. It is included in every tutor prompt, but it is not a permanent classification. Conversation turns, summarized older context and retrieved core memory are separate systems.
    </div></section>
  </div>`;
}

function renderProfileTab(profile) {
  if (!profile) return '<div class="empty-state">Profile is not available.</div>';
  const p = profile;
  const goals = p.goals || [];
  const hyps = p.hypotheses || [];
  const activeGoals = goals.filter((g) => g.status === 'active');
  const completedGoals = goals.filter((g) => g.status === 'completed');
  const goalHTML = goals.length ? goals.map((g) => `<div class="list-row">
    <div class="main"><div class="title">${esc(g.text)}</div><div class="sub">${esc(g.category)}${g.targetDate ? ' · by ' + esc(fmtDate(g.targetDate)) : ''} · ${esc(g.status)}</div></div>
    ${g.status === 'active' ? `<button class="btn small ghost" data-goal-done="${esc(g.id)}">Complete</button>` : ''}
    <button class="icon-btn" data-goal-del="${esc(g.id)}" title="Delete goal" style="width:28px;height:28px">${icon('trash', 13)}</button>
  </div>`).join('') : '<div class="empty-state">No goals yet. Add one you intend to complete.</div>';
  const hypHTML = hyps.length ? hyps.map((h) => `<div class="hypothesis">
    <div class="h-statement">${esc(h.statement)}</div>
    <div class="conf"><span>confidence</span><div class="progress"><span style="width:${Math.round((h.confidence || 0) * 100)}%"></span></div><span>${Math.round((h.confidence || 0) * 100)}%</span></div>
    <div class="h-meta"><span class="badge ${h.status === 'supported' ? 'ok' : h.status === 'retired' ? '' : 'outline'}">${esc(h.status)}</span><span>${esc(h.area)}</span><span>${esc(h.source)}</span>${(h.evidence || []).length ? `<span>${h.evidence.length} evidence note${h.evidence.length === 1 ? '' : 's'}</span>` : ''}</div>
    <div class="h-actions"><button class="btn small soft" data-hyp-fit="${esc(h.id)}">Fits me</button><button class="btn small ghost" data-hyp-edit="${esc(h.id)}">Revise</button><button class="btn small ghost" data-hyp-del="${esc(h.id)}">Delete</button></div>
    ${(h.evidence || []).length ? `<details style="margin-top:5px"><summary class="hint" style="cursor:pointer">Evidence</summary><div class="hint" style="margin-top:3px">${h.evidence.map((e) => esc(e)).join('<br>')}</div></details>` : ''}
  </div>`).join('') : '<div class="empty-state">No hypotheses yet.</div>';
  return `<div class="profile-panel">
    <div class="stack">
      <section class="card"><div class="card-head"><h3>Profile</h3><button class="btn small" id="profile-tab-edit">Edit profile</button></div><div class="card-body">
        <div class="profile-facts">
          <div class="fact"><div class="fk">Preferred name</div><div class="fv">${esc(p.preferredName || '—')}</div></div>
          <div class="fact"><div class="fk">Grade / level</div><div class="fv">${esc(p.gradeLevel || '—')}</div></div>
          <div class="fact"><div class="fk">Explanation start</div><div class="fv">${esc(p.explanationStyle || '—')}</div></div>
          <div class="fact"><div class="fk">Structure</div><div class="fv">${esc(p.structure || '—')}</div></div>
          <div class="fact"><div class="fk">Motivation</div><div class="fv">${esc(p.motivation || '—')}</div></div>
          <div class="fact"><div class="fk">Organization</div><div class="fv">${esc(p.organization || '—')}</div></div>
          <div class="fact"><div class="fk">Usual study habits</div><div class="fv">${esc(p.studyHabits || '—')}</div></div>
          <div class="fact"><div class="fk">Biggest challenge</div><div class="fv">${esc(p.biggestChallenge || '—')}</div></div>
          <div class="fact"><div class="fk">Default session</div><div class="fv">${p.sessionMinutes || 25} minutes</div></div>
          <div class="fact"><div class="fk">Reported strengths</div><div class="fv">${esc((p.subjectsStrength || []).join(', ') || '—')}</div></div>
          <div class="fact"><div class="fk">Reported challenges</div><div class="fv">${esc((p.subjectsChallenge || []).join(', ') || '—')}</div></div>
        </div>
      </div></section>
      <section class="card"><div class="card-head"><h3>Goals</h3><button class="btn small ghost" id="profile-tab-add-goal">Add goal</button></div><div id="profile-goals">${goalHTML}</div></section>
    </div>
    <section class="card"><div class="card-head"><h3>Working hypotheses</h3><span class="hint">provisional, not labels</span></div><div class="card-body" style="padding-top:4px">${hyps.length ? '<p class="hint" style="margin-bottom:8px">These change with evidence. You can confirm, revise or remove any of them.</p>' : ''}${hypHTML}</div></section>
  </div>`;
}

function renderDocumentsTab(docs) {
  const q = S.memory.search.toLowerCase();
  const visible = docs.filter((d) => !q || `${d.title} ${d.content} ${d.url || ''}`.toLowerCase().includes(q));
  if (!visible.length) return `<div class="card"><div class="empty-state"><div class="big">${icon('book', 28)}</div>${q ? 'No documents match that search.' : 'No saved notes yet. Add a summary, formula sheet, rubric or resource link your tutors can search.'}</div></div>`;
  return `<div class="memory-grid">${visible.map((d) => {
    const sub = d.subjectId ? subjectName(d.subjectId) : '';
    const snippet = (d.content || '').length > 420 ? d.content.slice(0, 420) + '…' : d.content;
    return `<article class="memory-card">
      <div class="m-head"><div class="m-title">${esc(d.title)}</div><div class="m-actions"><button class="icon-btn" data-doc-edit="${esc(d.id)}" title="Edit note" style="width:28px;height:28px">${icon('edit', 13)}</button><button class="icon-btn" data-doc-del="${esc(d.id)}" title="Delete note" style="width:28px;height:28px">${icon('trash', 13)}</button></div></div>
      <div class="m-foot" style="margin-top:5px"><span class="badge">${esc(d.kind || 'note')}</span>${sub ? `<span class="badge outline">${esc(sub)}</span>` : ''}<span>· ${esc(fmtTs(d.updatedAt))}</span></div>
      ${snippet ? `<div class="m-text" style="white-space:pre-wrap">${esc(snippet)}</div>` : ''}
      ${d.url ? `<div style="margin-top:8px"><a href="${esc(d.url)}" target="_blank" rel="noopener noreferrer" style="font-size:12px">${esc(d.url)}</a></div>` : ''}
    </article>`;
  }).join('')}</div>`;
}

function openDocumentDialog(doc = null) {
  $('document-dlg-title').textContent = doc ? 'Edit document' : 'Add a note';
  $('doc-id').value = doc?.id || '';
  $('doc-title').value = doc?.title || '';
  $('doc-subject').innerHTML = subjectOptions(doc?.subjectId || S.subjects[0]?.id || '', true);
  $('doc-kind').value = doc?.kind || 'note';
  $('doc-url').value = doc?.url || '';
  $('doc-content').value = doc?.content || '';
  $('doc-delete').hidden = !doc;
  showDialog('dialog-document');
  setTimeout(() => $('doc-title').focus(), 40);
}

async function saveDocument() {
  const id = $('doc-id').value;
  const body = {
    title: readText($('doc-title').value), subjectId: $('doc-subject').value || null,
    kind: $('doc-kind').value, url: readText($('doc-url').value), content: $('doc-content').value,
  };
  if (!body.title) { toast('A note needs a title.', 'error'); return; }
  if (body.kind === 'link' && !body.url) { toast('Add a URL for a link resource.', 'error'); return; }
  try {
    if (id) await api(`/api/documents/${encodeURIComponent(id)}`, { method: 'PATCH', body });
    else await api('/api/documents', { method: 'POST', body });
    $('dialog-document').close();
    toast(id ? 'Document saved.' : 'Document added. Tutors can search it.', 'success');
    await loadMemory();
  } catch (e) { toast(e.message, 'error'); }
}

async function deleteDocument() {
  const id = $('doc-id').value;
  if (!id || !confirm('Delete this document permanently?')) return;
  try { await api(`/api/documents/${encodeURIComponent(id)}`, { method: 'DELETE' }); $('dialog-document').close(); toast('Document deleted.'); await loadMemory(); }
  catch (e) { toast(e.message, 'error'); }
}

function renderThreadsTab(threads) {
  if (!threads.length) return '<div class="empty-state">No conversations yet.</div>';
  return `<div style="max-width:860px">${threads.sort((a, b) => (b.updatedAt || 0) - (a.updatedAt || 0)).map((t) => `<div class="conv-card">
    <div class="c-head"><div class="c-title">${esc(t.subjectName || 'Ask Chalk')}</div><span class="badge">${t.messageCount} messages</span><button class="btn small ghost" data-summary-edit="${esc(t.subjectId || 'general')}">Edit summary</button><button class="btn small soft" data-thread-open="${esc(t.subjectId || 'general')}">Open</button></div>
    <div class="c-summary">${t.summary ? esc(t.summary) : '<span class="hint">No rolling summary yet. It appears after the conversation has older turns; the full messages are still kept.</span>'}</div>
  </div>`).join('')}</div>`;
}

function bindMemoryActions(host) {
  if (S.memory.tab === 'core' || S.memory.tab === 'subject' || S.memory.tab === 'episodic') {
    const list = S.memory.data[S.memory.tab] || [];
    host.querySelectorAll('[data-mem-edit]').forEach((b) => {
      b.onclick = () => openMemoryDialog(list.find((x) => x.id === b.dataset.memEdit));
    });
    host.querySelectorAll('[data-mem-del]').forEach((b) => {
      b.onclick = async () => {
        if (!confirm('Delete this memory permanently?')) return;
        try { await api(`/api/memory/${encodeURIComponent(b.dataset.memDel)}`, { method: 'DELETE' }); toast('Memory deleted.'); await loadMemory(); await loadToday(); }
        catch (e) { toast(e.message, 'error'); }
      };
    });
  }
  if (S.memory.tab === 'working') {
    $('working-save').onclick = async () => {
      try {
        await api('/api/working', { method: 'PATCH', body: { focus: readText($('working-focus').value), openQuestions: $('working-questions').value.split('\n').map((x) => x.trim()).filter(Boolean) } });
        toast('Working memory saved.', 'success');
        await loadMemory();
      } catch (e) { toast(e.message, 'error'); }
    };
  }
  if (S.memory.tab === 'profile') {
    $('profile-tab-edit').onclick = openProfile;
    $('profile-tab-add-goal').onclick = openGoalDialog;
    host.querySelectorAll('[data-goal-done]').forEach((b) => { b.onclick = () => completeGoal(b.dataset.goalDone); });
    host.querySelectorAll('[data-goal-del]').forEach((b) => {
      b.onclick = async () => {
        if (!confirm('Delete this goal?')) return;
        try { await api(`/api/goals/${encodeURIComponent(b.dataset.goalDel)}`, { method: 'DELETE' }); toast('Goal deleted.'); await refreshBootstrap(); await loadMemory(); await loadToday(); }
        catch (e) { toast(e.message, 'error'); }
      };
    });
    const hyps = S.memory.profile?.hypotheses || [];
    host.querySelectorAll('[data-hyp-fit]').forEach((b) => {
      b.onclick = async () => {
        const h = hyps.find((x) => x.id === b.dataset.hypFit);
        if (!h) return;
        try {
          await api(`/api/profile/hypotheses/${encodeURIComponent(h.id)}`, { method: 'PATCH', body: { status: 'supported', confidence: Math.max(h.confidence, 0.78) } });
          toast('Hypothesis confirmed. It remains editable.', 'success');
          await loadMemory();
        } catch (e) { toast(e.message, 'error'); }
      };
    });
    host.querySelectorAll('[data-hyp-edit]').forEach((b) => { b.onclick = () => openHypothesis(b.dataset.hypEdit); });
    host.querySelectorAll('[data-hyp-del]').forEach((b) => {
      b.onclick = async () => {
        if (!confirm('Delete this hypothesis?')) return;
        try { await api(`/api/profile/hypotheses/${encodeURIComponent(b.dataset.hypDel)}`, { method: 'DELETE' }); toast('Hypothesis deleted.'); await loadMemory(); }
        catch (e) { toast(e.message, 'error'); }
      };
    });
  }
  if (S.memory.tab === 'documents') {
    const docs = S.memory.data?.documents || [];
    host.querySelectorAll('[data-doc-edit]').forEach((b) => {
      b.onclick = () => openDocumentDialog(docs.find((d) => d.id === b.dataset.docEdit));
    });
    host.querySelectorAll('[data-doc-del]').forEach((b) => {
      b.onclick = async () => {
        if (!confirm('Delete this document permanently?')) return;
        try { await api(`/api/documents/${encodeURIComponent(b.dataset.docDel)}`, { method: 'DELETE' }); toast('Document deleted.'); await loadMemory(); }
        catch (e) { toast(e.message, 'error'); }
      };
    });
  }
  if (S.memory.tab === 'threads') {
    host.querySelectorAll('[data-summary-edit]').forEach((b) => { b.onclick = () => openSummary(b.dataset.summaryEdit); });
    host.querySelectorAll('[data-thread-open]').forEach((b) => { b.onclick = () => openTutor(b.dataset.threadOpen); });
  }
}

function openMemoryDialog(m) {
  const isEdit = !!m;
  $('memory-dlg-title').textContent = isEdit ? 'Edit memory' : 'Add memory';
  $('mem-id').value = m?.id || '';
  $('mem-system').value = m ? (S.memory.tab === 'core' || S.memory.tab === 'subject' || S.memory.tab === 'episodic' ? S.memory.tab : 'core') : (S.memory.tab === 'core' || S.memory.tab === 'subject' || S.memory.tab === 'episodic' ? S.memory.tab : 'core');
  $('mem-system').disabled = isEdit;
  $('mem-subject').disabled = isEdit;
  $('mem-subject').innerHTML = subjectOptions(m?.subjectId || S.subjects[0]?.id || '', true);
  $('mem-title').value = m?.title || '';
  $('mem-text').value = m?.text || '';
  $('mem-category').value = m?.category || (S.memory.tab === 'episodic' ? 'event' : 'academic');
  $('mem-confidence').value = Math.round((m?.confidence ?? 0.7) * 100);
  $('mem-conf-label').textContent = $('mem-confidence').value + '%';
  $('mem-pinned').checked = !!m?.pinned;
  $('mem-archived').checked = !!m?.archived;
  $('mem-archived-row').hidden = !isEdit;
  $('mem-delete').hidden = !isEdit;
  const prov = (m?.provenance || []).map((p) => `${p.source}${p.note ? ' — ' + p.note : ''} · ${fmtTs(p.at)}`).join('\n');
  $('mem-provenance').textContent = prov ? 'Sources:\n' + prov : '';
  syncMemorySubjectVisibility();
  showDialog('dialog-memory');
}

function syncMemorySubjectVisibility() {
  $('mem-subject-wrap').style.display = $('mem-system').value === 'core' ? 'none' : '';
}

async function saveMemoryDialog() {
  const id = $('mem-id').value;
  const body = {
    system: $('mem-system').value, title: readText($('mem-title').value), text: readText($('mem-text').value),
    category: $('mem-category').value, subjectId: $('mem-subject').value || null,
    confidence: Number($('mem-confidence').value) / 100, pinned: $('mem-pinned').checked, archived: $('mem-archived').checked,
  };
  if (!body.text) { toast('Memory text is required.', 'error'); return; }
  try {
    if (id) {
      await api(`/api/memory/${encodeURIComponent(id)}`, { method: 'PATCH', body: { title: body.title, text: body.text, category: body.category, confidence: body.confidence, pinned: body.pinned, archived: body.archived } });
      toast('Memory corrected.', 'success');
    } else {
      const r = await api('/api/memory', { method: 'POST', body });
      toast(r.merged ? 'Merged into an existing memory (confidence and sources updated).' : 'Memory added.', 'success');
    }
    $('dialog-memory').close();
    await loadMemory(); await loadToday();
  } catch (e) { toast(e.message, 'error'); }
}

async function deleteMemoryDialog() {
  const id = $('mem-id').value;
  if (!id || !confirm('Delete this memory permanently?')) return;
  try { await api(`/api/memory/${encodeURIComponent(id)}`, { method: 'DELETE' }); $('dialog-memory').close(); toast('Memory deleted.'); await loadMemory(); await loadToday(); }
  catch (e) { toast(e.message, 'error'); }
}

function openHypothesis(id) {
  const h = (S.memory.profile?.hypotheses || []).find((x) => x.id === id);
  if (!h) return;
  $('hyp-id').value = h.id;
  $('hyp-statement').value = h.statement;
  $('hyp-area').value = h.area;
  $('hyp-status').value = h.status;
  $('hyp-confidence').value = Math.round((h.confidence || 0) * 100);
  $('hyp-conf-label').textContent = $('hyp-confidence').value + '%';
  showDialog('dialog-hypothesis');
}

async function saveHypothesis() {
  const id = $('hyp-id').value;
  try {
    await api(`/api/profile/hypotheses/${encodeURIComponent(id)}`, { method: 'PATCH', body: {
      statement: readText($('hyp-statement').value), area: readText($('hyp-area').value),
      confidence: Number($('hyp-confidence').value) / 100, status: $('hyp-status').value,
    } });
    $('dialog-hypothesis').close();
    toast('Hypothesis updated.');
    await loadMemory();
  } catch (e) { toast(e.message, 'error'); }
}

async function deleteHypothesis() {
  const id = $('hyp-id').value;
  if (!id || !confirm('Delete this hypothesis?')) return;
  try { await api(`/api/profile/hypotheses/${encodeURIComponent(id)}`, { method: 'DELETE' }); $('dialog-hypothesis').close(); toast('Hypothesis deleted.'); await loadMemory(); }
  catch (e) { toast(e.message, 'error'); }
}

function openSummary(tutor) {
  const thread = (S.memory.data?.threads || []).find((t) => (t.subjectId || 'general') === tutor);
  $('sum-tutor').value = tutor;
  $('sum-text').value = thread?.summary || '';
  showDialog('dialog-summary');
}

async function saveSummary() {
  try {
    await api('/api/thread/summary', { method: 'PATCH', body: { tutor: $('sum-tutor').value, summary: $('sum-text').value } });
    $('dialog-summary').close();
    toast('Conversation summary corrected.', 'success');
    await loadMemory();
  } catch (e) { toast(e.message, 'error'); }
}

// ---- goals / profile dialogs ----------------------------------------------------------

function openGoalDialog() {
  $('goal-text').value = '';
  $('goal-category').value = 'academic';
  $('goal-date').value = '';
  showDialog('dialog-goal');
  setTimeout(() => $('goal-text').focus(), 40);
}

async function saveGoal() {
  const text = readText($('goal-text').value);
  if (!text) { toast('A goal needs some text.', 'error'); return; }
  try {
    await api('/api/goals', { method: 'POST', body: { text, category: $('goal-category').value, targetDate: $('goal-date').value || null } });
    $('dialog-goal').close();
    toast('Goal added.', 'success');
    await refreshBootstrap(); await loadToday();
    if (S.view === 'memory') await loadMemory();
  } catch (e) { toast(e.message, 'error'); }
}

function openProfile() {
  const p = S.bootstrap?.profile || S.memory.profile || {};
  $('pf-name').value = p.preferredName || '';
  $('pf-grade').value = p.gradeLevel || '';
  $('pf-habits').value = p.studyHabits || '';
  $('pf-explain').value = p.explanationStyle || '';
  $('pf-motivation').value = p.motivation || '';
  $('pf-org').value = p.organization || '';
  $('pf-structure').value = p.structure || 'balanced';
  $('pf-minutes').value = p.sessionMinutes || 25;
  $('pf-challenge').value = p.biggestChallenge || '';
  $('pf-strengths').value = (p.subjectsStrength || []).join(', ');
  $('pf-challenges').value = (p.subjectsChallenge || []).join(', ');
  showDialog('dialog-profile');
}

async function saveProfile() {
  try {
    await api('/api/profile', { method: 'PATCH', body: {
      preferredName: readText($('pf-name').value), gradeLevel: readText($('pf-grade').value),
      studyHabits: readText($('pf-habits').value), explanationStyle: readText($('pf-explain').value),
      motivation: readText($('pf-motivation').value), organization: readText($('pf-org').value),
      structure: $('pf-structure').value, sessionMinutes: Number($('pf-minutes').value) || 25,
      biggestChallenge: readText($('pf-challenge').value), subjectsStrength: splitCSV($('pf-strengths').value),
      subjectsChallenge: splitCSV($('pf-challenges').value),
    } });
    $('dialog-profile').close();
    toast('Profile saved.', 'success');
    await refreshBootstrap();
    if (S.view === 'memory') await loadMemory();
    if (S.view === 'study') await loadStudy();
  } catch (e) { toast(e.message, 'error'); }
}

// ---- onboarding -----------------------------------------------------------------------

function openOnboarding() {
  S.obStep = 1;
  const p = S.bootstrap?.profile || {};
  $('ob-name').value = p.preferredName || S.bootstrap?.user?.display_name || '';
  $('ob-grade').value = p.gradeLevel || '';
  $('ob-goals').value = (p.goals || []).filter((g) => g.status === 'active').map((g) => g.text).join('\n');
  $('ob-subjects').value = (S.subjects || []).map((s) => s.name).join(', ');
  $('ob-strengths').value = (p.subjectsStrength || []).join(', ');
  $('ob-challenges').value = (p.subjectsChallenge || []).join(', ');
  $('ob-challenge').value = p.biggestChallenge || '';
  $('ob-habits').value = p.studyHabits || '';
  $('ob-explain').value = p.explanationStyle || 'step-by-step';
  $('ob-motivation').value = p.motivation || '';
  $('ob-org').value = p.organization || '';
  const structure = p.structure || 'balanced';
  const radio = document.querySelector(`input[name="ob-structure"][value="${structure}"]`);
  if (radio) radio.checked = true;
  $('ob-minutes').value = String(p.sessionMinutes || 25);
  $('ob-calendar').checked = true;
  showObStep(1);
  showDialog('dialog-onboarding');
}

function showObStep(n) {
  S.obStep = clamp(n, 1, 4);
  $$('.ob-step').forEach((el) => { el.hidden = Number(el.dataset.obStep) !== S.obStep; });
  $('ob-progress').style.width = (S.obStep * 25) + '%';
  const labels = ['About you', 'Subjects', 'How you learn', 'Calendar'];
  $('ob-step-label').textContent = `Step ${S.obStep} of 4 · ${labels[S.obStep - 1]}`;
  $('ob-back').hidden = S.obStep === 1;
  $('ob-next').hidden = S.obStep === 4;
  $('ob-submit').hidden = S.obStep !== 4;
}

async function submitOnboarding() {
  const explain = $('ob-explain').value;
  const body = {
    preferredName: readText($('ob-name').value), gradeLevel: readText($('ob-grade').value),
    goals: $('ob-goals').value, subjects: readText($('ob-subjects').value),
    strengths: readText($('ob-strengths').value), challenges: readText($('ob-challenges').value),
    studyHabits: readText($('ob-habits').value), explanationStyle: explain,
    motivation: readText($('ob-motivation').value), organization: readText($('ob-org').value),
    structure: document.querySelector('input[name="ob-structure"]:checked')?.value || 'balanced',
    sessionMinutes: Number($('ob-minutes').value) || 25, biggestChallenge: readText($('ob-challenge').value),
    calendarPermission: $('ob-calendar').checked,
  };
  const btn = $('ob-submit'); btn.disabled = true;
  try {
    await api('/api/onboarding', { method: 'POST', body });
    $('dialog-onboarding').close();
    sessionStorage.removeItem('chalk_ob_dismissed');
    toast('Setup complete. Your hypotheses will change as we work.', 'success', 5000);
    await refreshBootstrap();
    await loadToday();
    navigate('today');
    if (!S.subjects.length) toast('Add a subject whenever you are ready. Chalk will build its tutor then.', 'info', 6000);
  } catch (e) { toast(e.message, 'error', 6000); }
  finally { btn.disabled = false; }
}

// ---- subjects -------------------------------------------------------------------------

function openSubjectDialog(s = null) {
  $('subject-dlg-title').textContent = s ? 'Edit subject' : 'Add a subject';
  $('subj-id').value = s?.id || '';
  $('subj-name').value = s?.name || '';
  $('subj-emoji').value = s?.emoji || '';
  $('subj-description').value = s?.description || '';
  $('subj-notes').value = s?.tutorNotes || '';
  $('subj-archived').checked = !!s?.archived;
  $('subj-archived-row').hidden = !s;
  showDialog('dialog-subject');
  setTimeout(() => $('subj-name').focus(), 40);
}

async function saveSubject() {
  const id = $('subj-id').value;
  const name = readText($('subj-name').value);
  if (!name) { toast('A subject needs a name.', 'error'); return; }
  const body = { name, emoji: readText($('subj-emoji').value), description: readText($('subj-description').value), tutorNotes: readText($('subj-notes').value), archived: $('subj-archived').checked };
  try {
    let sid = id;
    if (id) await api(`/api/subjects/${encodeURIComponent(id)}`, { method: 'PATCH', body });
    else {
      const r = await api('/api/subjects', { method: 'POST', body });
      sid = r.subject.id;
    }
    $('dialog-subject').close();
    toast(id ? 'Subject saved.' : 'Subject added. Its tutor is ready.', 'success');
    await refreshBootstrap();
    if (S.view === 'study') await loadStudy();
    if (S.view === 'calendar') await loadCalendar(S.cal.year, S.cal.month);
    if ($('dialog-subjects').open) openSubjectManager();
    if (id && $('subj-archived').checked && S.chat.tutor === id) navigate('today');
    if (!id && sid) openTutor(sid);
  } catch (e) { toast(e.message, 'error', 5500); }
}

function openSubjectManager() {
  const all = (S.allSubjects || []).slice().sort((a, b) => Number(a.archived) - Number(b.archived) || a.name.localeCompare(b.name));
  $('subject-manager-body').innerHTML = all.length ? `<div class="list">${all.map((s) => `<div class="list-row">
    <div style="font-size:18px;width:26px;text-align:center;flex:none">${esc(s.emoji || '◆')}</div>
    <div class="main"><div class="title">${esc(s.name)} ${s.archived ? '<span class="badge">archived</span>' : ''}</div><div class="sub">${s.sessions || 0} ${s.sessions === 1 ? 'session' : 'sessions'} · ${s.cards || 0} ${s.cards === 1 ? 'card' : 'cards'} · ${s.due || 0} due</div></div>
    <button class="btn small" data-manage-subject="${esc(s.id)}">Edit</button>
  </div>`).join('')}</div>` : '<div class="empty-state">No subjects yet.</div>';
  $('subject-manager-body').onclick = (e) => {
    const b = e.target.closest('[data-manage-subject]');
    if (!b) return;
    const s = (S.allSubjects || []).find((x) => x.id === b.dataset.manageSubject);
    if (s) openSubjectDialog(s);
  };
  showDialog('dialog-subjects');
  paintIcons($('subject-manager-body'));
}

// ---- progress -------------------------------------------------------------------------

async function loadProgress() {
  try { S.progress = await api('/api/progress'); renderProgress(); }
  catch (e) { if (S.view === 'progress') toast(e.message, 'error'); }
}

function renderProgress() {
  const p = S.progress;
  if (!p) return;
  const st = p.stats || {};
  const activity = p.activity || [];
  const maxAct = Math.max(1, ...activity.map((a) => a.minutes || 0));
  const forecast = p.forecast || [];
  const maxForecast = Math.max(1, ...forecast.map((f) => f.due || 0));
  const subjects = p.subjects || [];
  const milestones = p.milestones || [];
  const recent = p.recentSessions || [];
  $('progress-body').innerHTML = `
    <div class="stat-grid">${[
      statTile('Focused time', `${st.minutes || 0} min`, `${st.sessions || 0} completed ${st.sessions === 1 ? 'session' : 'sessions'}`),
      statTile('Current streak', `${st.streak || 0} ${st.streak === 1 ? 'day' : 'days'}`, 'consecutive recorded days'),
      statTile('Logged accuracy', st.accuracy == null ? '—' : pct(st.accuracy), 'from answers you chose to log'),
      statTile('Retention estimate', st.cards ? pct(st.retention) : '—', `${st.masteredReviews || 0} of ${st.cards || 0} ${st.cards === 1 ? 'card' : 'cards'} mastered`),
    ].join('')}</div>
    <div class="dash-grid" style="margin-top:16px">
      <div class="stack">
        <section class="card"><div class="card-head"><h3>Activity · last 14 days</h3><span class="hint">completed sessions only</span></div><div class="card-body">
          <div class="activity">${activity.map((a) => { const d = parseISO(a.date); return `<div class="bar-wrap" title="${esc(fmtDateLong(a.date))} · ${a.minutes} min"><div class="bar" style="height:${Math.max(2, Math.round((a.minutes / maxAct) * 88))}%"></div><div class="bar-label">${d ? d.getDate() : ''}</div></div>`; }).join('')}</div>
        </div></section>
        <section class="card"><div class="card-head"><h3>Subjects</h3><span class="hint">mastery is an estimate from your work</span></div><div class="card-body" style="display:flex;flex-direction:column;gap:10px">
          ${subjects.length ? subjects.map((s) => `<div class="subject-card">
            <div class="s-head"><span style="font-size:16px">${esc(s.emoji || '◆')}</span><div class="s-name">${esc(s.name)}</div><button class="btn small ghost" data-open-tutor="${esc(s.id)}">Open tutor</button></div>
            <div class="conf" style="display:flex;align-items:center;gap:7px;margin-top:8px;font-size:10.5px;color:var(--faint)"><span>mastery</span><div class="progress" style="flex:1;height:6px"><span style="width:${Math.round((s.mastery || 0) * 100)}%"></span></div><span>${(s.cards || s.sessions) ? pct(s.mastery) : '—'}</span></div>
            <div class="s-grid">
              <div><div class="k">Due</div><div class="v">${s.due || 0}</div></div>
              <div><div class="k">Cards</div><div class="v">${s.cards || 0}</div></div>
              <div><div class="k">Accuracy</div><div class="v">${s.accuracy == null ? '—' : pct(s.accuracy)}</div></div>
              <div><div class="k">Sessions</div><div class="v">${s.sessions || 0}</div></div>
              <div><div class="k">Last studied</div><div class="v" style="font-size:11px">${s.lastStudied ? esc(fmtTs(s.lastStudied)) : '—'}</div></div>
              <div><div class="k">Next review</div><div class="v" style="font-size:11px">${s.nextReview ? esc(fmtDate(s.nextReview)) : '—'}</div></div>
            </div>
            ${(s.weakAreas || []).length ? `<div class="hint" style="margin-top:8px"><b>Needs another pass:</b> ${s.weakAreas.map(esc).join(' · ')}</div>` : ''}
          </div>`).join('') : '<div class="empty-state">Add a subject and complete a session to see progress here.</div>'}
        </div></section>
        <section class="card"><div class="card-head"><h3>Quiz practice</h3><span class="hint">${p.quizStats?.attempts || 0} attempts${p.quizStats?.average == null ? '' : ' · ' + Math.round(p.quizStats.average * 100) + '% average'}</span></div><div class="card-body" style="padding:0">
          ${(p.quizStats?.recent || []).length ? p.quizStats.recent.map((a) => `<div class="session-row"><div class="s-main"><div class="s-title">${Math.round((a.score || 0) * 100)}% · ${a.total} questions</div><div class="s-sub">${esc(a.completedAt ? fmtTs(a.completedAt) : '')}</div></div></div>`).join('') : '<div class="empty-state">No quiz attempts yet. Prepared quizzes appear in This Week.</div>'}
        </div></section>
        <section class="card"><div class="card-head"><h3>Recent sessions</h3></div><div class="card-body" style="padding:0">
          ${recent.length ? recent.map((s) => `<div class="session-row"><div class="s-main"><div class="s-title">${esc(s.title)}</div><div class="s-sub">${esc(s.subjectName || 'General')} · ${esc(s.completedAt ? fmtTs(s.completedAt) : '')} · ${s.minutes || 0} min · ${s.questions || 0} logged${s.accuracy != null ? ' · ' + pct(s.accuracy) + ' correct' : ''}</div>${s.reflection?.wasHard ? `<div class="reflection-box"><b>Still working on:</b> ${esc(s.reflection.wasHard)}</div>` : ''}</div></div>`).join('') : '<div class="empty-state">No completed sessions yet.</div>'}
        </div></section>
      </div>
      <aside class="stack">
        <section class="card"><div class="card-head"><h3>Review forecast</h3><span class="hint">next 14 days</span></div><div class="card-body">
          <div class="forecast">${forecast.map((f) => `<div class="fbar" title="${esc(f.date)} · ${f.due} due"><div class="b" style="height:${Math.max(2, Math.round((f.due / maxForecast) * 72))}%"></div><div class="l">${parseISO(f.date)?.getDate() || ''}</div></div>`).join('')}</div>
          <div class="hint" style="margin-top:8px">${st.dueReviews || 0} due now · ${st.cards || 0} cards tracked</div>
        </div></section>
        <section class="card"><div class="card-head"><h3>Milestones</h3></div><div class="card-body" style="padding-top:8px">
          ${milestones.length ? milestones.map((m) => `<div class="milestone"><div class="mi">${icon('spark', 14)}</div><div><div class="mt">${esc(m.title)}</div><div class="md">${esc(m.detail)}</div><div class="md">${esc(fmtTs(m.earnedAt))}</div></div></div>`).join('') : '<div class="empty-state" style="padding:12px">No milestones yet. They come from completed work.</div>'}
        </div></section>
        <section class="card"><div class="card-head"><h3>About these numbers</h3></div><div class="card-body hint" style="font-size:12px;line-height:1.6">${esc(p.retentionNote || '')}<br><br>Mastery combines review stability and observed accuracy. It is not a grade prediction. You can correct any memory that feeds it.</div></section>
      </aside>
    </div>`;
  $('progress-body').onclick = (e) => {
    const b = e.target.closest('[data-open-tutor]');
    if (b) openTutor(b.dataset.openTutor);
  };
  paintIcons($('progress-body'));
}

// ---- research -------------------------------------------------------------------------

async function loadResearch() {
  try { S.research = await api('/api/study-science'); renderResearch(); }
  catch (e) { if (S.view === 'research') toast(e.message, 'error'); }
}

const EVIDENCE_CLASS = { strong: 'ok', moderate: 'gold', emerging: 'blue', 'not-supported': 'danger' };

function evidenceBadge(level) {
  return `<span class="badge ${EVIDENCE_CLASS[level] || ''}">${esc(String(level || '').replace('-', ' '))} evidence</span>`;
}

function renderResearch() {
  const data = S.research;
  if (!data) return;
  $('research-note').innerHTML = `<b>How to read this:</b> evidence quality is not a promise that a method works in every situation. Chalk chooses methods from your material, accuracy, confidence, assessment and available time — and changes course when the data says so. <a href="#" id="research-policy-link">Read the selection rules in the full review</a>.`;
  const q = ($('research-search').value || '').toLowerCase();
  const items = (data.techniques || []).filter((t) => !q || `${t.name} ${t.summary} ${t.bestFor.join(' ')}`.toLowerCase().includes(q));
  $('research-list').innerHTML = items.length ? items.map((t) => `<button class="research-card" data-technique="${esc(t.id)}">
    <div style="display:flex;gap:8px;align-items:flex-start"><h3 style="flex:1">${esc(t.name)}</h3>${evidenceBadge(t.evidence)}</div>
    <p>${esc(t.summary)}</p>
    <div class="r-foot"><span class="badge outline">${esc(t.citations.length)} citation${t.citations.length === 1 ? '' : 's'}</span><span class="hint">Best for ${esc(t.bestFor.slice(0, 2).join(' · '))}</span></div>
  </button>`).join('') : '<div class="empty-state">No techniques match.</div>';
  $('research-list').onclick = (e) => {
    const b = e.target.closest('[data-technique]');
    if (b) openTechnique(b.dataset.technique);
  };
  $('research-policy-link').onclick = (e) => { e.preventDefault(); openResearchReview(); };
  if (!S.researchBound) {
    S.researchBound = true;
    $('research-search').addEventListener('input', renderResearch);
    $('research-full').onclick = openResearchReview;
  }
  paintIcons($('research-list'));
}

async function openTechnique(id) {
  if (!S.research) await loadResearch();
  const t = (S.research?.techniques || []).find((x) => x.id === id);
  if (!t) { toast('That technique entry was not found.', 'error'); return; }
  $('research-dlg-title').textContent = t.name;
  $('research-dlg-sub').innerHTML = `${evidenceBadge(t.evidence)} <span class="hint">${esc(t.evidenceNote)}</span>`;
  const chips = (list) => list.map((x) => `<span class="chip">${esc(x)}</span>`).join('');
  const cites = (t.citations || []).map((c) => `<li><a href="${esc(c.url)}" target="_blank" rel="noopener noreferrer">${esc(c.label)}</a></li>`).join('');
  $('research-body').innerHTML = `<p>${esc(t.summary)}</p>
    <h3>Best for</h3><div class="chips">${chips(t.bestFor)}</div>
    <h3>When to avoid or reduce it</h3><ul>${t.avoidWhen.map((x) => `<li>${esc(x)}</li>`).join('')}</ul>
    <h3>How to use it</h3><ul>${t.howToUse.map((x) => `<li>${esc(x)}</li>`).join('')}</ul>
    <h3>How Chalk's tutor applies it</h3><blockquote>${esc(t.tutorInstruction)}</blockquote>
    <h3>Sources</h3><ul>${cites}</ul>`;
  showDialog('dialog-research');
}

async function openResearchReview() {
  if (!S.research) await loadResearch();
  $('review-text-body').innerHTML = renderMarkdown(S.research?.review || '');
  showDialog('dialog-review-text');
}

// ---- settings / canvas ----------------------------------------------------------------

async function openSettings() {
  S.settingsOpen = true;
  const settings = S.settings || {};
  $('set-style').value = settings.tutorStyle || 'concise';
  $('set-calendar').checked = !!settings.aiCalendarWrite;
  $('set-celebrations').checked = settings.celebrations !== false;
  $('set-reminders').checked = !!settings.remindersEnabled;
  $('set-proactive').checked = settings.proactiveEnabled !== false;
  $('set-quiet-start').value = settings.quietStart || '21:00';
  $('set-quiet-end').value = settings.quietEnd || '07:30';
  $('set-weekstart').value = String(settings.weekStart ?? 0);
  renderCanvasSettings();
  renderModelInfo();
  showDialog('dialog-settings');
  loadStatus();
}

function renderCanvasSettings() {
  const c = S.bootstrap?.canvas;
  $('canvas-status').textContent = c?.connected ? `Connected${c.base_url ? ' · ' + c.base_url : ''}` : 'Not connected. Reading assignments is optional.';
  $('canvas-disconnect-settings').hidden = !c?.connected;
  $('canvas-connect').textContent = c?.connected ? 'Update Canvas token' : 'Connect Canvas';
}

function renderModelInfo() {
  const st = S.status;
  if (!st) { $('model-info').innerHTML = '<div class="hint">Checking…</div>'; return; }
  $('model-info').innerHTML = `<div class="row"><span>Provider</span><strong>${esc(st.providerLabel || st.provider)}</strong></div>
    <div class="row"><span>Model</span><code>${esc(st.model)}</code></div>
    <div class="row"><span>Endpoint</span><code>${esc(st.endpoint)}</code></div>
    <div class="row"><span>Status</span><span class="badge ${st.reachable && st.modelInstalled ? 'ok' : st.reachable ? 'gold' : 'danger'}">${st.reachable ? st.modelInstalled ? 'reachable' : 'reachable, model not found' : 'unreachable'}</span></div>
    ${st.version ? `<div class="row"><span>Build</span><code>${esc(st.version)}</code></div>` : ''}
    ${st.error ? `<div class="hint" style="margin-top:6px">${esc(st.error)}</div>` : ''}
    <div class="hint" style="margin-top:8px">Changing the model only changes the inference adapter. Conversations, memory, sessions and calendar stay in Chalk's data files.</div>`;
}

async function saveSetting(patch) {
  try {
    const r = await api('/api/settings', { method: 'PATCH', body: patch });
    S.settings = r.settings;
    if (S.bootstrap) S.bootstrap.settings = r.settings;
    toast('Saved.', 'success', 1800);
    return r.settings;
  } catch (e) { toast(e.message, 'error'); throw e; }
}

async function onReminderToggle(checked) {
  if (checked) {
    if (!('Notification' in window)) {
      $('set-reminders').checked = false;
      toast('This browser does not support notifications.', 'error');
      return;
    }
    let permission = Notification.permission;
    if (permission === 'default') permission = await Notification.requestPermission();
    if (permission !== 'granted') {
      $('set-reminders').checked = false;
      toast('Notification permission was not granted. Reminders stay off.', 'error');
      return;
    }
  }
  await saveSetting({ remindersEnabled: checked });
}

function openCanvasDialog() {
  if ($('dialog-settings')?.open) $('dialog-settings').close();
  const c = S.bootstrap?.canvas || { connected: false };
  $('canvas-url').value = c.base_url || '';
  $('canvas-token').value = '';
  $('canvas-token').placeholder = c.connected ? 'Saved (' + (c.token_hint || '') + ') — leave blank to keep' : 'Paste your token';
  $('canvas-token-hint').textContent = c.connected ? c.token_hint : '';
  $('canvas-disconnect').hidden = !c.connected;
  $('canvas-msg').textContent = '';
  $('canvas-msg').className = '';
  showDialog('dialog-canvas');
  setTimeout(() => (c.connected ? $('canvas-token') : $('canvas-url')).focus(), 40);
}

async function saveCanvas() {
  const msg = $('canvas-msg');
  msg.textContent = 'Checking with Canvas…'; msg.className = '';
  $('canvas-save').disabled = true;
  try {
    const r = await api('/api/canvas', { method: 'POST', body: { baseUrl: $('canvas-url').value, token: $('canvas-token').value } });
    msg.textContent = `Connected as ${r.canvas_user}.`; msg.className = 'success-box';
    await refreshBootstrap();
    renderCanvasSettings(); renderCanvasNote();
    toast('Canvas connected. Only GET requests are ever made.', 'success');
    setTimeout(() => $('dialog-canvas').close(), 650);
  } catch (e) { msg.textContent = e.message; msg.className = 'error-box'; }
  finally { $('canvas-save').disabled = false; }
}

async function disconnectCanvas() {
  if (!confirm('Remove the saved Canvas address and token from Chalk?')) return;
  try {
    await api('/api/canvas', { method: 'DELETE' });
    await refreshBootstrap();
    renderCanvasSettings(); renderCanvasNote();
    $('canvas-msg').textContent = 'Canvas disconnected. The token was deleted from this server.';
    $('canvas-msg').className = 'success-box';
    $('canvas-disconnect').hidden = true;
    toast('Canvas disconnected.');
  } catch (e) { $('canvas-msg').textContent = e.message; $('canvas-msg').className = 'error-box'; }
}

// ---- timers / reminders ---------------------------------------------------------------

function startTimers() {
  setInterval(() => {
    const s = activeSession();
    if (!s) return;
    const elapsed = sessionElapsed(s);
    const timer = $('runner-timer');
    if (timer && S.study.active?.id === s.id) timer.textContent = clock(elapsed);
    const chip = $('chat-session-time');
    if (chip) chip.textContent = clock(elapsed);
    $$('[data-live-session]').forEach((el) => {
      const t = el.querySelector('[data-live-time]');
      if (t) t.textContent = clock(elapsed);
    });
  }, 1000);
  setInterval(() => {
    if (document.hidden || !S.bootstrap) return;
    loadStatus();
    if (S.view === 'week') loadWeek();
    else if (S.view === 'today') loadToday();
    checkReminders();
  }, 120000);
  setInterval(() => {
    if (!document.hidden && S.bootstrap && S.view === 'week') loadWeek();
  }, 30000);
  setInterval(() => {
    if (document.hidden || !S.bootstrap || S.chat.streaming || S.railTab !== 'chat') return;
    if (S.chat.loadedTutor !== S.chat.tutor) return;
    const input = $('chat-input');
    if (input && input.value.trim()) return;
    loadThread(true).catch(() => {});
  }, 30000);
  setInterval(() => { if (!document.hidden) checkReminders(); }, 45000);
}

function checkWeekNotifications() {
  if (!('Notification' in window) || Notification.permission !== 'granted') return;
  for (const n of S.week?.notifications || []) {
    const key = `chalk_note_${n.id}`;
    try { if (localStorage.getItem(key)) continue; } catch {}
    try { new Notification(n.title, { body: n.body, tag: key }); } catch {}
    try { localStorage.setItem(key, '1'); } catch {}
  }
}

function checkReminders() {
  if (!S.settings.remindersEnabled || !('Notification' in window) || Notification.permission !== 'granted') return;
  const reminders = S.today?.reminders || S.week?.reminders || [];
  for (const r of reminders) {
    if (r.startsInMinutes < 0 || r.startsInMinutes > r.reminderMinutes) continue;
    const key = `chalk_reminder_${r.eventId}_${r.date}_${r.startTime || ''}`;
    try { if (localStorage.getItem(key)) continue; } catch {}
    const title = `Coming up: ${r.title}`;
    const body = `${r.kind} · ${r.startsInMinutes <= 1 ? 'now' : 'in ' + r.startsInMinutes + ' min'}${r.confirmed === false ? ' · inferred date' : ''}`;
    try { new Notification(title, { body, tag: key }); } catch {}
    toast(`${title} — ${body}`, 'info', 5000);
    try { localStorage.setItem(key, '1'); } catch {}
  }
}

// ---- first-load wiring ----------------------------------------------------------------

function bindDropzone(el) {
  el.ondragover = (e) => { e.preventDefault(); el.classList.add('drag'); };
  el.ondragleave = () => el.classList.remove('drag');
  el.ondrop = async (e) => { e.preventDefault(); el.classList.remove('drag'); await uploadFiles(e.dataTransfer.files); };
  el.onclick = openUploadDialog;
}

function bindGlobalDrop() {
  let depth = 0;
  window.addEventListener('dragenter', (e) => {
    if (!e.dataTransfer?.types?.includes('Files')) return;
    depth++;
    $('file-drop-overlay').classList.add('on');
  });
  window.addEventListener('dragleave', () => {
    depth = Math.max(0, depth - 1);
    if (!depth) $('file-drop-overlay').classList.remove('on');
  });
  window.addEventListener('dragover', (e) => { if (e.dataTransfer?.types?.includes('Files')) e.preventDefault(); });
  window.addEventListener('drop', async (e) => {
    if (!e.dataTransfer?.files?.length) return;
    e.preventDefault();
    depth = 0;
    $('file-drop-overlay').classList.remove('on');
    await uploadFiles(e.dataTransfer.files);
  });
}

function bindStaticEvents() {
  paintIcons(document);
  $('auth-switch').onclick = (e) => { e.preventDefault(); setAuthMode(S.authMode === 'login' ? 'signup' : 'login'); };
  $('auth-form').onsubmit = async (e) => {
    e.preventDefault();
    const btn = $('auth-submit'); btn.disabled = true;
    $('auth-msg').textContent = '';
    try {
      const res = await fetch(S.authMode === 'signup' ? '/api/signup' : '/api/login', {
        method: 'POST', headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ username: $('auth-user').value, password: $('auth-pass').value }),
      });
      const text = await res.text();
      let data = null; try { data = text ? JSON.parse(text) : null; } catch {}
      if (!res.ok) throw new Error(data?.error || `Could not ${S.authMode === 'signup' ? 'create the account' : 'log in'} (${res.status}).`);
      $('auth-pass').value = '';
      await boot();
    } catch (err) { $('auth-msg').textContent = err.message; }
    finally { btn.disabled = false; }
  };
  $('menu-btn').onclick = () => $('sidebar').classList.contains('open') ? closeSidebar() : openSidebar();
  $('mobile-scrim').onclick = closeSidebar;
  $('model-pill').onclick = openSettings;
  $('top-profile').onclick = openProfile;
  $('logout-btn').onclick = async () => {
    try { S.chat.controller?.abort(); } catch {}
    try { await fetch('/api/logout', { method: 'POST' }); } catch {}
    resetLearnerState();
    S.bootstrap = null;
    history.replaceState(null, '', '#week');
    showAuth();
  };
  $('nav').onclick = (e) => {
    const el = e.target.closest('[data-nav]');
    if (el) { navigate(el.dataset.nav, el.dataset.tutor || 'general'); return; }
    const sub = e.target.closest('#subject-nav [data-tutor]');
    if (sub) openTutor(sub.dataset.tutor);
  };
  $('add-subject-btn').onclick = () => openSubjectDialog();
  $('settings-btn').onclick = openSettings;
  $('settings-profile').onclick = () => { $('dialog-settings').close(); openProfile(); };
  $('settings-subjects').onclick = () => { $('dialog-settings').close(); openSubjectManager(); };
  $('subject-manager-add').onclick = () => openSubjectDialog();
  $('model-refresh').onclick = loadStatus;
  $('set-style').onchange = () => saveSetting({ tutorStyle: $('set-style').value });
  $('set-calendar').onchange = () => saveSetting({ aiCalendarWrite: $('set-calendar').checked });
  $('set-celebrations').onchange = () => saveSetting({ celebrations: $('set-celebrations').checked });
  $('set-reminders').onchange = () => onReminderToggle($('set-reminders').checked);
  $('set-weekstart').onchange = async () => { await saveSetting({ weekStart: Number($('set-weekstart').value) }); if (S.view === 'calendar') loadCalendar(S.cal.year, S.cal.month); };
  $('canvas-connect').onclick = openCanvasDialog;
  $('canvas-disconnect-settings').onclick = async () => { $('dialog-settings').close(); openCanvasDialog(); };

  $('cal-prev').onclick = () => { const d = new Date(S.cal.year, S.cal.month - 1, 1); loadCalendar(d.getFullYear(), d.getMonth()); };
  $('cal-next').onclick = () => { const d = new Date(S.cal.year, S.cal.month + 1, 1); loadCalendar(d.getFullYear(), d.getMonth()); };
  $('cal-today').onclick = () => { const d = new Date(); loadCalendar(d.getFullYear(), d.getMonth()); };
  $('cal-new').onclick = () => {
    const now = new Date();
    const date = (S.cal.year === now.getFullYear() && S.cal.month === now.getMonth())
      ? todayISO() : isoDate(new Date(S.cal.year, S.cal.month, 1));
    openEventDialog(null, date);
  };
  $('cal-sync').onclick = syncCanvas;

  $('study-new').onclick = () => openSessionDialog(S.chat.tutor !== 'general' ? S.chat.tutor : '', '', S.bootstrap?.profile?.sessionMinutes || 25);
  $('study-plan-week').onclick = planWeek;
  $('review-tabs').onclick = (e) => { const b = e.target.closest('[data-review-tab]'); if (!b) return; S.study.reviewFilter = b.dataset.reviewTab; renderReviewQueue(); };

  $('memory-tabs').onclick = (e) => { const b = e.target.closest('[data-memory-tab]'); if (!b) return; S.memory.tab = b.dataset.memoryTab; renderMemory(); };
  $('memory-search').addEventListener('input', () => { S.memory.search = $('memory-search').value; if (S.memory.data) renderMemory(); });
  $('memory-show-archived').onchange = () => { S.memory.showArchived = $('memory-show-archived').checked; if (S.memory.data) renderMemory(); };
  $('memory-add').onclick = () => S.memory.tab === 'documents' ? openDocumentDialog() : openMemoryDialog();
  $('mem-system').onchange = syncMemorySubjectVisibility;

  $('chat-form').onsubmit = (e) => { e.preventDefault(); sendChat(); };
  $('chat-input').addEventListener('input', () => autoGrow($('chat-input')));
  $('chat-input').addEventListener('keydown', (e) => {
    if (e.key === 'Enter' && !e.shiftKey && !e.isComposing) { e.preventDefault(); sendChat(); }
  });

  const openUpload = () => openUploadDialog();
  $('global-upload-btn').onclick = openUpload;
  $('global-file-input').onchange = async (e) => { await uploadFiles(e.target.files); e.target.value = ''; };
  $('upload-form').onsubmit = async (e) => {
    e.preventDefault();
    const files = $('upload-files').files;
    if (!files?.length) return;
    $('upload-submit').disabled = true;
    await uploadFiles(files, $('upload-subject').value || '');
    $('upload-submit').disabled = false;
    $('dialog-upload').close();
  };
  $('rail-toggle').onclick = () => { openRail(); setRailTab('chat'); };
  $('rail-close').onclick = closeRail;
  $$('.rail-tab').forEach((b) => { b.onclick = () => setRailTab(b.dataset.railTab); });
  $('chat-attach').onclick = openUpload;
  $('quiz-form').onsubmit = (e) => { e.preventDefault(); if (!S.quiz || $('quiz-submit').hidden) return; submitQuiz(); };
  $('set-proactive').onchange = () => {
    if ($('set-proactive').checked && 'Notification' in window && Notification.permission === 'default') {
      Notification.requestPermission().catch(() => {});
    }
    saveSetting({ proactiveEnabled: $('set-proactive').checked });
  };
  $('set-quiet-start').onchange = () => saveSetting({ quietStart: $('set-quiet-start').value });
  $('set-quiet-end').onchange = () => saveSetting({ quietEnd: $('set-quiet-end').value });
  bindGlobalDrop();

  $('event-form').onsubmit = (e) => { e.preventDefault(); saveEvent(eventPayload(), false); };
  $('ev-delete').onclick = deleteEvent;
  $('session-form').onsubmit = (e) => { e.preventDefault(); createSession(false); };
  $('session-schedule').onclick = () => createSession(false);
  $('session-startnow').onclick = () => createSession(true);
  $('reflection-form').onsubmit = (e) => { e.preventDefault(); submitReflection(); };
  $('ref-confidence').oninput = () => { $('ref-conf-label').textContent = $('ref-confidence').value + '%'; };
  $('completion-ok').onclick = () => { $('dialog-completion').close(); navigate('study'); };

  $('goal-form').onsubmit = (e) => { e.preventDefault(); saveGoal(); };
  $('profile-form').onsubmit = (e) => { e.preventDefault(); saveProfile(); };
  $('pf-goals-btn').onclick = () => { $('dialog-profile').close(); navigate('memory').then(() => { S.memory.tab = 'profile'; renderMemory(); }); };
  $('hypothesis-form').onsubmit = (e) => { e.preventDefault(); saveHypothesis(); };
  $('hyp-confidence').oninput = () => { $('hyp-conf-label').textContent = $('hyp-confidence').value + '%'; };
  $('hyp-delete').onclick = deleteHypothesis;
  $('summary-form').onsubmit = (e) => { e.preventDefault(); saveSummary(); };
  $('memory-form').onsubmit = (e) => { e.preventDefault(); saveMemoryDialog(); };
  $('mem-confidence').oninput = () => { $('mem-conf-label').textContent = $('mem-confidence').value + '%'; };
  $('mem-delete').onclick = deleteMemoryDialog;
  $('subject-form').onsubmit = (e) => { e.preventDefault(); saveSubject(); };
  $('review-form').onsubmit = (e) => { e.preventDefault(); saveReviewCard(); };
  $('document-form').onsubmit = (e) => { e.preventDefault(); saveDocument(); };
  $('doc-delete').onclick = deleteDocument;
  $('rev-delete').onclick = deleteReviewCard;
  $('canvas-form').onsubmit = (e) => { e.preventDefault(); saveCanvas(); };
  $('canvas-disconnect').onclick = disconnectCanvas;

  $('onboarding-form').onsubmit = (e) => { e.preventDefault(); submitOnboarding(); };
  $('ob-next').onclick = () => showObStep(S.obStep + 1);
  $('ob-back').onclick = () => showObStep(S.obStep - 1);
  $('ob-skip').onclick = () => { sessionStorage.setItem('chalk_ob_dismissed', '1'); $('dialog-onboarding').close(); toast('You can finish setup from This Week anytime.', 'info'); };
  $('ob-subject-chips').onclick = (e) => {
    const b = e.target.closest('[data-ob-subject]');
    if (!b) return;
    const input = $('ob-subjects');
    const current = splitCSV(input.value);
    if (!current.some((x) => x.toLowerCase() === b.dataset.obSubject.toLowerCase())) current.push(b.dataset.obSubject);
    input.value = current.join(', ');
  };
  $('ob-explain').onchange = () => {};
  $('celebrate-close').onclick = () => $('dialog-celebration').close();
  document.addEventListener('click', (e) => {
    const close = e.target.closest('[data-close]');
    if (close) { close.closest('dialog')?.close(); }
  });
  $$('#ob-subject-chips').forEach((el) => el.innerHTML = ['Math', 'Biology', 'Chemistry', 'Physics', 'English', 'History', 'Computer Science', 'Spanish'].map((s) => `<button type="button" data-ob-subject="${esc(s)}">${esc(s)}</button>`).join(''));

  window.addEventListener('beforeunload', () => { try { S.chat.controller?.abort(); } catch {} });
  window.addEventListener('hashchange', () => { const r = routeFromHash(); if (S.bootstrap) navigate(r.view, r.tutor); });
}

bindStaticEvents();
boot();
