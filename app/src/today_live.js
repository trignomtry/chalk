/* Today, made actionable: the live cards (agenda, the one thing, tasks, memory), the event
 * editor, the memory sheet and the focus timer. The server derives everything from real data on
 * each request (`/api/today` → `live`), so this file only draws it and sends the person's
 * changes back; after every change it reloads Today so the cards stay true.
 *
 * Contract with app.js: window.ChalkToday.{attach, widget, status, metaHTML, afterRender, init};
 * it uses window.ChalkShell {api, toast, askChalk, renderRows, reloadToday, refreshToday}. */
(() => {
  'use strict';
  const shell = () => window.ChalkShell;
  const api = (...a) => shell().api(...a);
  const toast = (...a) => shell().toast(...a);
  const esc = (v) => String(v ?? '')
    .replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;').replace(/'/g, '&#39;');
  const $ = (id) => document.getElementById(id);

  const T = {
    data: null,
    snapAt: 0,
    nextOpen: false,
    cueOpen: new Set(),
    minutes: Number(localStorage.getItem('chalk.focusMinutes')) || 25,
    finishing: false,
    stepDraft: '',
    notified: '',
    busy: false,
  };

  const ICON = {
    chevron: '<path d="m6 9 6 6 6-6"/>',
    check: '<path d="m5 12 5 5 9-10"/>',
    arrow: '<path d="M5 12h14"/><path d="m13 6 6 6-6 6"/>',
    play: '<path d="M7 5v14l11-7z"/>',
    pause: '<path d="M8 5v14M16 5v14"/>',
    close: '<path d="M6 6l12 12M18 6 6 18"/>',
    pin: '<path d="M12 17v5"/><path d="M9 3h6l-1 6 3 3H7l3-3z"/>',
    edit: '<path d="M4 20h4L19 9l-4-4L4 16z"/>',
    spark: '<path d="M12 3v4M12 17v4M3 12h4M17 12h4M6 6l2.5 2.5M15.5 15.5 18 18M18 6l-2.5 2.5M8.5 15.5 6 18"/>',
  };
  const icon = (n, s = 14) => `<svg viewBox="0 0 24 24" width="${s}" height="${s}" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">${ICON[n] || ICON.spark}</svg>`;

  // ───────────── time ─────────────
  const serverSec = () => (T.data?.live?.serverNow || Date.now() / 1000) + (Date.now() - T.snapAt) / 1000;
  function clock(hhmm) {
    if (!hhmm) return 'All day';
    const [h, m] = String(hhmm).split(':').map(Number);
    if (Number.isNaN(h)) return hhmm;
    const d = new Date();
    d.setHours(h, m || 0, 0, 0);
    return d.toLocaleTimeString(undefined, { hour: 'numeric', minute: '2-digit' });
  }
  const clockEpoch = (ts) => new Date(ts * 1000).toLocaleTimeString(undefined, { hour: 'numeric', minute: '2-digit' });
  function dur(sec) {
    const s = Math.max(0, Math.round(sec));
    if (s < 60) return 'under a minute';
    const m = Math.round(s / 60);
    if (m < 60) return `${m} min`;
    const h = Math.floor(m / 60);
    const r = m % 60;
    return r ? `${h}h ${r}m` : `${h}h`;
  }
  function rel(ts) {
    const s = serverSec() - ts;
    if (s < 60) return 'just now';
    if (s < 3600) return `${Math.floor(s / 60)} min ago`;
    if (s < 86400) return `${Math.floor(s / 3600)} hr ago`;
    return `${Math.floor(s / 86400)} d ago`;
  }
  const mmss = (sec) => {
    const s = Math.abs(Math.round(sec));
    return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')}`;
  };
  const live = () => T.data?.live || {};

  // ───────────── state ─────────────
  function attach(data) {
    T.data = data;
    T.snapAt = Date.now();
  }

  async function reload() {
    try { await shell().reloadToday(); } catch { /* the page shows its own error state */ }
  }

  async function act(fn, { reloadAfter = true } = {}) {
    if (T.busy) return null;
    T.busy = true;
    try {
      const out = await fn();
      if (reloadAfter) await reload();
      return out ?? true;
    } catch (e) {
      toast(e.message || 'That did not work.', 'error');
      if (e.status === 409 || e.status === 404) await reload();
      return null;
    } finally {
      T.busy = false;
    }
  }

  // ───────────── status line + meta ─────────────
  function status(data) {
    const lv = data?.live || {};
    const at = lv.refreshedAt || 0;
    if (lv.suggestion?.kind === 'changed' && lv.briefingAt) {
      return { text: `Calendar changed since ${clockEpoch(lv.briefingAt)}`, tone: 'warn', since: 0, title: 'Refresh to rewrite the briefing.' };
    }
    if (!at) return null;
    const parts = [];
    if (lv.briefingAt) parts.push(`Briefing written ${clockEpoch(lv.briefingAt)}`);
    if (lv.calendarSyncedAt) parts.push(`Calendar synced ${clockEpoch(lv.calendarSyncedAt)}`);
    const age = serverSec() - at;
    return { text: `Refreshed ${rel(at)}`, tone: age > 6 * 3600 ? 'stale' : 'ready', since: at, title: parts.join(' · ') };
  }

  function metaHTML(data) {
    const facts = Number(data.memoryFacts || 0);
    const events = (data.agenda || []).filter((e) => !(e.startTime == null && ['task', 'reminder', 'deadline', 'assignment'].includes(e.kind))).length;
    const out = [];
    if (events) out.push(`<button type="button" class="meta-btn" data-t="goto-agenda">${events} ${events === 1 ? 'event' : 'events'}</button>`);
    if (facts) out.push(`<button type="button" class="meta-btn memory" data-t="memory-open" title="See and correct what Chalk remembers">${facts} ${facts === 1 ? 'thing' : 'things'} remembered</button>`);
    const f = live().focus;
    if (f?.todayMinutes) out.push(`<span>${f.todayMinutes} min focused</span>`);
    return out.join('<span class="meta-sep" aria-hidden="true"></span>');
  }

  // ───────────── cards ─────────────
  function head(widget, kind) {
    const subtitle = widget.subtitle ? `<p>${esc(widget.subtitle)}</p>` : '';
    return `<header class="widget-head"><span class="widget-icon" aria-hidden="true">${shell().widgetIcon(kind || widget.kind)}</span><div class="widget-title-wrap"><h2>${esc(widget.title || 'Today')}</h2>${subtitle}</div></header>`;
  }

  function prepHTML(n) {
    if (!n.prep?.length) return '<p class="next-empty">Nothing to prepare. You are set.</p>';
    return `<ul class="next-prep-list">${n.prep.map((p) => {
      if (p.kind === 'subtask') {
        return `<li><button type="button" class="prep-check" data-t="subtask" data-event="${esc(n.id)}" data-id="${esc(p.id)}" aria-label="Done: ${esc(p.text)}"></button><span>${esc(p.text)}</span></li>`;
      }
      const label = { reminder: 'Reminder', location: 'Where', note: 'Note', memory: 'Remember' }[p.kind] || '';
      return `<li><span class="prep-tag ${esc(p.kind)}">${label}</span><span>${esc(p.text)}</span></li>`;
    }).join('')}</ul>`;
  }

  function nextHTML() {
    const lv = live();
    const n = lv.next;
    let out = '';
    if (n) {
      const label = n.inProgress ? 'Now' : 'Next';
      const when = n.inProgress
        ? `until ${clock(n.endTime) === 'All day' ? '' : clock(n.endTime)}`
        : `<span data-tick="next" data-at="${n.startsAt}"></span>`;
      out += `<div class="next-up${T.nextOpen ? ' open' : ''}">
        <button type="button" class="next-main" data-t="next-toggle" aria-expanded="${T.nextOpen}">
          <span class="next-label">${label}</span>
          <strong>${esc(n.title)}</strong>
          <span class="next-when">${when}</span>
          <span class="next-chevron">${icon('chevron', 14)}</span>
        </button>
        <div class="next-detail"${T.nextOpen ? '' : ' hidden'}>
          ${prepHTML(n)}
          <div class="next-actions"><button type="button" class="btn small ghost" data-t="event" data-id="${esc(n.id)}">${icon('edit', 12)} Open details</button></div>
        </div>
      </div>`;
    }
    const s = lv.suggestion;
    if (s) {
      out += `<div class="suggest ${esc(s.kind)}" role="status"><span class="suggest-text">${esc(s.text)}</span><button type="button" class="btn small" data-t="suggest">${esc(s.actionLabel)}</button></div>`;
    }
    return out;
  }

  function agendaCard(widget, hero) {
    const rows = (widget.rows || []).filter((r) => r.kind === 'agenda');
    const rest = (widget.rows || []).filter((r) => r.kind !== 'agenda');
    const list = rows.map((r) => {
      const ev = (T.data.agenda || []).find((e) => e.id === r.id) || {};
      const isNext = live().next?.id === r.id;
      return `<button type="button" class="t-agenda${r.done ? ' done' : ''}${isNext ? ' is-next' : ''}" data-t="event" data-id="${esc(r.id)}" data-start="${esc(ev.startTime || '')}" data-end="${esc(ev.endTime || '')}">
        <span class="row-time">${esc(r.value ? clock(r.value) : 'All day')}</span>
        <span class="row-agenda-main"><span class="row-text">${esc(r.text)}</span>${r.detail ? `<span class="row-detail">${esc(r.detail)}</span>` : ''}</span>
        <span class="row-edit" aria-hidden="true">${icon('edit', 13)}</span>
      </button>`;
    }).join('');
    const notes = rest.length ? shell().renderRows(rest) : '';
    return { body: `${nextHTML()}<div class="row-list">${list}</div>${notes}`, hero };
  }

  /** The agenda while the briefing is still being written: same tappable rows, no card chrome. */
  function fallbackAgenda(agenda) {
    return `<div class="row-list">${(agenda || []).filter((e) => !(e.startTime == null && ['task', 'reminder', 'deadline', 'assignment'].includes(e.kind))).map((e) => `<button type="button" class="t-agenda${e.completed ? ' done' : ''}" data-t="event" data-id="${esc(e.id)}" data-start="${esc(e.startTime || '')}" data-end="${esc(e.endTime || '')}"><span class="row-time">${esc(e.startTime ? clock(e.startTime) : 'All day')}</span><span class="row-agenda-main"><span class="row-text">${esc(e.title)}</span>${e.location ? `<span class="row-detail">${esc(e.location)}</span>` : ''}</span><span class="row-edit" aria-hidden="true">${icon('edit', 13)}</span></button>`).join('')}</div>`;
  }

  function tasksCard(widget) {
    const list = (widget.rows || []).map((r) => {
      if (r.ref !== 'task') return shell().renderRows([r]);
      return `<div class="t-task${r.done ? ' done' : ''}">
        <button type="button" class="t-check" data-t="task" data-id="${esc(r.id)}" aria-pressed="${!!r.done}" aria-label="${r.done ? 'Mark not done' : 'Mark done'}: ${esc(r.text)}">${r.done ? icon('check', 11) : ''}</button>
        <button type="button" class="t-task-text" data-t="event" data-id="${esc(r.id)}">${esc(r.text)}${r.detail ? `<em>${esc(r.detail)}</em>` : ''}</button>
      </div>`;
    }).join('');
    return { body: `<div class="row-list">${list}</div>` };
  }

  function memoryCard(widget) {
    const rows = widget.rows || [];
    const list = rows.map((r) => {
      if (r.ref !== 'memory') return shell().renderRows([r]);
      const open = T.cueOpen.has(r.id);
      return `<div class="t-cue${open ? ' open' : ''}">
        <button type="button" class="t-cue-main" data-t="cue" data-id="${esc(r.id)}" aria-expanded="${open}">
          <span class="t-cue-text">${esc(r.text)}</span>
          <span class="t-cue-why">${esc(r.detail || '')}</span>
        </button>
        <div class="t-cue-more"${open ? '' : ' hidden'}>
          ${r.learned ? `<span class="t-cue-learned">${esc(r.learned)}</span>` : ''}
          <span class="t-cue-actions">
            <button type="button" class="btn small" data-t="memory-edit" data-id="${esc(r.id)}">Correct</button>
            <button type="button" class="btn small ghost" data-t="memory-open">Everything I remember</button>
          </span>
        </div>
      </div>`;
    }).join('');
    return { body: `<div class="row-list">${list}</div>` };
  }

  function focusCard(widget) {
    const lv = live();
    const f = lv.focus?.active;
    if (f) return { body: activeFocusHTML(f) };
    const one = lv.one;
    if (!one) return { body: shell().renderRows(widget.rows || []) };
    const prog = one.progress != null
      ? `<div class="panel-row row-progress"><span class="row-progress-head"><span class="row-text">${esc(one.progressLabel || 'Progress')}</span><span class="row-value">${Math.round(one.progress * 100)}%</span></span><span class="progress-track" aria-hidden="true"><span style="width:${Math.round(one.progress * 100)}%"></span></span></div>`
      : '';
    const chips = [15, 25, 50].map((m) => `<button type="button" class="chip${T.minutes === m ? ' on' : ''}" data-t="minutes" data-m="${m}" aria-pressed="${T.minutes === m}">${m}</button>`).join('');
    return { body: `${prog}
      <blockquote class="panel-row row-note">${esc(one.why)}</blockquote>
      ${one.focusedMinutes ? `<div class="panel-row row-stat"><span class="row-text">Focused today</span><span class="row-value">${one.focusedMinutes} min</span></div>` : ''}
      <button type="button" class="panel-row row-action" data-t="focus-start"><span>Start a focus block</span>${icon('arrow', 13)}</button>
      <div class="focus-opts"><span class="focus-opts-label">Minutes</span>${chips}<span class="spacer"></span><button type="button" class="link-btn" data-t="one-change">Change</button></div>` };
  }

  function activeFocusHTML(f) {
    const done = f.stepsDone || 0;
    const pct = Math.round((f.progress || 0) * 100);
    const steps = (f.steps || []).map((s) => `<li class="${s.done ? 'done' : ''}"><button type="button" class="t-check" data-t="focus-step" data-id="${esc(s.id)}" aria-pressed="${!!s.done}" aria-label="${esc(s.text)}">${s.done ? icon('check', 11) : ''}</button><span>${esc(s.text)}</span></li>`).join('');
    const finishing = T.finishing
      ? `<div class="focus-finish"><span>Mark “${esc(f.title)}” done too?</span><button type="button" class="btn small primary" data-t="focus-done" data-task="1">Yes, done</button><button type="button" class="btn small" data-t="focus-done" data-task="0">Just end the block</button></div>`
      : `<div class="focus-buttons">
          <button type="button" class="btn small" data-t="${f.running ? 'focus-pause' : 'focus-resume'}" data-id="${esc(f.id)}">${icon(f.running ? 'pause' : 'play', 12)} ${f.running ? 'Pause' : 'Resume'}</button>
          <button type="button" class="btn small ghost" data-t="focus-add5" data-id="${esc(f.id)}">+5 min</button>
          <button type="button" class="btn small primary" data-t="focus-finish">Finish</button>
          <button type="button" class="btn small ghost" data-t="focus-cancel" data-id="${esc(f.id)}" aria-label="Cancel block">${icon('close', 12)}</button>
        </div>`;
    return `<div class="focus-live" data-block="${esc(f.id)}">
      <div class="focus-time"><span class="focus-clock" data-tick="focus" data-remaining="${f.remainingSecs}" data-running="${f.running}" aria-live="off">${mmss(f.remainingSecs)}</span><span class="focus-clock-label" data-tick="focus-label">${f.remainingSecs < 0 ? 'over' : 'left'}${f.running ? '' : ' · paused'}</span></div>
      <div class="panel-row row-progress"><span class="row-progress-head"><span class="row-text">${f.stepsTotal ? `${done} of ${f.stepsTotal} steps` : `${f.plannedMinutes} min block`}</span><span class="row-value">${pct}%</span></span><span class="progress-track" aria-hidden="true"><span style="width:${pct}%"></span></span></div>
      ${steps ? `<ul class="focus-steps">${steps}</ul>` : ''}
      <form class="focus-add" data-t="focus-add" data-id="${esc(f.id)}"><input type="text" name="step" maxlength="160" placeholder="Add a step" value="${esc(T.stepDraft)}" autocomplete="off" aria-label="Add a step"><button type="submit" class="btn small ghost">Add</button></form>
      ${finishing}
    </div>`;
  }

  /** Cards the page draws itself. Returns the full <section> HTML or null for ordinary cards. */
  function widget(w, layout, extra, idAttr) {
    let r = null;
    if (w.kind === 'agenda') r = agendaCard(w);
    else if (w.kind === 'tasks') r = tasksCard(w);
    else if (w.kind === 'memory') r = memoryCard(w);
    else if (w.kind === 'focus') r = focusCard(w);
    if (!r) return null;
    const accent = ['mint', 'coral', 'lilac', 'sun'].includes(w.accent) ? w.accent : 'mint';
    const pinNote = w.kind === 'focus' && live().focus?.active ? '' : '';
    return `<section class="widget ${layout}${extra} accent-${accent} kind-${esc(w.kind)}"${idAttr}>${head(w)}${pinNote}${r.body}</section>`;
  }

  // ───────────── tick ─────────────
  function tick() {
    if (!T.data || !$('today-content')) return;
    const now = serverSec();
    document.querySelectorAll('[data-tick="next"]').forEach((n) => {
      const left = Number(n.dataset.at) - now;
      n.textContent = left > 30 ? `in ${dur(left)}` : 'starting now';
    });
    const f = live().focus?.active;
    const clockEl = document.querySelector('[data-tick="focus"]');
    if (clockEl && f) {
      const rem = Number(clockEl.dataset.remaining) - (clockEl.dataset.running === 'true' ? (Date.now() - T.snapAt) / 1000 : 0);
      clockEl.textContent = (rem < 0 ? '+' : '') + mmss(rem);
      clockEl.classList.toggle('over', rem < 0);
      const lab = document.querySelector('[data-tick="focus-label"]');
      if (lab) lab.textContent = (rem < 0 ? 'over' : 'left') + (f.running ? '' : ' · paused');
      if (rem <= 0 && f.running && T.notified !== f.id) {
        T.notified = f.id;
        toast(`Focus block finished: ${f.title}`, 'success', 6000);
      }
    }
    const since = document.querySelector('.today-status [data-tick="since"]');
    if (since) since.textContent = `Refreshed ${rel(Number(since.dataset.at))}`;
    const d = new Date();
    const mins = d.getHours() * 60 + d.getMinutes();
    document.querySelectorAll('.t-agenda').forEach((row) => {
      const s = row.dataset.start;
      const e = row.dataset.end || s;
      if (!s) return;
      const [eh, em] = e.split(':').map(Number);
      row.classList.toggle('is-past', eh * 60 + em + (row.dataset.end ? 0 : 30) <= mins);
    });
  }

  // ───────────── dialogs ─────────────
  function dialog() {
    let d = $('t-dialog');
    if (!d) {
      d = document.createElement('dialog');
      d.id = 't-dialog';
      d.className = 'dlg';
      d.innerHTML = '<div class="dlg-inner" id="t-dialog-body"></div>';
      d.addEventListener('click', (e) => { if (e.target === d) d.close(); });
      document.body.appendChild(d);
    }
    return d;
  }
  const dlgBody = () => $('t-dialog-body');
  function openDialog(html, wide = false) {
    const d = dialog();
    d.classList.toggle('wide', wide);
    dlgBody().innerHTML = html;
    dlgBody().querySelectorAll('[data-close]').forEach((b) => { b.onclick = () => d.close(); });
    if (!d.open) d.showModal();
    return dlgBody();
  }
  const closeDialog = () => { const d = $('t-dialog'); if (d?.open) d.close(); };

  const KINDS = ['event', 'appointment', 'task', 'reminder', 'deadline', 'personal', 'travel', 'other'];

  function openEvent(id) {
    const ev = (T.data?.agenda || []).find((e) => e.id === id);
    if (!ev) { toast('That event is not on today anymore.', 'info'); return; }
    const kinds = KINDS.includes(ev.kind) ? KINDS : [ev.kind, ...KINDS];
    const pinned = live().one?.id === ev.id && live().one?.pinned;
    const subs = (ev.subtasks || []).map((s) => `<li class="${s.done ? 'done' : ''}"><button type="button" class="t-check" data-sub="${esc(s.id)}" aria-pressed="${!!s.done}">${s.done ? icon('check', 11) : ''}</button><span>${esc(s.text)}</span></li>`).join('');
    const body = openDialog(`<div class="dlg-head"><div><p class="eyebrow">${esc(ev.kind || 'event')}</p><h2>Edit</h2><p>Changes save to your calendar and Today updates at once.</p></div><button type="button" class="icon-btn" data-close aria-label="Close">${icon('close', 16)}</button></div>
      <form class="t-form" id="t-event-form">
        <label>Title<input name="title" required maxlength="180" value="${esc(ev.title)}"></label>
        <div class="t-row"><label>Date<input type="date" name="date" value="${esc(ev.date)}"></label>
          <label>Starts<input type="time" name="startTime" value="${esc(ev.startTime || '')}"></label>
          <label>Ends<input type="time" name="endTime" value="${esc(ev.endTime || '')}"></label></div>
        <div class="t-row"><label>Kind<select name="kind">${kinds.map((k) => `<option value="${esc(k)}"${k === ev.kind ? ' selected' : ''}>${esc(k)}</option>`).join('')}</select></label>
          <label>Reminder (min before)<input type="number" min="0" max="10080" name="reminderMinutes" value="${ev.reminderMinutes ?? ''}" placeholder="None"></label></div>
        <label>Where<input name="location" maxlength="300" value="${esc(ev.location || '')}"></label>
        <label>Notes<textarea name="notes" rows="3" maxlength="1000">${esc(ev.notes || '')}</textarea></label>
        ${subs ? `<div class="t-subs"><span class="t-label">Steps</span><ul class="focus-steps">${subs}</ul></div>` : ''}
        <label class="t-inline"><input type="checkbox" name="completed"${ev.completed ? ' checked' : ''}> Done</label>
        <p class="form-error" id="t-error" role="alert"></p>
        <div class="dlg-actions t-actions">
          <button type="button" class="btn danger" id="t-delete">Delete</button>
          <span class="spacer"></span>
          <button type="button" class="btn ghost" id="t-pin">${icon('pin', 12)} ${pinned ? 'Not the one thing' : 'Make this the one thing'}</button>
          <button type="button" class="btn ghost" id="t-ask">Ask Chalk</button>
          <button type="submit" class="btn primary">Save</button>
        </div>
      </form>`);
    const form = body.querySelector('#t-event-form');
    const err = body.querySelector('#t-error');
    let force = false;
    const save = async (e) => {
      e?.preventDefault();
      const f = new FormData(form);
      const rm = String(f.get('reminderMinutes') || '').trim();
      const payload = {
        title: String(f.get('title') || '').trim(),
        date: f.get('date') || ev.date,
        startTime: String(f.get('startTime') || ''),
        endTime: String(f.get('endTime') || ''),
        kind: f.get('kind'),
        location: f.get('location') || '',
        notes: f.get('notes') || '',
        reminderMinutes: rm === '' ? null : Number(rm),
        completed: form.elements.completed.checked,
      };
      if (force) payload.force = true;
      err.textContent = '';
      try {
        await api(`/api/calendar/${encodeURIComponent(ev.id)}`, { method: 'PATCH', body: payload });
        closeDialog();
        toast('Saved', 'success');
        await reload();
      } catch (ex) {
        err.textContent = ex.message || 'Could not save.';
        if (ex.status === 409 && ex.body?.conflicts) {
          force = true;
          const btn = form.querySelector('button[type=submit]');
          btn.textContent = 'Save anyway';
        }
      }
    };
    form.addEventListener('submit', save);
    form.addEventListener('input', () => { force = false; form.querySelector('button[type=submit]').textContent = 'Save'; });
    body.querySelectorAll('[data-sub]').forEach((b) => {
      b.onclick = async () => {
        try {
          await api(`/api/events/${encodeURIComponent(ev.id)}/subtasks/${encodeURIComponent(b.dataset.sub)}`, { method: 'PATCH', body: {} });
          const on = b.getAttribute('aria-pressed') !== 'true';
          b.setAttribute('aria-pressed', String(on));
          b.innerHTML = on ? icon('check', 11) : '';
          b.parentElement.classList.toggle('done', on);
          reload();
        } catch (ex) { toast(ex.message, 'error'); }
      };
    });
    const del = body.querySelector('#t-delete');
    let armed = false;
    del.onclick = async () => {
      if (!armed) { armed = true; del.textContent = 'Delete for good?'; setTimeout(() => { armed = false; del.textContent = 'Delete'; }, 3500); return; }
      try {
        await api(`/api/calendar/${encodeURIComponent(ev.id)}`, { method: 'DELETE' });
        closeDialog();
        toast('Deleted', 'success');
        await reload();
      } catch (ex) { err.textContent = ex.message; }
    };
    body.querySelector('#t-pin').onclick = async () => {
      const kind = ['task', 'reminder', 'deadline', 'assignment'].includes(ev.kind) ? 'task' : 'event';
      closeDialog();
      await act(() => (pinned
        ? api('/api/today/one', { method: 'DELETE' })
        : api('/api/today/one', { method: 'POST', body: { kind, id: ev.id } })));
    };
    body.querySelector('#t-ask').onclick = () => {
      closeDialog();
      shell().askChalk(`Tell me about “${ev.title}” on ${ev.date}${ev.startTime ? ` at ${clock(ev.startTime)}` : ''} and what I should do to prepare.`);
    };
  }

  // Memory sheet --------------------------------------------------------------------------
  const M = { entries: [], q: '', editing: '', error: '', focusId: '' };
  const CAT = { core: 'About you', subject: 'Subjects', episodic: 'Things that happened', working: 'In progress', project: 'Projects' };

  async function openMemory(focusId = '') {
    M.focusId = focusId;
    M.editing = focusId;
    M.q = '';
    M.error = '';
    renderMemory();
    try {
      const r = await api('/api/memory/entries?thread=all');
      M.entries = r.entries || [];
    } catch (e) {
      M.entries = [];
      M.error = e.status === 503 ? 'Memory is still being organised. Try again in a moment.' : e.message;
    }
    renderMemory();
  }

  function renderMemory() {
    const cues = live().cues || [];
    const q = M.q.trim().toLowerCase();
    const match = (e) => !q || `${e.text} ${(e.keywords || []).join(' ')} ${e.subcategory || ''}`.toLowerCase().includes(q);
    const cueIds = new Set(cues.map((c) => c.memoryId));
    const entry = (e, why) => {
      if (M.editing === e.id) {
        return `<div class="m-entry editing" data-id="${esc(e.id)}"><textarea rows="3" maxlength="1200" aria-label="Correct this memory">${esc(e.text)}</textarea><div class="m-actions"><button type="button" class="btn small primary" data-m="save" data-id="${esc(e.id)}">Save</button><button type="button" class="btn small ghost" data-m="cancel">Cancel</button></div></div>`;
      }
      return `<div class="m-entry" data-id="${esc(e.id)}"><div class="m-text">${esc(e.text)}</div>${why ? `<div class="m-why">${esc(why)}</div>` : ''}<div class="m-actions"><button type="button" class="btn small ghost" data-m="edit" data-id="${esc(e.id)}">Correct</button><button type="button" class="btn small ghost danger" data-m="forget" data-id="${esc(e.id)}">Forget</button></div></div>`;
    };
    const relevant = cues.map((c) => {
      const e = M.entries.find((x) => x.id === c.memoryId) || { id: c.memoryId, text: c.text, keywords: [] };
      return match(e) ? entry(e, `${c.why} · ${c.learned}`) : '';
    }).join('');
    const groups = {};
    M.entries.filter((e) => match(e) && !cueIds.has(e.id)).forEach((e) => { (groups[e.category] ||= []).push(e); });
    const all = Object.keys(groups).map((cat) => `<section class="m-group"><h3>${esc(CAT[cat] || cat)}</h3>${groups[cat].map((e) => entry(e)).join('')}</section>`).join('');
    const body = openDialog(`<div class="dlg-head"><div><p class="eyebrow">Memory</p><h2>What I remember</h2><p>Fix anything that is wrong or forget what you would rather I did not keep. It changes what Chalk uses everywhere.</p></div><button type="button" class="icon-btn" data-close aria-label="Close">${icon('close', 16)}</button></div>
      <input type="search" class="m-search" placeholder="Search memory" value="${esc(M.q)}" aria-label="Search memory">
      ${M.error ? `<p class="form-error">${esc(M.error)}</p>` : ''}
      ${relevant ? `<section class="m-group relevant"><h3>Relevant today</h3>${relevant}</section>` : ''}
      ${all || (!relevant && !M.error ? '<p class="m-empty">Nothing here yet. Tell Chalk what matters and it will remember.</p>' : '')}`, true);
    const search = body.querySelector('.m-search');
    search.oninput = () => { M.q = search.value; const pos = search.selectionStart; renderMemory(); const s = $('t-dialog-body').querySelector('.m-search'); s.focus(); s.setSelectionRange(pos, pos); };
    body.querySelectorAll('[data-m]').forEach((b) => {
      b.onclick = async () => {
        const id = b.dataset.id;
        if (b.dataset.m === 'edit') { M.editing = id; renderMemory(); return; }
        if (b.dataset.m === 'cancel') { M.editing = ''; renderMemory(); return; }
        if (b.dataset.m === 'save') {
          const text = b.closest('.m-entry').querySelector('textarea').value.trim();
          if (!text) { toast('A memory needs some text. Use Forget to remove it.', 'info'); return; }
          try {
            await api(`/api/memory/entries/${encodeURIComponent(id)}`, { method: 'PATCH', body: { text } });
            const e = M.entries.find((x) => x.id === id); if (e) e.text = text;
            M.editing = '';
            toast('Corrected', 'success');
            renderMemory();
            reload();
          } catch (ex) { toast(ex.message, 'error'); }
        }
        if (b.dataset.m === 'forget') {
          if (b.dataset.armed !== '1') { b.dataset.armed = '1'; b.textContent = 'Forget for good?'; setTimeout(() => { b.dataset.armed = ''; b.textContent = 'Forget'; }, 3500); return; }
          try {
            await api(`/api/memory/entries/${encodeURIComponent(id)}`, { method: 'DELETE' });
            M.entries = M.entries.filter((x) => x.id !== id);
            toast('Forgotten', 'success');
            renderMemory();
            reload();
          } catch (ex) { toast(ex.message, 'error'); }
        }
      };
    });
    const ta = body.querySelector('.m-entry.editing textarea');
    if (ta && M.focusId) { ta.focus(); ta.scrollIntoView({ block: 'center' }); M.focusId = ''; }
  }

  function openChooser() {
    const tasks = (live().tasks || []).filter((t) => !t.done);
    const goals = []; // goals are chosen from chat; tasks are what is on today's list
    const items = tasks.map((t) => `<button type="button" class="chooser-item" data-id="${esc(t.id)}"><strong>${esc(t.title)}</strong><span>${esc(t.overdue ? 'Overdue' : t.date)}</span></button>`).join('');
    const body = openDialog(`<div class="dlg-head"><div><p class="eyebrow">The one thing</p><h2>What matters most?</h2><p>Pick what you want at the top of today. Chalk keeps it there until it is done.</p></div><button type="button" class="icon-btn" data-close aria-label="Close">${icon('close', 16)}</button></div>
      <div class="chooser">${items || '<p class="m-empty">No open tasks. Ask Chalk to add one.</p>'}</div>
      <div class="dlg-actions">${live().one?.pinned ? '<button type="button" class="btn ghost" id="t-unpin">Let Chalk choose</button>' : ''}</div>`);
    void goals;
    body.querySelectorAll('.chooser-item').forEach((b) => {
      b.onclick = async () => { closeDialog(); await act(() => api('/api/today/one', { method: 'POST', body: { kind: 'task', id: b.dataset.id } })); };
    });
    body.querySelector('#t-unpin')?.addEventListener('click', async () => { closeDialog(); await act(() => api('/api/today/one', { method: 'DELETE' })); });
  }

  // ───────────── actions ─────────────
  async function startFocus() {
    const one = live().one;
    const body = one && one.source !== 'free'
      ? { source: one.source, sourceId: one.id, title: one.title, minutes: T.minutes }
      : { source: 'free', title: one?.title || 'Focus', minutes: T.minutes };
    T.finishing = false;
    await act(() => api('/api/focus', { method: 'POST', body }));
  }

  const focusId = () => live().focus?.active?.id;

  async function onClick(e) {
    const t = e.target.closest('[data-t]');
    if (!t || !$('today-content')?.contains(t)) return;
    const kind = t.dataset.t;
    const id = t.dataset.id;
    switch (kind) {
      case 'event': openEvent(id); break;
      case 'task': {
        const row = (live().tasks || []).find((x) => x.id === id);
        const done = !(row?.done);
        t.setAttribute('aria-pressed', String(done));
        t.parentElement.classList.toggle('done', done);
        await act(() => api(`/api/calendar/${encodeURIComponent(id)}`, { method: 'PATCH', body: { completed: done } }));
        break;
      }
      case 'subtask':
        await act(() => api(`/api/events/${encodeURIComponent(t.dataset.event)}/subtasks/${encodeURIComponent(id)}`, { method: 'PATCH', body: {} }));
        break;
      case 'next-toggle': T.nextOpen = !T.nextOpen; shell().rerenderToday(); break;
      case 'goto-agenda': document.getElementById('today-agenda')?.scrollIntoView({ behavior: 'smooth', block: 'start' }); break;
      case 'suggest': {
        const a = live().suggestion?.action || {};
        if (a.type === 'ask') shell().askChalk(a.prompt);
        else if (a.type === 'refresh') shell().refreshToday();
        else if (a.type === 'shortenFocus') await act(() => api(`/api/focus/${encodeURIComponent(a.blockId)}`, { method: 'PATCH', body: { plannedMinutes: a.plannedMinutes } }));
        break;
      }
      case 'cue': if (T.cueOpen.has(id)) T.cueOpen.delete(id); else T.cueOpen.add(id); shell().rerenderToday(); break;
      case 'memory-open': openMemory(); break;
      case 'memory-edit': openMemory(id); break;
      case 'minutes': T.minutes = Number(t.dataset.m); localStorage.setItem('chalk.focusMinutes', String(T.minutes)); shell().rerenderToday(); break;
      case 'focus-start': await startFocus(); break;
      case 'focus-pause': await act(() => api(`/api/focus/${encodeURIComponent(id)}/pause`, { method: 'POST', body: {} })); break;
      case 'focus-resume': await act(() => api(`/api/focus/${encodeURIComponent(id)}/resume`, { method: 'POST', body: {} })); break;
      case 'focus-add5': await act(() => api(`/api/focus/${encodeURIComponent(id)}`, { method: 'PATCH', body: { addMinutes: 5 } })); break;
      case 'focus-cancel': T.finishing = false; await act(() => api(`/api/focus/${encodeURIComponent(id)}/cancel`, { method: 'POST', body: {} })); break;
      case 'focus-finish': {
        const f = live().focus?.active;
        if (f && ['task', 'event', 'goal'].includes(f.source)) { T.finishing = true; shell().rerenderToday(); }
        else await act(() => api(`/api/focus/${encodeURIComponent(focusId())}/complete`, { method: 'POST', body: {} }));
        break;
      }
      case 'focus-done':
        T.finishing = false;
        await act(() => api(`/api/focus/${encodeURIComponent(focusId())}/complete`, { method: 'POST', body: { completeTask: t.dataset.task === '1' } }));
        break;
      case 'focus-step':
        await act(() => api(`/api/focus/${encodeURIComponent(focusId())}`, { method: 'PATCH', body: { toggleStep: id } }));
        break;
      case 'one-change': openChooser(); break;
      default: break;
    }
  }

  async function onSubmit(e) {
    const f = e.target.closest('form[data-t="focus-add"]');
    if (!f) return;
    e.preventDefault();
    const text = String(new FormData(f).get('step') || '').trim();
    if (!text) return;
    T.stepDraft = '';
    await act(() => api(`/api/focus/${encodeURIComponent(f.dataset.id)}`, { method: 'PATCH', body: { addStep: text } }));
  }

  let inited = false;
  function init() {
    if (inited) return;
    inited = true;
    document.addEventListener('click', onClick);
    document.addEventListener('submit', onSubmit);
    document.addEventListener('input', (e) => { if (e.target.closest?.('.focus-add')) T.stepDraft = e.target.value; });
    setInterval(tick, 1000);
  }

  function afterRender() { tick(); }

  window.ChalkToday = { attach, fallbackAgenda, widget, status, metaHTML, afterRender, init, openMemory, reload };
})();
