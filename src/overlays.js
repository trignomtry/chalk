/* Chalk overlays: Plan, Study, Doc and Knows.
   Side sheets opened from the one-screen shell. Each registers itself with
   window.Chalk.overlay.register(name, { open(params, ctx), close() }).
   All markup uses the ov- prefix (see overlays.css). Nothing here is global. */
(() => {
'use strict';

let C = null;   // window.Chalk, set by boot()
let F = null;   // date/time helpers: the host's Chalk.fmt, with local fallbacks

// ---------------------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------------------

const esc = (s) => C.esc(s);
const api = (path, opts) => C.api(path, opts);
const toast = (m, kind, ms) => C.toast(m, kind, ms);
const plural = (n, one, many) => `${n} ${n === 1 ? one : many}`;
const clamp = (n, a, b) => Math.max(a, Math.min(b, n));
const pct = (x) => (x == null || Number.isNaN(x) ? '—' : `${Math.round(x * 100)}%`);
const errText = (e) => String((e && e.message) || 'Something went wrong. Please try again.');
const reduceMotion = () => !!(window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches);
const lc = (s) => String(s || '').toLowerCase();
const trim = (s) => String(s == null ? '' : s).trim();
const splitList = (s) => String(s || '').split(/[,;\n]/).map((x) => x.trim()).filter(Boolean);
const safeUrl = (u) => (/^https?:\/\//i.test(String(u || '').trim()) ? String(u).trim() : '');

const LOCAL_FMT = {
  isoDate(d) { const x = new Date(d); return `${x.getFullYear()}-${String(x.getMonth() + 1).padStart(2, '0')}-${String(x.getDate()).padStart(2, '0')}`; },
  todayISO() { return LOCAL_FMT.isoDate(new Date()); },
  parseISO(str) { if (!str) return null; const d = new Date(`${str}T12:00:00`); return Number.isNaN(d.getTime()) ? null : d; },
  addDays(date, n) { const d = new Date(date); d.setDate(d.getDate() + n); return d; },
  date(str, opts = {}) { const d = LOCAL_FMT.parseISO(str); return d ? d.toLocaleDateString(undefined, { month: 'short', day: 'numeric', ...opts }) : ''; },
  dateLong(str) { const d = LOCAL_FMT.parseISO(str); return d ? d.toLocaleDateString(undefined, { weekday: 'long', month: 'long', day: 'numeric' }) : ''; },
  time(t) {
    if (!t) return '';
    const [h, m] = String(t).split(':').map(Number);
    if (Number.isNaN(h)) return String(t);
    const d = new Date(); d.setHours(h, m || 0, 0, 0);
    return d.toLocaleTimeString(undefined, { hour: 'numeric', minute: '2-digit' });
  },
  ts(ts) {
    if (!ts) return '';
    const d = new Date(ts * 1000);
    const t = d.toLocaleTimeString(undefined, { hour: 'numeric', minute: '2-digit' });
    return LOCAL_FMT.isoDate(d) === LOCAL_FMT.todayISO() ? `Today ${t}` : `${d.toLocaleDateString(undefined, { month: 'short', day: 'numeric' })} · ${t}`;
  },
  relativeDay(str) {
    const d = LOCAL_FMT.parseISO(str);
    if (!d) return '';
    const diff = Math.round((d - LOCAL_FMT.parseISO(LOCAL_FMT.todayISO())) / 86400000);
    if (diff === 0) return 'Today';
    if (diff === 1) return 'Tomorrow';
    if (diff === -1) return 'Yesterday';
    if (diff > 1 && diff < 7) return d.toLocaleDateString(undefined, { weekday: 'long' });
    return LOCAL_FMT.date(str);
  },
  clock(sec) {
    const s = Math.max(0, Math.floor(sec));
    const h = Math.floor(s / 3600), m = Math.floor((s % 3600) / 60), x = s % 60;
    return h > 0 ? `${h}:${String(m).padStart(2, '0')}:${String(x).padStart(2, '0')}` : `${m}:${String(x).padStart(2, '0')}`;
  },
};

// A few glyphs the shared icon set may not have; everything else falls through to Chalk.icon.
const GLYPHS = {
  pin: '<path d="M12 17v5"/><path d="M9 10.8a2 2 0 0 1-1.1 1.8l-1.8.9A2 2 0 0 0 5 15.2V16a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-.8a2 2 0 0 0-1.1-1.8l-1.8-.9A2 2 0 0 1 15 10.8V7a1 1 0 0 1 1-1 2 2 0 0 0 0-4H8a2 2 0 0 0 0 4 1 1 0 0 1 1 1z"/>',
  archive: '<rect x="3" y="4" width="18" height="4" rx="1"/><path d="M5 8v11a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1V8M10 12h4"/>',
  search: '<circle cx="11" cy="11" r="7"/><path d="M21 21l-4.3-4.3"/>',
  up: '<path d="M18 15l-6-6-6 6"/>',
  down: '<path d="M6 9l6 6 6-6"/>',
  repeat: '<path d="M17 2l4 4-4 4"/><path d="M3 11V9a3 3 0 0 1 3-3h15M7 22l-4-4 4-4"/><path d="M21 13v2a3 3 0 0 1-3 3H3"/>',
  undo: '<path d="M3 7v6h6"/><path d="M3 13a9 9 0 1 0 3-7.7L3 8"/>',
  circle: '<circle cx="12" cy="12" r="9"/>',
  checkCircle: '<circle cx="12" cy="12" r="9"/><path d="M8 12.5l2.7 2.7L16 9.5"/>',
  more: '<circle cx="5" cy="12" r="1.2"/><circle cx="12" cy="12" r="1.2"/><circle cx="19" cy="12" r="1.2"/>',
};
const ico = (name, size = 16) => (GLYPHS[name]
  ? `<svg viewBox="0 0 24 24" width="${size}" height="${size}" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" focusable="false">${GLYPHS[name]}</svg>`
  : C.icon(name, size));

// <button> markup. `label` is plain text (escaped here). `act` is dispatched by the scope.
function btn(label, act, o = {}) {
  const cls = ['btn', o.kind, o.small ? 'small' : '', o.cls].filter(Boolean).join(' ');
  const data = Object.entries(o.data || {}).map(([k, v]) => ` data-${k}="${esc(v)}"`).join('');
  return `<button type="button" class="${cls}" data-act="${act}"${data}${o.aria ? ` aria-label="${esc(o.aria)}"` : ''}${o.title ? ` title="${esc(o.title)}"` : ''}${o.disabled ? ' disabled' : ''}>${o.icon ? ico(o.icon, o.small ? 14 : 16) : ''}${label != null && label !== '' ? `<span>${esc(label)}</span>` : ''}</button>`;
}
const iconBtn = (name, act, aria, o = {}) => btn('', act, { ...o, icon: name, aria, title: aria, cls: `ov-ibtn ${o.cls || ''}`, kind: o.kind || 'ghost' });
const chip = (text, tone = '') => `<span class="ov-chip${tone ? ` ov-chip-${tone}` : ''}">${esc(text)}</span>`;
const kbd = (k) => `<kbd class="ov-key">${esc(k)}</kbd>`;
const skel = (n = 3) => `<div class="ov-skel" aria-hidden="true">${Array.from({ length: n }, (_, i) => `<div class="ov-skel-line" style="width:${[92, 78, 64, 86][i % 4]}%"></div>`).join('')}</div><span class="ov-sr">Loading…</span>`;
function empty({ icon = 'spark', title, text = '', actions = '' }) {
  return `<div class="ov-empty"><div class="ov-empty-ic" aria-hidden="true">${ico(icon, 22)}</div><h3>${esc(title)}</h3>${text ? `<p>${esc(text)}</p>` : ''}${actions ? `<div class="ov-empty-actions">${actions}</div>` : ''}</div>`;
}
const field = (label, control, o = {}) => `<label class="ov-field${o.full ? ' ov-full' : ''}"><span>${esc(label)}${o.hint ? ` <em>${esc(o.hint)}</em>` : ''}</span>${control}</label>`;
function selectOptions(options, selected) {
  return options.map(([v, l]) => `<option value="${esc(v)}"${String(v) === String(selected) ? ' selected' : ''}>${esc(l)}</option>`).join('');
}
const isTyping = (t) => !!t && (t.tagName === 'TEXTAREA' || t.tagName === 'SELECT' || t.isContentEditable
  || (t.tagName === 'INPUT' && !['checkbox', 'radio', 'button', 'range'].includes(t.type)));

function subjectColor(id) {
  const s = id ? C.subject(id) : null;
  return (s && s.color) || '';
}
const subjectName = (id) => (id ? (C.subject(id)?.name || '') : '');
function canvasConnected() {
  const S = C.S || {};
  return !!((S.canvas && S.canvas.connected) || (S.user && S.user.canvas && S.user.canvas.connected)
    || (S.bootstrap && S.bootstrap.canvas && S.bootstrap.canvas.connected) || (S.me && S.me.canvas && S.me.canvas.connected));
}
function sessionElapsed(s) {
  if (!s) return 0;
  return (s.accumulatedSecs || 0) + (s.lastResumedAt && s.status === 'active' ? Math.max(0, Date.now() / 1000 - s.lastResumedAt) : 0);
}

// ---------------------------------------------------------------------------------------
// scope: one open overlay (owns listeners/timers, delegated actions, live region)
// ---------------------------------------------------------------------------------------

class Scope {
  constructor(name, params, ctx) {
    this.name = name;
    this.params = params || {};
    this.ctx = ctx;
    this.alive = true;
    this.cleanups = [];
    this.acts = {};
    this.forms = {};
    this.inputs = {};
    this.keyHandler = null;
    this.dirty = null;
    ctx.root.textContent = '';
    this.el = document.createElement('div');
    this.el.className = `ov-root ov-${name}`;
    this.el.tabIndex = -1;
    this.live = document.createElement('div');
    this.live.className = 'ov-sr';
    this.live.setAttribute('role', 'status');
    this.live.setAttribute('aria-live', 'polite');
    this.view = document.createElement('div');
    this.view.className = 'ov-view';
    this.el.append(this.live, this.view);
    ctx.root.appendChild(this.el);
    this.on(this.view, 'click', (e) => {
      const b = e.target.closest('[data-act]');
      if (!b || !this.view.contains(b) || b.disabled) return;
      const fn = this.acts[b.dataset.act];
      if (fn) fn(b, e);
    });
    this.on(this.view, 'submit', (e) => {
      const f = e.target.closest('form[data-form]');
      if (!f) return;
      e.preventDefault();
      const fn = this.forms[f.dataset.form];
      if (fn) fn(f, e);
    });
    const onInput = (e) => {
      const t = e.target.closest('[data-in]');
      if (!t) return;
      const fn = this.inputs[t.dataset.in];
      if (fn) fn(t, e);
    };
    this.on(this.view, 'input', onInput);
    this.on(this.view, 'change', onInput);
    this.on(this.el, 'keydown', (e) => {
      if (this.keyHandler && !e.defaultPrevented && this.keyHandler(e)) { e.preventDefault(); e.stopPropagation(); }
    });
  }
  on(target, type, fn, opts) { target.addEventListener(type, fn, opts); this.cleanups.push(() => target.removeEventListener(type, fn, opts)); }
  every(fn, ms) { const id = setInterval(fn, ms); this.cleanups.push(() => clearInterval(id)); return id; }
  later(fn, ms) { const id = setTimeout(() => { if (this.alive) fn(); }, ms); this.cleanups.push(() => clearTimeout(id)); return id; }
  say(text) { this.live.textContent = ''; setTimeout(() => { if (this.alive) this.live.textContent = text; }, 40); }
  html(h) { this.view.innerHTML = h; }
  q(sel, root = this.view) { return root.querySelector(sel); }
  qa(sel, root = this.view) { return Array.from(root.querySelectorAll(sel)); }
  focus(sel) {
    const t = (sel && this.view.querySelector(sel)) || this.el;
    try { t.focus({ preventScroll: true }); } catch { /* noop */ }
  }
  title(t) { if (this.ctx.setTitle) this.ctx.setTitle(t); }
  actions(a) { if (this.ctx.setActions) this.ctx.setActions(a == null ? '' : a); }
  wide(w) { if (this.ctx.wide) this.ctx.wide(!!w); }
  close() { if (this.ctx.close) this.ctx.close(); }
  dispose() {
    if (!this.alive) return;
    this.alive = false;
    for (const fn of this.cleanups.splice(0)) { try { fn(); } catch { /* noop */ } }
    if (typeof this.dirty === 'function') { try { this.dirty(); } catch { /* noop */ } }
  }
}

function createOverlay(name, start) {
  let scope = null;
  return {
    open(params, ctx) {
      if (scope) scope.dispose();
      scope = new Scope(name, params, ctx);
      const s = scope;
      try {
        const r = start(s);
        if (r && typeof r.catch === 'function') r.catch((e) => failView(s, e));
      } catch (e) { failView(s, e); }
    },
    close() { if (scope) { scope.dispose(); scope = null; } },
  };
}

function failView(s, e, retry) {
  if (!s.alive) return;
  s.html(`<div class="ov-error" role="alert"><strong>Couldn’t load this.</strong><p>${esc(errText(e))}</p><div class="ov-row">${retry ? btn('Try again', 'retry', { small: true }) : ''}${btn('Close', 'close', { small: true, kind: 'ghost' })}</div></div>`);
  s.acts.retry = () => { if (retry) retry(); };
  s.acts.close = () => s.close();
}

// Run an async action with the button disabled; never throws.
async function busy(el, fn) {
  if (el) { if (el.disabled) return undefined; el.disabled = true; el.setAttribute('aria-busy', 'true'); }
  try { return await fn(); } finally { if (el && el.isConnected) { el.disabled = false; el.removeAttribute('aria-busy'); } }
}

// Two-step confirm for destructive buttons: first tap arms it, a second tap within 4s runs it.
function armed(s, el, armedLabel, run) {
  if (el.dataset.armed) { delete el.dataset.armed; run(); return; }
  const original = el.innerHTML;
  el.dataset.armed = '1';
  el.classList.add('ov-armed');
  el.innerHTML = `<span>${esc(armedLabel)}</span>`;
  s.say(`${armedLabel} Press again to confirm.`);
  s.later(() => {
    if (el.isConnected && el.dataset.armed) { delete el.dataset.armed; el.classList.remove('ov-armed'); el.innerHTML = original; }
  }, 4000);
}

// Close the sheet first (so the agent pane is interactive again), then drop the request into it.
function afterAsk(s, text, opts) {
  s.close();
  Promise.resolve(C.ask(text, opts)).catch((e) => toast(errText(e), 'error'));
}

// ---------------------------------------------------------------------------------------
// STUDY: flashcards (deck or due queue), quiz, timed session
// params: { kind: 'deck'|'quiz'|'review'|'session', id?, subjectId?, sessionId? }
// ---------------------------------------------------------------------------------------

const STUDY_TITLES = { deck: 'Flashcards', review: 'Review', quiz: 'Quiz', guide: 'Study guide', session: 'Study session' };

const classOptions = (selected, emptyLabel = 'Any class') => [`<option value="">${esc(emptyLabel)}</option>`]
  .concat((C.S.subjects || []).map((x) => `<option value="${esc(x.id)}"${x.id === selected ? ' selected' : ''}>${esc(x.name)}</option>`)).join('');

function whenPhrase(str) {
  const d = F.relativeDay(str);
  if (d === 'Today') return 'today';
  if (d === 'Tomorrow') return 'tomorrow';
  if (d === 'Yesterday') return 'yesterday';
  return `on ${d}`;
}

const studyOverlay = createOverlay('study', (s) => {
  const p = s.params;
  let kind = p.kind;
  if (kind === 'flashcards' || kind === 'cards') kind = p.id ? 'deck' : 'review';
  if (!kind) {
    const id = String(p.id || '');
    kind = id.startsWith('deck_') ? 'deck' : id.startsWith('quiz_') ? 'quiz' : id.startsWith('sess_') ? 'session' : 'review';
  }
  s.kind = kind;
  s.title(STUDY_TITLES[kind] || 'Study');
  s.actions('');
  s.html(skel(4));
  s.dirty = () => { if (s.needsRefresh) C.refresh('all'); };
  s.acts.close = () => s.close();
  if (kind === 'deck') return studyDeck(s, p.id);
  if (kind === 'guide') return studyGuide(s, p.id);
  if (kind === 'quiz') return studyQuiz(s, p.id);
  if (kind === 'session') return studySession(s);
  return studyReview(s, p.subjectId);
});

// ---- flashcards -----------------------------------------------------------------------

const GRADES = [
  { id: 'again', n: '1', label: 'Again' },
  { id: 'hard', n: '2', label: 'Hard' },
  { id: 'good', n: '3', label: 'Good' },
  { id: 'easy', n: '4', label: 'Easy' },
];

// The server's template explanation just restates the source line ("From X: <the answer>"); skip that.
const usefulWhy = (why, answer) => {
  const w = trim(why);
  if (!w || w === trim(answer)) return '';
  return /^from\b/i.test(w) && normWords(w).includes(normWords(answer)) ? '' : w;
};
const cardFromDeck = (c, deck) => ({ id: c.id, q: c.question, a: c.answer, why: usefulWhy(c.explanation, c.answer), topic: c.topic || '', source: c.sourceTitle || '', cls: deck.subjectName || '', due: c.due || '' });
const cardFromReview = (w) => ({ id: w.review.id, q: w.review.question, a: w.review.answer, why: usefulWhy(w.review.explanation, w.review.answer), topic: w.review.topic || '', source: w.review.sourceTitle || '', cls: w.subjectName || '', due: w.review.due || '' });

// One card at a time inside `host`. Shared by the flashcard screen and the session runner.
function cardRunner(s, host, o) {
  const r = { queue: o.cards.slice(), flipped: false, results: [], pending: Promise.resolve(), done: false, failed: 0 };
  const total = () => r.results.length + r.queue.length;
  const focusCard = () => { if (o.autofocus === false) return; const c = host.querySelector('.ov-card'); if (c) { try { c.focus({ preventScroll: true }); } catch { /* noop */ } } };

  r.render = () => {
    if (r.done || !s.alive) return;
    const c = r.queue[0];
    const done = r.results.length;
    const all = total();
    host.innerHTML = `
      <div class="ov-prog" role="progressbar" aria-label="Cards done" aria-valuemin="0" aria-valuemax="${all}" aria-valuenow="${done}"><span style="width:${all ? Math.round((done / all) * 100) : 0}%"></span></div>
      <div class="ov-prog-meta"><span>${esc(plural(r.queue.length, 'card', 'cards'))} left</span>${o.showClass && c.cls ? `<span>${esc(c.cls)}</span>` : ''}</div>
      <div class="ov-card${r.flipped ? ' is-flipped' : ''}${o.compact ? ' is-compact' : ''}" role="group" tabindex="-1" data-act="flip" aria-label="Flashcard">
        ${c.topic ? `<div class="ov-card-top">${chip(c.topic)}</div>` : ''}
        <div class="ov-card-label">Question</div>
        <div class="ov-card-q">${esc(c.q)}</div>
        ${r.flipped ? `<div class="ov-card-ans"><div class="ov-card-label">Answer</div><div class="ov-card-a">${esc(c.a)}</div>${c.why && c.why !== c.a ? `<div class="ov-card-why">${esc(c.why)}</div>` : ''}${c.source ? `<div class="ov-card-src">From ${esc(c.source)}</div>` : ''}</div>` : ''}
      </div>
      <div class="${o.compact ? 'ov-actions-inline' : 'ov-actions-sticky'}">
        ${r.flipped
    ? `<div class="ov-grades" role="group" aria-label="How well did you remember it?">${GRADES.map((g) => `<button type="button" class="btn ov-grade" data-act="grade" data-g="${g.id}"><span class="ov-grade-n">${g.n}</span><span>${g.label}</span></button>`).join('')}</div>`
    : `<div class="ov-actions-one">${btn('Show answer', 'flip', { kind: 'primary', cls: 'ov-wide' })}</div>`}
        <div class="ov-card-foot">${r.queue.length > 1 ? btn('Skip for now', 'skip', { kind: 'ghost', small: true }) : '<span></span>'}<span class="ov-hint ov-kbd-hint">${r.flipped ? `${kbd('1')}–${kbd('4')} or ${kbd('←')} ${kbd('→')} to grade` : `${kbd('Space')} to flip`}</span></div>
      </div>`;
  };
  r.flip = () => {
    if (r.flipped || r.done || !r.queue.length) return;
    r.flipped = true;
    r.render();
    focusCard();
    s.say(`Answer: ${r.queue[0].a}`);
  };
  r.skip = () => {
    if (r.done || r.queue.length < 2) return;
    r.queue.push(r.queue.shift());
    r.flipped = false;
    r.render();
    focusCard();
  };
  r.grade = (g) => {
    if (!r.flipped || r.done || !r.queue.length) return;
    const card = r.queue.shift();
    const rec = { card, grade: g, nextDue: '', ok: true };
    r.results.push(rec);
    r.flipped = false;
    s.needsRefresh = true;
    r.pending = r.pending
      .then(() => api(`/api/reviews/${encodeURIComponent(card.id)}/grade`, { method: 'POST', body: { grade: g, sessionId: o.sessionId || null } }))
      .then((res) => { rec.nextDue = (res && res.review && res.review.due) || ''; if (res && res.session && o.onSession) o.onSession(res.session); })
      .catch((e) => { rec.ok = false; r.failed += 1; toast(errText(e), 'error'); });
    if (!r.queue.length) { r.finish(); return; }
    r.render();
    focusCard();
  };
  r.finish = async () => {
    r.done = true;
    host.innerHTML = `<div class="ov-saving">${skel(2)}</div>`;
    await r.pending;
    if (!s.alive) return;
    const res = r.results;
    o.onDone({
      count: res.length,
      recalled: res.filter((x) => x.grade !== 'again').length,
      missed: res.filter((x) => x.grade === 'again').map((x) => x.card),
      nextDue: res.map((x) => x.nextDue).filter(Boolean).sort()[0] || '',
      failed: r.failed,
    });
  };
  r.key = (e) => {
    if (r.done || e.ctrlKey || e.metaKey || e.altKey || isTyping(e.target)) return false;
    if (o.compact && !host.contains(document.activeElement)) return false;
    if (!r.flipped) {
      if ((e.key === ' ' || e.key === 'Enter') && !e.target.closest('button, a, summary')) { r.flip(); return true; }
      return false;
    }
    const map = { 1: 'again', 2: 'hard', 3: 'good', 4: 'easy', ArrowLeft: 'again', ArrowRight: 'good' };
    if (map[e.key]) { r.grade(map[e.key]); return true; }
    return false;
  };
  return r;
}

function bindCardActs(s) {
  s.acts.flip = () => s.runner && s.runner.flip();
  s.acts.skip = () => s.runner && s.runner.skip();
  s.acts.grade = (b) => s.runner && s.runner.grade(b.dataset.g);
}

function runFlashcards(s, o) {
  s.html(`<div class="ov-cards-screen">${o.sub ? `<p class="ov-sub" data-region="sub">${o.sub}</p>` : ''}<div data-region="cards"></div></div>`);
  bindCardActs(s);
  s.acts.all = () => o.onAll && o.onAll();
  const host = s.q('[data-region=cards]');
  s.runner = cardRunner(s, host, { cards: o.cards, sessionId: o.sessionId, showClass: o.showClass, onDone: (sum) => cardsDone(s, o, sum) });
  s.keyHandler = (e) => s.runner.key(e);
  s.runner.render();
  s.focus('.ov-card');
}

function comeBack(nextDue) {
  if (!nextDue) return '';
  const w = whenPhrase(nextDue);
  return w === 'today' ? 'a few come back today' : `come back ${w}`;
}

function cardsDone(s, o, sum) {
  s.needsRefresh = false;
  C.refresh('all');
  const bits = [plural(sum.count, 'card', 'cards'), `${sum.recalled} recalled`];
  const cb = comeBack(sum.nextDue);
  if (cb) bits.push(cb);
  const primary = o.more > 0
    ? btn(`Keep going · ${o.more} more due`, 'again-round', { kind: 'primary' })
    : (o.askText ? btn('Quiz me on this', 'quiz-me', { kind: 'primary' }) : '');
  s.html(`<div class="ov-done">
    <div class="ov-done-mark" aria-hidden="true">${ico('checkCircle', 44)}</div>
    <h3 class="ov-done-title">That’s the set.</h3>
    <p class="ov-done-sum">${esc(bits.join(' · '))}</p>
    ${sum.failed ? `<p class="ov-notice ov-notice-bad">${esc(plural(sum.failed, 'grade', 'grades'))} couldn’t be saved. Check your connection and review those again.</p>` : ''}
    ${sum.missed.length ? `<details class="ov-more"><summary>${esc(plural(sum.missed.length, 'card', 'cards'))} to look at again</summary><ul class="ov-plainlist">${sum.missed.map((c) => `<li><strong>${esc(c.q)}</strong><span>${esc(c.a)}</span></li>`).join('')}</ul></details>` : ''}
    <div class="ov-done-actions">${primary}${btn('Done', 'close', { kind: primary ? 'ghost' : 'primary' })}</div>
  </div>`);
  s.acts.close = () => s.close();
  s.acts['again-round'] = () => { s.html(skel(4)); (o.reload || (() => s.close()))(); };
  s.acts['quiz-me'] = () => afterAsk(s, o.askText, o.askTutor ? { tutor: o.askTutor } : undefined);
  s.keyHandler = null;
  s.say(`Set complete. ${bits.join(', ')}.`);
  s.focus('.ov-done-actions .btn');
}

async function studyDeck(s, id) {
  let mats;
  try { mats = await api('/api/materials'); } catch (e) { return failView(s, e, () => { s.html(skel(4)); studyDeck(s, id); }); }
  if (!s.alive) return;
  const deck = (mats.decks || []).find((d) => d.id === id);
  if (!deck || !(deck.cards || []).length) {
    s.html(empty({ icon: 'deck', title: deck ? 'This deck has no cards yet' : 'That deck isn’t here anymore', text: deck ? 'Ask Chalk to fill it from your class materials.' : 'It may have been replaced by a newer one.', actions: btn('Close', 'close', { kind: 'primary' }) }));
    return;
  }
  s.title(deck.title);
  const all = deck.cards.map((c) => cardFromDeck(c, deck)).sort((a, b) => a.due.localeCompare(b.due));
  const today = F.todayISO();
  const due = all.filter((c) => !c.due || c.due <= today);
  const topic = trim(deck.topic) || deck.title.replace(/\s*(flash\s?cards?|deck)\s*$/i, '');
  const common = { askText: `Quiz me on ${topic}.`, askTutor: deck.subjectId || '', reload: () => studyDeck(s, id) };
  if (due.length) {
    const rest = all.length - due.length;
    runFlashcards(s, {
      ...common, cards: due,
      sub: rest ? `${esc(plural(due.length, 'card', 'cards'))} due today. ${esc(String(rest))} more ${rest === 1 ? 'isn’t' : 'aren’t'} due yet. ${btn(`Practice all ${all.length}`, 'all', { kind: 'ghost', small: true, cls: 'ov-inline' })}` : '',
      onAll: () => runFlashcards(s, { ...common, cards: all, sub: `All ${esc(String(all.length))} cards, including ones that aren’t due yet.` }),
    });
  } else {
    runFlashcards(s, { ...common, cards: all, sub: 'Nothing is due today, so this is extra practice. It still counts toward your schedule.' });
  }
}

async function studyReview(s, subjectId) {
  let data;
  try { data = await api('/api/reviews'); } catch (e) { return failView(s, e, () => { s.html(skel(4)); studyReview(s, subjectId); }); }
  if (!s.alive) return;
  const items = (data.items || []).filter((w) => !subjectId || w.review.subjectId === subjectId);
  const due = items.filter((w) => w.isDue).sort((a, b) => a.review.due.localeCompare(b.review.due));
  const name = subjectId ? subjectName(subjectId) : '';
  s.title(name ? `Review · ${name}` : 'Review');
  if (!due.length) {
    const next = items.map((w) => w.review.due).sort()[0];
    s.html(empty({
      icon: 'checkCircle',
      title: 'You’re all caught up',
      text: next ? `Nothing is due right now. Your next review is ${whenPhrase(next)}.` : 'You don’t have any flashcards yet. Chalk can make some from your class materials.',
      actions: `${btn('Make me flashcards', 'make', { kind: 'primary' })}${btn('Close', 'close', { kind: 'ghost' })}`,
    }));
    s.acts.make = () => afterAsk(s, 'Make flashcards from my class materials.', subjectId ? { tutor: subjectId } : undefined);
    return;
  }
  const batch = due.slice(0, 30);
  runFlashcards(s, {
    cards: batch.map(cardFromReview),
    sessionId: s.params.sessionId || null,
    showClass: !subjectId,
    more: due.length - batch.length,
    sub: due.length > batch.length ? `${esc(plural(due.length, 'card', 'cards'))} are due. This round has ${batch.length}.` : '',
    askText: subjectId ? `Quiz me on ${name}.` : '',
    askTutor: subjectId || '',
    reload: () => studyReview(s, subjectId),
  });
}

// ---- interactive study guide ----------------------------------------------------------

async function studyGuide(s, id) {
  let mats;
  try { mats = await api('/api/materials'); } catch (e) { return failView(s, e, () => { s.html(skel(4)); studyGuide(s, id); }); }
  if (!s.alive) return;
  const guide = (mats.guides || []).find((g) => g.id === id);
  if (!guide || !(guide.sections || []).length) {
    s.html(empty({ icon: 'book', title: guide ? 'This guide has no sections yet' : 'That guide isn’t here anymore', text: 'Ask Chalk to build one from your class material.', actions: btn('Close', 'close', { kind: 'primary' }) }));
    return;
  }
  s.title(guide.title);
  s.gd = { guide, i: 0, answers: {}, open: {} };
  s.acts.prev = () => { if (s.gd.i > 0) { s.gd.i -= 1; guideRender(s); } };
  s.acts.next = () => {
    if (s.gd.i < guide.sections.length - 1) { s.gd.i += 1; guideRender(s); return; }
    s.gd.done = true; guideDone(s);
  };
  s.acts['guide-opt'] = (b) => {
    const sec = guide.sections[s.gd.i];
    const check = sec.checks.find((c) => c.id === b.dataset.cid);
    if (!check || s.gd.answers[check.id]) return;
    const opt = check.options[Number(b.dataset.i)];
    s.gd.answers[check.id] = { response: opt, correct: lc(normWords(opt)) === lc(normWords(check.answer)) || gradeLocal(check, opt) };
    guideRender(s);
  };
  s.acts['guide-check'] = (b) => {
    const sec = guide.sections[s.gd.i];
    const check = sec.checks.find((c) => c.id === b.dataset.cid);
    if (!check || s.gd.answers[check.id]) return;
    const ta = s.q(`[data-gsa="${check.id}"]`);
    const text = trim(ta ? ta.value : '');
    if (!text) return;
    s.gd.answers[check.id] = { response: text, correct: gradeLocal(check, text) };
    guideRender(s);
  };
  s.acts['guide-quiz'] = () => {
    if (guide.quizId) C.overlay.open('study', { kind: 'quiz', id: guide.quizId, subjectId: guide.subjectId });
    else afterAsk(s, `Make a practice quiz for ${guide.topic || guide.title}.`, guide.subjectId ? { tutor: guide.subjectId } : undefined);
  };
  s.acts['guide-deck'] = () => {
    if (guide.deckId) C.overlay.open('study', { kind: 'deck', id: guide.deckId, subjectId: guide.subjectId });
    else afterAsk(s, `Make flashcards for ${guide.topic || guide.title}.`, guide.subjectId ? { tutor: guide.subjectId } : undefined);
  };
  s.inputs.guide = (t) => {
    const b = s.q(`[data-act="guide-check"][data-cid="${t.dataset.cid}"]`);
    if (b) b.disabled = !trim(t.value);
  };
  s.keyHandler = null;
  guideRender(s);
}

function guideCheckHTML(check, ans, open) {
  if (!ans) {
    if ((check.options || []).length) {
      return `<div class="ov-guide-check"><div class="ov-guide-check-label">Quick check</div><p class="ov-guide-q">${esc(check.prompt)}</p><div class="ov-opts ov-guide-opts">${check.options.map((o, i) => `<button type="button" class="ov-opt" data-act="guide-opt" data-cid="${esc(check.id)}" data-i="${i}"><span class="ov-opt-key">${i + 1}</span><span class="ov-opt-text">${esc(o)}</span></button>`).join('')}</div></div>`;
    }
    return `<div class="ov-guide-check"><div class="ov-guide-check-label">Quick check</div><p class="ov-guide-q">${esc(check.prompt)}</p><div class="ov-guide-sa"><textarea class="ov-sa" rows="2" maxlength="600" data-gsa="${esc(check.id)}" data-cid="${esc(check.id)}" data-in="guide" placeholder="Answer from memory">${esc(open?.response || '')}</textarea>${btn('Check', 'guide-check', { small: true, kind: 'primary', data: { cid: check.id }, disabled: !trim(open?.response || '') })}</div></div>`;
  }
  const why = usefulWhy(check.explanation, check.answer);
  return `<div class="ov-guide-check ${ans.correct ? 'is-ok' : 'is-bad'}"><div class="ov-guide-check-label">${ans.correct ? 'Correct' : 'Not quite'}</div><p class="ov-guide-q">${esc(check.prompt)}</p><p class="ov-guide-ans"><span>Answer</span>${esc(check.answer)}</p>${why ? `<p class="ov-guide-why">${esc(why)}</p>` : ''}${check.sourceTitle ? `<p class="ov-hint">From ${esc(check.sourceTitle)}</p>` : ''}</div>`;
}

function guideRender(s) {
  const st = s.gd;
  const g = st.guide;
  const sec = g.sections[st.i];
  const answered = (sec.checks || []).filter((c) => st.answers[c.id]).length;
  const totalChecks = (g.sections || []).reduce((n, x) => n + (x.checks || []).length, 0);
  const doneChecks = Object.values(st.answers).filter((a) => a.correct).length;
  const points = (sec.points || []).map((p) => `<li>${esc(p.text)}</li>`).join('');
  const terms = (sec.terms || []).length ? `<div class="ov-guide-terms"><h4 class="ov-h">Key terms</h4><dl>${sec.terms.map((t) => `<div><dt>${esc(t.term)}</dt><dd>${esc(t.definition)}</dd></div>`).join('')}</dl></div>` : '';
  const checks = (sec.checks || []).map((c) => guideCheckHTML(c, st.answers[c.id], st.open[c.id])).join('');
  s.html(`<div class="ov-guide">
    <div class="ov-prog" role="progressbar" aria-label="Guide progress" aria-valuemin="0" aria-valuemax="${g.sections.length}" aria-valuenow="${st.i}"><span style="width:${Math.round((st.i / g.sections.length) * 100)}%"></span></div>
    <div class="ov-prog-meta"><span>Section ${st.i + 1} of ${g.sections.length}</span><span>${doneChecks}/${totalChecks} checks right</span></div>
    <p class="ov-sub">${esc(g.description || '')}</p>
    <nav class="ov-guide-nav" aria-label="Guide sections">${g.sections.map((x, i) => `<button type="button" class="ov-guide-tab${i === st.i ? ' is-current' : ''}" data-act="guide-jump" data-i="${i}">${i + 1}. ${esc(x.title)}</button>`).join('')}</nav>
    <article class="ov-guide-sec">
      <h3 class="ov-guide-title">${esc(sec.title)}</h3>
      ${sec.intro ? `<p class="ov-guide-intro">${esc(sec.intro)}</p>` : ''}
      ${points ? `<h4 class="ov-h">What to know</h4><ul class="ov-guide-points">${points}</ul>` : ''}
      ${terms}
      ${checks ? `<div class="ov-guide-checks">${checks}</div>` : ''}
    </article>
    <div class="ov-actions-sticky">
      <div class="ov-guide-actions">
        ${st.i > 0 ? btn('Back', 'prev', { kind: 'ghost', small: true }) : ''}
        ${btn(st.i === g.sections.length - 1 ? 'Finish guide' : 'Next section', 'next', { kind: 'primary' })}
      </div>
      <div class="ov-card-foot"><span>${answered}/${(sec.checks || []).length} checked in this section</span><span class="ov-hint">${g.quizId ? 'Final quiz linked' : 'Ask Chalk for a final quiz'}</span></div>
    </div>
  </div>`);
  s.acts['guide-jump'] = (b) => { st.i = Number(b.dataset.i) || 0; guideRender(s); };
  s.focus('.ov-guide-sec');
}

function guideDone(s) {
  const g = s.gd.guide;
  const total = g.sections.reduce((n, x) => n + (x.checks || []).length, 0);
  const right = Object.values(s.gd.answers).filter((a) => a.correct).length;
  s.html(`<div class="ov-done ov-guide-done">
    <div class="ov-score"><strong>${right}</strong><span>of ${total}</span></div>
    <h3 class="ov-done-title">Guide complete</h3>
    <p class="ov-done-sum">${total ? `${right} of ${total} quick checks right.` : 'You read the whole guide.'} ${right < total ? 'The misses are worth one more pass before the quiz.' : 'Now prove it with retrieval.'}</p>
    <div class="ov-done-actions">${btn('Take the final quiz', 'guide-quiz', { kind: 'primary' })}${btn('Review flashcards', 'guide-deck', { kind: 'ghost' })}${btn('Close', 'close', { kind: 'ghost' })}</div>
  </div>`);
  s.say(`Guide complete. ${right} of ${total} quick checks right.`);
  s.focus('.ov-done-actions .btn');
}

// ---- quiz -----------------------------------------------------------------------------

const normWords = (t) => lc(t).split(/[^\p{L}\p{N}]+/u).filter((w) => new TextEncoder().encode(w).length > 1).join(' ');
// Port of the server's explainable grader, so feedback can be instant. The server score is final.
function gradeLocal(q, response) {
  const nr = normWords(response);
  if (!nr) return false;
  const ans = normWords(q.answer);
  if (nr === ans) return true;
  const words = ans.split(' ').filter((w) => w && new TextEncoder().encode(w).length > 2);
  if (!words.length) return false;
  if (nr.includes(ans)) return true;
  const hits = words.filter((w) => nr.includes(w)).length;
  return Math.floor((hits * 100) / words.length) >= 70;
}
const isChoiceCorrect = (q, opt) => normWords(opt) === normWords(q.answer);

async function studyQuiz(s, id) {
  let mats;
  try { mats = await api('/api/materials'); } catch (e) { return failView(s, e, () => { s.html(skel(4)); studyQuiz(s, id); }); }
  if (!s.alive) return;
  const quiz = (mats.quizzes || []).find((q) => q.id === id);
  if (!quiz || !(quiz.questions || []).length) {
    s.html(empty({ icon: 'quiz', title: quiz ? 'This quiz has no questions yet' : 'That quiz isn’t here anymore', text: quiz ? 'Ask Chalk to build one from your class materials.' : '', actions: btn('Close', 'close', { kind: 'primary' }) }));
    return;
  }
  s.title(quiz.title);
  s.qz = { quiz, questions: quiz.questions.slice(), mode: 'mixed', stage: 'choose', i: 0, answers: [], pick: -1, result: null };
  s.acts.pick = (b) => quizPick(s, Number(b.dataset.i));
  s.acts.check = () => quizCheck(s);
  s.acts.idk = () => quizCheck(s, true);
  s.acts.next = () => quizNext(s);
  s.acts.retake = () => { s.html(skel(4)); studyQuiz(s, id); };
  s.acts['quiz-mode'] = (b) => {
    s.qz.mode = b.dataset.mode;
    quizChoose(s);
  };
  s.acts['quiz-start'] = () => {
    const mode = s.qz.mode;
    const qs = quiz.questions.filter((q) => mode === 'mixed' || (mode === 'mcq' ? q.kind === 'multiple_choice' : q.kind !== 'multiple_choice'));
    s.qz.questions = qs.length ? qs : quiz.questions.slice();
    s.qz.i = 0; s.qz.answers = []; s.qz.pick = -1; s.qz.stage = 'run'; s.qz.result = null;
    quizRender(s);
  };
  s.acts.review = () => {
    const { quiz: qz, result: r } = s.qz;
    const missed = (r.review || []).filter((x) => !x.correct).map((x) => qz.questions.find((q) => q.id === x.questionId)).filter(Boolean);
    const topics = Array.from(new Set(missed.map((q) => q.topic).filter(Boolean))).slice(0, 4);
    afterAsk(s, `I missed ${missed.length} of ${r.total} on “${qz.title}”${topics.length ? ` (${topics.join(', ')})` : ''}. Go over what I got wrong, then quiz me on it again.`, qz.subjectId ? { tutor: qz.subjectId } : undefined);
  };
  s.inputs.sa = (t) => { const b = s.q('[data-act=check]'); if (b) b.disabled = !trim(t.value); };
  s.keyHandler = (e) => quizKeys(s, e);
  quizChoose(s);
}

function quizChoose(s) {
  const q = s.qz.quiz;
  const mcq = (q.questions || []).filter((x) => x.kind === 'multiple_choice').length;
  const short = (q.questions || []).length - mcq;
  const modeBtn = (mode, label, sub, disabled) => `<button type="button" class="ov-mode${s.qz.mode === mode ? ' is-picked' : ''}" data-act="quiz-mode" data-mode="${mode}"${disabled ? ' disabled' : ''}><span class="ov-mode-title">${esc(label)}</span><span class="ov-mode-sub">${esc(sub)}</span></button>`;
  s.html(`<div class="ov-quiz-choose">
    <p class="ov-sub">${esc(q.description || '')}</p>
    <h3 class="ov-q">How do you want to be quizzed?</h3>
    <p class="ov-hint">Chalk writes both recall and AP-style application questions from your material. Pick the format that fits what you're testing.</p>
    <div class="ov-modes" role="radiogroup" aria-label="Quiz format">
      ${modeBtn('mixed', 'Mixed', `${mcq} multiple choice · ${short} short answer`, mcq + short === 0)}
      ${modeBtn('mcq', 'Multiple choice', `${mcq} AP-style application questions`, mcq === 0)}
      ${modeBtn('short', 'Short answer', `${short} recall and explanation questions`, short === 0)}
    </div>
    <div class="ov-actions-sticky"><div class="ov-actions-one">${btn('Start quiz', 'quiz-start', { kind: 'primary', cls: 'ov-wide' })}</div><div class="ov-card-foot"><span>${esc(plural((q.questions || []).length, 'question', 'questions'))}</span><span class="ov-hint">${mcq ? 'Server-graded · cite-backed' : ''}</span></div></div>
  </div>`);
  s.say('Choose a quiz format.');
  s.focus('.ov-modes .ov-mode');
}

function quizRender(s) {
  const st = s.qz;
  st.stage = 'run';
  const qs = st.questions;
  const q = qs[st.i];
  const a = st.answers[st.i];
  const mc = q.kind === 'multiple_choice' && (q.options || []).length > 0;
  const last = st.i === qs.length - 1;
  const done = st.answers.filter(Boolean).length;
  let body;
  if (mc) {
    body = `<div class="ov-opts" role="radiogroup" aria-label="Choose an answer">${q.options.map((opt, i) => {
      const chosen = a ? a.choice === i : st.pick === i;
      const right = a && isChoiceCorrect(q, opt);
      const cls = a ? (right ? ' is-correct' : (chosen ? ' is-wrong' : '')) : (chosen ? ' is-picked' : '');
      const mark = a ? (right ? ico('check', 16) : (chosen ? ico('x', 16) : '')) : '';
      return `<button type="button" class="ov-opt${cls}" role="radio" aria-checked="${chosen}" data-act="pick" data-i="${i}"${a ? ' disabled' : ''}><span class="ov-opt-key">${i + 1}</span><span class="ov-opt-text">${esc(opt)}</span><span class="ov-opt-mark">${mark}</span></button>`;
    }).join('')}</div>`;
  } else {
    body = a
      ? `<div class="ov-sa-done">${a.idk ? '<em>You skipped this one.</em>' : esc(a.response)}</div>`
      : `<textarea class="ov-sa" rows="3" maxlength="800" data-in="sa" placeholder="Type your answer from memory" aria-label="Your answer">${esc(st.draft || '')}</textarea>`;
  }
  let fb = '';
  if (a) {
    const why = usefulWhy(q.explanation, q.answer);
    fb = `<div class="ov-fb ${a.correct ? 'ov-fb-ok' : 'ov-fb-bad'}" role="status">
      <div class="ov-fb-head">${ico(a.correct ? 'check' : 'x', 16)}<strong>${a.correct ? 'Correct' : (a.idk ? 'No problem' : 'Not quite')}</strong></div>
      ${!a.correct || !mc ? `<p class="ov-fb-ans"><span>Answer</span>${esc(q.answer)}</p>` : ''}
      ${why ? `<p class="ov-fb-why">${esc(why)}</p>` : ''}
      ${q.sourceExcerpt ? `<blockquote class="ov-src"><span>From ${esc(q.sourceTitle || 'your material')}</span>${esc(q.sourceExcerpt.length > 220 ? `${q.sourceExcerpt.slice(0, 220)}…` : q.sourceExcerpt)}</blockquote>` : (q.sourceTitle ? `<p class="ov-hint">Source: ${esc(q.sourceTitle)}</p>` : '')}
    </div>`;
  }
  const actions = a
    ? `<div class="ov-actions-one">${btn(last ? 'See results' : 'Next question', 'next', { kind: 'primary', cls: 'ov-wide' })}</div>`
    : `<div class="ov-actions-one">${btn('Check answer', 'check', { kind: 'primary', cls: 'ov-wide', disabled: mc ? st.pick < 0 : !trim(st.draft || '') })}${mc ? '' : btn('I don’t know', 'idk', { kind: 'ghost', small: true })}</div>`;
  s.html(`<div class="ov-quiz">
    <div class="ov-prog" role="progressbar" aria-label="Quiz progress" aria-valuemin="0" aria-valuemax="${qs.length}" aria-valuenow="${done}"><span style="width:${Math.round((done / qs.length) * 100)}%"></span></div>
    <div class="ov-prog-meta"><span>Question ${st.i + 1} of ${qs.length}</span>${q.topic ? chip(q.topic) : ''}</div>
    <h3 class="ov-q" id="ov-q-label" tabindex="-1">${esc(q.prompt)}</h3>
    ${body}
    ${fb}
    <div class="ov-actions-sticky">${actions}<div class="ov-card-foot"><span></span><span class="ov-hint ov-kbd-hint">${a ? `${kbd('Enter')} for next` : (mc ? `${kbd('1')}–${kbd(String(Math.min(q.options.length, 9)))} to choose · ${kbd('Enter')} to check` : `${kbd('Enter')} to check`)}</span></div></div>
  </div>`);
  if (!mc && !a) s.focus('.ov-sa'); else s.focus(a ? '[data-act=next]' : '.ov-q');
  if (a) s.say(`${a.correct ? 'Correct.' : 'Not quite.'} Answer: ${q.answer}`);
}

function quizPick(s, i) {
  const st = s.qz;
  if (st.answers[st.i]) return;
  st.pick = i;
  s.qa('.ov-opt').forEach((el, idx) => { el.classList.toggle('is-picked', idx === i); el.setAttribute('aria-checked', String(idx === i)); });
  const b = s.q('[data-act=check]');
  if (b) b.disabled = false;
}

function quizCheck(s, idk = false) {
  const st = s.qz;
  const q = st.questions[st.i];
  if (st.answers[st.i]) return;
  const mc = q.kind === 'multiple_choice' && (q.options || []).length > 0;
  let rec;
  if (mc) {
    if (st.pick < 0) return;
    const opt = q.options[st.pick];
    rec = { response: opt, choice: st.pick, correct: isChoiceCorrect(q, opt) };
  } else {
    const ta = s.q('.ov-sa');
    const text = idk ? '' : trim(ta ? ta.value : '');
    if (!idk && !text) return;
    rec = idk ? { response: 'I don’t know', idk: true, correct: false } : { response: text, correct: gradeLocal(q, text) };
  }
  st.answers[st.i] = rec;
  st.pick = -1;
  st.draft = '';
  quizRender(s);
}

function quizNext(s) {
  const st = s.qz;
  if (!st.answers[st.i]) return;
  if (st.i < st.questions.length - 1) { st.i += 1; st.pick = -1; st.draft = ''; quizRender(s); return; }
  quizSubmit(s);
}

async function quizSubmit(s) {
  const st = s.qz;
  s.html(`<div class="ov-saving">${skel(3)}<p class="ov-hint">Scoring your answers…</p></div>`);
  const answers = st.questions.map((q, i) => (st.answers[i] ? { questionId: q.id, response: st.answers[i].response } : null)).filter(Boolean);
  try {
    st.result = await api(`/api/quizzes/${encodeURIComponent(st.quiz.id)}/submit`, { method: 'POST', body: { answers } });
  } catch (e) {
    if (!s.alive) return;
    s.html(`<div class="ov-error" role="alert"><strong>Your answers weren’t saved.</strong><p>${esc(errText(e))}</p><div class="ov-row">${btn('Try again', 'submit-again', { small: true, kind: 'primary' })}${btn('Close', 'close', { small: true, kind: 'ghost' })}</div></div>`);
    s.acts['submit-again'] = () => quizSubmit(s);
    return;
  }
  if (!s.alive) return;
  C.refresh('all');
  toast('Quiz saved.', 'success');
  quizResult(s);
}

function quizResult(s) {
  const { quiz, result: r } = s.qz;
  const byId = new Map((r.review || []).map((x) => [x.questionId, x]));
  const missed = s.qz.questions.filter((q) => byId.has(q.id) && !byId.get(q.id).correct);
  const topics = (r.weakTopics || []).filter(Boolean);
  s.html(`<div class="ov-done ov-quiz-done">
    <div class="ov-score" aria-label="Score: ${r.correct} of ${r.total}"><strong>${r.correct}</strong><span>of ${r.total}</span></div>
    <h3 class="ov-done-title">${esc(pct(r.score))} correct</h3>
    <p class="ov-done-sum">${topics.length ? `Focus next on ${esc(topics.join(', '))}.` : (missed.length ? 'A couple to revisit.' : 'Strong recall on this set.')}</p>
    ${missed.length ? `<p class="ov-hint">Questions you missed are added to your flashcards.</p>` : ''}
    <div class="ov-done-actions">${missed.length ? btn('Review these with Chalk', 'review', { kind: 'primary' }) : ''}${btn('Retake', 'retake', { kind: 'ghost' })}${btn('Done', 'close', { kind: missed.length ? 'ghost' : 'primary' })}</div>
    ${missed.length ? `<section class="ov-missed"><h4 class="ov-h">Review these</h4><ul class="ov-plainlist">${missed.map((q) => {
    const x = byId.get(q.id);
    return `<li><strong>${esc(q.prompt)}</strong><span class="ov-yours">You: ${esc(x.response || '—')}</span><span class="ov-right">Answer: ${esc(q.answer)}</span>${usefulWhy(q.explanation, q.answer) ? `<span class="ov-why">${esc(usefulWhy(q.explanation, q.answer))}</span>` : ''}</li>`;
  }).join('')}</ul></section>` : ''}
  </div>`);
  s.keyHandler = null;
  s.say(`Quiz finished. ${r.correct} of ${r.total} correct.`);
  s.focus('.ov-done-actions .btn');
}

function quizKeys(s, e) {
  const st = s.qz;
  if (!st || st.stage !== 'run' || st.result || e.ctrlKey || e.metaKey || e.altKey) return false;
  const q = st.questions[st.i];
  const a = st.answers[st.i];
  const mc = q.kind === 'multiple_choice' && (q.options || []).length > 0;
  if (e.target && e.target.tagName === 'TEXTAREA') {
    if (e.key === 'Enter' && !e.shiftKey && !e.isComposing) { st.draft = e.target.value; quizCheck(s); return true; }
    return false;
  }
  if (isTyping(e.target)) return false;
  if (a) {
    if ((e.key === 'Enter' || e.key === ' ' || e.key === 'ArrowRight') && !e.target.closest('button[data-act=next]')) { quizNext(s); return true; }
    return false;
  }
  if (mc) {
    const n = Number(e.key);
    if (n >= 1 && n <= q.options.length) { quizPick(s, n - 1); return true; }
    const ch = 'abcdefghi'.indexOf(lc(e.key));
    if (e.key.length === 1 && ch >= 0 && ch < q.options.length) { quizPick(s, ch); return true; }
    if (e.key === 'Enter' && st.pick >= 0 && !e.target.closest('button[data-act=check]')) { quizCheck(s); return true; }
  }
  return false;
}

// ---- timed session --------------------------------------------------------------------

async function loadSessions(s) {
  const d = await api('/api/sessions');
  if (!s.alive) return null;
  s.sd = d;
  return d;
}

async function studySession(s) {
  let data;
  try { data = await loadSessions(s); } catch (e) { return failView(s, e, () => { s.html(skel(4)); studySession(s); }); }
  if (!data) return;
  const id = s.params.id;
  if (!id) return sessionPicker(s);
  const sess = (data.sessions || []).find((x) => x.id === id);
  if (!sess) {
    s.html(empty({ icon: 'timer', title: 'That session isn’t here anymore', actions: `${btn('See my sessions', 'picker', { kind: 'primary' })}${btn('Close', 'close', { kind: 'ghost' })}` }));
    s.acts.picker = () => { s.params = { ...s.params, id: '' }; sessionPicker(s); };
    return;
  }
  routeSession(s, sess);
}

function routeSession(s, sess) {
  s.sess = sess;
  if (sess.status === 'active' || sess.status === 'paused') return sessionRunner(s);
  if (sess.status === 'scheduled' || sess.status === 'suggested') return sessionStartView(s);
  if (sess.status === 'completed') return sessionRecap(s);
  s.html(empty({ icon: 'timer', title: `This session was ${esc(sess.status)}`, actions: `${btn('See my sessions', 'picker', { kind: 'primary' })}${btn('Close', 'close', { kind: 'ghost' })}` }));
  s.acts.picker = () => { s.params = { ...s.params, id: '' }; sessionPicker(s); };
  return undefined;
}

function sessionMeta(x) {
  const cls = x.subjectId ? subjectName(x.subjectId) : '';
  return [cls || 'Any class', x.plannedMinutes ? `${x.plannedMinutes} min` : ''].filter(Boolean).join(' · ');
}
function sessionWhen(x) {
  if (!x.scheduledDate) return '';
  const d = F.relativeDay(x.scheduledDate);
  return `${d}${x.scheduledTime ? ` at ${F.time(x.scheduledTime)}` : ''}`;
}

function sessionStartView(s) {
  const x = s.sess;
  s.title('Study session');
  s.html(`<div class="ov-sess-start">
    <div class="ov-eyebrow">${esc(sessionWhen(x) ? `Scheduled · ${sessionWhen(x)}` : 'Ready when you are')}</div>
    <h3 class="ov-sess-title">${esc(x.title)}</h3>
    <p class="ov-sub">${esc(sessionMeta(x))}</p>
    ${(x.topics || []).length ? `<div class="ov-chips">${x.topics.map((t) => chip(t)).join('')}</div>` : ''}
    <p class="ov-hint">Chalk builds the plan from what’s due when you start.</p>
    <div id="ov-start-msg"></div>
    <div class="ov-done-actions">${btn('Start session', 'start', { kind: 'primary', icon: 'play' })}${btn('Not now', 'close', { kind: 'ghost' })}</div>
  </div>`);
  s.acts.start = (b) => busy(b, async () => {
    try {
      const r = await api(`/api/sessions/${encodeURIComponent(x.id)}/start`, { method: 'POST', body: {} });
      if (!s.alive) return;
      s.sess = r.session;
      s.needsRefresh = true;
      toast('Session started.', 'success');
      sessionRunner(s);
    } catch (e) {
      const box = s.q('#ov-start-msg');
      if (box) box.innerHTML = `<p class="ov-notice ov-notice-bad" role="alert">${esc(errText(e))}</p>`;
    }
  });
  s.focus('[data-act=start]');
}

function sessionRecap(s) {
  const x = s.sess;
  const mins = Math.round((x.accumulatedSecs || 0) / 60);
  const acc = x.questionsAnswered ? Math.round((x.questionsCorrect / x.questionsAnswered) * 100) : null;
  s.html(`<div class="ov-sess-start">
    <div class="ov-eyebrow">Completed${x.completedAt ? ` · ${esc(F.ts(x.completedAt))}` : ''}</div>
    <h3 class="ov-sess-title">${esc(x.title)}</h3>
    <p class="ov-done-sum">${esc([`${mins} min`, `${x.questionsAnswered || 0} logged`, acc == null ? '' : `${acc}% correct`].filter(Boolean).join(' · '))}</p>
    ${x.reflection && (x.reflection.wentWell || x.reflection.wasHard) ? `<div class="ov-quote">${x.reflection.wentWell ? `<p><strong>Went well</strong> ${esc(x.reflection.wentWell)}</p>` : ''}${x.reflection.wasHard ? `<p><strong>Still unclear</strong> ${esc(x.reflection.wasHard)}</p>` : ''}</div>` : ''}
    <div class="ov-done-actions">${btn('Done', 'close', { kind: 'primary' })}</div>
  </div>`);
}

function sessionRunner(s) {
  const x = s.sess;
  s.title('Study session');
  s.html(`<div class="ov-run">
    <div data-region="head"></div>
    <div data-region="steps"></div>
    <section class="ov-sec"><h4 class="ov-h">Cards to practice</h4><div data-region="cards"></div></section>
    <section class="ov-sec" data-region="log"></section>
    <div class="ov-run-foot">${btn('Cancel this session', 'cancel', { kind: 'ghost', small: true, cls: 'ov-quiet-danger' })}</div>
  </div>`);
  const head = () => s.q('[data-region=head]');
  const renderHead = () => {
    const cur = s.sess;
    const paused = cur.status === 'paused';
    const cls = cur.subjectId ? subjectName(cur.subjectId) : '';
    const el = sessionElapsed(cur);
    const planned = Math.max(1, cur.plannedMinutes || 25) * 60;
    head().innerHTML = `
      <div class="ov-eyebrow">${paused ? 'Paused' : 'In progress'}${cls ? ` · ${esc(cls)}` : ''}</div>
      <h3 class="ov-sess-title">${esc(cur.title)}</h3>
      <div class="ov-timer${paused ? ' is-paused' : ''}" role="timer" aria-label="Time studied"><span data-clock>${esc(F.clock(el))}</span></div>
      <div class="ov-prog" aria-hidden="true"><span data-bar style="width:${clamp((el / planned) * 100, 0, 100)}%"></span></div>
      <div class="ov-prog-meta"><span>${esc(String(cur.plannedMinutes || 25))} min planned</span><span>${cur.questionsAnswered || 0} logged · ${cur.questionsCorrect || 0} correct</span></div>
      <div class="ov-run-ctrl">${btn(paused ? 'Resume' : 'Pause', 'toggle', { icon: paused ? 'play' : 'pause' })}${btn('Finish', 'finish', { kind: 'primary', icon: 'check' })}</div>`;
  };
  const renderSteps = () => {
    const plan = s.sess.plan || [];
    const host = s.q('[data-region=steps]');
    if (!plan.length) { host.innerHTML = ''; return; }
    const doneN = plan.filter((p) => p.done).length;
    const current = plan.find((p) => !p.done);
    host.innerHTML = `<section class="ov-sec"><h4 class="ov-h">Plan <span class="ov-count">${doneN} of ${plan.length} done</span></h4><ul class="ov-steps">${plan.map((p) => `<li class="ov-step${p.done ? ' is-done' : ''}${p === current ? ' is-current' : ''}"><label><input type="checkbox" data-in="step" data-sid="${esc(p.id)}"${p.done ? ' checked' : ''}><span class="ov-step-main"><strong>${esc(p.title)}</strong><span class="ov-step-meta">${esc([p.kind, p.minutes ? `${p.minutes} min` : ''].filter(Boolean).join(' · '))}</span>${p === current && p.description ? `<span class="ov-step-desc">${esc(p.description)}</span>` : ''}</span></label></li>`).join('')}</ul></section>`;
  };
  const renderLog = () => {
    s.q('[data-region=log]').innerHTML = `<h4 class="ov-h">Log a practice question</h4>
      <div class="ov-log"><input type="text" maxlength="120" placeholder="Topic (optional)" aria-label="Topic of the question" data-in="logtopic">${btn('Got it', 'log-yes', { icon: 'check', cls: 'ov-yes' })}${btn('Missed', 'log-no', { icon: 'x', cls: 'ov-no' })}</div>
      <p class="ov-hint">A quick tally for questions you tried on your own. Cards you grade below count automatically.</p>`;
  };
  renderHead(); renderSteps(); renderLog();
  s.renderHead = renderHead;
  s.every(() => {
    const clockEl = s.q('[data-clock]');
    if (!clockEl) return;
    const el = sessionElapsed(s.sess);
    clockEl.textContent = F.clock(el);
    const bar = s.q('[data-bar]');
    if (bar) bar.style.width = `${clamp((el / (Math.max(1, s.sess.plannedMinutes || 25) * 60)) * 100, 0, 100)}%`;
  }, 1000);

  const updateSession = (sess) => { if (sess) { s.sess = sess; renderHead(); } };
  s.acts.toggle = (b) => busy(b, async () => {
    try {
      const path = s.sess.status === 'active' ? 'pause' : 'resume';
      const r = await api(`/api/sessions/${encodeURIComponent(s.sess.id)}/${path}`, { method: 'POST', body: {} });
      s.needsRefresh = true;
      updateSession(r.session);
      s.say(path === 'pause' ? 'Paused.' : 'Resumed.');
      s.focus('[data-act=toggle]');
    } catch (e) { toast(errText(e), 'error'); }
  });
  s.inputs.step = (el) => {
    const sid = el.dataset.sid;
    api(`/api/sessions/${encodeURIComponent(s.sess.id)}/steps`, { method: 'POST', body: { stepId: sid, done: el.checked } })
      .then((r) => { if (!s.alive) return; s.sess = r.session; s.needsRefresh = true; renderHead(); renderSteps(); })
      .catch((e) => { toast(errText(e), 'error'); el.checked = !el.checked; });
  };
  const log = (correct, b) => busy(b, async () => {
    const topicEl = s.q('[data-in=logtopic]');
    try {
      const r = await api(`/api/sessions/${encodeURIComponent(s.sess.id)}/attempts`, { method: 'POST', body: { topic: trim(topicEl && topicEl.value), correct, confidence: 0.6 } });
      s.needsRefresh = true;
      updateSession(r.session);
      if (topicEl) topicEl.value = '';
      s.say(correct ? 'Logged as correct.' : 'Logged as missed.');
    } catch (e) { toast(errText(e), 'error'); }
  });
  s.acts['log-yes'] = (b) => log(true, b);
  s.acts['log-no'] = (b) => log(false, b);
  s.acts.finish = () => sessionReflect(s);
  s.acts.cancel = (b) => armed(s, b, 'Tap again to cancel (time you logged is kept)', async () => {
    try {
      await api(`/api/sessions/${encodeURIComponent(s.sess.id)}`, { method: 'DELETE' });
      toast('Session cancelled.');
      C.refresh('all');
      s.params = { ...s.params, id: '' };
      await loadSessions(s);
      if (s.alive) sessionPicker(s);
    } catch (e) { toast(errText(e), 'error'); }
  });

  // cards for this session
  const host = s.q('[data-region=cards]');
  const dueList = ((s.sd && s.sd.reviews) || [])
    .filter((w) => w.isDue && (!x.subjectId || w.review.subjectId === x.subjectId))
    .sort((a, b) => a.review.due.localeCompare(b.review.due)).slice(0, 12);
  bindCardActs(s);
  if (!dueList.length) {
    host.innerHTML = `<p class="ov-hint">No cards are due${x.subjectId ? ' for this class' : ''}. Ask Chalk for a few questions to practice.</p><div class="ov-row">${btn('Ask Chalk for practice questions', 'practice', { small: true })}</div>`;
    s.acts.practice = () => afterAsk(s, `Quiz me on ${x.title}.`, x.subjectId ? { tutor: x.subjectId } : undefined);
  } else {
    s.runner = cardRunner(s, host, {
      cards: dueList.map(cardFromReview), sessionId: x.id, compact: true, autofocus: false,
      onSession: (sess) => { s.sess = { ...s.sess, ...sess }; renderHead(); },
      onDone: (sum) => { host.innerHTML = `<div class="ov-mini-done">${ico('checkCircle', 20)}<span>${esc(plural(sum.count, 'card', 'cards'))} done · ${sum.recalled} recalled${sum.nextDue ? ` · ${esc(comeBack(sum.nextDue))}` : ''}</span></div>`; },
    });
    s.runner.render();
  }
  s.keyHandler = (e) => (s.runner ? s.runner.key(e) : false);
  s.focus('[data-act=toggle]');
}

function sessionReflect(s) {
  const x = s.sess;
  const conf = x.confidenceBefore != null ? Math.round(x.confidenceBefore * 100) : 60;
  s.keyHandler = null;
  s.html(`<form class="ov-reflect" data-form="reflect">
    <div class="ov-eyebrow">Almost done</div>
    <h3 class="ov-sess-title">How did that go?</h3>
    <p class="ov-sub">A short honest look makes the next session better.</p>
    <label class="ov-field"><span>How confident do you feel now? <output id="ov-conf-out">${conf}%</output></span><input type="range" name="conf" min="0" max="100" value="${conf}" data-in="conf" aria-label="Confidence"></label>
    <label class="ov-field"><span>What went well?</span><textarea name="well" rows="2" maxlength="500" placeholder="Even small things count."></textarea></label>
    <label class="ov-field"><span>What was hard or still unclear?</span><textarea name="hard" rows="2" maxlength="500" placeholder="This shapes the next plan."></textarea></label>
    <details class="ov-more"><summary>More</summary>
      <label class="ov-field"><span>What did you mostly do?</span><select name="strategy">${selectOptions([['Retrieval practice', 'Retrieval practice (recall, practice questions)'], ['Spaced review', 'Spaced review of older material'], ['Interleaved practice', 'Interleaved practice (mixed problems)'], ['Worked examples', 'Worked examples'], ['Self-explanation', 'Self-explanation'], ['Rereading or highlighting', 'Rereading or highlighting'], ['Other', 'Other']], 'Retrieval practice')}</select></label>
      <label class="ov-field"><span>Anything else?</span><input type="text" name="note" maxlength="500"></label>
    </details>
    <div id="ov-reflect-msg"></div>
    <div class="ov-done-actions"><button type="submit" class="btn primary"><span>Finish session</span></button>${btn('Back to session', 'back', { kind: 'ghost' })}</div>
  </form>`);
  s.inputs.conf = (el) => { const o = s.q('#ov-conf-out'); if (o) o.textContent = `${el.value}%`; };
  s.acts.back = () => sessionRunner(s);
  s.forms.reflect = (form) => {
    const fd = new FormData(form);
    const submit = form.querySelector('[type=submit]');
    busy(submit, async () => {
      try {
        const r = await api(`/api/sessions/${encodeURIComponent(x.id)}/complete`, { method: 'POST', body: {
          wentWell: trim(fd.get('well')), wasHard: trim(fd.get('hard')), strategyUsed: fd.get('strategy') || 'Other',
          confidenceAfter: Number(fd.get('conf')) / 100, note: trim(fd.get('note')),
        } });
        s.needsRefresh = false;
        C.refresh('all');
        toast('Session saved.', 'success');
        if (s.alive) sessionDone(s, r.completion || {});
      } catch (e) {
        const box = s.q('#ov-reflect-msg');
        if (box) box.innerHTML = `<p class="ov-notice ov-notice-bad" role="alert">${esc(errText(e))}</p>`;
      }
    });
  };
  s.focus('textarea[name=well]');
}

function sessionDone(s, c) {
  const x = c.session || s.sess || {};
  const mins = Math.max(1, Math.round((x.accumulatedSecs || 0) / 60));
  const acc = x.questionsAnswered ? Math.round((x.questionsCorrect / x.questionsAnswered) * 100) : null;
  const sum = [`${mins} min`, `${x.questionsAnswered || 0} logged`, acc == null ? '' : `${acc}% correct`].filter(Boolean).join(' · ');
  s.html(`<div class="ov-done">
    <div class="ov-done-mark" aria-hidden="true">${ico('checkCircle', 44)}</div>
    <h3 class="ov-done-title">Session done.</h3>
    <p class="ov-done-sum">${esc(sum)}</p>
    ${c.encouragement ? `<p class="ov-done-msg">${esc(c.encouragement)}</p>` : ''}
    ${(c.milestones || []).length ? `<ul class="ov-plainlist ov-milestones">${c.milestones.map((m) => `<li><strong>${esc(m.title)}</strong><span>${esc(m.detail)}</span></li>`).join('')}</ul>` : ''}
    <div class="ov-done-actions">${btn('Done', 'close', { kind: 'primary' })}${btn('What should I do next?', 'next-up', { kind: 'ghost' })}</div>
  </div>`);
  s.acts.close = () => s.close();
  s.acts['next-up'] = () => afterAsk(s, 'What should I study next?');
  s.say(`Session complete. ${sum}.`);
  s.focus('.ov-done-actions .btn');
}

function sessionPicker(s) {
  const d = s.sd || { sessions: [], reviews: [], reviewStats: {} };
  s.title('Study session');
  const sessions = d.sessions || [];
  const active = sessions.find((x) => x.status === 'active' || x.status === 'paused');
  const scheduled = sessions.filter((x) => x.status === 'scheduled' || x.status === 'suggested').sort((a, b) => (a.scheduledDate || '').localeCompare(b.scheduledDate || '') || (a.scheduledTime || '').localeCompare(b.scheduledTime || '')).slice(0, 6);
  const dueN = (d.reviewStats && d.reviewStats.due) || 0;
  const sug = !active && d.suggestion;
  const profMin = (C.S.profile && C.S.profile.sessionMinutes) || 25;
  const defaultMin = Number(s.params.minutes) || ([15, 25, 45, 60].includes(profMin) ? profMin : 25);
  s.html(`<div class="ov-sess">
    ${active ? `<section class="ov-callout ov-callout-live"><div><div class="ov-eyebrow">${active.status === 'paused' ? 'Paused' : 'In progress'}</div><strong>${esc(active.title)}</strong><span class="ov-sub">${esc(F.clock(sessionElapsed(active)))} so far</span></div>${btn('Continue', 'open', { kind: 'primary', data: { id: active.id } })}</section>` : ''}
    ${sug ? `<section class="ov-callout"><div><div class="ov-eyebrow">Suggested for you</div><strong>${esc(sug.title)}</strong><span class="ov-sub">${esc(sug.reason)} · ${esc(plural(sug.minutes, 'minute', 'minutes'))}</span></div>${btn('Start now', 'start-sug', { kind: 'primary', icon: 'play' })}</section>` : ''}
    ${dueN ? `<button type="button" class="ov-rowlink" data-act="review"><span>${ico('deck', 18)}</span><span><strong>${esc(plural(dueN, 'card', 'cards'))} due</strong><em>Quick flashcard review, no timer</em></span>${ico('right', 16)}</button>` : ''}
    ${scheduled.length ? `<section class="ov-sec"><h4 class="ov-h">Scheduled</h4><ul class="ov-list">${scheduled.map((x) => `<li class="ov-item"><div class="ov-item-main"><strong>${esc(x.title)}</strong><span>${esc([sessionWhen(x), sessionMeta(x)].filter(Boolean).join(' · '))}</span></div>${btn('Start', 'open', { small: true, kind: 'soft', data: { id: x.id } })}${iconBtn('x', 'cancel-sched', `Cancel ${x.title}`, { small: true, data: { id: x.id } })}</li>`).join('')}</ul></section>` : ''}
    <details class="ov-sec ov-newbox"${(active || sug || scheduled.length) ? '' : ' open'}><summary class="btn soft small">${ico('plus', 14)}<span>${active ? 'Plan another session' : 'New session'}</span></summary>
    <form class="ov-newsess" data-form="newsess" autocomplete="off">
      <div class="ov-fields">
        ${field('Class', `<select name="subject">${classOptions(s.params.subjectId || '')}</select>`)}
        <div class="ov-field"><span>Length</span><div class="ov-seg" role="radiogroup" aria-label="Length">${[15, 25, 45, 60].map((m) => `<label><input type="radio" name="minutes" value="${m}"${m === defaultMin ? ' checked' : ''}><span>${m} min</span></label>`).join('')}</div></div>
        ${field('What to focus on', `<input type="text" name="title" maxlength="160" placeholder="Optional. Chalk will name it for you." value="${esc(s.params.title || '')}">`, { full: true })}
      </div>
      <details class="ov-more"><summary>More options</summary>
        <div class="ov-fields">
          ${field('Topics', '<input type="text" name="topics" placeholder="Comma separated. Due cards are used by default.">', { full: true })}
          ${field('Date', `<input type="date" name="date" value="${esc(F.todayISO())}">`)}
          ${field('Time', '<input type="time" name="time">')}
        </div>
      </details>
      <div id="ov-new-msg"></div>
      <div class="ov-done-actions"><button type="submit" class="btn primary"><span>Start now</span></button>${btn('Schedule for later', 'schedule', { kind: 'ghost' })}</div>
    </form></details>
  </div>`);
  s.keyHandler = null;
  s.acts.open = (b) => { s.params = { ...s.params, id: b.dataset.id }; const x = sessions.find((z) => z.id === b.dataset.id); if (x) routeSession(s, x); };
  s.acts.review = () => C.overlay.open('study', { kind: 'review' });
  s.acts['cancel-sched'] = (b) => armed(s, b, 'Cancel?', async () => {
    try {
      await api(`/api/sessions/${encodeURIComponent(b.dataset.id)}`, { method: 'DELETE' });
      toast('Session cancelled.');
      C.refresh('all');
      await loadSessions(s);
      if (s.alive) sessionPicker(s);
    } catch (e) { toast(errText(e), 'error'); }
  });
  const create = async ({ startNow, force, body }) => {
    const msg = s.q('#ov-new-msg');
    if (startNow && active) { msg.innerHTML = '<p class="ov-notice ov-notice-bad" role="alert">Finish or cancel your current session first.</p>'; return; }
    try {
      const r = await api('/api/sessions', { method: 'POST', body: { ...body, force: !!force } });
      s.needsRefresh = true;
      if (startNow) {
        const st = await api(`/api/sessions/${encodeURIComponent(r.session.id)}/start`, { method: 'POST', body: {} });
        if (!s.alive) return;
        s.sess = st.session;
        toast('Session started.', 'success');
        await loadSessions(s).catch(() => null);
        if (s.alive) sessionRunner(s);
      } else {
        toast('Session scheduled.', 'success');
        C.refresh('all');
        await loadSessions(s);
        if (s.alive) sessionPicker(s);
      }
    } catch (e) {
      if (e.status === 409 && e.data && e.data.conflicts && !force) {
        msg.innerHTML = `<div class="ov-notice ov-notice-bad" role="alert">${esc(e.data.error || 'That overlaps with something on your calendar.')}<ul>${e.data.conflicts.map((c) => `<li>${esc(c.title)} · ${esc(F.date(c.date))} ${esc(c.startTime ? F.time(c.startTime) : '')}</li>`).join('')}</ul>${btn('Schedule anyway', 'force', { small: true, kind: 'danger' })}</div>`;
        s.acts.force = () => create({ startNow, force: true, body });
      } else msg.innerHTML = `<p class="ov-notice ov-notice-bad" role="alert">${esc(errText(e))}</p>`;
    }
  };
  const readForm = (later) => {
    const f = s.q('form[data-form=newsess]');
    const fd = new FormData(f);
    return {
      subjectId: fd.get('subject') || null, title: trim(fd.get('title')), minutes: Number(fd.get('minutes')) || 25,
      date: later ? (fd.get('date') || F.todayISO()) : F.todayISO(), time: later ? (fd.get('time') || null) : null, topics: splitList(fd.get('topics')),
    };
  };
  s.forms.newsess = (form) => busy(form.querySelector('[type=submit]'), () => create({ startNow: true, body: readForm(false) }));
  s.acts.schedule = (b) => busy(b, () => create({ startNow: false, body: readForm(true) }));
  s.acts['start-sug'] = (b) => busy(b, () => create({ startNow: true, body: { subjectId: sug.subjectId || null, title: sug.title, minutes: sug.minutes, date: F.todayISO(), time: null, topics: [] } }));
  s.focus(active ? '[data-act=open]' : (sug ? '[data-act=start-sug]' : 'select[name=subject]'));
}

// ---------------------------------------------------------------------------------------
// PLAN: a calm week list (default) or month grid, AI suggestions on top, one-tap Prepare
// params: { date?, eventId?, proposalId?, view?: 'week'|'month' }
// ---------------------------------------------------------------------------------------

const KIND_META = {
  exam: { label: 'Exam', color: 'var(--danger)', tone: 'bad' },
  assignment: { label: 'Due', color: 'var(--blue)', tone: 'info' },
  study: { label: 'Study', color: 'var(--accent)', tone: 'accent' },
  commitment: { label: 'Commitment', color: 'var(--gold)', tone: 'warn' },
  other: { label: 'Event', color: 'var(--muted)', tone: '' },
  session: { label: 'Study session', color: 'var(--accent)', tone: 'accent' },
};
const REMINDERS = [['', 'No reminder'], ['10', '10 minutes before'], ['30', '30 minutes before'], ['60', '1 hour before'], ['1440', '1 day before'], ['2880', '2 days before']];

const planWeekStart = () => (Number((C.S.settings || {}).weekStart) === 1 ? 1 : 0);
function startOfWeekISO(dateStr) {
  const d = F.parseISO(dateStr) || new Date();
  const diff = (d.getDay() - planWeekStart() + 7) % 7;
  return F.isoDate(F.addDays(d, -diff));
}
function monthGrid(anchorStr) {
  const a = F.parseISO(anchorStr) || new Date();
  const first = new Date(a.getFullYear(), a.getMonth(), 1, 12);
  const start = F.parseISO(startOfWeekISO(F.isoDate(first)));
  const days = new Date(a.getFullYear(), a.getMonth() + 1, 0).getDate();
  const offset = Math.round((first - start) / 86400000);
  const weeks = Math.ceil((offset + days) / 7);
  return { month: a.getMonth(), year: a.getFullYear(), start: F.isoDate(start), end: F.isoDate(F.addDays(start, weeks * 7 - 1)), cells: weeks * 7 };
}
function planRange(st) {
  if (st.view === 'month') { const g = monthGrid(st.anchor); return { from: g.start, to: g.end }; }
  const from = startOfWeekISO(st.anchor);
  return { from, to: F.isoDate(F.addDays(F.parseISO(from), 6)) };
}

function planItems(data) {
  const out = [];
  for (const e of (data && data.events) || []) {
    out.push({ type: 'event', id: e.id, date: e.date, title: e.title, kind: KIND_META[e.kind] ? e.kind : 'other', start: e.startTime || '', end: e.endTime || '', subjectId: e.subjectId || '', completed: !!e.completed, confirmed: e.confirmed !== false, source: e.source || 'user', recurring: !!(e.recurrence && e.recurrence !== 'none'), raw: e });
  }
  for (const x of (data && data.sessions) || []) {
    if (!x.scheduledDate) continue;
    out.push({ type: 'session', id: x.id, date: x.scheduledDate, title: x.title, kind: 'session', start: x.scheduledTime || '', end: '', subjectId: x.subjectId || '', completed: x.status === 'completed', confirmed: true, source: 'session', status: x.status, minutes: x.plannedMinutes, raw: x });
  }
  const rank = (i) => (i.kind === 'exam' ? 0 : i.kind === 'assignment' ? 1 : 2);
  return out.sort((a, b) => a.date.localeCompare(b.date) || (a.start || '99:99').localeCompare(b.start || '99:99') || rank(a) - rank(b) || a.title.localeCompare(b.title));
}

function itemRow(it, today) {
  const meta = KIND_META[it.kind] || KIND_META.other;
  const color = subjectColor(it.subjectId) || meta.color;
  const cls = it.subjectId ? subjectName(it.subjectId) : '';
  const upcoming = it.date >= today && !it.completed;
  const canPrep = it.type === 'event' && (it.kind === 'assignment' || it.kind === 'exam') && upcoming;
  const canStart = it.type === 'session' && (it.status === 'scheduled' || it.status === 'active' || it.status === 'paused');
  const canCheck = it.type === 'event' && !it.recurring;
  const sub = [cls, it.type === 'session' ? `Study session${it.minutes ? ` · ${it.minutes} min` : ''}` : meta.label, it.source === 'canvas' ? 'Canvas' : '', it.recurring ? 'Repeats' : ''].filter(Boolean).join(' · ');
  const time = it.start ? F.time(it.start) + (it.end ? ` – ${F.time(it.end)}` : '') : 'All day';
  return `<li class="ov-ev${it.completed ? ' is-done' : ''}${it.kind === 'exam' ? ' is-exam' : ''}" style="--c:${esc(color)}">
    ${canCheck ? `<button type="button" class="ov-tick" data-act="tick" data-id="${esc(it.id)}" data-date="${esc(it.date)}" aria-pressed="${it.completed}" aria-label="${it.completed ? 'Mark not done' : 'Mark done'}: ${esc(it.title)}">${ico(it.completed ? 'checkCircle' : 'circle', 20)}</button>` : `<span class="ov-tick-gap" aria-hidden="true">${ico(it.type === 'session' ? 'timer' : 'repeat', 15)}</span>`}
    <button type="button" class="ov-ev-body" data-act="open-item" data-type="${it.type}" data-id="${esc(it.id)}" data-date="${esc(it.date)}">
      <span class="ov-ev-time">${esc(time)}</span>
      <span class="ov-ev-text"><strong>${esc(it.title)}</strong><span class="ov-ev-sub">${esc(sub)}</span>${!it.confirmed || (it.type === 'session' && it.status === 'completed') ? `<span class="ov-ev-tags">${!it.confirmed ? chip('Date to confirm', 'warn') : ''}${it.type === 'session' && it.status === 'completed' ? chip('Done', 'ok') : ''}</span>` : ''}</span>
    </button>
    ${canPrep ? btn('Prepare', 'prepare', { small: true, kind: 'soft', data: { title: it.title }, title: `Ask Chalk to get you ready for ${it.title}` }) : ''}
    ${canStart ? btn(it.status === 'scheduled' ? 'Start' : 'Continue', 'start-session', { small: true, kind: 'soft', data: { id: it.id } }) : ''}
  </li>`;
}

function propSummary(p, events) {
  const e = p.event || {};
  const when = (x) => (x && x.date ? `${F.date(x.date, { weekday: 'short' })}${x.startTime ? ` at ${F.time(x.startTime)}` : ''}` : '');
  const orig = p.eventId ? (events || []).find((x) => x.id === p.eventId) : null;
  if (p.action === 'delete') return { head: `Remove “${(orig && orig.title) || e.title || 'this event'}”`, when: orig ? when(orig) : '' };
  if (p.action === 'update') {
    const title = e.title || (orig && orig.title) || 'this event';
    if (orig && (orig.date !== e.date || (orig.startTime || '') !== (e.startTime || ''))) return { head: `Move “${title}”`, when: `${when(orig)} → ${when(e)}` };
    return { head: `Update “${title}”`, when: when(e) };
  }
  const end = e.endTime ? ` – ${F.time(e.endTime)}` : '';
  return { head: `Add “${e.title || 'event'}”`, when: `${when(e)}${end}` };
}

const planOverlay = createOverlay('plan', (s) => {
  const p = s.params;
  const today = F.todayISO();
  const st = {
    view: p.view === 'month' ? 'month' : 'week',
    anchor: (p.date && F.parseISO(p.date) ? p.date : today),
    selected: (p.date && F.parseISO(p.date) ? p.date : today),
    data: null, proposals: [], mode: 'list', loadId: 0, flash: p.proposalId || '',
  };
  s.pl = st;
  s.title('Plan');
  s.html(skel(5));
  s.dirty = null;

  const setActions = () => {
    if (st.mode !== 'list') { s.actions(''); return; }
    const wrap = document.createElement('div');
    wrap.className = 'ov-hdr-actions';
    wrap.innerHTML = `${canvasConnected() ? btn('Sync Canvas', 'sync', { small: true, kind: 'ghost', icon: 'sync' }) : ''}${btn('Add', 'add', { small: true, kind: 'primary', icon: 'plus' })}`;
    wrap.addEventListener('click', (e) => {
      const b = e.target.closest('[data-act]');
      if (b && s.acts[b.dataset.act]) s.acts[b.dataset.act](b, e);
    });
    s.actions(wrap);
  };

  const load = async (quiet) => {
    const id = ++st.loadId;
    const { from, to } = planRange(st);
    if (!quiet) s.view.setAttribute('aria-busy', 'true');
    try {
      const d = await api(`/api/calendar?from=${from}&to=${to}`);
      if (!s.alive || id !== st.loadId) return;
      st.data = d;
      st.proposals = (d.proposals || []).filter((x) => x.status === 'pending');
    } catch (e) {
      if (!s.alive || id !== st.loadId) return;
      if (!st.data) { failView(s, e, () => { s.html(skel(5)); load(); }); return; }
      toast(errText(e), 'error');
    } finally { if (s.alive) s.view.removeAttribute('aria-busy'); }
    if (st.mode === 'list') renderList();
  };
  st.reload = load;

  // ---- list rendering ----
  const navLabel = () => {
    if (st.view === 'month') { const g = monthGrid(st.anchor); return new Date(g.year, g.month, 1).toLocaleDateString(undefined, { month: 'long', year: 'numeric' }); }
    const { from, to } = planRange(st);
    const a = F.parseISO(from), b = F.parseISO(to);
    const sameMonth = a.getMonth() === b.getMonth();
    return `${F.date(from)} – ${sameMonth ? b.getDate() : F.date(to)}`;
  };
  const navSub = () => {
    if (st.view !== 'week') return '';
    const { from, to } = planRange(st);
    if (today >= from && today <= to) return 'This week';
    const diff = Math.round((F.parseISO(from) - F.parseISO(startOfWeekISO(today))) / 604800000);
    return diff === 1 ? 'Next week' : diff === -1 ? 'Last week' : '';
  };

  const proposalsHTML = () => {
    if (!st.proposals.length) return '';
    const events = (st.data && st.data.events) || [];
    return `<section class="ov-sugg" aria-label="Chalk suggestions"><h4 class="ov-h">${ico('spark', 14)}Chalk suggests</h4>${st.proposals.map((pr) => {
      const sm = propSummary(pr, events);
      return `<article class="ov-prop${st.flash === pr.id ? ' is-flash' : ''}" data-pid="${esc(pr.id)}" id="ov-prop-${esc(pr.id)}">
        <div class="ov-prop-main"><strong>${esc(sm.head || pr.summary)}</strong>${sm.when ? `<span class="ov-prop-when">${esc(sm.when)}</span>` : ''}${pr.reason ? `<p>${esc(pr.reason)}</p>` : ''}</div>
        <div class="ov-prop-actions">${btn('Approve', 'approve', { small: true, kind: 'primary', data: { id: pr.id } })}${btn('Not now', 'decline', { small: true, kind: 'ghost', data: { id: pr.id } })}</div>
        <div class="ov-prop-msg" data-msg="${esc(pr.id)}" aria-live="polite"></div>
      </article>`;
    }).join('')}</section>`;
  };

  const toolbarHTML = () => `<div class="ov-plan-top">
    <div class="ov-nav">
      ${iconBtn('left', 'prev', st.view === 'month' ? 'Previous month' : 'Previous week')}
      <div class="ov-nav-label"><h3>${esc(navLabel())}</h3>${navSub() ? `<span>${esc(navSub())}</span>` : ''}</div>
      ${iconBtn('right', 'next', st.view === 'month' ? 'Next month' : 'Next week')}
      ${btn('Today', 'today', { small: true })}
    </div>
    <div class="ov-seg" role="group" aria-label="Calendar view"><button type="button" data-act="view" data-v="week" aria-pressed="${st.view === 'week'}">Week</button><button type="button" data-act="view" data-v="month" aria-pressed="${st.view === 'month'}">Month</button></div>
  </div>`;

  const weekHTML = (items) => {
    const { from } = planRange(st);
    const byDate = new Map();
    for (const it of items) { if (!byDate.has(it.date)) byDate.set(it.date, []); byDate.get(it.date).push(it); }
    let html = '';
    let any = false;
    for (let i = 0; i < 7; i++) {
      const date = F.isoDate(F.addDays(F.parseISO(from), i));
      const list = byDate.get(date) || [];
      if (list.length) any = true;
      const isToday = date === today;
      const rel = F.relativeDay(date);
      const longName = F.parseISO(date).toLocaleDateString(undefined, { weekday: 'long', month: 'short', day: 'numeric' });
      html += `<section class="ov-day${isToday ? ' is-today' : ''}${date < today ? ' is-past' : ''}${list.length ? '' : ' is-empty'}" data-date="${date}" aria-label="${esc(longName)}">
        <header class="ov-day-head"><h4>${isToday ? 'Today' : esc(F.parseISO(date).toLocaleDateString(undefined, { weekday: 'long' }))}<span>${esc(F.date(date))}${!isToday && (rel === 'Tomorrow' || rel === 'Yesterday') ? ` · ${esc(rel)}` : ''}</span></h4>${list.length ? '' : '<em>Nothing planned</em>'}<span class="ov-spacer"></span>${iconBtn('plus', 'add-day', `Add something on ${longName}`, { small: true, data: { date } })}</header>
        ${list.length ? `<ul class="ov-evs">${list.map((it) => itemRow(it, today)).join('')}</ul>` : ''}
      </section>`;
    }
    if (!any) {
      html = `<div class="ov-plan-empty">${empty({ icon: 'calendar', title: 'A quiet week', text: 'Nothing is planned yet. Add a deadline or ask Chalk to build a plan.', actions: `${btn('Add something', 'add', { kind: 'primary' })}${btn('Plan my week', 'plan-week', { kind: 'ghost' })}` })}</div>${html}`;
    }
    return `<div class="ov-days">${html}</div>`;
  };

  const monthHTML = (items) => {
    const g = monthGrid(st.anchor);
    const byDate = new Map();
    for (const it of items) { if (!byDate.has(it.date)) byDate.set(it.date, []); byDate.get(it.date).push(it); }
    const names = ['Sun', 'Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat'];
    const ws = planWeekStart();
    const wd = names.slice(ws).concat(names.slice(0, ws));
    let cells = '';
    for (let i = 0; i < g.cells; i++) {
      const d = F.addDays(F.parseISO(g.start), i);
      const date = F.isoDate(d);
      const list = byDate.get(date) || [];
      const dots = list.slice(0, 4).map((it) => `<i style="background:${esc(subjectColor(it.subjectId) || (KIND_META[it.kind] || KIND_META.other).color)}"></i>`).join('');
      const hasExam = list.some((it) => it.kind === 'exam');
      cells += `<button type="button" class="ov-cal-cell${d.getMonth() !== g.month ? ' is-out' : ''}${date === today ? ' is-today' : ''}${date === st.selected ? ' is-sel' : ''}" data-act="pick-day" data-date="${date}" aria-pressed="${date === st.selected}" aria-label="${esc(F.dateLong(date))}${list.length ? `, ${plural(list.length, 'item', 'items')}` : ', nothing planned'}">
        <span class="ov-cal-n">${d.getDate()}</span><span class="ov-cal-dots">${dots}${list.length > 4 ? `<b>+${list.length - 4}</b>` : ''}</span>${hasExam ? '<span class="ov-cal-flag" aria-hidden="true"></span>' : ''}
      </button>`;
    }
    const sel = st.selected;
    const selItems = byDate.get(sel) || [];
    return `<div class="ov-cal"><div class="ov-cal-wd" aria-hidden="true">${wd.map((n) => `<span>${n}</span>`).join('')}</div><div class="ov-cal-grid">${cells}</div></div>
      <section class="ov-sel" aria-live="polite"><header class="ov-day-head"><h4>${esc(F.relativeDay(sel) === 'Today' ? 'Today' : F.parseISO(sel).toLocaleDateString(undefined, { weekday: 'long' }))}<span>${esc(F.date(sel))}</span></h4><span class="ov-spacer"></span>${btn('Add event', 'add-day', { small: true, icon: 'plus', data: { date: sel } })}</header>
      ${selItems.length ? `<ul class="ov-evs">${selItems.map((it) => itemRow(it, today)).join('')}</ul>` : '<p class="ov-hint ov-sel-empty">Nothing planned on this day.</p>'}</section>`;
  };

  const renderList = () => {
    st.mode = 'list';
    s.wide(false);
    setActions();
    const items = planItems(st.data);
    s.html(`${toolbarHTML()}${proposalsHTML()}${st.view === 'week' ? weekHTML(items) : monthHTML(items)}`);
    s.keyHandler = null;
    if (st.flash) {
      const el = s.q(`#ov-prop-${CSS.escape(st.flash)}`);
      if (el) { el.scrollIntoView({ block: 'nearest' }); } else { toast('That suggestion was already handled.'); }
      st.flash = '';
    }
  };
  s.renderList = renderList;

  // ---- navigation ----
  const shift = (dir) => {
    if (st.view === 'month') { const a = F.parseISO(st.anchor); const n = new Date(a.getFullYear(), a.getMonth() + dir, 1, 12); st.anchor = F.isoDate(n); st.selected = F.isoDate(n); }
    else { st.anchor = F.isoDate(F.addDays(F.parseISO(startOfWeekISO(st.anchor)), 7 * dir)); }
    load();
    renderIfData();
  };
  const renderIfData = () => { if (st.data) { const lab = s.q('.ov-nav-label h3'); if (lab) lab.textContent = navLabel(); } };
  s.acts.prev = () => shift(-1);
  s.acts.next = () => shift(1);
  s.acts.today = () => { st.anchor = today; st.selected = today; load(); renderIfData(); };
  s.acts.view = (b) => { st.view = b.dataset.v; if (st.view === 'month') st.selected = st.selected || st.anchor; load(); renderList(); };
  s.acts['pick-day'] = (b) => {
    st.selected = b.dataset.date;
    const d = F.parseISO(st.selected);
    const g = monthGrid(st.anchor);
    if (d.getMonth() !== g.month) { st.anchor = st.selected; load(); }
    renderList();
    s.focus(`[data-act=pick-day][data-date="${st.selected}"]`);
  };
  s.acts.add = () => openEditor(null, st.view === 'month' ? st.selected : (today >= planRange(st).from && today <= planRange(st).to ? today : planRange(st).from));
  s.acts['add-day'] = (b) => openEditor(null, b.dataset.date);
  s.acts['plan-week'] = () => afterAsk(s, 'Plan my study week.');
  s.acts.prepare = (b) => afterAsk(s, `Get me ready for ${b.dataset.title}`);
  s.acts['start-session'] = (b) => C.overlay.open('study', { kind: 'session', id: b.dataset.id });
  s.acts['open-item'] = (b) => {
    if (b.dataset.type === 'session') { C.overlay.open('study', { kind: 'session', id: b.dataset.id }); return; }
    const ev = ((st.data && st.data.events) || []).find((e) => e.id === b.dataset.id && e.date === b.dataset.date) || ((st.data && st.data.events) || []).find((e) => e.id === b.dataset.id);
    if (ev) openEditor({ ...ev, date: b.dataset.date || ev.date }, b.dataset.date);
  };
  s.acts.tick = (b) => busy(b, async () => {
    const ev = ((st.data && st.data.events) || []).find((e) => e.id === b.dataset.id);
    if (!ev) return;
    try {
      await api(`/api/calendar/${encodeURIComponent(ev.id)}`, { method: 'PATCH', body: { completed: !ev.completed } });
      toast(ev.completed ? 'Marked not done.' : 'Marked done.', 'success', 2200);
      C.refresh('week');
      await load(true);
    } catch (e) { toast(errText(e), 'error'); }
  });
  s.acts.sync = (b) => busy(b, async () => {
    const a = F.parseISO(st.view === 'month' ? st.anchor : planRange(st).from) || new Date();
    const month = `${a.getFullYear()}-${String(a.getMonth() + 1).padStart(2, '0')}`;
    try {
      const r = await api(`/api/calendar/sync-canvas?month=${encodeURIComponent(month)}`, { method: 'POST', body: {} });
      toast(`Canvas sync: ${r.imported || 0} new, ${r.updated || 0} updated. Dates Chalk had to guess are marked to confirm.`, 'success', 6000);
      C.refresh('week');
      await load(true);
    } catch (e) { toast(errText(e), 'error', 6000); }
  });

  // ---- proposals ----
  const resolve = (b, path, force, okMsg) => busy(b, async () => {
    const msg = s.q(`[data-msg="${CSS.escape(b.dataset.id)}"]`);
    try {
      await api(`/api/calendar/proposals/${encodeURIComponent(b.dataset.id)}/${path}`, { method: 'POST', body: path === 'approve' ? { force: !!force } : {} });
      toast(okMsg, path === 'approve' ? 'success' : undefined);
      C.refresh('week');
      await load(true);
    } catch (e) {
      if (path === 'approve' && e.status === 409 && !force && msg) {
        msg.innerHTML = `<div class="ov-notice ov-notice-warn">${esc(errText(e))} ${btn('Approve anyway', 'approve-force', { small: true, kind: 'danger', data: { id: b.dataset.id } })}</div>`;
      } else toast(errText(e), 'error', 5500);
    }
  });
  s.acts.approve = (b) => resolve(b, 'approve', false, 'Your plan is updated.');
  s.acts['approve-force'] = (b) => resolve(b, 'approve', true, 'Your plan is updated.');
  s.acts.decline = (b) => resolve(b, 'decline', false, 'Okay, skipped that one.');

  // ---- editor ----
  function openEditor(ev, date) {
    st.mode = 'edit';
    s.wide(false);
    setActions();
    const isNew = !ev || !ev.id;
    const e = ev || {};
    const src = e.source || 'user';
    const srcText = isNew ? 'Pick a date and add what you know. You can change it any time.'
      : src === 'canvas' ? 'From Canvas. Canvas is read-only, so changes stay here in Chalk.'
        : src === 'ai' ? 'Suggested by Chalk. Edit anything that is off.' : 'Added by you.';
    const unconfirmed = !isNew && e.confirmed === false;
    s.html(`<form class="ov-evform" data-form="event" autocomplete="off" novalidate>
      <button type="button" class="ov-back" data-act="back">${ico('left', 16)}<span>Back to plan</span></button>
      <h3 class="ov-ed-title">${isNew ? 'New event' : 'Edit event'}</h3>
      <p class="ov-sub">${esc(srcText)}${e.recurrence && e.recurrence !== 'none' ? ' This repeats, so changes apply to every occurrence.' : ''}</p>
      <div class="ov-fields">
        ${field('Title', `<input type="text" name="title" maxlength="180" required placeholder="e.g. Calculus problem set" value="${esc(e.title || '')}">`, { full: true })}
        ${field('Date', `<input type="date" name="date" required value="${esc(e.date || date || F.todayISO())}">`)}
        ${field('Type', `<select name="kind">${selectOptions([['assignment', 'Assignment (due)'], ['exam', 'Exam'], ['study', 'Study'], ['commitment', 'Commitment'], ['other', 'Other']], e.kind || 'assignment')}</select>`)}
        ${field('Starts', `<input type="time" name="start" value="${esc(e.startTime || '')}">`, { hint: 'optional' })}
        ${field('Ends', `<input type="time" name="end" value="${esc(e.endTime || '')}">`, { hint: 'optional' })}
        ${field('Class', `<select name="subject">${classOptions(e.subjectId || '', 'No class')}</select>`, { full: true })}
      </div>
      ${unconfirmed ? `<label class="ov-check ov-check-warn"><input type="checkbox" name="confirmed"><span>This date and time are right. (Chalk guessed them.)</span></label>` : ''}
      <details class="ov-more"${(e.notes || (e.recurrence && e.recurrence !== 'none') || e.reminderMinutes != null) ? ' open' : ''}><summary>More options</summary>
        <div class="ov-fields">
          ${field('Repeat', `<select name="recurrence" data-in="recur">${selectOptions([['none', 'Does not repeat'], ['daily', 'Every day'], ['weekdays', 'Weekdays'], ['weekly', 'Every week']], e.recurrence || 'none')}</select>`)}
          <label class="ov-field" data-until${(e.recurrence && e.recurrence !== 'none') ? '' : ' hidden'}><span>Repeat until <em>optional</em></span><input type="date" name="until" value="${esc(e.recurrenceUntil || '')}"></label>
          ${field('Reminder', `<select name="reminder">${selectOptions(REMINDERS.concat(e.reminderMinutes != null && !REMINDERS.some((r) => r[0] === String(e.reminderMinutes)) ? [[String(e.reminderMinutes), `${e.reminderMinutes} minutes before`]] : []), e.reminderMinutes == null ? '' : String(e.reminderMinutes))}</select>`)}
          ${field('Notes', `<textarea name="notes" rows="2" maxlength="1000">${esc(e.notes || '')}</textarea>`, { full: true })}
        </div>
        ${isNew ? '' : `<label class="ov-check"><input type="checkbox" name="completed"${e.completed ? ' checked' : ''}><span>Mark as done</span></label>`}
      </details>
      <div id="ov-ed-msg" aria-live="polite"></div>
      <div class="ov-ed-actions">
        <button type="submit" class="btn primary"><span>${isNew ? 'Add to plan' : 'Save'}</span></button>
        ${btn('Cancel', 'back', { kind: 'ghost' })}
        <span class="ov-spacer"></span>
        ${isNew ? '' : btn('Delete', 'delete', { kind: 'danger', small: true, data: { id: e.id } })}
      </div>
    </form>`);
    s.keyHandler = null;
    s.inputs.recur = (el) => { const u = s.q('[data-until]'); if (u) u.hidden = el.value === 'none'; };
    s.acts.back = () => { renderList(); s.focus(); };
    const payload = (form, force) => {
      const fd = new FormData(form);
      const body = {
        title: trim(fd.get('title')), date: fd.get('date') || '', startTime: fd.get('start') || '', endTime: fd.get('end') || '',
        kind: fd.get('kind') || 'assignment', subjectId: fd.get('subject') || '', notes: trim(fd.get('notes')),
        recurrence: fd.get('recurrence') || 'none', recurrenceUntil: fd.get('recurrence') === 'none' ? '' : (fd.get('until') || ''),
        reminderMinutes: fd.get('reminder') === '' || fd.get('reminder') == null ? null : Number(fd.get('reminder')), force: !!force,
      };
      if (isNew) body.confirmed = true;
      else {
        body.completed = !!form.querySelector('[name=completed]')?.checked;
        if (unconfirmed && form.querySelector('[name=confirmed]')?.checked) body.confirmed = true;
      }
      return body;
    };
    const save = (form, force) => {
      const msg = s.q('#ov-ed-msg');
      const body = payload(form, force);
      if (!body.title) { msg.innerHTML = '<p class="ov-notice ov-notice-bad" role="alert">Give it a title first.</p>'; form.querySelector('[name=title]').focus(); return; }
      if (!body.date) { msg.innerHTML = '<p class="ov-notice ov-notice-bad" role="alert">Choose a date.</p>'; return; }
      if (body.startTime && body.endTime && body.endTime <= body.startTime) { msg.innerHTML = '<p class="ov-notice ov-notice-bad" role="alert">The end time needs to be after the start time.</p>'; return; }
      return busy(form.querySelector('[type=submit]'), async () => {
        try {
          if (isNew) await api('/api/calendar', { method: 'POST', body });
          else await api(`/api/calendar/${encodeURIComponent(e.id)}`, { method: 'PATCH', body });
          toast(isNew ? 'Added to your plan.' : 'Saved.', 'success');
          C.refresh('week');
          st.anchor = body.date <= planRange(st).to && body.date >= planRange(st).from ? st.anchor : body.date;
          if (st.view === 'month') st.selected = body.date;
          st.mode = 'list';
          s.html(skel(5));
          await load();
          s.focus();
        } catch (err) {
          if (err.status === 409 && err.data && err.data.conflicts) {
            msg.innerHTML = `<div class="ov-notice ov-notice-warn" role="alert"><strong>${esc(err.data.error || 'That overlaps with something else.')}</strong><ul>${err.data.conflicts.map((c) => `<li>${esc(c.title)} · ${esc(F.date(c.date))}${c.startTime ? ` ${esc(F.time(c.startTime))}` : ''}</li>`).join('')}</ul>${btn('Save anyway', 'force', { small: true, kind: 'danger' })}</div>`;
            s.acts.force = () => save(form, true);
          } else msg.innerHTML = `<p class="ov-notice ov-notice-bad" role="alert">${esc(errText(err))}</p>`;
        }
      });
    };
    s.forms.event = (form) => save(form, false);
    s.acts.delete = (b) => armed(s, b, 'Tap again to delete', async () => {
      try {
        await api(`/api/calendar/${encodeURIComponent(e.id)}`, { method: 'DELETE' });
        toast('Event deleted.');
        C.refresh('week');
        st.mode = 'list';
        s.html(skel(5));
        await load();
      } catch (err) { toast(errText(err), 'error'); }
    });
    s.focus('input[name=title]');
  }
  s.openEditor = openEditor;

  // ---- boot ----
  const boot = async () => {
    await load();
    if (!s.alive || !st.data) return;
    if (p.eventId) {
      let ev = (st.data.events || []).find((x) => x.id === p.eventId);
      if (!ev) {
        try {
          const wide = await api(`/api/calendar?from=${F.isoDate(F.addDays(new Date(), -90))}&to=${F.isoDate(F.addDays(new Date(), 400))}`);
          ev = (wide.events || []).find((x) => x.id === p.eventId);
        } catch { /* fall through */ }
      }
      if (!s.alive) return;
      if (ev) {
        if (!(F.parseISO(ev.date) && st.anchor === ev.date)) { st.anchor = ev.date; st.selected = ev.date; }
        openEditor(ev, ev.date);
        load(true);
      } else toast('That event is no longer there.', 'error');
    }
  };
  boot();
});

// ---------------------------------------------------------------------------------------
// DOC: read a library item (file, note, link, Canvas import), find in it, edit it, act on it
// params: { id } | { new: true, subjectId?, kind: 'note'|'link' }
// ---------------------------------------------------------------------------------------

const DOC_TYPES = { syllabus: 'Syllabus', review_guide: 'Review guide', assignment: 'Assignment', slides: 'Slides', notes: 'Notes', worksheet: 'Worksheet' };
const MAX_READER_CHARS = 300000;

function docSource(d) {
  const tag = (x) => d.source === x || d.sourceKind === x || d.kind === x;
  if (tag('canvas')) return 'canvas';
  if (tag('ai') || tag('tutor') || tag('generated')) return 'ai';
  if (d.sourceKind === 'upload' || d.kind === 'upload' || d.fileName) return 'upload';
  return 'user';
}
function docKind(d) {
  if (docSource(d) === 'canvas') return 'canvas';
  if (d.kind === 'link' || d.sourceKind === 'link') return 'link';
  if (docSource(d) === 'upload') return 'file';
  return 'note';
}
const DOC_KIND_LABEL = { file: 'Uploaded file', canvas: 'From Canvas', note: 'Note', link: 'Link' };
function docStatus(d) {
  const x = d.processingStatus;
  if (x === 'failed' || x === 'error') return 'failed';
  if (x === 'skipped') return 'skipped';
  if (x === 'pending' || (!x && docKind(d) === 'file' && !trim(d.content))) return 'pending';
  return 'ready';
}
function fileSize(n) {
  if (!n) return '';
  if (n < 1024) return `${n} B`;
  if (n < 1048576) return `${Math.round(n / 1024)} KB`;
  return `${(n / 1048576).toFixed(1)} MB`;
}

const docOverlay = createOverlay('doc', (s) => {
  s.actions('');
  s.title(s.params.new ? 'Add to your library' : 'Document');
  s.html(skel(5));
  s.dirty = () => { if (s.needsRefresh) C.refresh('library'); };
  s.acts.close = () => s.close();
  if (s.params.new) { docForm(s, null); return undefined; }
  return docLoad(s, s.params.id);
});

async function docLoad(s, id) {
  s.html(skel(5));
  let data;
  try { data = await api('/api/files'); } catch (e) { failView(s, e, () => docLoad(s, id)); return; }
  if (!s.alive) return;
  const d = (data.documents || []).find((x) => x.id === id);
  if (!d) {
    s.title('Document');
    s.actions('');
    s.html(empty({ icon: 'file', title: 'That file isn’t here anymore', text: 'It may have been deleted.', actions: btn('Close', 'close', { kind: 'primary' }) }));
    return;
  }
  s.doc = d;
  docView(s);
}

function docView(s) {
  const d = s.doc;
  const kind = docKind(d);
  const status = docStatus(d);
  const cls = d.subjectName || (d.subjectId ? subjectName(d.subjectId) : '');
  const color = subjectColor(d.subjectId);
  const text = String(d.content || '');
  const url = safeUrl(d.url);
  const downloadable = kind === 'file' && typeof d.url === 'string' && d.url.startsWith('/');
  s.title(d.title || 'Document');
  const hdr = document.createElement('div');
  hdr.className = 'ov-hdr-actions';
  hdr.innerHTML = btn('Edit', 'edit', { small: true, kind: 'ghost', icon: 'edit' });
  hdr.addEventListener('click', (e) => { const b = e.target.closest('[data-act]'); if (b && s.acts[b.dataset.act]) s.acts[b.dataset.act](b, e); });
  s.actions(hdr);

  const facts = [DOC_TYPES[d.docType] || '', d.pages ? plural(d.pages, 'page', 'pages') : '', d.size ? fileSize(d.size) : '', d.textChars ? `${d.textChars.toLocaleString()} characters` : '', d.createdAt ? `Added ${F.date(F.isoDate(new Date(d.createdAt * 1000)))}` : ''].filter(Boolean);
  const statusChip = status === 'ready' ? '' : status === 'pending' ? chip('Reading…', 'warn') : status === 'failed' ? chip('Couldn’t read', 'bad') : chip('Not read', '');
  const tutorOpt = d.subjectId ? { tutor: d.subjectId } : undefined;
  const title = d.title || 'this document';

  let reader;
  if (status === 'pending') {
    reader = `<div class="ov-notice ov-notice-warn" role="status"><strong>Chalk is still reading this file.</strong> It will show up here as soon as the text is extracted.${d.processingNote ? `<br>${esc(d.processingNote)}` : ''}<div class="ov-row">${btn('Check again', 'recheck', { small: true })}</div></div>`;
  } else if (text.trim()) {
    const shown = text.length > MAX_READER_CHARS ? text.slice(0, MAX_READER_CHARS) : text;
    s.docText = shown;
    reader = `<div class="ov-find" role="search"><input type="search" class="ov-find-in" placeholder="Find in this ${kind === 'note' ? 'note' : 'document'}" aria-label="Find in document" data-in="find" autocomplete="off"><span class="ov-find-count" aria-live="polite" data-find-count></span>${iconBtn('up', 'find-prev', 'Previous match', { small: true })}${iconBtn('down', 'find-next', 'Next match', { small: true })}</div>
      <div class="ov-reader" tabindex="0" role="region" aria-label="Document text"></div>
      ${text.length > MAX_READER_CHARS ? `<p class="ov-hint">Showing the first ${MAX_READER_CHARS.toLocaleString()} characters.</p>` : ''}`;
  } else if (kind === 'link' && url) {
    reader = '';
  } else {
    reader = `<div class="ov-notice">${esc(d.processingNote || (status === 'failed' ? 'Chalk couldn’t read any text from this file.' : 'There is no text to show for this item.'))}</div>`;
  }

  s.html(`<div class="ov-docview">
    <div class="ov-chips ov-doc-chips">
      ${cls ? `<span class="ov-chip ov-chip-class">${color ? `<i class="ov-dot" style="background:${esc(color)}"></i>` : ''}${esc(cls)}</span>` : chip('No class yet')}
      ${chip(DOC_KIND_LABEL[kind] || 'Note', kind === 'canvas' ? 'info' : '')}${statusChip}
      ${d.folder ? `<span class="ov-chip">${ico('folder', 12)}${esc(d.folder)}</span>` : ''}
    </div>
    ${facts.length ? `<p class="ov-hint ov-doc-facts">${esc(facts.join(' · '))}</p>` : ''}
    ${url ? `<p class="ov-doc-link">${ico('link', 15)}<a href="${esc(url)}" target="_blank" rel="noopener noreferrer">${esc(url.length > 70 ? `${url.slice(0, 70)}…` : url)}</a></p>` : ''}
    ${downloadable ? `<p class="ov-doc-link">${ico('download', 15)}<a href="${esc(d.url)}" download>Download the original</a></p>` : ''}
    <div class="ov-doc-ai" role="group" aria-label="Ask Chalk about this document">
      ${btn('Make flashcards + quiz from this', 'ai-make', { kind: 'primary', icon: 'spark' })}
      ${btn('Summarize this', 'ai-sum', { kind: 'soft' })}
      ${btn('What will be on the test?', 'ai-test', { kind: 'soft' })}
    </div>
    ${reader}
    <div class="ov-doc-foot">${btn('Delete this item', 'delete', { kind: 'ghost', small: true, cls: 'ov-quiet-danger' })}</div>
  </div>`);
  s.keyHandler = null;
  s.acts.edit = () => docForm(s, d);
  s.acts.recheck = (b) => busy(b, async () => { await docLoad(s, d.id); });
  s.acts['ai-make'] = () => afterAsk(s, `Make flashcards and a quiz from “${title}”.`, tutorOpt);
  s.acts['ai-sum'] = () => afterAsk(s, `Summarize “${title}” for me.`, tutorOpt);
  s.acts['ai-test'] = () => afterAsk(s, `What will be on the test? Use “${title}” to tell me what to focus on.`, tutorOpt);
  s.acts.delete = (b) => armed(s, b, 'Tap again to delete for good', async () => {
    try {
      await api(`/api/documents/${encodeURIComponent(d.id)}`, { method: 'DELETE' });
      toast('Deleted.');
      s.needsRefresh = false;
      C.refresh('library', 'week');
      s.close();
    } catch (e) { toast(errText(e), 'error'); }
  });
  if (s.docText) docFind(s);
}

// in-page find: simple highlight search with next/previous
function docFind(s) {
  const reader = s.q('.ov-reader');
  const input = s.q('.ov-find-in');
  const count = s.q('[data-find-count]');
  const text = s.docText;
  const hay = text.toLowerCase();
  let marks = [];
  let cur = -1;
  const paint = (query) => {
    const q = lc(query).trim();
    cur = -1;
    if (!q) { reader.textContent = text; marks = []; count.textContent = ''; return; }
    const parts = [];
    let i = 0, idx, n = 0;
    while ((idx = hay.indexOf(q, i)) !== -1 && n < 3000) {
      parts.push(esc(text.slice(i, idx)), `<mark>${esc(text.slice(idx, idx + q.length))}</mark>`);
      i = idx + q.length; n += 1;
    }
    parts.push(esc(text.slice(i)));
    reader.innerHTML = parts.join('');
    marks = Array.from(reader.querySelectorAll('mark'));
    if (marks.length) go(0); else count.textContent = 'No matches';
  };
  const go = (i) => {
    if (!marks.length) return;
    if (cur >= 0 && marks[cur]) marks[cur].classList.remove('is-current');
    cur = (i + marks.length) % marks.length;
    const m = marks[cur];
    m.classList.add('is-current');
    count.textContent = `${cur + 1} of ${marks.length}${marks.length >= 3000 ? '+' : ''}`;
    const r = reader.getBoundingClientRect();
    const mr = m.getBoundingClientRect();
    reader.scrollTop += (mr.top - r.top) - r.height / 2 + mr.height / 2;
  };
  paint('');
  let timer = 0;
  s.inputs.find = (el) => { clearTimeout(timer); timer = setTimeout(() => paint(el.value), 120); };
  s.cleanups.push(() => clearTimeout(timer));
  s.acts['find-next'] = () => go(cur + 1);
  s.acts['find-prev'] = () => go(cur - 1);
  s.on(input, 'keydown', (e) => {
    if (e.key === 'Enter') { e.preventDefault(); e.stopPropagation(); if (marks.length) go(e.shiftKey ? cur - 1 : cur + 1); }
    else if (e.key === 'Escape' && input.value) { e.stopPropagation(); input.value = ''; paint(''); }
  });
}

// create or edit a note / link / file's details
function docForm(s, d) {
  const isNew = !d;
  const kind = d ? docKind(d) : (s.params.kind === 'link' ? 'link' : 'note');
  const editableText = isNew || kind === 'note' || kind === 'link';
  s.title(isNew ? 'Add to your library' : 'Edit details');
  s.actions('');
  s.keyHandler = null;
  s.html(`<form class="ov-docform" data-form="doc" autocomplete="off" novalidate>
    ${isNew ? '' : `<button type="button" class="ov-back" data-act="cancel">${ico('left', 16)}<span>Back</span></button>`}
    <h3 class="ov-ed-title">${isNew ? 'Add something Chalk can study from' : 'Edit details'}</h3>
    <p class="ov-sub">${isNew ? 'Notes and links are searchable by Chalk and by each class tutor.' : (editableText ? 'Change the title, the class or the text.' : 'You can rename this and move it to another class. The extracted text itself can’t be edited.')}</p>
    ${isNew ? `<div class="ov-field"><span>What are you adding?</span><div class="ov-seg" role="radiogroup" aria-label="Kind"><label><input type="radio" name="kind" value="note" data-in="dockind"${kind === 'note' ? ' checked' : ''}><span>Note</span></label><label><input type="radio" name="kind" value="link" data-in="dockind"${kind === 'link' ? ' checked' : ''}><span>Link</span></label></div></div>` : ''}
    <div class="ov-fields">
      ${field('Title', `<input type="text" name="title" maxlength="180" placeholder="${kind === 'link' ? 'Optional. We’ll use the web address.' : 'e.g. Chain rule summary'}" value="${esc(d ? d.title : '')}">`, { full: true })}
      ${field('Class', `<select name="subject">${classOptions(d ? (d.subjectId || '') : (s.params.subjectId || ''), 'No class')}</select>`, { full: true })}
      <label class="ov-field ov-full" data-urlrow${kind === 'link' ? '' : ' hidden'}><span>Web address</span><input type="url" name="url" placeholder="https://…" value="${esc(d && d.url ? d.url : '')}"></label>
      ${editableText ? `<label class="ov-field ov-full" data-textrow><span>Notes <em>optional</em></span><textarea name="content" rows="10" maxlength="20000" placeholder="Paste or write the material you want Chalk to learn from.">${esc(d ? d.content || '' : '')}</textarea></label>` : ''}
    </div>
    <div id="ov-doc-msg" aria-live="polite"></div>
    <div class="ov-ed-actions"><button type="submit" class="btn primary"><span>${isNew ? 'Save to library' : 'Save'}</span></button>${btn('Cancel', isNew ? 'close' : 'cancel', { kind: 'ghost' })}</div>
  </form>`);
  s.inputs.dockind = (el) => {
    if (!el.checked) return;
    const u = s.q('[data-urlrow]');
    if (u) u.hidden = el.value !== 'link';
  };
  s.acts.cancel = () => docView(s);
  s.forms.doc = (form) => {
    const fd = new FormData(form);
    const msg = s.q('#ov-doc-msg');
    const k = isNew ? (fd.get('kind') || 'note') : kind;
    let title = trim(fd.get('title'));
    const urlVal = trim(fd.get('url'));
    const err = (t) => { msg.innerHTML = `<p class="ov-notice ov-notice-bad" role="alert">${esc(t)}</p>`; };
    if (k === 'link') {
      if (!safeUrl(urlVal)) { err('Add a web address that starts with http:// or https://.'); form.querySelector('[name=url]').focus(); return; }
      if (!title) { try { title = new URL(urlVal).hostname.replace(/^www\./, ''); } catch { title = urlVal; } }
    }
    if (!title) { err('Give it a title so you can find it later.'); form.querySelector('[name=title]').focus(); return; }
    const body = { title, subjectId: fd.get('subject') || '' };
    if (editableText) { body.content = String(fd.get('content') || ''); if (k === 'link') body.url = urlVal; }
    if (isNew) body.kind = k;
    busy(form.querySelector('[type=submit]'), async () => {
      try {
        if (isNew) {
          const r = await api('/api/documents', { method: 'POST', body: { ...body, url: k === 'link' ? urlVal : '' } });
          toast('Saved to your library.', 'success');
          C.refresh('library');
          s.params = { id: r.document.id };
          await docLoad(s, r.document.id);
        } else {
          await api(`/api/documents/${encodeURIComponent(d.id)}`, { method: 'PATCH', body });
          toast('Saved.', 'success');
          C.refresh('library');
          await docLoad(s, d.id);
        }
      } catch (e) { err(errText(e)); }
    });
  };
  s.focus('input[name=title]');
}

// ---------------------------------------------------------------------------------------
// KNOWS: "What Chalk knows about me": About me, Memory, Progress, How Chalk helps
// params: { section?: 'about'|'memory'|'progress'|'science' }
// ---------------------------------------------------------------------------------------

const KNOWS_TABS = [['about', 'About me'], ['memory', 'Memory'], ['progress', 'Progress'], ['science', 'How Chalk helps']];
const KNOWS_ALIAS = { about: 'about', me: 'about', profile: 'about', goals: 'about', memory: 'memory', memories: 'memory', progress: 'progress', stats: 'progress', science: 'science', methods: 'science', help: 'science', research: 'science' };
const EXPLAIN_STYLES = [['step-by-step', 'Step by step'], ['big-picture', 'Big picture, then details'], ['examples', 'Concrete examples'], ['socratic', 'Questions that make me think'], ['visual', 'Diagrams and visual structure']];
const STRUCTURES = [['structured', 'Structured', 'A clear plan with times'], ['balanced', 'Balanced', 'A plan with room to move'], ['flexible', 'Flexible', 'Light structure']];
const MEM_TYPES = [['all', 'All'], ['core', 'About me'], ['subject', 'Classes'], ['episodic', 'Events'], ['working', 'Right now']];
const MEM_TYPE_LABEL = { core: 'About me', subject: 'Class', episodic: 'Event', working: 'Right now' };
const MEM_CATEGORIES = [['preference', 'Preference'], ['goal', 'Goal'], ['commitment', 'Commitment'], ['academic', 'Academic'], ['misconception', 'Misconception'], ['resource', 'Resource'], ['progress', 'Progress'], ['event', 'Event'], ['decision', 'Decision'], ['person', 'Person']];
const SOURCE_LABELS = { calendar_proposal: 'Your plan', user: 'You', onboarding: 'Your setup', tutor: 'A chat', chat: 'A chat', agent: 'Chalk', study_session: 'A study session', session: 'A study session', quiz: 'A quiz', goal: 'A goal', canvas: 'Canvas', review: 'Flashcards', ai: 'Chalk' };
const EVIDENCE = { strong: ['Strong evidence', 'ok'], moderate: ['Moderate evidence', 'warn'], emerging: ['Emerging evidence', 'info'], 'not-supported': ['Not well supported', 'bad'] };
const cap = (x) => (x ? String(x).replaceAll('_', ' ').replace(/^./, (c) => c.toUpperCase()) : '');
const confWord = (c) => (c >= 0.85 ? 'Very sure' : c >= 0.65 ? 'Fairly sure' : c >= 0.4 ? 'Not sure' : 'A guess');
const confMeter = (c) => `<span class="ov-conf" title="${Math.round((c || 0) * 100)}% confident"><span class="ov-conf-bar"><i style="width:${Math.round((c || 0) * 100)}%"></i></span>${esc(confWord(c || 0))}</span>`;

const knowsOverlay = createOverlay('knows', (s) => {
  s.title('What Chalk knows about me');
  s.actions('');
  const want = KNOWS_ALIAS[lc(s.params.section || s.params.tab || 'about')] || 'about';
  s.k = { tab: '', cache: {}, mem: { type: 'all', q: '', archived: false, editing: '', adding: false, summary: '', limit: 20 }, redo: false, sci: { q: '' } };
  s.html(`<div class="ov-tabs ov-seg" role="tablist" aria-label="Sections">${KNOWS_TABS.map(([id, label]) => `<button type="button" role="tab" id="ov-tab-${id}" data-act="tab" data-t="${id}" aria-selected="false" tabindex="-1">${esc(label)}</button>`).join('')}</div><div class="ov-pane" data-region="pane" role="tabpanel" tabindex="-1"></div>`);
  s.acts.tab = (b) => knowsTab(s, b.dataset.t, true);
  s.keyHandler = (e) => {
    const tab = e.target.closest && e.target.closest('[role=tab]');
    if (!tab || (e.key !== 'ArrowLeft' && e.key !== 'ArrowRight' && e.key !== 'Home' && e.key !== 'End')) return false;
    const ids = KNOWS_TABS.map((x) => x[0]);
    let i = ids.indexOf(tab.dataset.t);
    i = e.key === 'Home' ? 0 : e.key === 'End' ? ids.length - 1 : (i + (e.key === 'ArrowRight' ? 1 : -1) + ids.length) % ids.length;
    knowsTab(s, ids[i], true);
    return true;
  };
  s.acts.close = () => s.close();
  knowsTab(s, want, false);
});

const kPane = (s) => s.q('[data-region=pane]');

function knowsTab(s, tab, focusTab) {
  s.k.tab = tab;
  s.qa('[role=tab]').forEach((b) => { const on = b.dataset.t === tab; b.setAttribute('aria-selected', String(on)); b.tabIndex = on ? 0 : -1; b.classList.toggle('is-on', on); });
  if (focusTab) { const b = s.q(`#ov-tab-${tab}`); if (b) b.focus({ preventScroll: true }); }
  kPane(s).setAttribute('aria-labelledby', `ov-tab-${tab}`);
  if (focusTab) s.say(`${(KNOWS_TABS.find((x) => x[0] === tab) || [0, tab])[1]} section`);
  kPane(s).innerHTML = skel(5);
  const run = { about: kAbout, memory: kMemory, progress: kProgress, science: kScience }[tab];
  run(s);
}

// load helper: fetch, ignore stale results, show a retryable error inside the pane
async function kLoad(s, tab, path, key) {
  try {
    const d = await api(path);
    if (!s.alive) return null;
    s.k.cache[key || tab] = d;
    if (s.k.tab !== tab) return null;
    return d;
  } catch (e) {
    if (!s.alive || s.k.tab !== tab) return null;
    kPane(s).innerHTML = `<div class="ov-error" role="alert"><strong>Couldn’t load this.</strong><p>${esc(errText(e))}</p><div class="ov-row">${btn('Try again', 'ktry', { small: true })}</div></div>`;
    s.acts.ktry = () => knowsTab(s, tab, false);
    return null;
  }
}

// ---- About me -------------------------------------------------------------------------

async function kAbout(s) {
  const d = await kLoad(s, 'about', '/api/profile');
  if (d) aboutRender(s);
}

function aboutRender(s) {
  const d = s.k.cache.about;
  const p = d.profile || {};
  const goals = p.goals || [];
  const active = goals.filter((g) => g.status === 'active');
  const done = goals.filter((g) => g.status === 'completed');
  const hyps = (p.hypotheses || []).filter((h) => h.status !== 'retired').concat((p.hypotheses || []).filter((h) => h.status === 'retired'));
  const facts = [
    ['Explanations that work', (EXPLAIN_STYLES.find((x) => x[0] === p.explanationStyle) || [0, p.explanationStyle])[1]],
    ['Structure', cap(p.structure)],
    ['Usual session', p.sessionMinutes ? `${p.sessionMinutes} minutes` : ''],
    ['Strong in', (p.subjectsStrength || []).join(', ')],
    ['Working on', (p.subjectsChallenge || []).join(', ')],
    ['Biggest challenge', p.biggestChallenge],
    ['How I study', p.studyHabits],
    ['What motivates me', p.motivation],
    ['How I organize', p.organization],
  ].filter(([, v]) => trim(v));
  const name = trim(p.preferredName);
  const intro = !d.onboarding;
  const dl = (rows) => `<dl class="ov-facts">${rows.map(([k, v]) => `<div><dt>${esc(k)}</dt><dd>${esc(v)}</dd></div>`).join('')}</dl>`;
  kPane(s).innerHTML = `
    ${intro ? `<section class="ov-callout"><div><strong>Tell Chalk how you learn</strong><span class="ov-sub">Three short questions. It helps Chalk explain things your way. Skip anything you like.</span></div>${btn('Start', 'redo-open', { kind: 'primary' })}</section>` : ''}
    <section class="ov-sec ov-first"><h4 class="ov-h">About me ${btn('Edit', 'profile-edit', { small: true, kind: 'ghost', icon: 'edit', cls: 'ov-h-btn' })}</h4>
      <div class="ov-surface" data-region="profile">
        ${name || p.gradeLevel ? `<p class="ov-me-name"><strong>${esc(name || 'Me')}</strong>${p.gradeLevel ? `<span>${esc(p.gradeLevel)}</span>` : ''}</p>` : ''}
        ${facts.length ? `${dl(facts.slice(0, 5))}${facts.length > 5 ? `<details class="ov-more"><summary>${facts.length - 5} more</summary>${dl(facts.slice(5))}</details>` : ''}` : `<p class="ov-hint">Chalk doesn’t know much about you yet. Add a few details so it can explain things your way.</p>`}
      </div>
    </section>
    <section class="ov-sec"><h4 class="ov-h">Goals</h4>
      <ul class="ov-goals">${active.map((g) => `<li class="ov-goal"><button type="button" class="ov-tick" data-act="goal-done" data-id="${esc(g.id)}" aria-label="Mark done: ${esc(g.text)}">${ico('circle', 20)}</button><span class="ov-goal-text">${esc(g.text)}${g.targetDate ? `<em>by ${esc(F.date(g.targetDate))}</em>` : ''}</span>${iconBtn('trash', 'goal-del', `Delete goal: ${g.text}`, { small: true, data: { id: g.id } })}</li>`).join('')}</ul>
      ${active.length ? '' : '<p class="ov-hint">No goals yet. A goal is a promise to yourself that Chalk can help you keep.</p>'}
      <form class="ov-addgoal" data-form="goal" autocomplete="off"><input type="text" name="text" maxlength="160" placeholder="Add a goal, e.g. Finish the history essay" aria-label="New goal"><input type="date" name="date" aria-label="Target date (optional)" hidden><button type="button" class="ov-link" data-act="goal-date">Add a date</button><button type="submit" class="btn small primary"><span>Add</span></button></form>
      ${done.length ? `<details class="ov-more"><summary>${esc(plural(done.length, 'goal', 'goals'))} done</summary><ul class="ov-goals is-done">${done.map((g) => `<li class="ov-goal"><span class="ov-tick is-on" aria-hidden="true">${ico('checkCircle', 20)}</span><span class="ov-goal-text">${esc(g.text)}</span>${iconBtn('trash', 'goal-del', `Delete goal: ${g.text}`, { small: true, data: { id: g.id } })}</li>`).join('')}</ul></details>` : ''}
    </section>
    <section class="ov-sec"><h4 class="ov-h">What Chalk has noticed about how you learn</h4>
      ${hyps.length ? `<p class="ov-hint">These are guesses, not labels. Confirm what fits, fix what doesn’t.</p><ul class="ov-hyps">${(s.k.allHyps ? hyps : hyps.slice(0, 3)).map((h) => hypRow(s, h)).join('')}</ul>${hyps.length > 3 && !s.k.allHyps ? `<div class="ov-center">${btn(`Show ${hyps.length - 3} more`, 'hyp-more', { small: true, kind: 'ghost' })}</div>` : ''}` : '<p class="ov-hint">Nothing yet. As you study, Chalk will note what seems to work for you and ask you to confirm it.</p>'}
    </section>
    <section class="ov-sec ov-redo"><button type="button" class="ov-link" data-act="redo-open">Redo my learning profile</button></section>`;
  bindAbout(s);
}

function hypRow(s, h) {
  if (s.k.editingHyp === h.id) {
    return `<li class="ov-hyp is-editing"><form data-form="hyp" data-id="${esc(h.id)}">
      <label class="ov-field"><span>What Chalk noticed</span><textarea name="statement" rows="2" maxlength="300">${esc(h.statement)}</textarea></label>
      <div class="ov-fields"><label class="ov-field"><span>Status</span><select name="status">${selectOptions([['hypothesis', 'Just a guess'], ['supported', 'Fits me'], ['revised', 'Partly right'], ['retired', 'Doesn’t fit']], h.status)}</select></label>
      <label class="ov-field"><span>How sure? <output>${Math.round((h.confidence || 0) * 100)}%</output></span><input type="range" name="conf" min="0" max="100" value="${Math.round((h.confidence || 0) * 100)}" data-in="hypconf"></label></div>
      <div class="ov-row"><button type="submit" class="btn small primary"><span>Save</span></button>${btn('Cancel', 'hyp-cancel', { small: true, kind: 'ghost' })}</div></form></li>`;
  }
  const label = { supported: ['Fits me', 'ok'], revised: ['Revised', 'info'], retired: ['Retired', ''] }[h.status];
  return `<li class="ov-hyp${h.status === 'retired' ? ' is-retired' : ''}"><div class="ov-hyp-main"><p>${esc(h.statement)}</p><div class="ov-hyp-meta">${label ? chip(label[0], label[1]) : ''}${confMeter(h.confidence)}</div>
    ${(h.evidence || []).length ? `<details class="ov-more"><summary>Why Chalk thinks so</summary><ul class="ov-plainlist ov-tight">${h.evidence.map((x) => `<li>${esc(x)}</li>`).join('')}</ul></details>` : ''}</div>
    <div class="ov-hyp-actions">${h.status === 'supported' ? '' : btn('Fits me', 'hyp-fit', { small: true, kind: 'soft', data: { id: h.id } })}${btn('Revise', 'hyp-edit', { small: true, kind: 'ghost', data: { id: h.id } })}${btn('Remove', 'hyp-del', { small: true, kind: 'ghost', cls: 'ov-quiet-danger', data: { id: h.id } })}</div></li>`;
}

function bindAbout(s) {
  const reload = async (msg) => {
    if (msg) toast(msg, 'success');
    C.refresh('all');
    const d = await api('/api/profile');
    if (!s.alive) return;
    s.k.cache.about = d;
    if (s.k.tab === 'about') aboutRender(s);
  };
  const profile = () => (s.k.cache.about.profile || {});
  s.acts['profile-edit'] = () => profileForm(s, reload);
  s.acts['redo-open'] = () => redoForm(s, reload);
  s.acts['goal-date'] = (b) => { const f = b.closest('form'); const inp = f.querySelector('[name=date]'); inp.hidden = !inp.hidden; b.textContent = inp.hidden ? 'Add a date' : 'No date'; if (!inp.hidden) inp.focus(); };
  s.forms.goal = (form) => {
    const fd = new FormData(form);
    const text = trim(fd.get('text'));
    if (!text) { form.querySelector('[name=text]').focus(); return; }
    busy(form.querySelector('[type=submit]'), async () => {
      try {
        await api('/api/goals', { method: 'POST', body: { text, category: 'academic', targetDate: fd.get('date') || null } });
        await reload('Goal added.');
      } catch (e) { toast(errText(e), 'error'); }
    });
  };
  s.acts['goal-done'] = (b) => busy(b, async () => {
    try {
      const r = await api(`/api/goals/${encodeURIComponent(b.dataset.id)}`, { method: 'PATCH', body: { status: 'completed' } });
      await reload(r && r.milestone ? `${r.milestone.title}. Recorded.` : 'Goal completed.');
    } catch (e) { toast(errText(e), 'error'); }
  });
  s.acts['goal-del'] = (b) => armed(s, b, 'Delete?', async () => {
    try { await api(`/api/goals/${encodeURIComponent(b.dataset.id)}`, { method: 'DELETE' }); await reload('Goal deleted.'); }
    catch (e) { toast(errText(e), 'error'); }
  });
  s.acts['hyp-more'] = () => { s.k.allHyps = true; aboutRender(s); };
  s.acts['hyp-fit'] = (b) => busy(b, async () => {
    const h = (profile().hypotheses || []).find((x) => x.id === b.dataset.id);
    if (!h) return;
    try { await api(`/api/profile/hypotheses/${encodeURIComponent(h.id)}`, { method: 'PATCH', body: { status: 'supported', confidence: Math.max(h.confidence || 0, 0.78) } }); await reload('Thanks. Chalk will lean on that.'); }
    catch (e) { toast(errText(e), 'error'); }
  });
  s.acts['hyp-edit'] = (b) => { s.k.editingHyp = b.dataset.id; aboutRender(s); s.focus(`form[data-id="${CSS.escape(b.dataset.id)}"] textarea`); };
  s.acts['hyp-cancel'] = () => { s.k.editingHyp = ''; aboutRender(s); };
  s.inputs.hypconf = (el) => { const o = el.closest('label').querySelector('output'); if (o) o.textContent = `${el.value}%`; };
  s.forms.hyp = (form) => {
    const fd = new FormData(form);
    const statement = trim(fd.get('statement'));
    if (!statement) return;
    busy(form.querySelector('[type=submit]'), async () => {
      try {
        await api(`/api/profile/hypotheses/${encodeURIComponent(form.dataset.id)}`, { method: 'PATCH', body: { statement, status: fd.get('status'), confidence: Number(fd.get('conf')) / 100 } });
        s.k.editingHyp = '';
        await reload('Updated.');
      } catch (e) { toast(errText(e), 'error'); }
    });
  };
  s.acts['hyp-del'] = (b) => armed(s, b, 'Remove?', async () => {
    try { await api(`/api/profile/hypotheses/${encodeURIComponent(b.dataset.id)}`, { method: 'DELETE' }); await reload('Removed.'); }
    catch (e) { toast(errText(e), 'error'); }
  });
}

function profileForm(s, reload) {
  const p = s.k.cache.about.profile || {};
  const styleOpts = EXPLAIN_STYLES.concat(p.explanationStyle && !EXPLAIN_STYLES.some((x) => x[0] === p.explanationStyle) ? [[p.explanationStyle, p.explanationStyle]] : []);
  const host = s.q('[data-region=profile]');
  host.innerHTML = `<form data-form="profile" autocomplete="off">
    <div class="ov-fields">
      ${field('What should Chalk call you?', `<input type="text" name="name" maxlength="40" value="${esc(p.preferredName || '')}">`)}
      ${field('Grade or level', `<input type="text" name="grade" maxlength="60" placeholder="e.g. Grade 11" value="${esc(p.gradeLevel || '')}">`)}
      ${field('Explanations that work for me', `<select name="explain"><option value="">Not sure yet</option>${selectOptions(styleOpts, p.explanationStyle || '')}</select>`)}
      ${field('Usual session length (minutes)', `<input type="number" name="minutes" min="10" max="90" value="${esc(p.sessionMinutes || 25)}">`)}
      ${field('How much structure', `<select name="structure">${selectOptions(STRUCTURES.map((x) => [x[0], `${x[1]}: ${x[2]}`]), p.structure || 'balanced')}</select>`, { full: true })}
      ${field('Strong in', `<input type="text" name="strengths" placeholder="Comma separated" value="${esc((p.subjectsStrength || []).join(', '))}">`)}
      ${field('Working on', `<input type="text" name="challenges" placeholder="Comma separated" value="${esc((p.subjectsChallenge || []).join(', '))}">`)}
      ${field('Biggest challenge right now', `<input type="text" name="challenge" maxlength="200" value="${esc(p.biggestChallenge || '')}">`, { full: true })}
      ${field('How I usually study', `<input type="text" name="habits" maxlength="300" value="${esc(p.studyHabits || '')}">`, { full: true })}
      ${field('What motivates me', `<input type="text" name="motivation" maxlength="200" value="${esc(p.motivation || '')}">`)}
      ${field('How I like to organize', `<input type="text" name="org" maxlength="200" value="${esc(p.organization || '')}">`)}
    </div>
    <div class="ov-row"><button type="submit" class="btn primary small"><span>Save</span></button>${btn('Cancel', 'profile-cancel', { small: true, kind: 'ghost' })}</div>
  </form>`;
  s.acts['profile-cancel'] = () => aboutRender(s);
  s.forms.profile = (form) => {
    const fd = new FormData(form);
    busy(form.querySelector('[type=submit]'), async () => {
      try {
        await api('/api/profile', { method: 'PATCH', body: {
          preferredName: trim(fd.get('name')), gradeLevel: trim(fd.get('grade')), studyHabits: trim(fd.get('habits')), explanationStyle: fd.get('explain') || '',
          motivation: trim(fd.get('motivation')), organization: trim(fd.get('org')), structure: fd.get('structure'), sessionMinutes: Number(fd.get('minutes')) || 25,
          biggestChallenge: trim(fd.get('challenge')), subjectsStrength: splitList(fd.get('strengths')), subjectsChallenge: splitList(fd.get('challenges')),
        } });
        await reload('Saved.');
      } catch (e) { toast(errText(e), 'error'); }
    });
  };
  s.focus('[data-region=profile] input[name=name]');
}

// optional, three short steps (the old first-run questionnaire)
function redoForm(s, reload) {
  const p = s.k.cache.about.profile || {};
  const goals = (p.goals || []).filter((g) => g.status === 'active').map((g) => g.text).join('\n');
  const classes = (C.S.subjects || []).map((x) => x.name).join(', ');
  const cal = !!(C.S.settings && C.S.settings.aiCalendarWrite);
  const steps = ['About you', 'How you learn', 'Strengths and struggles'];
  const pane = kPane(s);
  pane.innerHTML = `<form class="ov-redo" data-form="redo" autocomplete="off">
    <button type="button" class="ov-back" data-act="redo-cancel">${ico('left', 16)}<span>Back</span></button>
    <div class="ov-eyebrow" data-step-label>Step 1 of 3 · ${steps[0]}</div>
    <div class="ov-prog" aria-hidden="true"><span data-step-bar style="width:33%"></span></div>
    <fieldset data-step="0"><legend class="ov-sr">${steps[0]}</legend>
      <p class="ov-sub">Everything here is a starting point. Chalk changes its mind as it sees how you actually study.</p>
      <div class="ov-fields">
        ${field('What should Chalk call you?', `<input type="text" name="name" maxlength="40" value="${esc(p.preferredName || '')}">`)}
        ${field('Grade or level', `<input type="text" name="grade" maxlength="60" placeholder="e.g. Grade 11, first-year" value="${esc(p.gradeLevel || '')}">`)}
        ${field('Your classes', `<input type="text" name="subjects" placeholder="e.g. Calculus, Biology, English" value="${esc(classes)}">`, { full: true })}
        ${field('Goals this term', `<textarea name="goals" rows="3" placeholder="One per line">${esc(goals)}</textarea>`, { full: true })}
      </div>
      <p class="ov-hint">Classes and goals you already have are kept. Nothing is duplicated.</p>
    </fieldset>
    <fieldset data-step="1" hidden><legend class="ov-sr">${steps[1]}</legend>
      <div class="ov-fields">
        ${field('How do you usually study?', `<input type="text" name="habits" maxlength="300" placeholder="e.g. reread notes, flashcards" value="${esc(p.studyHabits || '')}">`, { full: true })}
        ${field('What kind of explanation helps first?', `<select name="explain">${selectOptions(EXPLAIN_STYLES, p.explanationStyle || 'step-by-step')}</select>`, { full: true })}
        ${field('What motivates you?', `<input type="text" name="motivation" maxlength="200" value="${esc(p.motivation || '')}">`)}
        ${field('How do you like to organize?', `<input type="text" name="org" maxlength="200" value="${esc(p.organization || '')}">`)}
      </div>
      <div class="ov-field"><span>How much structure do you want?</span><div class="ov-radios">${STRUCTURES.map(([v, l, d]) => `<label class="ov-radio"><input type="radio" name="structure" value="${v}"${(p.structure || 'balanced') === v ? ' checked' : ''}><span><strong>${l}</strong><em>${d}</em></span></label>`).join('')}</div></div>
      ${field('Usual session length', `<select name="minutes">${selectOptions([[15, '15 minutes'], [25, '25 minutes'], [45, '45 minutes'], [60, '60 minutes'], [90, '90 minutes']], [15, 25, 45, 60, 90].includes(p.sessionMinutes) ? p.sessionMinutes : 25)}</select>`)}
    </fieldset>
    <fieldset data-step="2" hidden><legend class="ov-sr">${steps[2]}</legend>
      <div class="ov-fields">
        ${field('Which classes feel like strengths?', `<input type="text" name="strengths" placeholder="Comma separated" value="${esc((p.subjectsStrength || []).join(', '))}">`)}
        ${field('Which need the most work?', `<input type="text" name="challenges" placeholder="Comma separated" value="${esc((p.subjectsChallenge || []).join(', '))}">`)}
        ${field('Biggest challenge right now', `<input type="text" name="challenge" maxlength="200" placeholder="e.g. I understand in class, then forget it" value="${esc(p.biggestChallenge || '')}">`, { full: true })}
      </div>
      <label class="ov-check"><input type="checkbox" name="calendar"${cal ? ' checked' : ''}><span>Let Chalk add study sessions to my plan when it has a reason. Bigger changes always wait for my OK.</span></label>
    </fieldset>
    <div id="ov-redo-msg" aria-live="polite"></div>
    <div class="ov-ed-actions">
      ${btn('Back', 'redo-back', { kind: 'ghost' })}
      ${btn('Next', 'redo-next', { kind: 'primary' })}
      <button type="submit" class="btn primary" hidden><span>Update my profile</span></button>
      <span class="ov-spacer"></span>
      ${btn('Skip', 'redo-cancel', { kind: 'ghost', small: true })}
    </div>
  </form>`;
  let step = 0;
  const show = (n) => {
    step = clamp(n, 0, 2);
    pane.querySelectorAll('fieldset[data-step]').forEach((f) => { f.hidden = Number(f.dataset.step) !== step; });
    pane.querySelector('[data-step-label]').textContent = `Step ${step + 1} of 3 · ${steps[step]}`;
    pane.querySelector('[data-step-bar]').style.width = `${(step + 1) * 33.4}%`;
    pane.querySelector('[data-act=redo-back]').hidden = step === 0;
    pane.querySelector('[data-act=redo-next]').hidden = step === 2;
    pane.querySelector('[type=submit]').hidden = step !== 2;
    const first = pane.querySelector(`fieldset[data-step="${step}"] input, fieldset[data-step="${step}"] select, fieldset[data-step="${step}"] textarea`);
    if (first) first.focus({ preventScroll: true });
  };
  show(0);
  s.acts['redo-next'] = () => show(step + 1);
  s.acts['redo-back'] = () => show(step - 1);
  s.acts['redo-cancel'] = () => aboutRender(s);
  s.forms.redo = (form) => {
    if (step < 2) { show(step + 1); return; }
    const fd = new FormData(form);
    busy(form.querySelector('[type=submit]'), async () => {
      try {
        await api('/api/onboarding', { method: 'POST', body: {
          preferredName: trim(fd.get('name')), gradeLevel: trim(fd.get('grade')), goals: String(fd.get('goals') || ''), subjects: trim(fd.get('subjects')),
          strengths: trim(fd.get('strengths')), challenges: trim(fd.get('challenges')), studyHabits: trim(fd.get('habits')), explanationStyle: fd.get('explain') || 'step-by-step',
          motivation: trim(fd.get('motivation')), organization: trim(fd.get('org')), structure: fd.get('structure') || 'balanced', sessionMinutes: Number(fd.get('minutes')) || 25,
          biggestChallenge: trim(fd.get('challenge')), calendarPermission: !!fd.get('calendar'),
        } });
        await reload('Profile updated. Chalk will keep learning as you go.');
      } catch (e) { form.querySelector('#ov-redo-msg').innerHTML = `<p class="ov-notice ov-notice-bad" role="alert">${esc(errText(e))}</p>`; }
    });
  };
}

// ---- Memory ---------------------------------------------------------------------------

async function kMemory(s) {
  const d = await kLoad(s, 'memory', '/api/memory');
  if (d) memRender(s, true);
}

function memAll(s) {
  const m = s.k.cache.memory || {};
  const items = [];
  for (const type of ['core', 'subject', 'episodic']) for (const x of (m[type] || [])) items.push({ ...x, type });
  items.sort((a, b) => Number(!!b.pinned) - Number(!!a.pinned) || (b.updatedAt || 0) - (a.updatedAt || 0));
  const w = m.working;
  if (w && (trim(w.focus) || (w.openQuestions || []).length)) {
    items.unshift({ id: 'working', type: 'working', title: 'Right now', text: [trim(w.focus), (w.openQuestions || []).length ? `Open questions: ${w.openQuestions.join(' · ')}` : ''].filter(Boolean).join('\n'), confidence: null, updatedAt: w.updatedAt, provenance: [], working: w });
  }
  return items;
}

function memRender(s, full) {
  const st = s.k.mem;
  const all = memAll(s);
  if (full) {
    const counts = { all: all.filter((x) => !x.archived).length };
    for (const t of ['core', 'subject', 'episodic', 'working']) counts[t] = all.filter((x) => x.type === t && !x.archived).length;
    kPane(s).innerHTML = `
      <div class="ov-memtop">
        <div class="ov-searchbox">${ico('search', 16)}<input type="search" placeholder="Search what Chalk remembers" aria-label="Search memory" data-in="memq" value="${esc(st.q)}" autocomplete="off"></div>
        ${btn('Add memory', 'mem-add', { small: true, kind: 'soft', icon: 'plus' })}
      </div>
      <div class="ov-filter" role="group" aria-label="Filter by type">${MEM_TYPES.map(([id, label]) => `<button type="button" class="ov-fchip${st.type === id ? ' is-on' : ''}" data-act="mem-type" data-t="${id}" aria-pressed="${st.type === id}">${esc(label)}${counts[id] ? `<b>${counts[id]}</b>` : ''}</button>`).join('')}</div>
      <div data-region="memadd"></div>
      <div data-region="memlist" aria-live="polite"></div>
      <div data-region="memthreads"></div>`;
    bindMemory(s);
    if (st.adding) memAddForm(s);
    memThreads(s);
  }
  const host = s.q('[data-region=memlist]');
  if (!host) return;
  const q = lc(st.q).trim();
  const matches = (x) => !q || lc(`${x.title} ${x.text} ${x.category || ''} ${subjectName(x.subjectId)} ${(x.tags || []).join(' ')}`).includes(q);
  const base = all.filter((x) => (st.type === 'all' || x.type === st.type) && matches(x));
  const visible = base.filter((x) => st.archived || !x.archived);
  const hidden = base.length - visible.length;
  if (!visible.length) {
    host.innerHTML = q
      ? empty({ icon: 'search', title: 'No matches', text: 'Nothing Chalk remembers matches that.' })
      : (all.filter((x) => !x.archived).length ? empty({ icon: 'brain', title: 'Nothing here', text: st.type === 'working' ? 'Nothing in focus right now.' : 'No memories of this type yet.', actions: btn('Add one', 'mem-add', { kind: 'soft', small: true }) })
        : empty({ icon: 'brain', title: 'Chalk hasn’t saved anything yet', text: 'As you study it keeps durable facts here: how you like to learn, what trips you up, what you decide. You can add your own too.', actions: btn('Add a memory', 'mem-add', { kind: 'primary', small: true }) }));
    if (hidden) host.insertAdjacentHTML('beforeend', `<p class="ov-hint ov-center">${esc(plural(hidden, 'archived item', 'archived items'))} hidden. ${btn('Show', 'mem-archived', { kind: 'ghost', small: true, cls: 'ov-inline' })}</p>`);
    return;
  }
  const shown = visible.slice(0, st.limit);
  host.innerHTML = `<ul class="ov-mems">${shown.map((x) => (st.editing === x.id ? memEditRow(s, x) : memRow(s, x))).join('')}</ul>${visible.length > shown.length ? `<div class="ov-center">${btn(`Show ${visible.length - shown.length} more`, 'mem-more', { small: true, kind: 'ghost' })}</div>` : ''}${hidden ? `<p class="ov-hint ov-center">${esc(plural(hidden, 'archived item', 'archived items'))} hidden. ${btn('Show', 'mem-archived', { kind: 'ghost', small: true, cls: 'ov-inline' })}</p>` : (st.archived && all.some((x) => x.archived) ? `<p class="ov-hint ov-center">${btn('Hide archived', 'mem-archived', { kind: 'ghost', small: true, cls: 'ov-inline' })}</p>` : '')}`;
}

function memRow(s, x) {
  const cls = x.subjectId ? subjectName(x.subjectId) : '';
  const last = (x.provenance || []).slice(-1)[0];
  const src = last ? (SOURCE_LABELS[last.source] || cap(last.source)) : '';
  const isWorking = x.type === 'working';
  return `<li class="ov-mem${x.pinned ? ' is-pinned' : ''}${x.archived ? ' is-archived' : ''}" data-id="${esc(x.id)}">
    <div class="ov-mem-head"><strong>${esc(x.title || 'Untitled')}</strong>${chip(MEM_TYPE_LABEL[x.type] || '', x.type === 'core' ? 'accent' : x.type === 'subject' ? 'info' : x.type === 'working' ? 'purple' : '')}${cls ? chip(cls) : ''}${x.pinned ? `<span class="ov-pinmark" title="Pinned">${ico('pin', 14)}</span>` : ''}${x.archived ? chip('Archived') : ''}</div>
    <p class="ov-mem-text">${esc(x.text)}</p>
    <div class="ov-mem-foot">
      <span class="ov-mem-meta">${x.confidence != null ? confMeter(x.confidence) : ''}${src ? `<span>From ${esc(src.toLowerCase() === 'you' ? 'you' : src)}</span>` : ''}${x.updatedAt ? `<span>${esc(F.ts(x.updatedAt))}</span>` : ''}</span>
      <span class="ov-mem-actions">
        ${isWorking ? '' : iconBtn('pin', 'mem-pin', x.pinned ? 'Unpin' : 'Pin so Chalk always remembers it', { small: true, data: { id: x.id }, cls: x.pinned ? 'is-on' : '' })}
        ${iconBtn('edit', 'mem-edit', 'Edit', { small: true, data: { id: x.id } })}
        ${isWorking ? '' : iconBtn('archive', 'mem-archive', x.archived ? 'Bring back' : 'Archive (Chalk stops using it)', { small: true, data: { id: x.id }, cls: x.archived ? 'is-on' : '' })}
        ${isWorking ? '' : iconBtn('trash', 'mem-del', 'Delete', { small: true, data: { id: x.id } })}
      </span>
    </div>
    ${(x.provenance || []).length > 1 ? `<details class="ov-more"><summary>Where this came from (${x.provenance.length})</summary><ul class="ov-plainlist ov-tight">${x.provenance.map((p) => `<li>${esc(SOURCE_LABELS[p.source] || cap(p.source))}${p.note ? `: ${esc(p.note)}` : ''} <em>${esc(F.ts(p.at))}</em></li>`).join('')}</ul></details>` : ''}
  </li>`;
}

function memEditRow(s, x) {
  if (x.type === 'working') {
    return `<li class="ov-mem is-editing"><form data-form="working">
      <label class="ov-field"><span>What I’m focused on</span><textarea name="focus" rows="2" maxlength="500">${esc(x.working.focus || '')}</textarea></label>
      <label class="ov-field"><span>Open questions <em>one per line</em></span><textarea name="qs" rows="3" maxlength="2000">${esc((x.working.openQuestions || []).join('\n'))}</textarea></label>
      <div class="ov-row"><button type="submit" class="btn small primary"><span>Save</span></button>${btn('Cancel', 'mem-cancel', { small: true, kind: 'ghost' })}</div></form></li>`;
  }
  return `<li class="ov-mem is-editing" data-id="${esc(x.id)}"><form data-form="memedit" data-id="${esc(x.id)}">
    <label class="ov-field"><span>Title</span><input type="text" name="title" maxlength="100" value="${esc(x.title || '')}"></label>
    <label class="ov-field"><span>What Chalk remembers</span><textarea name="text" rows="3" maxlength="1600" required>${esc(x.text)}</textarea></label>
    <div class="ov-fields">${field('Category', `<select name="category">${selectOptions(MEM_CATEGORIES.concat(x.category && !MEM_CATEGORIES.some((c) => c[0] === x.category) ? [[x.category, cap(x.category)]] : []), x.category || 'academic')}</select>`)}
    <label class="ov-field"><span>How sure? <output>${Math.round((x.confidence || 0) * 100)}%</output></span><input type="range" name="conf" min="0" max="100" value="${Math.round((x.confidence || 0) * 100)}" data-in="hypconf"></label></div>
    <label class="ov-check"><input type="checkbox" name="pinned"${x.pinned ? ' checked' : ''}><span>Pin it so Chalk always keeps it in mind</span></label>
    <div class="ov-row"><button type="submit" class="btn small primary"><span>Save</span></button>${btn('Cancel', 'mem-cancel', { small: true, kind: 'ghost' })}</div></form></li>`;
}

function memAddForm(s) {
  const host = s.q('[data-region=memadd]');
  if (!host) return;
  if (!s.k.mem.adding) { host.innerHTML = ''; return; }
  host.innerHTML = `<form class="ov-memadd" data-form="memadd" autocomplete="off">
    <label class="ov-field"><span>What should Chalk remember?</span><textarea name="text" rows="2" maxlength="1600" required placeholder="Say it plainly, e.g. I focus best before 10am."></textarea></label>
    <div class="ov-fields">${field('It’s about', `<select name="system" data-in="memsys"><option value="core">Me</option><option value="subject">A class</option><option value="episodic">Something that happened</option></select>`)}
    <label class="ov-field" data-clsrow hidden><span>Which class?</span><select name="subject">${classOptions('', 'Choose a class')}</select></label></div>
    <details class="ov-more"><summary>More</summary><div class="ov-fields">${field('Title', '<input type="text" name="title" maxlength="100" placeholder="Short label (optional)">')}
      ${field('Category', `<select name="category">${selectOptions(MEM_CATEGORIES, 'academic')}</select>`)}
      <label class="ov-field ov-full"><span>How sure? <output>70%</output></span><input type="range" name="conf" min="0" max="100" value="70" data-in="hypconf"></label></div>
      <label class="ov-check"><input type="checkbox" name="pinned"><span>Pin it</span></label></details>
    <div id="ov-memadd-msg" aria-live="polite"></div>
    <div class="ov-row"><button type="submit" class="btn small primary"><span>Save</span></button>${btn('Cancel', 'mem-add-cancel', { small: true, kind: 'ghost' })}</div></form>`;
  s.focus('[data-region=memadd] textarea');
}

function memThreads(s) {
  const host = s.q('[data-region=memthreads]');
  if (!host) return;
  const threads = ((s.k.cache.memory || {}).threads || []).slice().sort((a, b) => (b.updatedAt || 0) - (a.updatedAt || 0));
  if (!threads.length) { host.innerHTML = ''; return; }
  host.innerHTML = `<details class="ov-more ov-threads"><summary>Conversation summaries (${threads.length})</summary>
    <p class="ov-hint">Chalk keeps a short summary of older turns so it can remember long chats. Fix it if it got something wrong.</p>
    <ul class="ov-mems">${threads.map((t) => {
    const key = t.subjectId || 'general';
    if (s.k.mem.summary === key) return `<li class="ov-mem is-editing"><form data-form="summary" data-tutor="${esc(key)}"><strong>${esc(t.subjectName || 'Chalk')}</strong><label class="ov-field"><span class="ov-sr">Summary</span><textarea name="summary" rows="6" maxlength="4000">${esc(t.summary || '')}</textarea></label><div class="ov-row"><button type="submit" class="btn small primary"><span>Save</span></button>${btn('Cancel', 'sum-cancel', { small: true, kind: 'ghost' })}</div></form></li>`;
    return `<li class="ov-mem"><div class="ov-mem-head"><strong>${esc(t.subjectName || 'Chalk')}</strong>${chip(plural(t.messageCount || 0, 'message', 'messages'))}</div><p class="ov-mem-text">${t.summary ? esc(t.summary) : '<em class="ov-hint">No summary yet. It appears once the chat has older turns.</em>'}</p><div class="ov-mem-foot"><span></span>${btn('Edit', 'sum-edit', { small: true, kind: 'ghost', icon: 'edit', data: { t: key } })}</div></li>`;
  }).join('')}</ul></details>`;
}

function bindMemory(s) {
  const st = s.k.mem;
  const find = (id) => memAll(s).find((x) => x.id === id);
  const reload = async (msg) => {
    if (msg) toast(msg, 'success');
    C.refresh('subjects');
    const d = await api('/api/memory');
    if (!s.alive) return;
    s.k.cache.memory = d;
    if (s.k.tab === 'memory') memRender(s, true);
  };
  const patch = (id, body) => api(`/api/memory/${encodeURIComponent(id)}`, { method: 'PATCH', body });
  let t = 0;
  s.inputs.memq = (el) => { clearTimeout(t); t = setTimeout(() => { st.q = el.value; st.limit = 20; memRender(s, false); }, 120); };
  s.cleanups.push(() => clearTimeout(t));
  s.acts['mem-more'] = () => { st.limit += 20; memRender(s, false); };
  s.acts['mem-type'] = (b) => { st.type = b.dataset.t; st.limit = 20; memRender(s, true); s.focus(`[data-act=mem-type][data-t="${st.type}"]`); };
  s.acts['mem-archived'] = () => { st.archived = !st.archived; memRender(s, false); };
  s.acts['mem-add'] = () => { st.adding = true; memAddForm(s); };
  s.acts['mem-add-cancel'] = () => { st.adding = false; memAddForm(s); };
  s.inputs.memsys = (el) => { const r = s.q('[data-clsrow]'); if (r) r.hidden = el.value !== 'subject'; };
  s.forms.memadd = (form) => {
    const fd = new FormData(form);
    const text = trim(fd.get('text'));
    const msg = s.q('#ov-memadd-msg');
    const system = fd.get('system');
    if (text.length < 2) { msg.innerHTML = '<p class="ov-notice ov-notice-bad" role="alert">Write what Chalk should remember.</p>'; return; }
    if (system === 'subject' && !fd.get('subject')) { msg.innerHTML = '<p class="ov-notice ov-notice-bad" role="alert">Choose which class this is about.</p>'; return; }
    busy(form.querySelector('[type=submit]'), async () => {
      try {
        const r = await api('/api/memory', { method: 'POST', body: { system, text, title: trim(fd.get('title')), category: fd.get('category'), subjectId: system === 'core' ? null : (fd.get('subject') || null), confidence: Number(fd.get('conf')) / 100, pinned: !!fd.get('pinned') } });
        st.adding = false;
        await reload(r && r.merged ? 'Merged with something Chalk already knew.' : 'Remembered.');
      } catch (e) { msg.innerHTML = `<p class="ov-notice ov-notice-bad" role="alert">${esc(errText(e))}</p>`; }
    });
  };
  s.acts['mem-pin'] = (b) => busy(b, async () => {
    const x = find(b.dataset.id); if (!x) return;
    try { await patch(x.id, { pinned: !x.pinned }); await reload(x.pinned ? 'Unpinned.' : 'Pinned.'); } catch (e) { toast(errText(e), 'error'); }
  });
  s.acts['mem-archive'] = (b) => busy(b, async () => {
    const x = find(b.dataset.id); if (!x) return;
    try { await patch(x.id, { archived: !x.archived }); await reload(x.archived ? 'Brought back.' : 'Archived. Chalk won’t use it.'); } catch (e) { toast(errText(e), 'error'); }
  });
  s.acts['mem-del'] = (b) => armed(s, b, 'Delete?', async () => {
    try { await api(`/api/memory/${encodeURIComponent(b.dataset.id)}`, { method: 'DELETE' }); await reload('Forgotten.'); } catch (e) { toast(errText(e), 'error'); }
  });
  s.acts['mem-edit'] = (b) => { st.editing = b.dataset.id; memRender(s, false); const f = s.q('.ov-mem.is-editing textarea'); if (f) f.focus(); };
  s.acts['mem-cancel'] = () => { st.editing = ''; memRender(s, false); };
  s.forms.memedit = (form) => {
    const fd = new FormData(form);
    const text = trim(fd.get('text'));
    if (!text) return;
    busy(form.querySelector('[type=submit]'), async () => {
      try {
        await patch(form.dataset.id, { title: trim(fd.get('title')), text, category: fd.get('category'), confidence: Number(fd.get('conf')) / 100, pinned: !!fd.get('pinned') });
        st.editing = '';
        await reload('Updated.');
      } catch (e) { toast(errText(e), 'error'); }
    });
  };
  s.forms.working = (form) => {
    const fd = new FormData(form);
    busy(form.querySelector('[type=submit]'), async () => {
      try {
        await api('/api/working', { method: 'PATCH', body: { focus: trim(fd.get('focus')), openQuestions: String(fd.get('qs') || '').split('\n').map((x) => x.trim()).filter(Boolean) } });
        st.editing = '';
        await reload('Updated.');
      } catch (e) { toast(errText(e), 'error'); }
    });
  };
  s.acts['sum-edit'] = (b) => { st.summary = b.dataset.t; memThreads(s); const el = s.q('[data-form=summary] textarea'); if (el) el.focus(); };
  s.acts['sum-cancel'] = () => { st.summary = ''; memThreads(s); };
  s.forms.summary = (form) => {
    const fd = new FormData(form);
    busy(form.querySelector('[type=submit]'), async () => {
      try {
        await api('/api/thread/summary', { method: 'PATCH', body: { tutor: form.dataset.tutor, summary: String(fd.get('summary') || '') } });
        st.summary = '';
        await reload('Summary updated.');
        const det = s.q('.ov-threads'); if (det) det.open = true;
      } catch (e) { toast(errText(e), 'error'); }
    });
  };
}

// ---- Progress -------------------------------------------------------------------------

async function kProgress(s) {
  const d = await kLoad(s, 'progress', '/api/progress');
  if (!d) return;
  const st = d.stats || {};
  const subjects = d.subjects || [];
  const quiet = !st.sessions && !st.cards && !(d.quizStats && d.quizStats.attempts);
  if (quiet) {
    kPane(s).innerHTML = empty({ icon: 'chart', title: 'Nothing to chart yet', text: 'Finish a study session or review a few flashcards and your streak, time and accuracy will show up here. No made-up numbers.', actions: `${btn('Start a study session', 'k-session', { kind: 'primary' })}${btn('Ask Chalk to make flashcards', 'k-cards', { kind: 'ghost' })}` });
    s.acts['k-session'] = () => C.overlay.open('study', { kind: 'session' });
    s.acts['k-cards'] = () => afterAsk(s, 'Make flashcards from my class materials.');
    return;
  }
  const forecast = (d.forecast || []).slice(0, 7);
  // the server reports cumulative "due on or before"; show what lands each day
  const perDay = forecast.map((f, i) => ({ date: f.date, n: i === 0 ? f.due : Math.max(0, f.due - forecast[i - 1].due) }));
  const maxN = Math.max(1, ...perDay.map((x) => x.n));
  const totalSoon = perDay.reduce((a, x) => a + x.n, 0);
  const strength = (m) => (m >= 0.75 ? ['Strong', 'ok'] : m >= 0.5 ? ['Building', 'info'] : ['Needs work', 'warn']);
  kPane(s).innerHTML = `
    <div class="ov-tiles">
      <div class="ov-tile"><span>Streak</span><strong>${st.streak || 0}<em> ${st.streak === 1 ? 'day' : 'days'}</em></strong><small>${st.streak ? 'in a row' : 'Study today to start one'}</small></div>
      <div class="ov-tile"><span>This week</span><strong>${st.last7Minutes || 0}<em> min</em></strong><small>${esc(`${st.minutes || 0} min total · ${plural(st.sessions || 0, 'session', 'sessions')}`)}</small></div>
      <div class="ov-tile"><span>Accuracy</span><strong>${st.accuracy == null ? '—' : esc(pct(st.accuracy))}</strong><small>${st.accuracy == null ? 'Log answers in a session' : 'of answers you logged'}</small></div>
    </div>
    <section class="ov-sec"><h4 class="ov-h">Strength by class</h4>
      ${subjects.length ? `<ul class="ov-strength">${subjects.map((x) => {
    const has = (x.cards || x.sessions);
    const [lab, tone] = has ? strength(x.mastery || 0) : ['Not enough yet', ''];
    return `<li><div class="ov-str-head"><span class="ov-str-name"><i class="ov-dot" style="background:${esc(x.color || 'var(--faint)')}"></i>${esc(x.name)}</span>${chip(lab, tone)}</div>
        <div class="ov-prog${has ? '' : ' is-empty'}" aria-hidden="true"><span style="width:${has ? Math.round((x.mastery || 0) * 100) : 0}%"></span></div>
        <div class="ov-str-meta"><span>${x.due ? `${esc(plural(x.due, 'card', 'cards'))} due` : 'Nothing due'}</span>${x.accuracy != null ? `<span>${esc(pct(x.accuracy))} accuracy</span>` : ''}${x.lastStudied ? `<span>Studied ${esc(F.ts(x.lastStudied))}</span>` : '<span>Not studied yet</span>'}${x.due ? btn('Review', 'k-review', { small: true, kind: 'ghost', cls: 'ov-inline', data: { id: x.id } }) : ''}</div>
        ${(x.weakAreas || []).length ? `<p class="ov-hint ov-weak">Needs another pass: ${esc(x.weakAreas.map((w) => (w.length > 90 ? `${w.slice(0, 90)}…` : w)).join(' · '))}</p>` : ''}</li>`;
  }).join('')}</ul>` : '<p class="ov-hint">Add a class and Chalk will track how it’s going.</p>'}
    </section>
    <section class="ov-sec"><h4 class="ov-h">Cards coming due</h4>
      ${st.cards ? `<div class="ov-forecast" role="img" aria-label="Flashcards due over the next 7 days: ${esc(perDay.map((x) => `${F.relativeDay(x.date)} ${x.n}`).join(', '))}">${perDay.map((x, i) => `<div class="ov-fc"><span class="ov-fc-n">${x.n}</span><div class="ov-fc-bar"><i style="height:${x.n ? Math.max(8, Math.round((x.n / maxN) * 100)) : 3}%"></i></div><span class="ov-fc-d${i === 0 ? ' is-today' : ''}">${i === 0 ? 'Today' : esc(F.parseISO(x.date).toLocaleDateString(undefined, { weekday: 'short' }))}</span></div>`).join('')}</div>
        <p class="ov-hint">${totalSoon ? `${esc(plural(totalSoon, 'card', 'cards'))} to review this week.` : 'Nothing is due this week.'} ${st.dueReviews ? btn('Review now', 'k-review-all', { small: true, kind: 'soft', cls: 'ov-inline-btn' }) : ''}</p>`
    : '<p class="ov-hint">No flashcards yet, so nothing is scheduled. Ask Chalk to make some from your materials.</p>'}
    </section>
    ${d.quizStats && d.quizStats.attempts ? `<p class="ov-hint ov-quizline">${ico('quiz', 15)}${esc(plural(d.quizStats.attempts, 'quiz', 'quizzes'))} taken${d.quizStats.average == null ? '' : ` · ${esc(pct(d.quizStats.average))} average`}</p>` : ''}
    <details class="ov-more"><summary>About these numbers</summary><p class="ov-hint">${esc(d.retentionNote || 'These are estimates from your own work, not predictions or grades.')} Strength mixes how well you remember cards with how you did when you logged answers.</p></details>`;
  s.acts['k-review'] = (b) => C.overlay.open('study', { kind: 'review', subjectId: b.dataset.id });
  s.acts['k-review-all'] = () => C.overlay.open('study', { kind: 'review' });
}

// ---- How Chalk helps you learn --------------------------------------------------------

async function kScience(s) {
  const d = await kLoad(s, 'science', '/api/study-science');
  if (d) sciRender(s, true);
}

function sciRender(s, full) {
  const d = s.k.cache.science;
  const order = { strong: 0, moderate: 1, emerging: 2, 'not-supported': 3 };
  const techs = (d.techniques || []).slice().sort((a, b) => (order[a.evidence] ?? 9) - (order[b.evidence] ?? 9));
  if (full) {
    kPane(s).innerHTML = `<p class="ov-sci-intro">Chalk picks study methods from research and from how you’re actually doing, and changes course when your results say so. “Evidence” means how well a method has held up in studies. It isn’t a promise.</p>
      ${techs.length > 8 ? `<div class="ov-searchbox ov-sci-search">${ico('search', 16)}<input type="search" placeholder="Find a method" aria-label="Find a method" data-in="sciq" autocomplete="off"></div>` : ''}
      <div data-region="scilist"></div>
      <details class="ov-more ov-review" data-review><summary>Read the full research review</summary><div class="ov-md" data-md></div></details>`;
    s.inputs.sciq = (el) => { s.k.sci.q = el.value; sciRender(s, false); };
    s.acts['sci-use'] = (b) => {
      const t = techs.find((x) => x.id === b.dataset.id);
      if (!t) return;
      const short = String(t.name).replace(/\s*\(.*\)\s*$/, '');
      afterAsk(s, `Help me study using ${short.toLowerCase()}. Start with whatever I should be working on right now.`);
    };
    const det = s.q('[data-review]');
    s.on(det, 'toggle', () => {
      const md = s.q('[data-md]');
      if (det.open && md && !md.dataset.done) { md.innerHTML = C.renderMarkdown(d.review || ''); md.dataset.done = '1'; }
    });
  }
  const host = s.q('[data-region=scilist]');
  const q = lc(s.k.sci.q).trim();
  const list = techs.filter((t) => !q || lc(`${t.name} ${t.summary} ${(t.bestFor || []).join(' ')}`).includes(q));
  host.innerHTML = list.length ? `<ul class="ov-techs">${list.map((t) => {
    const [label, tone] = EVIDENCE[t.evidence] || [cap(t.evidence), ''];
    return `<li class="ov-tech">
      <div class="ov-tech-head"><h4>${esc(t.name)}</h4>${chip(label, tone)}</div>
      <p class="ov-tech-sum">${esc(t.summary)}</p>
      ${(t.bestFor || []).length ? `<p class="ov-hint">Good for ${esc(t.bestFor.slice(0, 3).join(', '))}</p>` : ''}
      <div class="ov-tech-actions">${t.evidence === 'not-supported' ? '' : btn('Use this', 'sci-use', { small: true, kind: 'soft', data: { id: t.id } })}</div>
      <details class="ov-more"><summary>How it works</summary>
        ${t.evidenceNote ? `<p class="ov-hint">${esc(t.evidenceNote)}</p>` : ''}
        ${(t.howToUse || []).length ? `<h5>How to use it</h5><ul>${t.howToUse.map((x) => `<li>${esc(x)}</li>`).join('')}</ul>` : ''}
        ${(t.avoidWhen || []).length ? `<h5>When to skip it</h5><ul>${t.avoidWhen.map((x) => `<li>${esc(x)}</li>`).join('')}</ul>` : ''}
        ${(t.citations || []).filter((c) => safeUrl(c.url)).length ? `<h5>Sources</h5><ul>${t.citations.filter((c) => safeUrl(c.url)).map((c) => `<li><a href="${esc(safeUrl(c.url))}" target="_blank" rel="noopener noreferrer">${esc(c.label)}</a></li>`).join('')}</ul>` : ''}
      </details></li>`;
  }).join('')}</ul>` : empty({ icon: 'search', title: 'No methods match', text: 'Try a different word.' });
}

// ---------------------------------------------------------------------------------------
// registration
// ---------------------------------------------------------------------------------------

function install() {
  F = Object.assign({}, LOCAL_FMT, C.fmt || {});
  const impls = { plan: planOverlay, study: studyOverlay, doc: docOverlay, knows: knowsOverlay };
  for (const [name, impl] of Object.entries(impls)) C.overlay.register(name, impl);
}

function boot() {
  const c = window.Chalk;
  if (!c || !c.overlay || typeof c.overlay.register !== 'function') return false;
  C = c;
  install();
  return true;
}

if (!boot()) {
  const retry = () => {
    if (C) return;
    if (boot()) {
      window.removeEventListener('chalk:ready', retry);
      document.removeEventListener('DOMContentLoaded', retry);
    }
  };
  window.addEventListener('chalk:ready', retry);
  document.addEventListener('DOMContentLoaded', retry);
}
})();
