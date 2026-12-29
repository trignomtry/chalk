/* Moving in from another assistant: get the text, let Chalk sort it, let the person check it, save. */
(() => {
  'use strict';
  const $ = (id) => document.getElementById(id);
  const shell = () => window.ChalkShell;
  const MAX_BYTES = 400000;
  const MAX_FILE = 4 * 1024 * 1024;

  const SOURCES = {
    muse: {
      label: 'Muse',
      steps: ['In Muse, tap its avatar at the top of the chat, then the fingerprint icon.', 'Open Memory. That page is its MEMORY.md.', 'Select all of it, copy, and paste it here.'],
    },
    claude: {
      label: 'Claude or Duet',
      steps: ['In Claude, open Settings, then your Claude’s memory, and export it. Drop the zip here.', 'No export button? Send Claude the message below and paste its answer.'],
      prompt: 'Write out your memories of me verbatim, exactly as they appear in your memory. Include everything, and don’t summarize.',
    },
    other: {
      label: 'Something else',
      steps: ['Paste any notes, memory file or “about me” text.', 'If it’s a chat assistant, send it the message below and paste what it says.'],
      prompt: 'List everything you know or remember about me: who I am, my preferences, people in my life, projects, and what I’m working on now. One fact per line, nothing left out.',
    },
  };
  const GROUPS = [
    ['core', 'About you'],
    ['working', 'Right now'],
    ['project', 'Projects'],
    ['subject', 'Interests and knowledge'],
    ['episodic', 'Things that happened'],
  ];

  let source = 'muse';
  let items = [];
  let run = 0;
  let turnId = null;
  let draft = '';

  const esc = (s) => shell().esc(s);
  const body = () => $('import-body');
  const head = (title, sub) => `<div class="dlg-head"><div><h2>${title}</h2>${sub ? `<p>${sub}</p>` : ''}</div><button class="dlg-close" type="button" data-close aria-label="Close">${shell().icon('close', 15)}</button></div>`;

  function open(from = 'muse') {
    source = SOURCES[from] ? from : 'muse';
    renderSource();
    const d = $('import-dialog');
    if (!d.open) d.showModal();
  }

  function bindClose() {
    body().querySelectorAll('[data-close]').forEach((b) => { b.onclick = () => $('import-dialog').close(); });
  }

  // ── step 1: get the text ──
  function renderSource(error = '') {
    const s = SOURCES[source];
    body().innerHTML = `${head('Bring your memory over', 'Paste what your other assistant knows about you. Chalk sorts it, and you check it before anything is saved.')}
      <div class="seg wide" role="group" aria-label="Where from">${Object.entries(SOURCES).map(([id, v]) => `<button type="button" class="seg-btn${id === source ? ' active' : ''}" aria-pressed="${id === source}" data-from="${id}">${v.label}</button>`).join('')}</div>
      <ol class="import-steps">${s.steps.map((t) => `<li>${esc(t)}</li>`).join('')}</ol>
      ${s.prompt ? `<div class="import-prompt"><span>${esc(s.prompt)}</span><button type="button" class="btn small" id="import-copy">Copy</button></div>` : ''}
      <div class="import-drop" id="import-drop">
        <textarea id="import-text" spellcheck="false" placeholder="Paste here, or drop a .md, .txt, .json or .zip file" aria-label="Exported memory">${esc(draft)}</textarea>
      </div>
      <p class="form-error" id="import-error" role="alert">${esc(error)}</p>
      <div class="dlg-actions">
        <button type="button" class="btn ghost" id="import-pick">Choose a file</button>
        <span class="actions-spacer"></span>
        <button type="button" class="btn primary" id="import-go">Sort it</button>
        <input type="file" id="import-file" accept=".md,.markdown,.txt,.json,.zip,text/plain,text/markdown,application/json,application/zip" multiple hidden>
      </div>`;
    bindClose();
    const area = $('import-text');
    area.oninput = () => { draft = area.value; };
    body().querySelectorAll('[data-from]').forEach((b) => { b.onclick = () => { source = b.dataset.from; renderSource(); }; });
    $('import-pick').onclick = () => $('import-file').click();
    $('import-file').onchange = (e) => addFiles(e.target.files);
    $('import-go').onclick = read;
    const copy = $('import-copy');
    if (copy) copy.onclick = async () => {
      try { await navigator.clipboard.writeText(s.prompt); copy.textContent = 'Copied'; } catch { copy.textContent = 'Select it to copy'; }
    };
    const drop = $('import-drop');
    drop.ondragover = (e) => { e.preventDefault(); e.stopPropagation(); drop.classList.add('over'); };
    drop.ondragleave = () => drop.classList.remove('over');
    drop.ondrop = (e) => {
      drop.classList.remove('over');
      if (!e.dataTransfer?.files?.length) return;
      e.preventDefault();
      e.stopPropagation();
      addFiles(e.dataTransfer.files);
    };
  }

  const fail = (msg) => { const n = $('import-error'); if (n) n.textContent = msg; };

  async function addFiles(files) {
    fail('');
    const parts = [];
    try {
      for (const f of Array.from(files || [])) {
        if (/\.zip$/i.test(f.name)) {
          if (f.size > 200 * 1024 * 1024) throw new Error(`“${f.name}” is too big to open here.`);
          parts.push(...await readZip(f));
        } else if (f.size > MAX_FILE) {
          throw new Error(`“${f.name}” is too big. Pick the memory file itself.`);
        } else {
          parts.push(clean(f.name, await f.text()));
        }
      }
    } catch (e) { fail(e.message || 'Couldn’t open that file.'); return; }
    const text = parts.filter((p) => p.trim()).join('\n\n');
    if (!text) { fail('There was no memory text in there. Look for a .md or .txt file.'); return; }
    draft = [draft.trim(), text].filter(Boolean).join('\n\n');
    $('import-text').value = draft;
  }

  /** JSON exports: keep the sentences, drop ids and dates. */
  function clean(name, text) {
    if (!/\.json$/i.test(name)) return text;
    let data;
    try { data = JSON.parse(text); } catch { return text; }
    const out = [];
    const walk = (v) => {
      if (typeof v === 'string') { if (/\s/.test(v.trim())) out.push(v); }
      else if (Array.isArray(v)) v.forEach(walk);
      else if (v && typeof v === 'object') Object.values(v).forEach(walk);
    };
    walk(data);
    return out.join('\n');
  }

  /** Reads the memory files out of a zip in the page, so the rest of an export is never uploaded. */
  async function readZip(file) {
    const tail = new DataView(await file.slice(Math.max(0, file.size - 66000)).arrayBuffer());
    let e = tail.byteLength - 22;
    while (e >= 0 && tail.getUint32(e, true) !== 0x06054b50) e -= 1;
    if (e < 0) throw new Error(`“${file.name}” isn’t a zip Chalk can read.`);
    const count = tail.getUint16(e + 10, true);
    const size = tail.getUint32(e + 12, true);
    const start = tail.getUint32(e + 16, true);
    if (start === 0xffffffff || start + size > file.size) throw new Error('Unzip that file first, then pick the memory file inside.');
    const dir = new DataView(await file.slice(start, start + size).arrayBuffer());
    const names = new TextDecoder();
    const out = [];
    let p = 0;
    for (let i = 0; i < count && p + 46 <= dir.byteLength && dir.getUint32(p, true) === 0x02014b50; i += 1) {
      const method = dir.getUint16(p + 10, true);
      const packed = dir.getUint32(p + 20, true);
      const nameLen = dir.getUint16(p + 28, true);
      const skip = dir.getUint16(p + 30, true) + dir.getUint16(p + 32, true);
      const at = dir.getUint32(p + 42, true);
      const name = names.decode(new Uint8Array(dir.buffer, p + 46, nameLen));
      p += 46 + nameLen + skip;
      const base = name.split('/').pop();
      if (/^(__MACOSX\/|.*\/\.)/.test(name) || base.startsWith('.')) continue;
      if (!/\.(md|markdown|txt)$/i.test(base) && !/memor[^/]*\.json$/i.test(base)) continue;
      const local = new DataView(await file.slice(at, at + 30).arrayBuffer());
      const from = at + 30 + local.getUint16(26, true) + local.getUint16(28, true);
      const text = await inflate(file.slice(from, from + packed), method);
      out.push(`# ${base.replace(/\.[^.]+$/, '')}\n${clean(base, text)}`);
      if (out.length >= 300) break;
    }
    return out;
  }

  /** Stops at MAX_FILE so a crafted zip cannot fill memory. */
  async function inflate(blob, method) {
    if (method !== 0 && method !== 8) throw new Error('That zip uses a format Chalk can’t open. Unzip it first.');
    const stream = method === 8 ? blob.stream().pipeThrough(new DecompressionStream('deflate-raw')) : blob.stream();
    const reader = stream.getReader();
    const parts = [];
    let total = 0;
    for (;;) {
      const { value, done } = await reader.read();
      if (done) break;
      total += value.length;
      if (total > MAX_FILE) { reader.cancel(); throw new Error('A file in that zip is too big to be a memory file.'); }
      parts.push(value);
    }
    return new Blob(parts).text();
  }

  // ── step 2: sort ──
  async function read() {
    const text = draft.trim();
    if (!text) { fail('Paste your memory or choose a file first.'); return; }
    if (new TextEncoder().encode(text).length > MAX_BYTES) { fail('That’s more than fits in one go. Split it in half and import each part.'); return; }
    const mine = ++run;
    body().innerHTML = `${head('Sorting it out', 'You can check everything in a moment.')}
      <div class="import-progress"><span id="import-bar"></span></div><p class="settings-note" id="import-note">Reading</p>`;
    bindClose();
    let result = null;
    let failed = '';
    try {
      const started = await shell().api('/api/import/read', { method: 'POST', body: { text, source: SOURCES[source].label } });
      turnId = started.turnId;
      const res = await fetch(`/api/chat/turn/${encodeURIComponent(turnId)}?offset=0`, { credentials: 'same-origin' });
      if (!res.ok) throw new Error('Lost the connection while sorting. Try again.');
      await shell().readNdjson(res, (line) => {
        if (!line.trim() || mine !== run) return;
        let ev;
        try { ev = JSON.parse(line); } catch { return; }
        if (ev.type === 'progress' && $('import-bar')) {
          $('import-bar').style.width = `${Math.max(4, Math.round((ev.done / Math.max(1, ev.total)) * 100))}%`;
          $('import-note').textContent = ev.total > 1 ? `Part ${Math.min(ev.done + 1, ev.total)} of ${ev.total}` : 'Reading';
        } else if (ev.type === 'items') result = ev.items || [];
        else if (ev.type === 'error') failed = ev.error;
      });
    } catch (e) { failed = e.message; }
    turnId = null;
    if (mine !== run) return;
    if (!result) { renderSource(failed || 'That stopped partway. Try again.'); return; }
    if (!result.length) { renderSource('Chalk didn’t find any facts in there.'); return; }
    items = result.map((it) => ({ ...it, keep: !it.dated }));
    renderReview();
  }

  // ── step 3: check ──
  function renderReview() {
    const groups = GROUPS.map(([id, label]) => [label, items.filter((i) => i.category === id)]).filter(([, l]) => l.length);
    body().innerHTML = `${head('Look right?', 'Untick anything that’s wrong or that you don’t want Chalk to know.')}
      <div class="import-list">${groups.map(([label, list]) => `<section><h3>${label}<button type="button" class="link-btn" data-all>All or none</button></h3>${list.map((it) => `<label class="import-item"><input type="checkbox" data-i="${items.indexOf(it)}" ${it.keep ? 'checked' : ''}><span>${esc(it.text)}${it.dated ? '<small>Looks like an appointment. Ask Chalk to put it on your calendar instead.</small>' : ''}</span></label>`).join('')}</section>`).join('')}</div>
      <p class="form-error" id="import-error" role="alert"></p>
      <div class="dlg-actions"><button type="button" class="btn ghost" id="import-back">Back</button><span class="actions-spacer"></span><button type="button" class="btn primary" id="import-save"></button></div>`;
    bindClose();
    const count = () => {
      const n = items.filter((i) => i.keep).length;
      $('import-save').textContent = n === 1 ? 'Save 1 memory' : `Save ${n} memories`;
      $('import-save').disabled = !n;
    };
    body().querySelectorAll('[data-i]').forEach((box) => { box.onchange = () => { items[Number(box.dataset.i)].keep = box.checked; count(); }; });
    body().querySelectorAll('[data-all]').forEach((b) => {
      b.onclick = () => {
        const boxes = [...b.closest('section').querySelectorAll('[data-i]')];
        const on = !boxes.every((x) => x.checked);
        boxes.forEach((x) => { x.checked = on; items[Number(x.dataset.i)].keep = on; });
        count();
      };
    });
    $('import-back').onclick = () => renderSource();
    $('import-save').onclick = save;
    count();
  }

  async function save() {
    const button = $('import-save');
    button.disabled = true;
    button.textContent = 'Saving';
    try {
      const r = await shell().api('/api/import/save', { method: 'POST', body: { items: items.filter((i) => i.keep).map(({ keep, ...i }) => i) } });
      draft = '';
      items = [];
      const known = r.alreadyKnown ? ` ${r.alreadyKnown} ${r.alreadyKnown === 1 ? 'was' : 'were'} already known or deleted before.` : '';
      body().innerHTML = `${head('You’re moved in', `Saved ${r.added} ${r.added === 1 ? 'memory' : 'memories'}.${known}`)}
        <div class="dlg-actions"><button type="button" class="btn ghost" id="import-see">See memory</button><button type="button" class="btn primary" data-close>Done</button></div>`;
      bindClose();
      $('import-see').onclick = () => { $('import-dialog').close(); shell().openSettings('memory', { memoryThread: 'general' }); };
      shell().memoryChanged();
    } catch (e) {
      fail(e.message);
      button.disabled = false;
      button.textContent = 'Try again';
    }
  }

  document.addEventListener('DOMContentLoaded', () => {
    // Closing while Chalk is sorting stops it, so nothing keeps running unseen.
    $('import-dialog').addEventListener('close', () => {
      run += 1;
      if (turnId) shell().api('/api/chat/stop', { method: 'POST', body: { turn: turnId } }).catch(() => {});
      turnId = null;
    });
  });
  window.ChalkImport = { open };
})();
