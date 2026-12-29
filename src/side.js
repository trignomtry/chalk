/* Side chat: a quick question that never touches the main chat.
 * The conversation lives in the `messages` array below and nowhere else. The server is sent the
 * whole array with each question and keeps none of it; closing the panel throws it away. */
(() => {
  'use strict';
  const $ = (id) => document.getElementById(id);
  const shell = () => window.ChalkShell;
  let messages = [];
  let live = null; // { abort, turnId, row, text }
  let epoch = 0;

  const isOpen = () => !$('side-chat').hidden;

  function open(prefill = '') {
    $('side-chat').hidden = false;
    document.body.classList.add('has-pane');
    if (!messages.length) renderEmpty();
    const input = $('side-input');
    if (prefill) input.value = prefill;
    size();
    input.focus();
  }

  /** Close means forget: stop any reply, drop the messages, empty the page. */
  function close() {
    epoch += 1;
    stop();
    messages = [];
    $('side-feed').replaceChildren();
    $('side-input').value = '';
    $('side-chat').hidden = true;
    document.body.classList.remove('has-pane');
  }

  function renderEmpty() {
    $('side-feed').innerHTML = `<div class="side-empty">
      <strong>Ask anything, off the record</strong>
      <p>This doesn’t join your main chat, and Chalk won’t remember it or assume anything from it.</p>
    </div>`;
  }

  function size() {
    const n = $('side-input');
    n.style.height = 'auto';
    n.style.height = `${Math.min(150, n.scrollHeight)}px`;
    $('side-send').disabled = !n.value.trim();
  }

  function bottom() {
    const s = $('side-scroll');
    s.scrollTop = s.scrollHeight;
  }

  function busy(on) {
    $('side-send').hidden = on;
    $('side-stop').hidden = !on;
  }

  function addRow(role) {
    $('side-feed').querySelector('.side-empty')?.remove();
    const row = shell().el(`<div class="msg-row ${role}"><div class="msg-main"><div class="text-run"></div><div class="side-note" hidden></div><div class="side-sources"></div></div></div>`);
    $('side-feed').appendChild(row);
    return row;
  }

  function note(row, text, error = false) {
    const n = row.querySelector('.side-note');
    n.textContent = text;
    n.hidden = !text;
    n.classList.toggle('error', error);
  }

  function addSources(row, items) {
    const box = row.querySelector('.side-sources');
    for (const it of items || []) {
      if (!/^https?:\/\//i.test(it.url || '') || box.children.length >= 6) continue;
      if ([...box.children].some((a) => a.href === it.url)) continue;
      const a = document.createElement('a');
      a.href = it.url;
      a.target = '_blank';
      a.rel = 'noopener noreferrer';
      try { a.textContent = new URL(it.url).hostname.replace(/^www\./, ''); } catch { continue; }
      a.title = it.title || '';
      box.appendChild(a);
    }
  }

  function stop() {
    if (!live) return;
    const { abort, turnId } = live;
    abort.abort();
    if (turnId) shell().api('/api/chat/stop', { method: 'POST', body: { turn: turnId } }).catch(() => {});
  }

  async function send() {
    const input = $('side-input');
    const text = input.value.trim();
    if (!text || live) return;
    input.value = '';
    size();
    messages.push({ role: 'user', content: text });
    shell().paintChunks(addRow('user').querySelector('.text-run'), text);
    const row = addRow('assistant');
    note(row, 'Thinking');
    bottom();
    busy(true);
    const mine = epoch;
    const job = { abort: new AbortController(), turnId: null, text: '' };
    live = job;
    const onText = (t) => {
      job.text += t;
      note(row, '');
      shell().paintChunks(row.querySelector('.text-run'), job.text);
      bottom();
    };
    let failed = '';
    try {
      const offline = window.ChalkOffline;
      if (offline?.active()) {
        await offline.reply(messages, { side: true, onText, onStatus: (s) => note(row, s), signal: job.abort.signal });
      } else {
        const started = await shell().api('/api/side', { method: 'POST', body: { messages } });
        job.turnId = started.turnId;
        if (job.abort.signal.aborted) {
          stop();
          throw new DOMException('Stopped', 'AbortError');
        }
        const res = await fetch(`/api/chat/turn/${encodeURIComponent(started.turnId)}?offset=0`, { credentials: 'same-origin', signal: job.abort.signal });
        if (!res.ok) throw new Error('Lost that reply. Ask again.');
        await shell().readNdjson(res, (line) => {
          if (!line.trim()) return;
          let ev;
          try { ev = JSON.parse(line); } catch { return; }
          if (ev.type === 'content') onText(ev.text || '');
          else if (ev.type === 'notice') note(row, ev.text || '');
          else if (ev.type === 'sources') addSources(row, ev.items);
          else if (ev.type === 'error') failed = ev.error || 'That didn’t work. Ask again.';
        });
      }
    } catch (e) {
      if (e.name !== 'AbortError') failed = e.message || 'That didn’t work. Ask again.';
    }
    if (live === job) live = null;
    if (mine !== epoch) return; // closed meanwhile: there is nothing left to update
    busy(false);
    note(row, failed || (job.text ? '' : 'Stopped'), !!failed);
    if (job.text) messages.push({ role: 'assistant', content: job.text });
    else messages.pop(); // an unanswered question should not confuse the next one
    bottom();
    input.focus();
  }

  function init() {
    $('side-form').addEventListener('submit', (e) => { e.preventDefault(); send(); });
    $('side-input').addEventListener('input', size);
    $('side-input').addEventListener('keydown', (e) => {
      if (e.key === 'Enter' && !e.shiftKey && !e.isComposing) { e.preventDefault(); send(); }
    });
    $('side-stop').addEventListener('click', stop);
    $('side-close').addEventListener('click', close);
    document.querySelectorAll('[data-open-side]').forEach((b) => b.addEventListener('click', () => {
      document.body.classList.remove('side-open');
      open();
    }));
    document.addEventListener('keydown', (e) => {
      if ((e.metaKey || e.ctrlKey) && !e.shiftKey && !e.altKey && e.key.toLowerCase() === 'j' && !$('app').hidden) {
        e.preventDefault();
        open();
      }
    });
    size();
  }
  document.addEventListener('DOMContentLoaded', init);
  window.ChalkSide = { open, close, isOpen };
})();
