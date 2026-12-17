/* Memory — the structured view under Settings → Memory.
 *
 * Chalk keeps memory as small, labelled entries (core, subject, episodic, working, project),
 * each in a thread or shared across all of them. This file lists them, lets a person delete,
 * share or clear them, shows the compact index Chalk actually sees, and reports whether the
 * move from the old memory.md files has been checked. The server decides everything; the page
 * only displays it. All text is set with textContent because memories are free text.
 *
 * Contract with app.js: window.ChalkMemory.mount(root, thread, { onChange }) where `root` is an
 * empty element, `thread` is 'general' or a thread id, and `onChange` is called after anything
 * here changed memory (so the text editor above can refresh). */
(() => {
  'use strict';
  const shell = () => window.ChalkShell;
  const api = (...a) => shell().api(...a);
  const toast = (...a) => shell().toast(...a);
  const node = (tag, cls, text) => {
    const n = document.createElement(tag);
    if (cls) n.className = cls;
    if (text !== undefined && text !== null && text !== '') n.textContent = String(text);
    return n;
  };

  const CATEGORY = {
    core: ['Core', 'Lasting facts about you and how you like things.'],
    subject: ['Subjects', 'What you are learning and how it is going.'],
    episodic: ['Episodes', 'Things that happened that are worth remembering.'],
    working: ['Working', 'What is in progress right now.'],
    project: ['Projects', 'Longer pieces of work.'],
  };
  const SOURCE = {
    tool: 'Chalk saved it',
    capture: 'Picked up from chat',
    migration: 'From your memory.md',
    user_edit: 'Edited by you',
    summary: 'From a summary',
    promotion: 'Promoted',
    seed: 'From setup',
  };

  const M = {
    root: null,
    thread: 'general',
    view: 'thread', // thread | shared | all
    archived: false,
    query: '',
    entries: null,
    total: 0,
    index: null,
    migration: null,
    inactive: false,
    token: 0,
    timer: 0,
    hooks: {},
  };

  // ───────────────────────── styles (once) ─────────────────────────
  function injectStyles() {
    if (document.getElementById('memory-ui-style')) return;
    const s = document.createElement('style');
    s.id = 'memory-ui-style';
    s.textContent = `
      .mem-panel { margin-top: 18px; display: grid; gap: 14px; }
      .mem-bar { display: flex; flex-wrap: wrap; gap: 8px; align-items: center; justify-content: space-between; }
      .mem-tabs { display: inline-flex; gap: 4px; padding: 3px; border: 1px solid var(--line); border-radius: 11px; background: var(--surface-2); }
      .mem-tab { border: 0; background: transparent; color: var(--muted); font: inherit; font-size: 12px; padding: 5px 11px; border-radius: 8px; cursor: pointer; }
      .mem-tab[aria-pressed="true"] { background: var(--surface-4); color: var(--ink); }
      .mem-search { flex: 1 1 160px; min-width: 120px; max-width: 280px; padding: 7px 10px; border-radius: 9px; border: 1px solid var(--line); background: var(--surface-2); color: var(--ink); font: inherit; font-size: 12px; }
      .mem-check { display: inline-flex; gap: 6px; align-items: center; font-size: 11.5px; color: var(--muted); }
      .mem-list { display: grid; gap: 10px; }
      .mem-summary { font-size: 12px; color: var(--muted); line-height: 1.5; }
      .mem-group { border: 1px solid var(--line); border-radius: 14px; background: var(--surface-2); overflow: hidden; }
      .mem-group > header { display: flex; gap: 10px; align-items: baseline; padding: 10px 14px; border-bottom: 1px solid var(--line); }
      .mem-group h3 { margin: 0; font-size: 13px; font-weight: 600; color: var(--ink); }
      .mem-group header p { margin: 0; font-size: 11px; color: var(--muted); }
      .mem-sub { padding: 8px 14px 2px; font-size: 10.5px; letter-spacing: 0.06em; text-transform: uppercase; color: var(--faint); }
      .mem-entry { display: grid; grid-template-columns: 1fr auto; gap: 4px 12px; padding: 8px 14px; border-top: 1px solid var(--line); }
      .mem-sub + .mem-entry, .mem-group > header + .mem-entry { border-top: 0; }
      .mem-text { font-size: 13px; line-height: 1.5; color: var(--ink-soft); overflow-wrap: anywhere; white-space: pre-wrap; }
      .mem-entry.is-archived .mem-text { color: var(--muted); text-decoration: line-through; text-decoration-color: var(--line-strong); }
      .mem-meta { grid-column: 1; display: flex; flex-wrap: wrap; gap: 6px; font-size: 10.5px; color: var(--muted); }
      .mem-chip { padding: 1px 7px; border-radius: 999px; border: 1px solid var(--line); background: var(--surface); }
      .mem-chip.shared { color: var(--mint); border-color: rgba(152, 210, 186, 0.3); background: var(--mint-soft); }
      .mem-chip.sealed { color: var(--lilac); border-color: rgba(184, 173, 226, 0.3); background: var(--lilac-soft); }
      .mem-chip.temp { color: var(--sun); border-color: rgba(229, 199, 131, 0.3); background: var(--sun-soft); }
      .mem-actions { grid-column: 2; grid-row: 1 / span 2; display: flex; gap: 4px; align-items: flex-start; }
      .mem-empty { padding: 18px; text-align: center; font-size: 12px; color: var(--muted); border: 1px dashed var(--line-strong); border-radius: 14px; }
      .mem-details { border: 1px solid var(--line); border-radius: 12px; background: var(--surface-2); padding: 0 14px; }
      .mem-details > summary { cursor: pointer; padding: 10px 0; font-size: 12px; color: var(--ink-soft); }
      .mem-details[open] > summary { border-bottom: 1px solid var(--line); margin-bottom: 10px; }
      .mem-pre { margin: 0 0 12px; padding: 10px 12px; border-radius: 10px; background: var(--surface); border: 1px solid var(--line); font: 11.5px/1.55 var(--mono); color: var(--ink-soft); white-space: pre-wrap; overflow-wrap: anywhere; max-height: 280px; overflow: auto; }
      .mem-src { display: grid; gap: 2px; padding: 8px 0; border-top: 1px solid var(--line); font-size: 11.5px; color: var(--muted); }
      .mem-src:first-of-type { border-top: 0; }
      .mem-src strong { color: var(--ink-soft); font-weight: 600; font-family: var(--mono); font-size: 11px; }
      .mem-ok { color: var(--mint); }
      .mem-bad { color: var(--coral); }
      .mem-foot { display: flex; flex-wrap: wrap; gap: 8px; justify-content: space-between; align-items: center; }
    `;
    document.head.appendChild(s);
  }

  // ───────────────────────── helpers ─────────────────────────
  const fmtDate = (t) => (t ? new Date(t * 1000).toLocaleDateString(undefined, { month: 'short', day: 'numeric', year: 'numeric' }) : '');
  const plural = (n, one, many) => `${n} ${n === 1 ? one : many || `${one}s`}`;
  const catLabel = (c) => (CATEGORY[c] ? CATEGORY[c][0] : c ? c[0].toUpperCase() + c.slice(1) : 'Other');

  function scopeParam() {
    if (M.view === 'shared') return 'shared';
    if (M.view === 'all') return 'all';
    return M.thread || 'general';
  }

  function changed() {
    try { M.hooks.onChange?.(); } catch { /* the page's own refresh must not break this one */ }
  }

  // ───────────────────────── loading ─────────────────────────
  async function loadAll() {
    const token = ++M.token;
    M.inactive = false;
    const entriesUrl = `/api/memory/entries?thread=${encodeURIComponent(scopeParam())}${M.archived ? '&include=archived' : ''}${M.query ? `&q=${encodeURIComponent(M.query)}` : ''}`;
    const [entries, index, migration] = await Promise.allSettled([
      api(entriesUrl),
      api(`/api/memory/index?thread=${encodeURIComponent(M.thread || 'general')}`),
      api('/api/memory/migration'),
    ]);
    if (token !== M.token) return;
    M.migration = migration.status === 'fulfilled' ? migration.value : null;
    if (entries.status === 'fulfilled') {
      M.entries = entries.value.entries || [];
      M.total = entries.value.total ?? M.entries.length;
      M.index = index.status === 'fulfilled' ? index.value : null;
    } else {
      // 503 means the structured store has not validated yet; memory.md still works.
      M.entries = [];
      M.total = 0;
      M.index = null;
      M.inactive = true;
      M.error = entries.reason?.message || '';
    }
    render();
  }

  async function reloadEntriesOnly() {
    const token = ++M.token;
    try {
      const data = await api(`/api/memory/entries?thread=${encodeURIComponent(scopeParam())}${M.archived ? '&include=archived' : ''}${M.query ? `&q=${encodeURIComponent(M.query)}` : ''}`);
      if (token !== M.token) return;
      M.entries = data.entries || [];
      M.total = data.total ?? M.entries.length;
      renderEntries();
    } catch (e) {
      toast(e.message, 'error');
    }
  }

  // ───────────────────────── actions ─────────────────────────
  async function removeEntry(entry, button) {
    button.disabled = true;
    try {
      await api(`/api/memory/entries/${encodeURIComponent(entry.id)}`, { method: 'DELETE' });
      toast('Memory deleted', 'success');
      changed();
      await loadAll();
    } catch (e) {
      toast(e.message, 'error');
      button.disabled = false;
    }
  }

  async function shareEntry(entry, button) {
    button.disabled = true;
    try {
      await api('/api/memory/promote', { method: 'POST', body: { id: entry.id, to: 'shared' } });
      toast('Shared with every thread', 'success');
      changed();
      await loadAll();
    } catch (e) {
      toast(e.message, 'error');
      button.disabled = false;
    }
  }

  async function clearScope() {
    const scope = M.view === 'shared' ? 'shared' : M.thread || 'general';
    const label = scope === 'shared' ? 'the shared memory' : scope === 'general' ? "Chalk's main memory" : 'this thread’s memory';
    if (!(await window.uiConfirm(`Delete everything in ${label}? Chalk will not bring these facts back on its own. Other threads are not touched.`, { confirmLabel: 'Clear', danger: true }))) return;
    try {
      const out = await api('/api/memory/clear', { method: 'POST', body: { scope } });
      toast(`Cleared ${plural(out.cleared ?? 0, 'memory', 'memories')}`, 'success');
      changed();
      await loadAll();
    } catch (e) {
      toast(e.message, 'error');
    }
  }

  async function recheck(button) {
    button.disabled = true;
    button.textContent = 'Checking…';
    try {
      M.migration = await api('/api/memory/migrate', { method: 'POST', body: {} });
      toast(M.migration.validated ? 'Memory checked: nothing is missing' : 'Memory still being used from memory.md', M.migration.validated ? 'success' : 'error');
      changed();
      await loadAll();
    } catch (e) {
      toast(e.message, 'error');
      button.disabled = false;
      button.textContent = 'Re-check';
    }
  }

  // ───────────────────────── rendering ─────────────────────────
  function render() {
    const root = M.root;
    if (!root) return;
    root.replaceChildren();
    const panel = node('div', 'mem-panel');
    panel.appendChild(migrationBlock());
    if (M.inactive) {
      panel.appendChild(node('p', 'settings-note', 'The structured memory view is not active yet. Chalk keeps using your memory.md in the meantime, and the text above is what it reads. Use Re-check once your memory.md has been verified.'));
      root.appendChild(panel);
      return;
    }
    panel.appendChild(toolbar());
    panel.appendChild(node('div', 'mem-summary'));
    const list = node('div', 'mem-list');
    list.id = 'mem-list';
    panel.appendChild(list);
    panel.appendChild(indexBlock());
    panel.appendChild(footer());
    root.appendChild(panel);
    renderEntries();
  }

  function toolbar() {
    const bar = node('div', 'mem-bar');
    const tabs = node('div', 'mem-tabs');
    tabs.setAttribute('role', 'group');
    tabs.setAttribute('aria-label', 'Which memory to show');
    const mainThread = !M.thread || M.thread === 'general';
    [['thread', mainThread ? 'Chalk' : 'This thread'], ['shared', 'Shared'], ['all', 'Everything']].forEach(([view, label]) => {
      const b = node('button', 'mem-tab', label);
      b.type = 'button';
      b.setAttribute('aria-pressed', String(M.view === view));
      b.addEventListener('click', () => {
        if (M.view === view) return;
        M.view = view;
        render();
        reloadEntriesOnly();
      });
      tabs.appendChild(b);
    });
    const search = node('input', 'mem-search');
    search.type = 'search';
    search.placeholder = 'Search memories';
    search.setAttribute('aria-label', 'Search memories');
    search.value = M.query;
    search.addEventListener('input', () => {
      clearTimeout(M.timer);
      M.timer = setTimeout(() => {
        M.query = search.value.trim();
        reloadEntriesOnly();
      }, 250);
    });
    const label = node('label', 'mem-check');
    const box = node('input');
    box.type = 'checkbox';
    box.checked = M.archived;
    box.addEventListener('change', () => {
      M.archived = box.checked;
      reloadEntriesOnly();
    });
    label.append(box, document.createTextNode('Show archived'));
    bar.append(tabs, search, label);
    return bar;
  }

  function renderEntries() {
    const list = document.getElementById('mem-list');
    const summary = M.root?.querySelector('.mem-summary');
    if (!list) return;
    list.replaceChildren();
    const entries = M.entries || [];
    if (summary) {
      const totals = M.index?.totals;
      const parts = [`${plural(M.total, 'memory', 'memories')} shown`];
      if (totals) parts.push(`${totals.entries} in total${totals.archived ? `, ${totals.archived} archived and kept` : ''}`);
      summary.textContent = parts.join(' · ');
    }
    if (!entries.length) {
      list.appendChild(node('div', 'mem-empty', M.query ? 'Nothing matches that search.' : 'Nothing is stored here yet. Chalk adds to this as it learns, and you can tell it to remember something.'));
      return;
    }
    const groups = new Map();
    entries.forEach((e) => {
      if (!groups.has(e.category)) groups.set(e.category, new Map());
      const subs = groups.get(e.category);
      const sub = e.subcategory || '';
      if (!subs.has(sub)) subs.set(sub, []);
      subs.get(sub).push(e);
    });
    groups.forEach((subs, category) => {
      const group = node('section', 'mem-group');
      const head = node('header');
      const count = [...subs.values()].reduce((n, l) => n + l.length, 0);
      head.append(node('h3', '', `${catLabel(category)} · ${count}`), node('p', '', (CATEGORY[category] || [])[1] || ''));
      group.appendChild(head);
      subs.forEach((items, sub) => {
        if (sub) group.appendChild(node('div', 'mem-sub', sub));
        items.forEach((e) => group.appendChild(entryRow(e)));
      });
      list.appendChild(group);
    });
    if (M.total > entries.length) {
      list.appendChild(node('p', 'settings-note', `Showing the first ${entries.length}. Search to narrow it down.`));
    }
  }

  function entryRow(e) {
    const archived = e.status === 'archived';
    const row = node('div', `mem-entry${archived ? ' is-archived' : ''}`);
    row.appendChild(node('div', 'mem-text', e.text));
    const meta = node('div', 'mem-meta');
    if (M.view === 'all' && e.scopeLabel) meta.appendChild(node('span', 'mem-chip', e.scopeLabel));
    if (e.visibility === 'shared' || e.scope === 'shared') meta.appendChild(node('span', 'mem-chip shared', 'Shared'));
    if (e.visibility === 'sealed') meta.appendChild(node('span', 'mem-chip sealed', 'Sealed to this thread'));
    if (e.temporal?.type === 'temporary') {
      meta.appendChild(node('span', 'mem-chip temp', e.temporal.expiresAt ? `Until ${fmtDate(e.temporal.expiresAt)}` : 'Temporary'));
    }
    if (e.pinned) meta.appendChild(node('span', 'mem-chip', 'Pinned'));
    if (archived) meta.appendChild(node('span', 'mem-chip', e.archivedReason ? `Archived: ${String(e.archivedReason).replace(/_/g, ' ')}` : 'Archived'));
    meta.appendChild(node('span', '', SOURCE[e.source?.kind] || ''));
    if (e.updatedAt) meta.appendChild(node('span', '', fmtDate(e.updatedAt)));
    row.appendChild(meta);

    const actions = node('div', 'mem-actions');
    if (!archived && e.scope !== 'shared' && e.visibility !== 'sealed') {
      const share = node('button', 'btn small ghost', 'Share');
      share.type = 'button';
      share.title = 'Make this available in every thread';
      share.addEventListener('click', () => shareEntry(e, share));
      actions.appendChild(share);
    }
    const del = node('button', 'btn small danger', 'Delete');
    del.type = 'button';
    del.addEventListener('click', () => {
      if (del.dataset.armed === '1') {
        removeEntry(e, del);
        return;
      }
      del.dataset.armed = '1';
      del.textContent = 'Sure?';
      setTimeout(() => {
        if (del.isConnected && !del.disabled) {
          del.dataset.armed = '';
          del.textContent = 'Delete';
        }
      }, 3000);
    });
    actions.appendChild(del);
    row.appendChild(actions);
    return row;
  }

  function indexBlock() {
    const details = node('details', 'mem-details');
    details.appendChild(node('summary', '', 'What Chalk sees at the start of a conversation'));
    details.appendChild(node('p', 'settings-note', 'Chalk gets this short outline, plus the few memories that match what you just said. It can search or open the rest when it needs to. Nothing here is thrown away.'));
    const text = M.index?.rendered || 'Memory is empty.';
    details.appendChild(node('pre', 'mem-pre', text));
    const scopes = (M.index?.scopes || []).filter((s) => s.entries > 0);
    if (scopes.length) {
      const sum = node('p', 'mem-summary', scopes.map((s) => `${s.label || s.scope}: ${plural(s.entries, 'memory', 'memories')}`).join(' · '));
      details.appendChild(sum);
    }
    return details;
  }

  function migrationBlock() {
    const mig = M.migration;
    const details = node('details', 'mem-details');
    const sources = mig?.sources || [];
    let state;
    if (!mig) state = 'Status unavailable';
    else if (mig.validated && mig.primary) state = 'Checked, nothing missing';
    else if (mig.lastError) state = 'Needs attention';
    else state = 'Not checked yet';
    const summary = node('summary', '', 'Move from memory.md: ');
    summary.appendChild(node('span', mig?.validated && mig?.primary ? 'mem-ok' : mig?.lastError ? 'mem-bad' : '', state));
    details.appendChild(summary);
    details.appendChild(node('p', 'settings-note', 'Your old memory.md files are never changed or deleted. Each fact in them is copied into the new store and then checked line by line before Chalk relies on it.'));
    if (mig?.lastError) details.appendChild(node('p', 'settings-note mem-bad', mig.lastError));
    sources.forEach((s) => {
      const row = node('div', 'mem-src');
      row.appendChild(node('strong', '', s.file));
      const bits = [
        `${plural(s.bullets, 'fact')} found`,
        `${s.created} copied`,
        s.alreadyPresent ? `${s.alreadyPresent} already there` : '',
        s.skippedTombstoned ? `${s.skippedTombstoned} left out because you deleted them` : '',
        s.archivedCalendarNotes ? `${s.archivedCalendarNotes} old calendar notes archived` : '',
        s.originalPreserved ? 'original kept' : 'original not found',
      ].filter(Boolean);
      row.appendChild(node('span', '', bits.join(' · ')));
      const v = s.validation;
      if (v) row.appendChild(node('span', v.ok ? 'mem-ok' : 'mem-bad', v.ok ? `Verified: ${v.present} of ${v.checked} present` : `${(v.missing || []).length} not found in the new store`));
      if (s.error) row.appendChild(node('span', 'mem-bad', s.error));
      details.appendChild(row);
    });
    if (!sources.length) details.appendChild(node('p', 'settings-note', mig ? 'No memory.md files were found to move.' : 'Could not read the status.'));
    const btn = node('button', 'btn small', 'Re-check');
    btn.type = 'button';
    btn.addEventListener('click', () => recheck(btn));
    const wrap = node('div', 'mem-foot');
    wrap.style.paddingBottom = '12px';
    wrap.appendChild(btn);
    details.appendChild(wrap);
    return details;
  }

  function footer() {
    const foot = node('div', 'mem-foot');
    const note = node('p', 'settings-note', 'Delete removes one memory for good. Share makes it available in every thread.');
    foot.appendChild(note);
    if (M.view !== 'all') {
      const mainThread = !M.thread || M.thread === 'general';
      const label = M.view === 'shared' ? 'Clear shared memory' : mainThread ? 'Clear Chalk’s memory' : 'Clear this thread’s memory';
      const clear = node('button', 'btn small danger', label);
      clear.type = 'button';
      clear.addEventListener('click', clearScope);
      foot.appendChild(clear);
    }
    return foot;
  }

  // ───────────────────────── public entry ─────────────────────────
  function mount(root, thread, hooks) {
    if (!root) return;
    injectStyles();
    const same = M.root === root && M.thread === (thread || 'general');
    M.root = root;
    M.hooks = hooks || {};
    if (!same) {
      M.view = 'thread';
      M.query = '';
    }
    M.thread = thread || 'general';
    if (!root.firstChild) root.appendChild(node('div', 'loading-block')).style.height = '80px';
    loadAll();
  }

  window.ChalkMemory = { mount };
})();
