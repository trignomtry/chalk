/* Chalk Canvas — the web renderer.
 *
 * Draws a resolved Chalk Canvas tree (protocol version 1) with native DOM elements. The tree comes
 * from the server already bound to the application's data, so this file only knows how to draw
 * a closed set of components. Every string is set with textContent, never innerHTML, and there is no
 * code path that evaluates anything from a tree: nothing in a document can run. */
(() => {
  'use strict';

  const SVG = 'http://www.w3.org/2000/svg';
  const PALETTE = ['var(--mint)', 'var(--coral)', 'var(--lilac)', 'var(--sun)', '#8fb7e8', '#d6a0c8', '#a8c97f', '#e0b48a'];

  function node(tag, cls, text) {
    const n = document.createElement(tag);
    if (cls) n.className = cls;
    if (text !== undefined && text !== null && text !== '') n.textContent = String(text);
    return n;
  }
  function svg(tag, attrs = {}, text) {
    const n = document.createElementNS(SVG, tag);
    for (const [k, v] of Object.entries(attrs)) n.setAttribute(k, String(v));
    if (text !== undefined) n.textContent = String(text);
    return n;
  }
  const num = (v, d = 0) => (Number.isFinite(Number(v)) ? Number(v) : d);
  const tone = (t) => (['good', 'warn', 'bad', 'muted'].includes(t) ? ` tone-${t}` : '');

  function fmt(value, format) {
    const n = Number(value);
    if (!Number.isFinite(n)) return String(value ?? '');
    if (format === 'money') return n.toLocaleString(undefined, { style: 'currency', currency: 'USD', maximumFractionDigits: Math.abs(n) >= 1000 ? 0 : 2 });
    if (format === 'percent') return `${(n * 100).toLocaleString(undefined, { maximumFractionDigits: 1 })}%`;
    return n.toLocaleString(undefined, { maximumFractionDigits: 2 });
  }

  /** A chart as SVG. Data is `{labels, series: [{name, values}]}`. */
  function chart(n) {
    const wrap = node('figure', 'cv-chart');
    if (n.title) wrap.appendChild(node('figcaption', 'cv-chart-title', n.title));
    const labels = Array.isArray(n.labels) ? n.labels : [];
    const series = (Array.isArray(n.series) ? n.series : []).filter((s) => Array.isArray(s.values));
    const count = Math.max(labels.length, ...series.map((s) => s.values.length), 0);
    if (!count || !series.length) { wrap.appendChild(node('p', 'cv-empty', 'No data yet.')); return wrap; }
    const W = 560; const H = 240; const pad = { l: 46, r: 12, t: 12, b: 28 };
    const s = svg('svg', { viewBox: `0 0 ${W} ${H}`, class: 'cv-chart-svg', role: 'img', 'aria-label': n.title || 'Chart' });
    wrap.appendChild(s);
    const label = (i) => String(labels[i] ?? i + 1);
    if (n.kind === 'pie') {
      const vals = series[0].values.map((v) => Math.max(0, num(v)));
      const total = vals.reduce((a, b) => a + b, 0) || 1;
      let a0 = -Math.PI / 2; const cx = 120; const cy = 120; const r = 100;
      vals.forEach((v, i) => {
        const a1 = a0 + (v / total) * Math.PI * 2;
        const large = a1 - a0 > Math.PI ? 1 : 0;
        const d = vals.length === 1
          ? `M ${cx - r} ${cy} a ${r} ${r} 0 1 0 ${2 * r} 0 a ${r} ${r} 0 1 0 ${-2 * r} 0`
          : `M ${cx} ${cy} L ${cx + r * Math.cos(a0)} ${cy + r * Math.sin(a0)} A ${r} ${r} 0 ${large} 1 ${cx + r * Math.cos(a1)} ${cy + r * Math.sin(a1)} Z`;
        const p = svg('path', { d, fill: PALETTE[i % PALETTE.length], stroke: 'var(--surface)', 'stroke-width': 2 });
        p.appendChild(svg('title', {}, `${label(i)}: ${fmt(v, n.format)} (${Math.round((v / total) * 100)}%)`));
        s.appendChild(p);
        a0 = a1;
      });
      vals.slice(0, 10).forEach((v, i) => {
        const y = 24 + i * 22;
        s.appendChild(svg('rect', { x: 260, y: y - 10, width: 12, height: 12, rx: 3, fill: PALETTE[i % PALETTE.length] }));
        s.appendChild(svg('text', { x: 280, y, class: 'cv-axis' }, `${label(i)} · ${fmt(v, n.format)}`));
      });
      return wrap;
    }
    const all = series.flatMap((x) => x.values.map((v) => num(v)));
    let lo = Math.min(0, ...all); let hi = Math.max(0, ...all);
    if (hi === lo) hi = lo + 1;
    const X = (i) => pad.l + (count === 1 ? (W - pad.l - pad.r) / 2 : (i / (count - 1)) * (W - pad.l - pad.r));
    const bandW = (W - pad.l - pad.r) / count;
    const Xb = (i) => pad.l + bandW * i + bandW / 2;
    const Y = (v) => pad.t + (1 - (v - lo) / (hi - lo)) * (H - pad.t - pad.b);
    for (let t = 0; t <= 4; t += 1) {
      const v = lo + ((hi - lo) * t) / 4; const y = Y(v);
      s.appendChild(svg('line', { x1: pad.l, x2: W - pad.r, y1: y, y2: y, class: 'cv-grid' }));
      s.appendChild(svg('text', { x: pad.l - 6, y: y + 4, 'text-anchor': 'end', class: 'cv-axis' }, fmt(v, n.format)));
    }
    const step = Math.max(1, Math.ceil(count / 8));
    for (let i = 0; i < count; i += step) {
      s.appendChild(svg('text', { x: n.kind === 'bar' ? Xb(i) : X(i), y: H - 8, 'text-anchor': 'middle', class: 'cv-axis' }, label(i).slice(0, 12)));
    }
    series.forEach((ser, si) => {
      const color = PALETTE[si % PALETTE.length];
      if (n.kind === 'bar') {
        const bw = Math.max(2, (bandW * 0.72) / series.length);
        ser.values.forEach((v, i) => {
          const x = Xb(i) - (bw * series.length) / 2 + bw * si;
          const y0 = Y(0); const y1 = Y(num(v));
          const r = svg('rect', { x, y: Math.min(y0, y1), width: bw - 1, height: Math.max(1, Math.abs(y0 - y1)), rx: 2, fill: color });
          r.appendChild(svg('title', {}, `${ser.name ? `${ser.name} · ` : ''}${label(i)}: ${fmt(v, n.format)}`));
          s.appendChild(r);
        });
      } else {
        const pts = ser.values.map((v, i) => [X(i), Y(num(v))]);
        const line = pts.map((p, i) => `${i ? 'L' : 'M'} ${p[0]} ${p[1]}`).join(' ');
        if (n.kind === 'area') s.appendChild(svg('path', { d: `${line} L ${pts[pts.length - 1][0]} ${Y(0)} L ${pts[0][0]} ${Y(0)} Z`, fill: color, opacity: 0.18 }));
        s.appendChild(svg('path', { d: line, fill: 'none', stroke: color, 'stroke-width': 2.2, 'stroke-linejoin': 'round', 'stroke-linecap': 'round' }));
        pts.forEach((p, i) => {
          const c = svg('circle', { cx: p[0], cy: p[1], r: 3.2, fill: color });
          c.appendChild(svg('title', {}, `${ser.name ? `${ser.name} · ` : ''}${label(i)}: ${fmt(ser.values[i], n.format)}`));
          s.appendChild(c);
        });
      }
    });
    if (series.length > 1) {
      const legend = node('div', 'cv-legend');
      series.forEach((ser, si) => {
        const item = node('span', 'cv-legend-item');
        const dot = node('i'); dot.style.background = PALETTE[si % PALETTE.length];
        item.append(dot, document.createTextNode(ser.name || `Series ${si + 1}`));
        legend.appendChild(item);
      });
      wrap.appendChild(legend);
    }
    return wrap;
  }

  /** Renders `tree` and returns `{element, update(tree), destroy()}`.
   *  `onEvent({action, payload, inputs})` must return a promise; the canvas is busy until it settles. */
  function mount(host, tree, { onEvent, onUpload } = {}) {
    let busy = false;
    let lastServer = new Map(); // input name → value the server last sent
    let root = null;

    const inputsIn = (scope) => {
      const out = {};
      scope.querySelectorAll('[data-cv-input]').forEach((el) => {
        const name = el.dataset.cvInput;
        if (el.type === 'checkbox') out[name] = el.checked;
        else if (el.type === 'range') out[name] = Number(el.value);
        else out[name] = el.value;
      });
      return out;
    };

    async function send(event, scope) {
      if (!onEvent || busy) return;
      busy = true;
      host.classList.add('cv-busy');
      try {
        const reply = await onEvent({ action: event.action, payload: event.payload ?? null, inputs: inputsIn(scope || host) });
        return reply;
      } finally {
        busy = false;
        host.classList.remove('cv-busy');
      }
    }

    function build(n, scope) {
      if (!n || typeof n !== 'object') return document.createDocumentFragment();
      const kids = (list, into) => { (Array.isArray(list) ? list : []).forEach((c) => into.appendChild(build(c, scope))); return into; };
      switch (n.type) {
        case 'column': {
          const e = node('div', 'cv-column'); e.style.gap = `${num(n.gap, 12)}px`; e.style.alignItems = ({ start: 'flex-start', center: 'center', end: 'flex-end' })[n.align] || 'stretch';
          return kids(n.children, e);
        }
        case 'row': {
          const e = node('div', 'cv-row'); e.style.gap = `${num(n.gap, 12)}px`;
          e.style.flexWrap = n.wrap ? 'wrap' : 'nowrap';
          e.style.alignItems = ({ start: 'flex-start', center: 'center', end: 'flex-end', stretch: 'stretch' })[n.align] || 'center';
          e.style.justifyContent = ({ start: 'flex-start', center: 'center', end: 'flex-end', between: 'space-between' })[n.justify] || 'flex-start';
          return kids(n.children, e);
        }
        case 'grid': {
          const e = node('div', 'cv-grid-layout'); e.style.gap = `${num(n.gap, 12)}px`;
          e.style.gridTemplateColumns = `repeat(auto-fit, minmax(min(${Math.round(num(n.min, 220))}px, 100%), 1fr))`;
          return kids(n.children, e);
        }
        case 'card': {
          const e = node('section', `cv-card accent-${['mint', 'coral', 'lilac', 'sun'].includes(n.accent) ? n.accent : 'mint'}`);
          if (n.title || n.subtitle) {
            const head = node('header', 'cv-card-head');
            if (n.title) head.appendChild(node('h3', '', n.title));
            if (n.subtitle) head.appendChild(node('p', 'cv-sub', n.subtitle));
            e.appendChild(head);
          }
          const body = node('div', 'cv-card-body');
          e.appendChild(body);
          kids(n.children, body);
          return e;
        }
        case 'section': {
          const e = node('section', 'cv-section');
          if (n.title) e.appendChild(node('h3', 'cv-section-title', n.title));
          return kids(n.children, e);
        }
        case 'tabs': {
          const e = node('div', 'cv-tabs');
          const bar = node('div', 'cv-tabbar'); bar.setAttribute('role', 'tablist');
          const panels = [];
          (n.tabs || []).forEach((t, i) => {
            const b = node('button', `cv-tab${i === 0 ? ' active' : ''}`, t.label); b.type = 'button'; b.setAttribute('role', 'tab');
            const p = kids(t.children, node('div', 'cv-tabpanel')); p.hidden = i !== 0;
            b.onclick = () => { bar.querySelectorAll('.cv-tab').forEach((x, j) => { x.classList.toggle('active', j === i); panels[j].hidden = j !== i; }); };
            bar.appendChild(b); panels.push(p);
          });
          e.appendChild(bar); panels.forEach((p) => e.appendChild(p));
          return e;
        }
        case 'divider': return node('hr', 'cv-divider');
        case 'spacer': { const e = node('div', 'cv-spacer'); e.style.height = `${num(n.size, 12)}px`; return e; }
        case 'text': {
          const e = node(['title', 'heading', 'subheading'].includes(n.style) ? 'h3' : n.style === 'code' ? 'pre' : 'p', `cv-text style-${n.style || 'body'}${tone(n.tone)}`, n.text);
          if (n.align === 'center' || n.align === 'end') e.style.textAlign = n.align;
          return e;
        }
        case 'stat': {
          const e = node('div', `cv-stat${tone(n.tone)}`);
          e.append(node('span', 'cv-stat-label', n.label), node('strong', 'cv-stat-value', n.value));
          if (n.hint) e.appendChild(node('span', 'cv-stat-hint', n.hint));
          return e;
        }
        case 'progress': {
          const e = node('div', 'cv-progress');
          const head = node('div', 'cv-progress-head'); head.append(node('span', '', n.label), node('span', 'cv-sub', `${Math.round(num(n.value) * 100)}%`));
          const track = node('div', 'cv-track'); const fill = node('i'); fill.style.width = `${Math.max(0, Math.min(1, num(n.value))) * 100}%`; track.appendChild(fill);
          e.append(head, track); if (n.caption) e.appendChild(node('span', 'cv-sub', n.caption));
          return e;
        }
        case 'badge': return node('span', `cv-badge${tone(n.tone)}`, n.text);
        case 'link': {
          const a = node('a', 'cv-link', n.text); a.href = n.url; a.target = '_blank'; a.rel = 'noopener noreferrer nofollow'; return a;
        }
        case 'list': {
          const e = node('ul', 'cv-list');
          if (!(n.items || []).length) { const li = node('li', 'cv-empty', n.empty || 'Nothing here yet.'); e.appendChild(li); return e; }
          n.items.forEach((it) => {
            const li = node('li', `cv-item${tone(it.tone)}`);
            if (it.icon) li.appendChild(node('span', 'cv-item-icon', it.icon));
            const main = node('div', 'cv-item-main'); main.appendChild(node('span', 'cv-item-title', it.title));
            if (it.subtitle) main.appendChild(node('span', 'cv-sub', it.subtitle));
            li.appendChild(main);
            if (it.trailing) li.appendChild(node('span', 'cv-item-trailing', it.trailing));
            if (it.event) {
              const b = node('button', 'cv-item-action', '✕'); b.type = 'button'; b.title = it.event.action.replace(/[_-]/g, ' '); b.setAttribute('aria-label', b.title);
              b.onclick = () => send(it.event, scope);
              li.appendChild(b);
            }
            e.appendChild(li);
          });
          return e;
        }
        case 'table': {
          const wrap = node('div', 'cv-table-wrap');
          if (!(n.rows || []).length) { wrap.appendChild(node('p', 'cv-empty', n.empty || 'No rows yet.')); return wrap; }
          const t = node('table', 'cv-table'); const head = node('tr');
          (n.columns || []).forEach((c) => { const th = node('th', '', c.label); th.style.textAlign = c.align === 'end' ? 'right' : c.align === 'center' ? 'center' : 'left'; head.appendChild(th); });
          t.appendChild(node('thead')).appendChild(head);
          const body = t.appendChild(node('tbody'));
          n.rows.forEach((r) => { const tr = node('tr'); r.forEach((cell, i) => { const td = node('td', '', cell); const al = (n.columns[i] || {}).align; td.style.textAlign = al === 'end' ? 'right' : al === 'center' ? 'center' : 'left'; tr.appendChild(td); }); body.appendChild(tr); });
          wrap.appendChild(t); return wrap;
        }
        case 'chart': return chart(n);
        case 'input': {
          const label = node('label', 'cv-field'); label.appendChild(node('span', 'cv-field-label', n.label));
          const el = n.multiline ? document.createElement('textarea') : document.createElement('input');
          if (!n.multiline) el.type = ({ number: 'text', date: 'date', time: 'time', email: 'email', search: 'search' })[n.kind] || 'text';
          if (n.kind === 'number') el.inputMode = 'decimal';
          if (n.multiline) el.rows = 3;
          el.className = 'cv-input'; el.dataset.cvInput = n.name; el.value = n.value || ''; el.autocomplete = 'off';
          if (n.placeholder) el.placeholder = n.placeholder;
          el.dataset.server = n.value || '';
          if (n.live && n.event) {
            let timer = null;
            el.addEventListener('input', () => { clearTimeout(timer); timer = setTimeout(() => send(n.event, host).then(applyReply), 350); });
          }
          label.appendChild(el); return label;
        }
        case 'select': {
          const label = node('label', 'cv-field'); label.appendChild(node('span', 'cv-field-label', n.label));
          const el = document.createElement('select'); el.className = 'cv-input'; el.dataset.cvInput = n.name;
          (n.options || []).forEach((o) => { const opt = document.createElement('option'); opt.value = o.value; opt.textContent = o.label; el.appendChild(opt); });
          el.value = n.value || (n.options?.[0]?.value ?? ''); el.dataset.server = n.value || '';
          if (n.event) el.addEventListener('change', () => send(n.event, host).then(applyReply));
          label.appendChild(el); return label;
        }
        case 'toggle': {
          const label = node('label', 'cv-toggle'); const el = document.createElement('input'); el.type = 'checkbox'; el.checked = !!n.value;
          el.dataset.cvInput = n.name; el.dataset.server = n.value ? 'true' : 'false';
          if (n.event) el.addEventListener('change', () => send(n.event, host).then(applyReply));
          label.append(el, node('span', '', n.label)); return label;
        }
        case 'slider': {
          const label = node('label', 'cv-field'); const head = node('span', 'cv-field-label', n.label); const out = node('b', 'cv-slider-value', n.value); head.appendChild(out);
          const el = document.createElement('input'); el.type = 'range'; el.min = n.min; el.max = n.max; el.step = n.step; el.value = n.value;
          el.className = 'cv-range'; el.dataset.cvInput = n.name; el.dataset.server = String(n.value);
          el.addEventListener('input', () => { out.textContent = el.value; });
          if (n.event) el.addEventListener('change', () => send(n.event, host).then(applyReply));
          label.append(head, el); return label;
        }
        case 'button': {
          const b = node('button', `btn cv-button ${n.style === 'primary' ? 'primary' : n.style === 'danger' ? 'danger' : ''}`, n.label); b.type = 'button';
          b.onclick = async () => {
            if (n.confirm && !(await window.uiConfirm(n.confirm, { confirmLabel: n.label || 'Continue', danger: n.style === 'danger' }))) return;
            applyReply(await send(n.event, scope));
          };
          return b;
        }
        case 'form': {
          const f = node('form', 'cv-form'); kids(n.children, f);
          const submit = node('button', 'btn primary cv-button', n.submit.label); submit.type = 'submit'; f.appendChild(submit);
          f.addEventListener('submit', async (ev) => {
            ev.preventDefault();
            const reply = await send(n.submit.event, f);
            if (reply && reply.ok) f.dataset.reset = '1';
            applyReply(reply, f);
          });
          return f;
        }
        case 'file': {
          const wrap = node('div', 'cv-file');
          const input = document.createElement('input'); input.type = 'file'; input.hidden = true;
          if (n.accept) input.accept = n.accept;
          if (n.multiple) input.multiple = true;
          const pick = node('button', 'btn cv-button', n.label); pick.type = 'button';
          const status = node('span', 'cv-sub cv-file-status');
          pick.onclick = () => input.click();
          input.onchange = async () => {
            const files = Array.from(input.files || []);
            if (!files.length) return;
            if (!onUpload) { status.textContent = 'Attaching files is not available here.'; return; }
            pick.disabled = true; status.textContent = files.length > 1 ? 'Uploading…' : `Uploading ${files[0].name}…`;
            try {
              const metas = [];
              for (const f of files) metas.push(await onUpload(f));
              status.textContent = metas.map((m) => m.name).join(', ');
              const base = n.event.payload && typeof n.event.payload === 'object' ? n.event.payload : {};
              const reply = await send({ action: n.event.action, payload: { ...base, files: metas } }, scope);
              applyReply(reply);
            } catch (e) {
              status.textContent = (e && e.message) || 'Upload failed.';
            } finally {
              pick.disabled = false;
              input.value = '';
            }
          };
          wrap.append(pick, status, input);
          return wrap;
        }
        default: return document.createDocumentFragment();
      }
    }

    let applyReply = () => {};

    function draw(next, { preserve = true, resetScope = null } = {}) {
      // What the person typed survives a redraw unless the application changed that value itself
      // (or the form it belongs to was just submitted).
      const prev = lastServer;
      const typed = new Map();
      if (preserve && root) {
        root.querySelectorAll('[data-cv-input]').forEach((el) => {
          if (resetScope && resetScope.contains(el)) return;
          typed.set(el.dataset.cvInput, el.type === 'checkbox' ? String(el.checked) : el.value);
        });
      }
      const nextRoot = node('div', 'cv-root');
      nextRoot.appendChild(build(next.root, nextRoot));
      lastServer = new Map();
      nextRoot.querySelectorAll('[data-cv-input]').forEach((el) => {
        const name = el.dataset.cvInput;
        const server = el.dataset.server ?? '';
        lastServer.set(name, server);
        if (typed.has(name) && prev.get(name) === server) {
          if (el.type === 'checkbox') el.checked = typed.get(name) === 'true'; else el.value = typed.get(name);
          if (el.type === 'range') el.dispatchEvent(new Event('input'));
        }
      });
      host.replaceChildren(nextRoot);
      root = nextRoot;
    }

    applyReply = (reply, form) => {
      if (reply && reply.canvas) draw(reply.canvas, { resetScope: form || null });
    };

    draw(tree, { preserve: false });
    return {
      update(next) { draw(next); },
      destroy() { host.replaceChildren(); },
    };
  }

  window.ChalkCanvas = { mount, version: 1 };
})();
