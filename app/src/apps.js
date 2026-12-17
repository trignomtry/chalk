/* Chalk Build — the Bits screen, Bit suggestions in chat, and usage meters.
 *
 * Everything an app shows is drawn by Chalk Canvas (canvas.js) from a tree the server resolved;
 * this file only lists apps, starts builds a person asked for, and carries events back. */
(() => {
  'use strict';
  const shell = () => window.ChalkShell;
  const $ = (id) => document.getElementById(id);
  const node = (tag, cls, text) => {
    const n = document.createElement(tag);
    if (cls) n.className = cls;
    if (text !== undefined && text !== null && text !== '') n.textContent = String(text);
    return n;
  };
  const api = (...a) => shell().api(...a);
  const toast = (...a) => shell().toast(...a);

  const A = { data: null, open: null, canvas: null, jobTimers: new Map(), loading: false };

  async function load({ quiet = false } = {}) {
    if (A.loading) return;
    A.loading = true;
    try {
      A.data = await api('/api/apps');
      render();
      (A.data.jobs || []).filter((j) => !j.done).forEach((j) => watchJob(j.id));
    } catch (e) {
      if (!quiet) toast(e.message, 'error');
    } finally {
      A.loading = false;
    }
  }

  function show() {
    if (A.open) openApp(A.open, { keep: true });
    else load();
  }

  // ───────────────────────── list ─────────────────────────
  function capLabel(id) {
    return (A.data?.capabilities || []).find((c) => c.id === id)?.label || id;
  }

  function permissionList(perms) {
    const ul = node('ul', 'apps-perms');
    (perms || []).forEach((p) => ul.appendChild(node('li', '', p.label || capLabel(p.id))));
    if (!ul.children.length) ul.appendChild(node('li', '', 'Works on its own. Nothing extra.'));
    return ul;
  }

  function proposalCard(p, { inChat = false } = {}) {
    const card = node('article', `apps-proposal${inChat ? ' in-chat' : ''}`);
    card.dataset.proposal = p.id;
    const head = node('div', 'apps-proposal-head');
    head.append(node('span', 'apps-kicker', p.kind === 'new' ? 'Chalk suggests a Bit' : 'Chalk suggests a change'), node('h3', '', p.name));
    card.appendChild(head);
    if (p.why) card.appendChild(node('p', 'apps-why', p.why));
    card.appendChild(node('p', 'apps-desc', p.description));
    card.appendChild(node('p', 'apps-small', 'Chalk works out what it needs. When it is built you accept or deny each permission before it can run.'));
    const actions = node('div', 'apps-actions');
    const status = node('span', 'apps-status');
    if (p.status && p.status !== 'pending') {
      status.textContent = { building: 'Building…', built: 'Built — find it in Bits', failed: p.error || 'Could not be built', dismissed: 'Dismissed' }[p.status] || p.status;
    } else {
      const build = node('button', 'btn primary small', 'Build it'); build.type = 'button';
      const no = node('button', 'btn ghost small', 'Not now'); no.type = 'button';
      build.onclick = async () => {
        build.disabled = no.disabled = true;
        try {
          const r = await api(`/api/apps/proposals/${p.id}/approve`, { method: 'POST', body: {} });
          status.textContent = 'Building…';
          actions.replaceChildren(status);
          if (r.job) watchJob(r.job.id);
          toast('Chalk is building it. You can keep chatting.', 'success');
          if (!inChat) load({ quiet: true });
        } catch (e) { toast(e.message, 'error'); build.disabled = no.disabled = false; }
      };
      no.onclick = async () => {
        build.disabled = no.disabled = true;
        try {
          await api(`/api/apps/proposals/${p.id}/dismiss`, { method: 'POST', body: {} });
          actions.replaceChildren(node('span', 'apps-status', 'Dismissed'));
          if (!inChat) load({ quiet: true });
        } catch (e) { toast(e.message, 'error'); build.disabled = no.disabled = false; }
      };
      actions.append(build, no);
    }
    if (actions.children.length === 0) actions.appendChild(status);
    card.appendChild(actions);
    return card;
  }

  /** The card shown inside a chat reply for `artifact.kind === 'app_proposal'`. */
  function chatCard(artifact) {
    const wrap = node('div', 'apps-chat-card');
    const p = artifact.proposal || { id: artifact.id, name: artifact.title, description: artifact.subtitle, permissions: [], kind: 'new', status: 'pending' };
    wrap.appendChild(proposalCard(p, { inChat: true }));
    // The saved message may predate the person's decision; ask the server what became of it.
    api('/api/apps').then((d) => {
      const mine = (d.proposals || []).find((x) => x.id === p.id);
      if (!mine && p.status === 'pending') wrap.replaceChildren(proposalCard({ ...p, status: 'built' }, { inChat: true }));
    }).catch(() => {});
    return wrap;
  }

  function appCard(app) {
    const card = node('button', `apps-card accent-${app.accent || 'mint'}`); card.type = 'button';
    const top = node('div', 'apps-card-top');
    const review = app.status === 'ready' && app.needsReview;
    top.append(node('span', 'apps-icon', app.icon || '✨'), node('span', `apps-badge st-${review ? 'review' : app.status}`, review ? 'Review permissions' : app.status === 'ready' ? '' : app.status === 'building' ? 'Building…' : 'Failed'));
    card.append(top, node('h3', '', app.name), node('p', 'apps-desc', app.description || ''));
    if (app.status === 'failed' && app.lastError) card.appendChild(node('p', 'apps-error', app.lastError));
    card.onclick = () => (app.status === 'ready' ? (review ? reviewSheet(app) : openApp(app.id)) : app.status === 'failed' ? openDetails(app) : toast('Still building…', 'info'));
    return card;
  }

  function jobCard(job) {
    const c = node('div', `apps-job${job.done ? (job.ok ? ' ok' : ' bad') : ''}`);
    c.dataset.job = job.id;
    c.append(node('strong', '', job.done ? (job.ok ? 'Finished' : 'Could not finish') : 'Building…'), node('span', '', job.message || ''));
    if (job.attempts > 1 && !job.done) c.appendChild(node('span', 'apps-small', `Attempt ${job.attempt} of ${job.attempts}`));
    return c;
  }

  function render() {
    const host = $('apps-content');
    if (!host || !A.data) return;
    A.canvas?.destroy(); A.canvas = null;
    const d = A.data;
    host.replaceChildren();
    const head = node('header', 'apps-head');
    const titles = node('div', '');
    titles.append(node('h2', '', 'Bits'));
    const add = node('button', 'btn primary', 'New Bit'); add.type = 'button';
    add.onclick = () => newAppSheet();
    head.append(titles, add);
    host.appendChild(head);
    if (!d.build.available) {
      host.appendChild(node('div', 'apps-note', d.build.reason || 'Chalk Build is not available on this server.'));
      add.disabled = true;
    }
    const jobs = (d.jobs || []);
    if (jobs.length) {
      const sec = node('section', 'apps-section');
      jobs.forEach((j) => sec.appendChild(jobCard(j)));
      host.appendChild(sec);
    }
    if ((d.proposals || []).length) {
      const sec = node('section', 'apps-section');
      sec.appendChild(node('h3', 'apps-section-title', 'Suggested for you'));
      (d.proposals).forEach((p) => sec.appendChild(proposalCard(p)));
      host.appendChild(sec);
    }
    const sec = node('section', 'apps-section');
    if ((d.apps || []).length) {
      const grid = node('div', 'apps-grid');
      d.apps.forEach((a) => grid.appendChild(appCard(a)));
      sec.appendChild(grid);
    } else {
      sec.appendChild(node('div', 'apps-empty', 'No Bits yet.'));
    }
    host.appendChild(sec);
  }

  // ───────────────────────── jobs ─────────────────────────
  function watchJob(id) {
    if (A.jobTimers.has(id)) return;
    const tick = async () => {
      try {
        const j = await api(`/api/apps/jobs/${id}`);
        document.querySelectorAll(`[data-job="${id}"]`).forEach((n) => n.replaceWith(jobCard(j)));
        if (j.done) {
          A.jobTimers.delete(id);
          toast(j.ok ? j.message : `Couldn't build it: ${j.message}`, j.ok ? 'success' : 'error', 6000);
          await load({ quiet: true });
          // A finished app asks for permissions; say which and let the person accept or deny each.
          const built = (A.data?.apps || []).find((a) => a.id === j.appId && a.status === 'ready' && a.needsReview);
          if (j.ok && built) {
            const onApps = !!$('apps-content')?.offsetParent;
            if (onApps && !A.open) reviewSheet(built);
            else toast(`${built.name} is waiting for you to review its permissions. Open Bits.`, 'info', 7000);
          }
          return;
        }
      } catch { A.jobTimers.delete(id); return; }
      A.jobTimers.set(id, setTimeout(tick, 1800));
    };
    A.jobTimers.set(id, setTimeout(tick, 600));
  }

  // ───────────────────────── new app ─────────────────────────
  function newAppSheet(prefill = {}) {
    const dlg = document.createElement('dialog');
    dlg.className = 'apps-dialog';
    const form = node('form', 'apps-form'); form.method = 'dialog';
    form.appendChild(node('h2', '', 'New Bit'));
    form.appendChild(node('p', 'apps-sub', 'Describe what it should do.'));
    const name = document.createElement('input'); name.placeholder = 'Name (optional)'; name.maxLength = 60; name.value = prefill.name || '';
    const desc = document.createElement('textarea'); desc.rows = 5; desc.placeholder = 'e.g. A mortgage calculator: price, down payment, rate and term → monthly payment and a chart of interest over time.'; desc.required = true;
    form.append(name, desc);
    form.appendChild(node('p', 'apps-small', 'Chalk decides what the Bit needs. When it is built you will see each permission and can accept or deny it.'));
    const row = node('div', 'apps-actions');
    const cancel = node('button', 'btn ghost', 'Cancel'); cancel.type = 'button'; cancel.onclick = () => dlg.close();
    const go = node('button', 'btn primary', 'Build it'); go.type = 'submit';
    row.append(cancel, go); form.appendChild(row);
    form.onsubmit = async (e) => {
      e.preventDefault(); go.disabled = true;
      try {
        const r = await api('/api/apps', { method: 'POST', body: { description: desc.value, name: name.value } });
        dlg.close();
        toast('Chalk is building it.', 'success');
        if (r.job) watchJob(r.job.id);
        load({ quiet: true });
      } catch (err) { toast(err.message, 'error'); go.disabled = false; }
    };
    dlg.appendChild(form); document.body.appendChild(dlg);
    dlg.addEventListener('close', () => dlg.remove());
    dlg.showModal(); desc.focus();
  }

  // ───────────────────────── one app ─────────────────────────
  /** Uploads one file to a bit's screen. Contents go straight to the server; Canvas events
   *  only ever see the metadata this returns. */
  async function uploadFile(id, file) {
    const res = await fetch(`/api/apps/${id}/files`, {
      method: 'POST',
      credentials: 'same-origin',
      cache: 'no-store',
      headers: {
        'Content-Type': file.type || 'application/octet-stream',
        'X-File-Name': encodeURIComponent(file.name),
        'X-Chalk-TZ-Offset': String(-new Date().getTimezoneOffset()),
      },
      body: file,
    });
    const text = await res.text();
    let data = null;
    try { data = text ? JSON.parse(text) : null; } catch { /* not JSON */ }
    if (!res.ok) throw new Error(data?.error || `Upload failed (${res.status}).`);
    return data;
  }

  async function openApp(id, { keep = false } = {}) {
    A.open = id;
    const host = $('apps-content');
    host.replaceChildren(node('p', 'apps-sub', 'Opening…'));
    try {
      const known = (A.data?.apps || []).find((a) => a.id === id);
      if (known?.needsReview) { A.open = null; load(); reviewSheet(known); return; }
      const r = await api(`/api/apps/${id}/canvas`);
      const app = r.app;
      host.replaceChildren();
      const bar = node('header', 'apps-bar');
      const back = node('button', 'btn ghost small', '← Bits'); back.type = 'button'; back.onclick = () => { A.open = null; A.canvas?.destroy(); A.canvas = null; load(); };
      const title = node('div', 'apps-bar-title'); title.append(node('span', 'apps-icon', app.icon), node('h2', '', app.name));
      const change = node('button', 'btn small', 'Change…'); change.type = 'button'; change.onclick = () => changeSheet(app);
      const more = node('button', 'btn ghost small', 'Details'); more.type = 'button'; more.onclick = () => openDetails(app);
      const tools = node('div', 'apps-bar-tools'); tools.append(change, more);
      bar.append(back, title, tools);
      const stage = node('div', 'apps-stage');
      host.append(bar, stage);
      A.canvas = window.ChalkCanvas.mount(stage, r.canvas, {
        onUpload: (file) => uploadFile(id, file),
        onEvent: async (ev) => {
          try {
            const reply = await api(`/api/apps/${id}/event`, { method: 'POST', body: ev });
            if (!reply.ok) { toast(reply.error || 'The Bit reported a problem.', 'error', 5000); return reply; }
            if (reply.toast) toast(reply.toast, 'success', 2200);
            return reply;
          } catch (e) { toast(e.message, 'error'); return null; }
        },
      });
    } catch (e) {
      A.open = null;
      if (e.body?.needsReview && e.body.app) { load(); reviewSheet(e.body.app); return; }
      toast(e.message, 'error');
      load();
    }
  }

  // ───────────────────────── permission review ─────────────────────────
  /** One tick-box row per permission the app asks for: ticked = allowed, unticked = turned off. */
  function reviewRows(app) {
    const wrap = node('div', 'apps-review');
    const boxes = [];
    (app.permissionReview || []).forEach((p) => {
      const row = node('label', 'apps-review-row');
      const cb = document.createElement('input'); cb.type = 'checkbox'; cb.value = p.id; cb.checked = p.state !== 'denied';
      const text = node('span', 'apps-review-text');
      text.appendChild(node('strong', '', p.label));
      if (p.reason) text.appendChild(node('span', 'apps-small', `Why: ${p.reason}`));
      row.append(cb, text); wrap.appendChild(row); boxes.push(cb);
    });
    return { el: wrap, count: boxes.length, allowed: () => boxes.filter((c) => c.checked).map((c) => c.value), setAll: (v) => boxes.forEach((c) => { c.checked = v; }) };
  }

  async function savePermissions(app, allowed) {
    const updated = await api(`/api/apps/${app.id}/permissions`, { method: 'POST', body: { permissions: allowed } });
    if (A.data?.apps) A.data.apps = A.data.apps.map((a) => (a.id === updated.id ? updated : a));
    return updated;
  }

  /** Shown when a Bit finishes building: what it asks for, and accept or deny each one. */
  function reviewSheet(app) {
    const dlg = document.createElement('dialog'); dlg.className = 'apps-dialog';
    const box = node('div', 'apps-form');
    box.append(
      node('h2', '', `${app.icon || '✨'} ${app.name} is ready`),
      node('p', 'apps-sub', 'Choose what it may do.'),
    );
    const rows = reviewRows(app);
    box.appendChild(rows.el);
    const row = node('div', 'apps-actions');
    const denyAll = node('button', 'btn ghost', 'Deny all'); denyAll.type = 'button';
    const allow = node('button', 'btn primary', 'Save & open'); allow.type = 'button';
    const later = node('button', 'btn ghost', 'Later'); later.type = 'button'; later.onclick = () => dlg.close();
    const decide = async (allowed) => {
      allow.disabled = denyAll.disabled = true;
      try { await savePermissions(app, allowed); dlg.close(); openApp(app.id); }
      catch (e) { toast(e.message, 'error'); allow.disabled = denyAll.disabled = false; }
    };
    denyAll.onclick = () => decide([]);
    allow.onclick = () => decide(rows.allowed());
    row.append(later, denyAll, allow); box.appendChild(row);
    dlg.appendChild(box); document.body.appendChild(dlg); dlg.addEventListener('close', () => dlg.remove()); dlg.showModal();
  }

  function changeSheet(app) {
    const dlg = document.createElement('dialog'); dlg.className = 'apps-dialog';
    const form = node('form', 'apps-form'); form.method = 'dialog';
    form.append(node('h2', '', `Change ${app.name}`), node('p', 'apps-sub', 'Say what should change.'));
    const text = document.createElement('textarea'); text.rows = 4; text.required = true; text.placeholder = 'e.g. Add a monthly chart, or make the layout simpler.';
    const scope = document.createElement('select');
    [['both', 'Behavior and layout'], ['ui', 'Layout only (instant, no rebuild)']].forEach(([v, l]) => { const o = document.createElement('option'); o.value = v; o.textContent = l; scope.appendChild(o); });
    const row = node('div', 'apps-actions'); const cancel = node('button', 'btn ghost', 'Cancel'); cancel.type = 'button'; cancel.onclick = () => dlg.close();
    const go = node('button', 'btn primary', 'Build the change'); go.type = 'submit'; row.append(cancel, go);
    form.append(text, scope, row);
    form.onsubmit = async (e) => {
      e.preventDefault(); go.disabled = true;
      try {
        const r = await api(`/api/apps/${app.id}/change`, { method: 'POST', body: { instruction: text.value, scope: scope.value } });
        dlg.close(); toast('Working on the change.', 'success');
        A.open = null; A.canvas?.destroy(); A.canvas = null;
        if (r.job) watchJob(r.job.id);
        load({ quiet: true });
      } catch (err) { toast(err.message, 'error'); go.disabled = false; }
    };
    dlg.appendChild(form); document.body.appendChild(dlg); dlg.addEventListener('close', () => dlg.remove()); dlg.showModal(); text.focus();
  }

  async function openDetails(app) {
    const dlg = document.createElement('dialog'); dlg.className = 'apps-dialog wide';
    const box = node('div', 'apps-form');
    box.append(node('h2', '', app.name), node('p', 'apps-sub', app.description || ''));
    box.appendChild(node('p', 'apps-small', 'Permissions (tick = allowed)'));
    const rows = reviewRows(app);
    if (rows.count) {
      box.appendChild(rows.el);
      const save = node('button', 'btn small', 'Save permissions'); save.type = 'button';
      save.onclick = async () => {
        save.disabled = true;
        try { const u = await savePermissions(app, rows.allowed()); Object.assign(app, u); toast('Permissions saved.', 'success'); } catch (e) { toast(e.message, 'error'); }
        save.disabled = false;
      };
      box.appendChild(save);
    } else box.appendChild(permissionList([]));
    const meta = node('p', 'apps-small', `Logic v${app.logicVersion} · interface v${app.uiVersion} · SDK ${app.sdkVersion || '—'} · using ${Math.round((app.storageBytes || 0) / 1024)} KB of storage`);
    box.appendChild(meta);
    if (app.schedules?.length) {
      box.appendChild(node('p', 'apps-small', 'Scheduled'));
      const ul = node('ul', 'apps-perms'); app.schedules.forEach((s) => ul.appendChild(node('li', '', `${s.spec} → ${s.action}${s.lastError ? ` (last run failed: ${s.lastError})` : ''}`))); box.appendChild(ul);
    }
    if (app.lastError) box.appendChild(node('p', 'apps-error', app.lastError));
    const code = node('pre', 'apps-code', 'Loading source…'); box.appendChild(code);
    api(`/api/apps/${app.id}/source`).then((s) => { code.textContent = s.source || '(no source yet)'; }).catch(() => { code.textContent = ''; });
    const row = node('div', 'apps-actions');
    const del = node('button', 'btn danger', 'Delete Bit'); del.type = 'button';
    del.onclick = async () => {
      if (!(await window.uiConfirm(`Delete “${app.name}” and everything it stored? This can't be undone.`, { confirmLabel: 'Delete', danger: true }))) return;
      try { await api(`/api/apps/${app.id}`, { method: 'DELETE' }); dlg.close(); A.open = null; toast('Deleted.', 'success'); load(); } catch (e) { toast(e.message, 'error'); }
    };
    const close = node('button', 'btn primary', 'Done'); close.type = 'button'; close.onclick = () => dlg.close();
    row.append(del, close); box.appendChild(row);
    dlg.appendChild(box); document.body.appendChild(dlg); dlg.addEventListener('close', () => dlg.remove()); dlg.showModal();
  }

  // ───────────────────────── usage ─────────────────────────
  function fmtCount(n) {
    if (n >= 1e6) return `${(n / 1e6).toFixed(n >= 1e7 ? 0 : 1)}M`;
    if (n >= 1e3) return `${(n / 1e3).toFixed(n >= 1e4 ? 0 : 1)}k`;
    return String(n);
  }

  async function mountUsage(host) {
    if (!host) return;
    host.textContent = 'Loading…';
    try {
      const u = await api('/api/usage');
      host.replaceChildren();
      // The server sends the meters and limits of this person's own plan; this only labels them.
      const planLabel = u.plan?.label || u.label;
      if (planLabel) host.appendChild(node('p', 'apps-small', `${planLabel} plan${u.unlimited ? '' : ' limits'}`));
      if (u.unlimited) host.appendChild(node('p', 'apps-sub', 'No limits.'));
      const list = node('div', 'usage-list');
      (u.meters || []).filter((m) => m.used > 0 || m.limit).forEach((m) => {
        const row = node('div', 'usage-row');
        const top = node('div', 'usage-top');
        top.append(node('span', '', m.label), node('span', 'usage-num', m.limit ? `${fmtCount(m.used)} of ${fmtCount(m.limit)}` : fmtCount(m.used)));
        const track = node('div', 'usage-track'); const fill = node('i');
        const pct = m.limit ? Math.min(100, (m.used / m.limit) * 100) : 0;
        fill.style.width = `${pct}%`; if (pct >= 90) fill.className = 'hot';
        track.appendChild(fill);
        row.append(top, track);
        if (m.limit) row.appendChild(node('span', 'apps-small', `Resets ${new Date(m.resetsAt * 1000).toLocaleDateString(undefined, { month: 'short', day: 'numeric' })}`));
        list.appendChild(row);
      });
      host.appendChild(list);
      host.appendChild(node('p', 'apps-small', u.tier === 'pro'
        ? 'AI usage is estimated from text length. Chalk Pro limits are several times higher than Chalk\'s.'
        : 'AI usage is estimated from text length. These limits are generous and exist to prevent runaway use, not to ration it.'));
    } catch (e) { host.textContent = e.message; }
  }

  window.ChalkApps = { show, load, chatCard, mountUsage };
})();
