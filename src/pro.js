/* Chalk Pro — Settings → Plan, and the owner's invitation panel.
 *
 * This file only displays what the server says. Which plan a person is on, whether they are the
 * owner, and every invitation change are decided and enforced by the server (`/api/plan`,
 * `/api/admin/pro`); hiding or showing something here grants nothing. Everything is set with
 * textContent, never markup, because notes and usernames are other people's text. */
(() => {
  'use strict';
  const shell = () => window.ChalkShell;
  const node = (tag, cls, text) => {
    const n = document.createElement(tag);
    if (cls) n.className = cls;
    if (text !== undefined && text !== null && text !== '') n.textContent = String(text);
    return n;
  };
  const api = (...a) => shell().api(...a);
  const toast = (...a) => shell().toast(...a);

  const FEATURES = {
    buildPro: ['Build Pro', 'The desktop coding agent, with its own model, command and time allowance.'],
    advancedModels: ['More capable models', 'Chalk Pro uses the more capable models and longer answers set up for it.'],
    higherLimits: ['Substantially higher usage limits', 'Several times the daily and monthly allowance for chat, AI usage, web, browser and apps.'],
  };

  const fmtCount = (n) => {
    n = Number(n) || 0;
    if (n >= 1e6) return `${(n / 1e6).toFixed(n >= 1e7 ? 0 : 1)}M`;
    if (n >= 1e3) return `${(n / 1e3).toFixed(n >= 1e4 ? 0 : 1)}k`;
    return String(n);
  };
  const fmtDate = (t) => new Date(t * 1000).toLocaleDateString(undefined, { year: 'numeric', month: 'short', day: 'numeric' });

  // ───────────────────────── the person's own plan ─────────────────────────
  const LIMIT_ROWS = [
    ['Chat messages a day', 'daily', 'chatMessages'],
    ['AI usage a day', 'daily', 'modelTokens'],
    ['AI usage a month', 'monthly', 'modelTokens'],
    ['Web lookups a day', 'daily', 'webRequests'],
    ['Browser tasks a day', 'daily', 'browserTasks'],
    ['Photos a day', 'daily', 'images'],
    ['Memory operations a day', 'daily', 'memoryOps'],
    ['Build Pro tasks a day', 'daily', 'buildProTasks'],
    ['Build Pro minutes a day', 'daily', 'buildProMinutes'],
  ];

  function planCard(plan) {
    const card = node('div', `pro-card${plan.tier === 'pro' ? ' is-pro' : ''}`);
    const head = node('div', 'pro-head');
    head.append(node('span', `pro-badge${plan.tier === 'pro' ? ' pro' : ''}`, plan.label || 'Chalk'));
    if (plan.isOwner) head.appendChild(node('span', 'pro-sub', 'Owner'));
    else if (plan.status === 'suspended') head.appendChild(node('span', 'pro-sub warn', 'Suspended'));
    else if (plan.tier === 'pro') head.appendChild(node('span', 'pro-sub', 'By invitation'));
    card.appendChild(head);
    card.appendChild(node('p', 'pro-message', plan.message || ''));

    if (plan.tier !== 'pro') {
      const list = node('ul', 'pro-list');
      Object.values(FEATURES).forEach(([title, text]) => {
        const li = node('li');
        li.append(node('strong', '', title), node('span', '', ` — ${text}`));
        list.appendChild(li);
      });
      card.appendChild(node('p', 'apps-small', 'What Chalk Pro includes:'));
      card.appendChild(list);
      // Honest, and no upsell: there is nothing to buy and no way to apply from here.
      card.appendChild(node('p', 'apps-small', 'Chalk Pro is granted by invitation only. Everything else in Chalk works the same for everyone.'));
    } else {
      const list = node('ul', 'pro-list');
      (plan.features || []).forEach((id) => {
        const [title, text] = FEATURES[id] || [id, ''];
        const li = node('li');
        li.append(node('strong', '', title), text ? node('span', '', ` — ${text}`) : '');
        list.appendChild(li);
      });
      card.appendChild(list);
    }

    const limits = plan.limits || {};
    if (limits.unlimited) {
      card.appendChild(node('p', 'apps-small', 'This account has no usage limits.'));
    } else {
      const table = node('div', 'pro-limits');
      LIMIT_ROWS.forEach(([label, window, key]) => {
        const v = limits[window]?.[key];
        if (v === undefined) return; // not part of this plan
        const row = node('div', 'pro-limit');
        row.append(node('span', '', label), node('span', 'pro-limit-num', v ? fmtCount(v) : 'No limit'));
        table.appendChild(row);
      });
      card.appendChild(table);
    }
    return card;
  }

  // ───────────────────────── the owner's invitations ─────────────────────────
  function statusBadge(row) {
    const b = node('span', `pro-status st-${row.effective}`, row.effective);
    return b;
  }

  function usageLine(row) {
    const meters = row.usage?.meters || [];
    const parts = [];
    [['chatMessages', 'Chat'], ['modelTokens', 'AI'], ['buildProTasks', 'Build Pro tasks']].forEach(([id, label]) => {
      const m = meters.find((x) => x.id === id);
      if (m) parts.push(`${label} ${fmtCount(m.used)}${m.limit ? ` / ${fmtCount(m.limit)}` : ''}`);
    });
    return parts.length ? `Today: ${parts.join(' · ')}` : 'No usage today';
  }

  function adminPanel() {
    const box = node('section', 'pro-admin');
    box.appendChild(node('h3', '', 'Chalk Pro invitations'));
    box.appendChild(node('p', 'apps-small', 'Only you can see this. Changes take effect on the person\'s next request, and every change is recorded.'));

    const form = node('form', 'pro-invite');
    const name = node('input'); name.type = 'text'; name.placeholder = 'username'; name.autocomplete = 'off'; name.spellcheck = false; name.maxLength = 20; name.required = true;
    const note = node('input'); note.type = 'text'; note.placeholder = 'note (optional)'; note.maxLength = 500;
    const go = node('button', 'btn small', 'Invite'); go.type = 'submit';
    form.append(name, note, go);
    box.appendChild(form);

    const list = node('div', 'pro-rows');
    const audit = node('div', 'pro-audit');
    audit.hidden = true;
    const tools = node('div', 'pro-tools');
    const refresh = node('button', 'btn small ghost', 'Refresh'); refresh.type = 'button';
    const showAudit = node('button', 'btn small ghost', 'Audit log'); showAudit.type = 'button';
    tools.append(refresh, showAudit);
    box.append(list, tools, audit);

    async function act(username, action, label) {
      if (action === 'revoke' && !window.confirm(`Revoke ${username}'s Chalk Pro access? They will need a new invitation.`)) return;
      try {
        await api(`/api/admin/pro/${encodeURIComponent(username)}/${action}`, { method: 'POST', body: {} });
        toast(`${username}: ${label}`, 'success');
      } catch (e) { toast(e.message, 'error'); }
      await load();
      if (!audit.hidden) await loadAudit();
    }

    function rowNode(row) {
      const r = node('div', 'pro-row');
      const top = node('div', 'pro-row-top');
      top.append(node('strong', '', row.displayName || row.username), statusBadge(row));
      if (!row.signedUp) top.appendChild(node('span', 'pro-sub', 'not signed up yet'));
      r.appendChild(top);
      const meta = [];
      if (row.note) meta.push(row.note);
      if (row.expiresAt) meta.push(`expires ${fmtDate(row.expiresAt)}`);
      if (row.overrides) meta.push('custom limits');
      if (meta.length) r.appendChild(node('p', 'apps-small', meta.join(' · ')));
      r.appendChild(node('p', 'apps-small', usageLine(row)));
      const buttons = node('div', 'pro-actions');
      const add = (text, onclick) => {
        const b = node('button', 'btn small ghost', text); b.type = 'button';
        b.onclick = onclick;
        buttons.appendChild(b);
      };
      if (row.status === 'active') add('Suspend', () => act(row.username, 'suspend', 'suspended'));
      if (row.status === 'suspended') add('Reinstate', () => act(row.username, 'reinstate', 'reinstated'));
      if (row.status !== 'revoked') add('Revoke', () => act(row.username, 'revoke', 'revoked'));
      else add('Invite again', async () => {
        try { await api('/api/admin/pro/invite', { method: 'POST', body: { username: row.username } }); toast(`${row.username}: invited`, 'success'); } catch (e) { toast(e.message, 'error'); }
        load();
      });
      r.appendChild(buttons);
      return r;
    }

    async function load() {
      try {
        const data = await api('/api/admin/pro');
        list.replaceChildren();
        if (!data.invites.length) list.appendChild(node('p', 'apps-small', 'Nobody has been invited yet.'));
        data.invites.forEach((row) => list.appendChild(rowNode(row)));
      } catch (e) { list.textContent = e.message; }
    }

    async function loadAudit() {
      try {
        const data = await api('/api/admin/pro/audit?limit=30');
        audit.replaceChildren();
        if (!data.audit.length) audit.appendChild(node('p', 'apps-small', 'Nothing has happened yet.'));
        data.audit.forEach((a) => {
          const reason = a.detail?.reason || a.detail?.note?.to || (typeof a.detail?.note === 'string' ? a.detail.note : '');
          audit.appendChild(node('p', 'apps-small', `${new Date(a.at * 1000).toLocaleString()} · ${a.action} · ${a.username}${reason ? ` · ${reason}` : ''}`));
        });
      } catch (e) { audit.textContent = e.message; }
    }

    form.onsubmit = async (event) => {
      event.preventDefault();
      go.disabled = true;
      try {
        await api('/api/admin/pro/invite', { method: 'POST', body: { username: name.value.trim(), note: note.value.trim() } });
        toast(`${name.value.trim()} invited to Chalk Pro`, 'success');
        name.value = ''; note.value = '';
        await load();
      } catch (e) { toast(e.message, 'error'); }
      go.disabled = false;
    };
    refresh.onclick = load;
    showAudit.onclick = async () => {
      audit.hidden = !audit.hidden;
      if (!audit.hidden) await loadAudit();
    };
    load();
    return box;
  }

  async function mountPlan(host) {
    if (!host) return;
    host.textContent = 'Loading…';
    try {
      const plan = await api('/api/plan');
      host.replaceChildren(planCard(plan));
      // The server decides who sees this: every admin route refuses anyone else.
      if (plan.isOwner) host.appendChild(adminPanel());
    } catch (e) { host.textContent = e.message; }
  }

  window.ChalkPro = { mountPlan };
})();
