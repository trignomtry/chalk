/* Call Chalk's tiny top-right window. The main Chalk window owns the call state;
 * this page only renders it, relays controls, and resizes on hover. */
(() => {
  'use strict';
  const T = window.__TAURI__;
  const invoke = T && T.core && T.core.invoke;
  const listen = T && T.event && T.event.listen;
  const emitTo = T && T.event && T.event.emitTo;
  const emit = T && T.event && T.event.emit;

  const ICON_MIC = '<svg viewBox="0 0 24 24" width="21" height="21" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect x="9" y="3" width="6" height="11" rx="3"/><path d="M5 11a7 7 0 0 0 14 0M12 18v3M8.5 21h7"/></svg>';
  const ICON_MIC_OFF = '<svg viewBox="0 0 24 24" width="21" height="21" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M9 9v2a3 3 0 0 0 5.1 2.1M15 10V6a3 3 0 0 0-5.7-1.3"/><path d="M5 11a7 7 0 0 0 11.5 5.3M19 11a7 7 0 0 1-.4 2.3M12 18v3M8.5 21h7M4 4l16 16"/></svg>';
  const ICON_SPEAKER = '<svg viewBox="0 0 24 24" width="21" height="21" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M11 5 6.5 9H3v6h3.5L11 19z"/><path d="M15.5 9.5a4 4 0 0 1 0 5M18 7a7.5 7.5 0 0 1 0 10"/></svg>';
  const ICON_SPEAKER_OFF = '<svg viewBox="0 0 24 24" width="21" height="21" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M11 5 6.5 9H3v6h3.5L11 19z"/><path d="m16 9.5 5 5M21 9.5l-5 5"/></svg>';

  const q = (id) => document.getElementById(id);
  const root = document.documentElement;
  const dock = q('call-dock');
  const fab = q('call-fab');
  const statusEl = q('call-status');
  const clockEl = q('call-clock');
  const transcriptEl = q('call-transcript');
  const typeForm = q('call-type');
  const input = q('call-input');
  const muteBtn = q('call-mute');
  const endBtn = q('call-end');
  const speakerBtn = q('call-speaker');

  let expanded = false;
  let collapseTimer = null;
  let revealTimer = null;
  let lastHeight = 0;
  let currentState = {};

  function sendControl(action, extra = {}) {
    const payload = Object.assign({ action }, extra);
    try {
      const result = emitTo
        ? emitTo('main', 'call-control', payload)
        : emit ? emit('call-control', payload) : null;
      if (result && typeof result.catch === 'function') result.catch(() => {});
    } catch { /* ignore */ }
  }

  function measureHeight() {
    if (!expanded) return 0;
    return Math.ceil(dock.getBoundingClientRect().height + 14);
  }

  function syncWindowSize(force) {
    if (!expanded) return;
    const height = measureHeight();
    if (!force && Math.abs(height - lastHeight) < 1) return;
    lastHeight = height;
    if (!invoke) return;
    try {
      invoke('call_window_set_expanded', { expanded: true, height }).catch(() => {});
    } catch { /* ignore */ }
  }

  function setExpanded(next) {
    next = !!next;
    if (next === expanded) return;
    clearTimeout(collapseTimer);
    expanded = next;
    root.dataset.expanded = expanded ? 'true' : 'false';
    fab.setAttribute('aria-expanded', expanded ? 'true' : 'false');
    if (expanded) {
      lastHeight = 0;
      syncWindowSize(true);
    } else {
      clearTimeout(revealTimer);
      lastHeight = 0;
      if (invoke) {
        try { invoke('call_window_set_expanded', { expanded: false }).catch(() => {}); } catch { /* ignore */ }
      }
    }
  }

  function onEnter() {
    clearTimeout(collapseTimer);
    if (!expanded) setExpanded(true);
  }

  function scheduleCollapse() {
    clearTimeout(collapseTimer);
    collapseTimer = setTimeout(() => {
      const active = document.activeElement;
      if (active && active.closest && active.closest('#call-panel')) return;
      setExpanded(false);
    }, 220);
  }

  function render(state) {
    const prev = currentState;
    currentState = state || {};
    const active = !!currentState.active;
    const phase = currentState.phase || (active ? 'connecting' : 'idle');
    root.dataset.phase = phase;
    statusEl.textContent = currentState.status || '';
    clockEl.hidden = !!currentState.clockHidden;
    clockEl.textContent = currentState.clock || '';
    transcriptEl.textContent = currentState.transcript || '';
    transcriptEl.hidden = !!currentState.transcriptHidden;
    typeForm.hidden = !!currentState.typeHidden;
    const disabled = !!currentState.controlsDisabled;
    muteBtn.disabled = disabled;
    speakerBtn.disabled = disabled;
    muteBtn.innerHTML = currentState.muted ? ICON_MIC_OFF : ICON_MIC;
    muteBtn.classList.toggle('on', !!currentState.muted);
    muteBtn.setAttribute('aria-label', currentState.muted ? 'Unmute' : 'Mute');
    const speakerOn = currentState.speakerOn !== false;
    speakerBtn.innerHTML = speakerOn ? ICON_SPEAKER : ICON_SPEAKER_OFF;
    speakerBtn.classList.toggle('on', !speakerOn);
    speakerBtn.setAttribute('aria-label', speakerOn ? 'Speaker on' : 'Speaker off');
    fab.title = active ? `${currentState.title || 'Chalk'} · Call Chalk` : 'Call Chalk';
    if (!currentState.typeHidden && prev.typeHidden !== false) {
      setExpanded(true);
      setTimeout(() => { try { input.focus(); } catch { /* ignore */ } }, 90);
    }
  }

  muteBtn.addEventListener('click', () => sendControl('mute'));
  speakerBtn.addEventListener('click', () => sendControl('speaker'));
  endBtn.addEventListener('click', () => sendControl('end'));
  typeForm.addEventListener('submit', (event) => {
    event.preventDefault();
    const text = input.value.trim();
    if (!text) return;
    input.value = '';
    sendControl('say', { text });
  });
  fab.addEventListener('click', () => { setExpanded(true); });
  fab.addEventListener('focus', onEnter);

  document.addEventListener('mouseover', onEnter, { passive: true });
  document.documentElement.addEventListener('mouseleave', scheduleCollapse);
  document.addEventListener('mouseleave', scheduleCollapse);
  window.addEventListener('mouseout', (event) => { if (!event.relatedTarget) scheduleCollapse(); });
  document.addEventListener('focusin', onEnter);
  document.addEventListener('keydown', (event) => {
    if (event.key === 'Escape' && expanded) setExpanded(false);
  });

  if (typeof ResizeObserver !== 'undefined') {
    const observer = new ResizeObserver(() => { if (expanded) syncWindowSize(false); });
    observer.observe(dock);
  }

  if (listen) {
    listen('call-state', (event) => render(event && event.payload)).catch(() => {});
    listen('call-reveal', () => {
      setExpanded(true);
      clearTimeout(revealTimer);
      revealTimer = setTimeout(() => {
        const active = document.activeElement;
        if (active && active.closest && active.closest('#call-panel')) return;
        setExpanded(false);
      }, 4000);
    }).catch(() => {});
  }

  function announceReady() {
    try {
      const result = emitTo ? emitTo('main', 'call-ui-ready', {}) : emit ? emit('call-ui-ready', {}) : null;
      if (result && typeof result.catch === 'function') result.catch(() => {});
    } catch { /* ignore */ }
  }
  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', announceReady);
  else announceReady();
})();
