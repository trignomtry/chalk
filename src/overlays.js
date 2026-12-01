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

function afterAsk(s, text, opts) {
  C.ask(text, opts);
  s.close();
}

// ---------------------------------------------------------------------------------------
// STUDY: flashcards (deck or due queue), quiz, timed session
// params: { kind: 'deck'|'quiz'|'review'|'session', id?, subjectId?, sessionId? }
// ---------------------------------------------------------------------------------------

const STUDY_TITLES = { deck: 'Flashcards', review: 'Review', quiz: 'Quiz', session: 'Study session' };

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
const isChoiceCorrect = (q, opt) => normWords(opt) === normWords(q.answer) || gradeLocal(q, opt);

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
  s.qz = { quiz, i: 0, answers: [], pick: -1, result: null };
  s.acts.pick = (b) => quizPick(s, Number(b.dataset.i));
  s.acts.check = () => quizCheck(s);
  s.acts.idk = () => quizCheck(s, true);
  s.acts.next = () => quizNext(s);
  s.acts.retake = () => { s.html(skel(4)); studyQuiz(s, id); };
  s.acts.review = () => {
    const { quiz: qz, result: r } = s.qz;
    const missed = (r.review || []).filter((x) => !x.correct).map((x) => qz.questions.find((q) => q.id === x.questionId)).filter(Boolean);
    const topics = Array.from(new Set(missed.map((q) => q.topic).filter(Boolean))).slice(0, 4);
    afterAsk(s, `I missed ${missed.length} of ${r.total} on “${qz.title}”${topics.length ? ` (${topics.join(', ')})` : ''}. Go over what I got wrong, then quiz me on it again.`, qz.subjectId ? { tutor: qz.subjectId } : undefined);
  };
  s.inputs.sa = (t) => { const b = s.q('[data-act=check]'); if (b) b.disabled = !trim(t.value); };
  s.keyHandler = (e) => quizKeys(s, e);
  quizRender(s);
}

function quizRender(s) {
  const st = s.qz;
  const qs = st.quiz.questions;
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
  const q = st.quiz.questions[st.i];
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
  if (st.i < st.quiz.questions.length - 1) { st.i += 1; st.pick = -1; st.draft = ''; quizRender(s); return; }
  quizSubmit(s);
}

async function quizSubmit(s) {
  const st = s.qz;
  s.html(`<div class="ov-saving">${skel(3)}<p class="ov-hint">Scoring your answers…</p></div>`);
  const answers = st.quiz.questions.map((q, i) => (st.answers[i] ? { questionId: q.id, response: st.answers[i].response } : null)).filter(Boolean);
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
  const missed = quiz.questions.filter((q) => byId.has(q.id) && !byId.get(q.id).correct);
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
  if (!st || st.result || e.ctrlKey || e.metaKey || e.altKey) return false;
  const q = st.quiz.questions[st.i];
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


const planOverlay = createOverlay('plan', (s) => s.html('plan stub'));
/*@@PLAN@@*/

const docOverlay = createOverlay('doc', (s) => s.html('doc stub'));
/*@@DOC@@*/

const knowsOverlay = createOverlay('knows', (s) => s.html('knows stub'));
/*@@KNOWS@@*/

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
