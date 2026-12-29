/* Call Chalk's floating window. The main Chalk window owns the call state; this page only
 * renders it, relays controls, and resizes the transparent window to fit the voice card. */
(() => {
  'use strict';
  const T = window.__TAURI__;
  const invoke = T && T.core && T.core.invoke;
  const listen = T && T.event && T.event.listen;
  const emitTo = T && T.event && T.event.emitTo;
  const emit = T && T.event && T.event.emit;

  const ICON_MIC = '<svg viewBox="0 0 24 24" width="19" height="19" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect x="9" y="3" width="6" height="11" rx="3"/><path d="M5 11a7 7 0 0 0 14 0M12 18v3M8.5 21h7"/></svg>';
  const ICON_MIC_OFF = '<svg viewBox="0 0 24 24" width="19" height="19" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M9 9v2a3 3 0 0 0 5.1 2.1M15 10V6a3 3 0 0 0-5.7-1.3"/><path d="M5 11a7 7 0 0 0 11.5 5.3M19 11a7 7 0 0 1-.4 2.3M12 18v3M8.5 21h7M4 4l16 16"/></svg>';
  const ICON_SPEAKER = '<svg viewBox="0 0 24 24" width="19" height="19" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M11 5 6.5 9H3v6h3.5L11 19z"/><path d="M15.5 9.5a4 4 0 0 1 0 5M18 7a7.5 7.5 0 0 1 0 10"/></svg>';
  const ICON_SPEAKER_OFF = '<svg viewBox="0 0 24 24" width="19" height="19" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M11 5 6.5 9H3v6h3.5L11 19z"/><path d="m16 9.5 5 5M21 9.5l-5 5"/></svg>';

  const q = (id) => document.getElementById(id);
  const root = document.documentElement;
  const dock = q('call-dock');
  const fab = q('call-fab');
  const panel = q('call-panel');
  const titleEl = q('call-title');
  const statusEl = q('call-status');
  const clockEl = q('call-clock');
  const transcriptWrap = q('call-transcript-wrap');
  const whoEl = q('call-who');
  const transcriptEl = q('call-transcript');
  const hintEl = q('call-hint');
  const typeForm = q('call-type');
  const input = q('call-input');
  const muteBtn = q('call-mute');
  const muteLabel = q('call-mute-label');
  const endBtn = q('call-end');
  const speakerBtn = q('call-speaker');
  const speakerLabel = q('call-speaker-label');

  let expanded = false;
  let collapseTimer = null;
  let revealTimer = null;
  let lastHeight = 0;
  let pointerInside = false;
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
    return Math.ceil(dock.getBoundingClientRect().height + 16);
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
      requestAnimationFrame(() => syncWindowSize(true));
    } else {
      clearTimeout(revealTimer);
      lastHeight = 0;
      if (invoke) {
        try { invoke('call_window_set_expanded', { expanded: false }).catch(() => {}); } catch { /* ignore */ }
      }
    }
  }

  function canAutoCollapse() {
    if (pointerInside) return false;
    const active = document.activeElement;
    return !(active && active.closest && active.closest('#call-panel'));
  }

  function scheduleCollapse(ms) {
    clearTimeout(collapseTimer);
    collapseTimer = setTimeout(() => {
      if (expanded && canAutoCollapse()) setExpanded(false);
      else if (expanded) scheduleCollapse(1200);
    }, ms);
  }

  function render(state) {
    const prev = currentState;
    currentState = state || {};
    const active = !!currentState.active;
    const phase = currentState.phase || (active ? 'connecting' : 'idle');
    root.dataset.phase = phase;
    titleEl.textContent = currentState.title || 'Chalk';
    statusEl.textContent = currentState.status || '';
    clockEl.hidden = !!currentState.clockHidden || !currentState.clock;
    clockEl.textContent = currentState.clock || '';
    const text = currentState.transcript || '';
    transcriptWrap.hidden = !text;
    transcriptWrap.dataset.who = currentState.who || '';
    whoEl.textContent = currentState.who || '';
    transcriptEl.textContent = text;
    hintEl.textContent = currentState.hint || '';
    hintEl.hidden = !currentState.hint;
    typeForm.hidden = !!currentState.typeHidden;
    const disabled = !!currentState.controlsDisabled;
    muteBtn.disabled = disabled;
    speakerBtn.disabled = disabled;
    muteBtn.innerHTML = currentState.muted ? ICON_MIC_OFF : ICON_MIC;
    muteBtn.classList.toggle('on', !!currentState.muted);
    muteBtn.setAttribute('aria-label', currentState.muted ? 'Unmute' : 'Mute');
    muteLabel.textContent = currentState.muted ? 'Unmute' : 'Mute';
    const speakerOn = currentState.speakerOn !== false;
    speakerBtn.innerHTML = speakerOn ? ICON_SPEAKER : ICON_SPEAKER_OFF;
    speakerBtn.classList.toggle('on', !speakerOn);
    speakerBtn.setAttribute('aria-label', speakerOn ? 'Speaker on' : 'Speaker quiet');
    speakerLabel.textContent = speakerOn ? 'Speaker' : 'Quiet';
    fab.title = active ? `${currentState.title || 'Chalk'} · Call Chalk` : 'Call Chalk';
    fab.setAttribute('aria-label', active ? 'Show or hide Call Chalk controls' : 'Call Chalk');

    const typeShown = !currentState.typeHidden;
    const prevTypeShown = prev.typeHidden === false;
    if (typeShown && !prevTypeShown) {
      // Type-to-talk just appeared (no microphone): open the card and focus the box once.
      // Later ticks must not force it open again if the person collapsed it.
      setExpanded(true);
      setTimeout(() => { try { input.focus(); } catch { /* ignore */ } }, 90);
    } else if (active && !prev.active) {
      // A call just started: show the card briefly, then get out of the way.
      setExpanded(true);
      clearTimeout(revealTimer);
      revealTimer = setTimeout(() => { if (expanded && canAutoCollapse()) setExpanded(false); }, 5200);
    } else if (!active && prev.active) {
      setExpanded(false);
    }
    if (expanded) requestAnimationFrame(() => syncWindowSize(false));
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
  fab.addEventListener('click', () => setExpanded(!expanded));
  dock.addEventListener('mouseenter', () => { pointerInside = true; clearTimeout(collapseTimer); });
  dock.addEventListener('mouseleave', () => {
    pointerInside = false;
    if (expanded) scheduleCollapse(900);
  });
  panel.addEventListener('focusout', () => {
    setTimeout(() => { if (expanded && canAutoCollapse()) scheduleCollapse(900); }, 0);
  });
  document.addEventListener('keydown', (event) => {
    if (event.key === 'Escape' && expanded) {
      setExpanded(false);
      try { fab.focus(); } catch { /* ignore */ }
    }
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
      revealTimer = setTimeout(() => { if (expanded && canAutoCollapse()) setExpanded(false); }, 6000);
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
