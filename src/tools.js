/* Chalk Tools — the things Chalk has learned to do for itself, and what each is allowed to do.
 *
 * A tool is a small tested program Chalk calls during your conversations (gen_<name> in chat).
 * This screen is where you see them, approve what they may touch, run them by hand, look at
 * their versions and history, and switch them off or delete them. Connections (API keys etc.)
 * live here too; a tool can use one only after you grant it, and never sees the secret. */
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

  const T = { data: null, open: null, runsBefore: null, loading: false };

  function relTime(ts) {
    if (!ts) return 'never';
    const s = Math.max(0, Math.floor(Date.now() / 1000) - ts);
    if (s < 60) return 'just now';
    if (s < 3600) return `${Math.floor(s / 60)}m ago`;
    if (s < 86400) return `${Math.floor(s / 3600)}h ago`;
    if (s < 86400 * 30) return `${Math.floor(s / 86400)}d ago`;
    return new Date(ts * 1000).toLocaleDateString();
  }

  function fmtDate(ts) {
    return ts ? new Date(ts * 1000).toLocaleString([], { dateStyle: 'medium', timeStyle: 'short' }) : '—';
  }

  function triggerLabel(t) {
    return { chat: 'Chalk, in chat', heartbeat: 'Background check', followup: 'Follow-up', user: 'You, by hand', test: 'Test' }[t] || t || '';
  }

  async function load({ quiet = false } = {}) {
    if (T.loading) return;
    T.loading = true;
    try {
      T.data = await api('/api/tools');
      if (T.open) openTool(T.open, { keep: true });
      else renderList();
    } catch (e) {
      if (!quiet) toast(e.message, 'error');
    } finally {
      T.loading = false;
    }
  }

  function show() {
    if (T.open) openTool(T.open, { keep: true });
    else load();
  }

  function statusPill(tool) {
    const cls = { active: 'st-active', needs_approval: 'st-review', update_pending: 'st-review', disabled: 'st-off', broken: 'st-broken' }[tool.status] || '';
    return node('span', `tools-badge ${cls}`, tool.statusLabel || tool.status);
  }

  // ───────────────────────── list ─────────────────────────

  function toolCard(t) {
    const card = node('article', 'tools-card');
    const top = node('div', 'tools-card-top');
    const avatar = node('span', 'tools-avatar', (t.name || '?').trim().charAt(0).toUpperCase() || '?');
    top.append(avatar, statusPill(t));
    card.appendChild(top);
    card.appendChild(node('h3', '', t.name));
    card.appendChild(node('p', 'tools-desc', t.description));
    if (t.permissions?.needsReview) {
      card.appendChild(node('p', 'tools-review-note', 'Waiting for your permission review'));
    }
    const meta = node('p', 'tools-meta');
    meta.textContent = `Version ${t.activeVersion || t.pendingVersion || '—'} · ran ${t.runCount}× · last ${relTime(t.lastUsedAt)}`;
    card.appendChild(meta);
    const open = node('button', 'btn ghost small', 'Open'); open.type = 'button';
    open.onclick = () => openTool(t.id);
    const row = node('div', 'tools-actions'); row.appendChild(open); card.appendChild(row);
    return card;
  }

  function connectionRow(c) {
    const row = node('div', 'tools-conn');
    const main = node('div', 'tools-conn-main');
    main.appendChild(node('strong', '', c.label));
    const detail = node('span', 'tools-conn-detail');
    detail.textContent = `${(c.hosts || []).join(', ')} · ${c.auth?.type || ''}${c.auth?.name ? ` (${c.auth.name})` : ''} · secret stored`;
    main.appendChild(detail);
    const used = node('span', 'tools-conn-detail');
    used.textContent = c.usedBy?.length ? `Used by: ${c.usedBy.join(', ')}` : 'Not used by any tool yet';
    main.appendChild(used);
    row.appendChild(main);
    const del = node('button', 'btn ghost small', 'Remove'); del.type = 'button';
    del.onclick = () => confirmRemoveConnection(c);
    row.appendChild(del);
    return row;
  }

  function renderList() {
    const host = $('tools-content');
    if (!host) return;
    T.open = null;
    host.replaceChildren();
    const head = node('div', 'tools-head');
    const titles = node('div');
    titles.appendChild(node('h2', '', 'Tools'));
    titles.appendChild(node('p', 'tools-sub', 'Things Chalk has made for itself so it can do a job properly next time — and keep doing it. Nothing here can touch anything you have not approved.'));
    head.appendChild(titles);
    host.appendChild(head);

    const d = T.data;
    if (d?.status) host.appendChild(node('p', 'tools-note', d.status));
    if (!d?.available) {
      host.appendChild(node('div', 'tools-empty', 'Tools are not available on this server yet.'));
      return;
    }

    const sec = node('section', 'tools-section');
    const used = d.limits?.toolsUsed ?? d.tools?.length ?? 0;
    const cap = d.limits?.tools;
    sec.appendChild(node('h3', 'tools-section-title', `Made by Chalk${cap ? ` (${used} of ${cap})` : ''}`));
    if ((d.tools || []).length) {
      const grid = node('div', 'tools-grid');
      d.tools.forEach((t) => grid.appendChild(toolCard(t)));
      sec.appendChild(grid);
    } else {
      sec.appendChild(node('div', 'tools-empty', 'Chalk has not made any tools yet. When a job needs a capability it does not have — or the same job keeps coming back — it can build one, test it, and show it here for your approval.'));
    }
    host.appendChild(sec);

    const connSec = node('section', 'tools-section');
    const connHead = node('div', 'tools-conn-head');
    connHead.appendChild(node('h3', 'tools-section-title', 'Connections'));
    const add = node('button', 'btn small', 'Add connection'); add.type = 'button';
    add.onclick = () => connectionSheet();
    connHead.appendChild(add);
    connSec.appendChild(connHead);
    connSec.appendChild(node('p', 'tools-sub', 'Your keys for other services. A tool may use one only if you grant it when you review the tool — and it never sees the secret itself; Chalk attaches it.'));
    if ((d.connections || []).length) {
      const list = node('div', 'tools-conn-list');
      d.connections.forEach((c) => list.appendChild(connectionRow(c)));
      connSec.appendChild(list);
    } else {
      connSec.appendChild(node('p', 'tools-sub', 'No connections yet. Add one if a tool needs to sign in to a service for you.'));
    }
    host.appendChild(connSec);

    const builtSec = node('section', 'tools-section');
    builtSec.appendChild(node('h3', 'tools-section-title', 'Built into Chalk'));
    const blist = node('div', 'tools-conn-list');
    (d.builtins || []).forEach((b) => {
      const row = node('div', 'tools-conn');
      const main = node('div', 'tools-conn-main');
      main.appendChild(node('strong', '', b.label));
      main.appendChild(node('span', 'tools-conn-detail', b.description));
      row.appendChild(main);
      row.appendChild(node('span', 'tools-badge st-builtin', 'Built in'));
      blist.appendChild(row);
    });
    builtSec.appendChild(blist);
    host.appendChild(builtSec);
  }

  // ───────────────────────── detail ─────────────────────────

  function permEditor(tool, { onSave } = {}) {
    const wrap = node('div', 'tools-perms');
    const req = tool.permissions?.requested || { capabilities: [], network: [], connections: [] };
    const granted = tool.permissions?.granted || { capabilities: [], network: [], connections: [] };
    const checkRow = (checked, title, sub) => {
      const label = node('label', 'tools-perm-row');
      const box = document.createElement('input');
      box.type = 'checkbox'; box.checked = !!checked;
      const text = node('span', 'tools-perm-text');
      text.appendChild(node('strong', '', title));
      if (sub) text.appendChild(node('span', '', sub));
      label.append(box, text);
      return { label, box };
    };

    const capBoxes = [];
    (req.capabilities || []).forEach((c) => {
      const { label, box } = checkRow(granted.capabilities?.includes(c.id), c.label || c.id, c.reason || '');
      capBoxes.push({ id: c.id, box });
      wrap.appendChild(label);
    });
    const netRows = [];
    (req.network || []).forEach((n) => {
      const g = (granted.network || []).find((x) => x.host === n.host);
      const { label, box } = checkRow(!!g, n.host, n.reason || '');
      const sel = document.createElement('select');
      sel.className = 'tools-perm-select';
      sel.innerHTML = '<option value="read">Read only (GET)</option><option value="write">Read and change</option>';
      sel.value = g?.write ? 'write' : (g ? 'read' : (n.write ? 'write' : 'read'));
      sel.disabled = !box.checked;
      box.addEventListener('change', () => { sel.disabled = !box.checked; });
      label.appendChild(sel);
      netRows.push({ host: n.host, box, sel });
      wrap.appendChild(label);
    });
    const connBoxes = [];
    (req.connections || []).forEach((c) => {
      const sub = c.exists ? (c.reason || '') : `Not set up yet — add this connection below, then allow it. ${c.reason || ''}`;
      const { label, box } = checkRow(granted.connections?.includes(c.id), c.label || c.id, sub);
      if (!c.exists) box.disabled = true;
      connBoxes.push({ id: c.id, box });
      wrap.appendChild(label);
    });
    if (!(req.capabilities || []).length && !(req.network || []).length && !(req.connections || []).length) {
      wrap.appendChild(node('p', 'tools-sub', 'This tool asks for nothing beyond its own private storage, the clock and random numbers.'));
    }

    const fresh = (() => {
      const needsSetup = (req.connections || []).some((c) => !c.exists);
      return needsSetup;
    })();
    if (fresh) {
      const hint = node('p', 'tools-review-note', 'One connection this tool wants has not been added. Add it above, then come back and allow it.');
      wrap.appendChild(hint);
    }

    const save = node('button', 'btn primary', 'Save permissions'); save.type = 'button';
    save.onclick = async () => {
      save.disabled = true;
      try {
        const body = {
          capabilities: capBoxes.filter((x) => x.box.checked).map((x) => x.id),
          network: netRows.filter((x) => x.box.checked).map((x) => ({ host: x.host, write: x.sel.value === 'write' })),
          connections: connBoxes.filter((x) => x.box.checked).map((x) => x.id),
        };
        await api(`/api/tools/${tool.id}/permissions`, { method: 'POST', body });
        toast('Permissions saved.', 'success');
        if (onSave) await onSave();
        else openTool(tool.id, { keep: true });
      } catch (e) {
        toast(e.message, 'error');
        save.disabled = false;
      }
    };
    const row = node('div', 'tools-actions');
    row.appendChild(node('span', 'tools-small', 'Ticked = allowed. Anything unticked stays off.'));
    row.appendChild(save);
    wrap.appendChild(row);
    return wrap;
  }

  function runRow(r) {
    const row = node('div', 'tools-run');
    const head = node('div', 'tools-run-head');
    head.appendChild(node('strong', r.ok ? 'Worked' : 'Failed', ));
    head.className += r.ok ? ' ok' : ' bad';
    const when = node('span', 'tools-conn-detail');
    when.textContent = `${fmtDate(r.at)} · ${triggerLabel(r.trigger)}${r.why ? ` · “${r.why}”` : ''}${r.version ? ` · v${r.version}` : ''}`;
    head.appendChild(when);
    row.appendChild(head);
    const text = r.ok ? (r.summary || '') : (r.error || '');
    if (text) row.appendChild(node('p', 'tools-run-text', text));
    if ((r.hostCalls || []).length) {
      const calls = node('p', 'tools-conn-detail');
      calls.textContent = r.hostCalls.map((h) => h.kind === 'http' ? `${h.method} ${h.host} → ${h.status || h.blocked || 'refused'}` : h.kind).join('  ·  ');
      row.appendChild(calls);
    }
    return row;
  }

  async function openTool(id, { keep = false } = {}) {
    T.open = id;
    const host = $('tools-content');
    if (!host) return;
    host.replaceChildren(node('p', 'tools-sub', 'Opening…'));
    try {
      const r = await api(`/api/tools/${id}`);
      const tool = r;
      host.replaceChildren();

      const bar = node('header', 'tools-bar');
      const back = node('button', 'btn ghost small', '← Tools'); back.type = 'button';
      back.onclick = () => { T.open = null; load(); };
      const title = node('div', 'tools-bar-title');
      title.append(node('span', 'tools-avatar', (tool.name || '?').trim().charAt(0).toUpperCase()), node('h2', '', tool.name));
      bar.append(back, title, statusPill(tool));
      host.appendChild(bar);

      host.appendChild(node('p', 'tools-desc-wide', tool.description));
      const origin = tool.origin || {};
      const why = node('div', 'tools-note');
      const whyText = [];
      if (origin.justification) whyText.push(origin.justification);
      if (origin.request) whyText.push(`You asked: “${origin.request}”`);
      why.textContent = whyText.length ? `Why Chalk made this: ${whyText.join(' ')}` : 'Made by Chalk for itself.';
      host.appendChild(why);

      const meta = node('p', 'tools-sub');
      meta.textContent = `${tool.scope === 'thread' ? 'Only in the conversation where Chalk made it. ' : ''}Made ${fmtDate(tool.createdAt)} · version ${tool.activeVersion || tool.pendingVersion || '—'} of ${tool.versionCount} · ran ${tool.runCount}× (${tool.failureCount} failed) · last used ${relTime(tool.lastUsedAt)}`;
      host.appendChild(meta);
      if (tool.lastError) host.appendChild(node('p', 'tools-error', tool.lastError));

      // On/off
      const ctl = node('div', 'tools-actions left');
      const toggle = node('button', 'btn small', tool.enabled ? 'Switch off' : 'Switch on'); toggle.type = 'button';
      toggle.onclick = async () => {
        toggle.disabled = true;
        try {
          await api(`/api/tools/${id}`, { method: 'PATCH', body: { enabled: !tool.enabled } });
          toast(tool.enabled ? 'Tool switched off. Chalk will not use it.' : 'Tool switched on.', 'success');
          openTool(id, { keep: true });
        } catch (e) { toast(e.message, 'error'); toggle.disabled = false; }
      };
      ctl.appendChild(toggle);
      host.appendChild(ctl);

      // Permissions
      const permSec = node('section', 'tools-section');
      permSec.appendChild(node('h3', 'tools-section-title', 'What this tool may do'));
      permSec.appendChild(node('p', 'tools-sub', 'Chalk made it ask; you decide. Nothing unticked is allowed — not now, not later, without you coming back here.'));
      permSec.appendChild(permEditor(tool));
      host.appendChild(permSec);

      // Run by hand
      const runSec = node('section', 'tools-section');
      runSec.appendChild(node('h3', 'tools-section-title', 'Try it'));
      const fields = tool.inputFields || [];
      if (fields.length) {
        const fl = node('p', 'tools-sub');
        fl.textContent = fields.map((f) => `${f.name} (${f.type}${f.required ? ', needed' : ''}${f.description ? ` — ${f.description}` : ''})`).join(' · ');
        runSec.appendChild(fl);
      }
      const argsBox = document.createElement('textarea');
      argsBox.rows = 3; argsBox.value = '{}'; argsBox.className = 'tools-args';
      argsBox.setAttribute('aria-label', 'Arguments as JSON');
      const out = node('pre', 'tools-code');
      out.hidden = true;
      const runBtn = node('button', 'btn small', 'Run it now'); runBtn.type = 'button';
      runBtn.onclick = async () => {
        let parsed;
        try { parsed = JSON.parse(argsBox.value || '{}'); } catch { toast('The arguments are not valid JSON.', 'error'); return; }
        runBtn.disabled = true;
        try {
          const res = await api(`/api/tools/${id}/run`, { method: 'POST', body: { args: parsed } });
          out.hidden = false;
          out.textContent = res.ok ? JSON.stringify(res.result, null, 2) : (`Failed: ${res.error || 'the tool reported a problem'}`);
          openTool(id, { keep: true });
        } catch (e) {
          out.hidden = false;
          out.textContent = `Failed: ${e.message}`;
        } finally { runBtn.disabled = false; }
      };
      const runRowWrap = node('div', 'tools-actions left');
      runRowWrap.appendChild(runBtn);
      runSec.append(argsBox, runRowWrap, out);
      host.appendChild(runSec);

      // Versions
      const verSec = node('section', 'tools-section');
      verSec.appendChild(node('h3', 'tools-section-title', 'Versions'));
      (r.versions || []).slice().reverse().forEach((v) => {
        const row = node('div', 'tools-version');
        const main = node('div', 'tools-conn-main');
        const label = { active: 'Active', pending_approval: 'Waiting for you', superseded: 'Old version', rolled_back: 'Rolled back', failed: 'Did not pass' }[v.status] || v.status;
        main.appendChild(node('strong', '', `Version ${v.n} — ${label}`));
        const det = node('span', 'tools-conn-detail');
        det.textContent = `${fmtDate(v.createdAt)} · ${Math.max(1, Math.round((v.sizeBytes || 0) / 1024))} KB · ${v.examples} example${v.examples === 1 ? '' : 's'}${v.note ? ` · ${v.note}` : ''}`;
        main.appendChild(det);
        row.appendChild(main);
        const view = node('button', 'btn ghost small', 'Look inside'); view.type = 'button';
        view.onclick = () => versionSheet(id, v.n);
        row.appendChild(view);
        if (!v.active) {
          const use = node('button', 'btn small', v.status === 'pending_approval' ? 'Approve & use' : 'Use this version'); use.type = 'button';
          use.onclick = async () => {
            use.disabled = true;
            try {
              await api(`/api/tools/${id}/versions/${v.n}/activate`, { method: 'POST' });
              toast(`Version ${v.n} is now active.`, 'success');
              openTool(id, { keep: true });
            } catch (e) { toast(e.message, 'error'); use.disabled = false; }
          };
          row.appendChild(use);
        }
        verSec.appendChild(row);
      });
      host.appendChild(verSec);

      // History
      const histSec = node('section', 'tools-section');
      histSec.appendChild(node('h3', 'tools-section-title', 'History'));
      const list = node('div', 'tools-runs');
      (r.latestRuns || []).forEach((run) => list.appendChild(runRow(run)));
      if (!(r.latestRuns || []).length) list.appendChild(node('p', 'tools-sub', 'Not run yet.'));
      histSec.appendChild(list);
      const more = node('button', 'btn ghost small', 'Show older runs'); more.type = 'button';
      more.onclick = async () => {
        const runs = [...list.children].length;
        try {
          const all = await api(`/api/tools/${id}/runs?limit=60`);
          list.replaceChildren();
          (all.runs || []).forEach((run) => list.appendChild(runRow(run)));
          more.disabled = true; more.textContent = 'That is everything';
        } catch (e) { toast(e.message, 'error'); }
      };
      histSec.appendChild(more);
      host.appendChild(histSec);

      // Danger zone
      const danger = node('div', 'tools-actions');
      const del = node('button', 'btn ghost small danger', 'Delete this tool'); del.type = 'button';
      del.onclick = () => confirmDeleteTool(tool);
      danger.appendChild(del);
      host.appendChild(danger);
    } catch (e) {
      T.open = null;
      toast(e.message, 'error');
      load();
    }
  }

  // ───────────────────────── dialogs ─────────────────────────

  function dialogBox() {
    const dlg = document.createElement('dialog');
    dlg.className = 'tools-dialog wide';
    dlg.addEventListener('close', () => dlg.remove());
    document.body.appendChild(dlg);
    return dlg;
  }

  async function versionSheet(id, n) {
    const dlg = dialogBox();
    const box = node('div', 'tools-form');
    box.appendChild(node('h2', '', `Version ${n}`));
    box.appendChild(node('p', 'tools-sub', 'Loading…'));
    dlg.appendChild(box); dlg.showModal();
    try {
      const v = await api(`/api/tools/${id}/versions/${n}`);
      box.replaceChildren();
      box.appendChild(node('h2', '', `Version ${v.n}`));
      if (v.note) box.appendChild(node('p', 'tools-sub', v.note));
      if (v.behavior) {
        box.appendChild(node('h3', 'tools-section-title', 'What it was asked to do'));
        box.appendChild(node('p', 'tools-desc-wide', v.behavior));
      }
      const code = node('pre', 'tools-code big', v.source || '(no source)');
      box.appendChild(node('h3', 'tools-section-title', 'Program'));
      box.appendChild(code);
      const close = node('button', 'btn primary', 'Close'); close.type = 'button';
      close.onclick = () => dlg.close();
      const row = node('div', 'tools-actions'); row.appendChild(close); box.appendChild(row);
    } catch (e) {
      box.replaceChildren(node('p', 'tools-error', e.message));
    }
  }

  function confirmDialog(title, body, confirmLabel, danger, onConfirm) {
    const dlg = document.createElement('dialog');
    dlg.className = 'tools-dialog';
    dlg.addEventListener('close', () => dlg.remove());
    const form = node('div', 'tools-form');
    form.appendChild(node('h2', '', title));
    form.appendChild(node('p', 'tools-sub', body));
    const row = node('div', 'tools-actions');
    const cancel = node('button', 'btn ghost', 'Cancel'); cancel.type = 'button'; cancel.onclick = () => dlg.close();
    const go = node('button', `btn ${danger ? 'danger' : 'primary'}`, confirmLabel); go.type = 'button';
    go.onclick = async () => { go.disabled = true; await onConfirm(() => dlg.close()); };
    row.append(cancel, go);
    form.appendChild(row);
    dlg.appendChild(form);
    document.body.appendChild(dlg);
    dlg.showModal();
  }

  function confirmDeleteTool(tool) {
    confirmDialog(
      `Delete “${tool.name}”?`,
      'The tool, all its versions, its private storage and its history will be gone. Chalk can make a new one later if a job needs it again.',
      'Delete tool', true,
      async (close) => {
        try {
          await api(`/api/tools/${tool.id}`, { method: 'DELETE' });
          close();
          T.open = null;
          toast('Tool deleted.', 'success');
          load({ quiet: true });
        } catch (e) { toast(e.message, 'error'); }
      },
    );
  }

  function confirmRemoveConnection(c) {
    confirmDialog(
      `Remove “${c.label}”?`,
      'The secret will be deleted from this server. Any tool using this connection will stop being able to sign in to that service until a new connection is added and granted.',
      'Remove connection', true,
      async (close) => {
        try {
          await api(`/api/tools/connections/${c.id}`, { method: 'DELETE' });
          close();
          toast('Connection removed.', 'success');
          load({ quiet: true });
        } catch (e) { toast(e.message, 'error'); }
      },
    );
  }

  function connectionSheet() {
    const dlg = document.createElement('dialog');
    dlg.className = 'tools-dialog';
    dlg.addEventListener('close', () => dlg.remove());
    const form = node('form', 'tools-form'); form.method = 'dialog';
    form.appendChild(node('h2', '', 'Add a connection'));
    form.appendChild(node('p', 'tools-sub', 'For a service Chalk should sign in to on your behalf. The secret is stored only on this server, is never shown in chat or to a tool, and is sent only to the hosts you list.'));

    const label = document.createElement('input'); label.placeholder = 'Label, e.g. Vortice API key'; label.maxLength = 80; label.required = true;
    const hosts = document.createElement('textarea'); hosts.rows = 2; hosts.placeholder = 'Hosts it may be sent to, one per line\napi.vortice.app'; hosts.required = true;
    const authSel = document.createElement('select');
    authSel.innerHTML = '<option value="bearer">Bearer token (Authorization: Bearer …)</option><option value="header">A named header</option><option value="basic">Basic user:password</option><option value="query">A query parameter</option>';
    const authNameWrap = node('div');
    const authName = document.createElement('input'); authName.placeholder = 'Header or parameter name, e.g. X-API-Key'; authName.maxLength = 80;
    authNameWrap.appendChild(authName);
    const syncName = () => { authNameWrap.hidden = !(authSel.value === 'header' || authSel.value === 'query'); };
    authSel.addEventListener('change', syncName); syncName();
    const secret = document.createElement('input'); secret.type = 'password'; secret.placeholder = 'The secret'; secret.required = true; secret.autocomplete = 'off';
    form.append(label, hosts, authSel, authNameWrap, secret);

    const row = node('div', 'tools-actions');
    const cancel = node('button', 'btn ghost', 'Cancel'); cancel.type = 'button'; cancel.onclick = () => dlg.close();
    const go = node('button', 'btn primary', 'Save connection'); go.type = 'submit';
    row.append(cancel, go); form.appendChild(row);

    form.onsubmit = async (e) => {
      e.preventDefault(); go.disabled = true;
      try {
        await api('/api/tools/connections', {
          method: 'POST',
          body: {
            label: label.value,
            hosts: hosts.value.split(/[\n,]+/).map((h) => h.trim()).filter(Boolean),
            auth: { type: authSel.value, name: authName.value.trim() },
            secret: secret.value,
          },
        });
        dlg.close();
        toast('Connection saved. Grant it to a tool when you review that tool.', 'success');
        load({ quiet: true });
      } catch (err) { toast(err.message, 'error'); go.disabled = false; }
    };
    dlg.appendChild(form);
    document.body.appendChild(dlg);
    dlg.showModal(); label.focus();
  }

  // ───────────────────────── chat card ─────────────────────────

  function chatCard(a) {
    const t = a.tool || {};
    const card = node('article', 'tools-chat-card');
    card.appendChild(node('span', 'tools-kicker', 'Chalk made a tool'));
    card.appendChild(node('h3', '', a.title || t.name || 'Tool'));
    if (a.subtitle || t.description) card.appendChild(node('p', 'tools-desc', a.subtitle || t.description));
    if (t.permissions?.needsReview) {
      card.appendChild(node('p', 'tools-review-note', 'It needs your permission review before it can run.'));
    }
    const row = node('div', 'tools-actions left');
    const open = node('button', 'btn small', t.permissions?.needsReview ? 'Review permissions' : 'Open in Tools'); open.type = 'button';
    open.onclick = () => { shell().switchView('tools'); openTool(a.id); };
    row.appendChild(open);
    card.appendChild(row);
    return card;
  }

  window.ChalkTools = { show, chatCard, openTool };
})();
