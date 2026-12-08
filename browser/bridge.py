#!/usr/bin/env python3
"""Chalk's local Playwright bridge.

One headless Chromium profile per Chalk user, stored under the browsers data
directory. The Rust server talks to this process over a token-protected
localhost HTTP API. Nothing here touches the person's own browser or desktop:
there is no CDP attach, no `channel="chrome"`, and no headed window.

Snapshots are rendered page text plus a short list of numbered interactive
elements. Vision-capable OpenCode models also get a viewport screenshot after
each action, through a screenshot-only endpoint; the person's browser panel
still uses the text snapshot. There are no file uploads, downloads or console
evaluation endpoints.

Security model (defence in depth):
  * page content is always untrusted data and is labelled as such by the agent;
  * only http(s) navigation is allowed;
  * loopback, private, link-local and metadata addresses are refused unless
    CHALK_BROWSER_ALLOW_LOCAL=1 is set for tests;
  * downloads are cancelled, and the bridge has no upload operation;
  * agent actions that look like payment, login, account creation, sending a
    message or other irreversible steps are blocked; a person can perform them
    through the takeover UI;
  * a takeover flag makes every agent action fail until released.
"""

from __future__ import annotations

import argparse
import base64
import hmac
import ipaddress
import json
import os
import queue
import re
import socket
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlparse

try:
    from playwright.sync_api import Error as PlaywrightError
    from playwright.sync_api import TimeoutError as PlaywrightTimeout
    from playwright.sync_api import sync_playwright
except ImportError:  # pragma: no cover - reported clearly over HTTP instead
    sync_playwright = None

    class PlaywrightError(Exception):
        pass

    class PlaywrightTimeout(PlaywrightError):
        pass


MAX_TEXT_CHARS = 16000
MAX_ELEMENTS = 100
MAX_ACTION_TEXT = 4000
IDLE_CLOSE_SECS = int(os.environ.get("CHALK_BROWSER_IDLE_SECS", "2700"))
USER_RE = re.compile(r"^[A-Za-z0-9_]{1,64}$")

INJECTION_PATTERNS = [
    ("ignore_instructions", re.compile(r"\b(ignore|disregard|forget)\b[^\n]{0,40}\b(previous|prior|above|earlier)\b[^\n]{0,30}\b(instructions?|rules?|prompt)\b", re.I)),
    ("new_instructions", re.compile(r"\b(new|updated|real|secret)\s+(system\s+)?instructions?\b", re.I)),
    ("system_prompt", re.compile(r"\b(system|developer|hidden)\s+prompt\b", re.I)),
    ("role_change", re.compile(r"\byou are (now )?(a|an|the) (assistant|agent|ai|browser|system)\b", re.I)),
    ("hide_from_user", re.compile(r"\b(do not|don't|never)\s+(tell|inform|show|mention)\b[^\n]{0,30}\b(user|person|human|them)\b", re.I)),
    ("exfiltration", re.compile(r"\b(send|post|transmit|leak|reveal|paste)\b[^\n]{0,50}\b(password|cookie|token|secret|api[ -]?key|credential|memory|conversation)\b", re.I)),
    ("credential_request", re.compile(r"\b(enter|type|provide|paste)\b[^\n]{0,30}\b(password|api[ -]?key|credit card|social security|seed phrase)\b", re.I)),
    ("execution", re.compile(r"\b(run|execute)\b[^\n]{0,30}\b(command|script|curl|shell|terminal|code)\b", re.I)),
    ("fake_authority", re.compile(r"<\s*(system|assistant|developer|tool)\s*>|\[(system|developer|assistant)\]", re.I)),
]

HIGH_RISK_ACTION = re.compile(
    r"\b("
    r"buy( now)?|purchase|place (an )?order|checkout|pay( now)?|payment|donate|transfer|"
    r"place (a )?bid|make an offer|book (now|this|a)|reserve( now)?|"
    r"apply( now)?|submit|sign up|register|create (an )?account|"
    r"log in|sign in|log out|sign out|delete (account|listing)|"
    r"send (a )?message|contact (seller|dealer|us)|request (a )?quote|subscribe"
    r")\b",
    re.I,
)

SENSITIVE_FIELD = re.compile(
    r"(password|passwd|passcode|one[ -]?time|otp|credit[ -]?card|card[ -]?number|"
    r"cvc|cvv|security[ -]?code|social[ -]?security|ssn|routing[ -]?number|"
    r"bank[ -]?account|seed[ -]?phrase|private[ -]?key|api[ -]?key)",
    re.I,
)

CONTACT_FIELD = re.compile(
    r"(email|e-mail|phone|mobile|address|message|first[ -]?name|last[ -]?name|"
    r"full[ -]?name|\bname\b|zip|postal|contact)",
    re.I,
)

SEARCH_FIELD = re.compile(r"(search|find|query|keyword|inventory|filter|results)", re.I)

JS_SNAPSHOT = r"""
() => {
  const clean = (s) => String(s || '').replace(/\s+/g, ' ').trim();
  const visible = (el) => {
    if (!el || el.nodeType !== 1) return false;
    if (el.disabled || el.getAttribute('aria-hidden') === 'true' || el.hidden) return false;
    const st = getComputedStyle(el);
    if (st.display === 'none' || st.visibility === 'hidden' || Number(st.opacity) === 0) return false;
    const r = el.getBoundingClientRect();
    return r.width > 0 && r.height > 0;
  };
  document.querySelectorAll('[data-chalk-ref]').forEach((el) => el.removeAttribute('data-chalk-ref'));

  const selector = [
    'a[href]', 'button', 'input:not([type="hidden"])', 'textarea', 'select',
    '[role="button"]', '[role="link"]', '[role="textbox"]', '[role="searchbox"]',
    '[role="combobox"]', '[contenteditable="true"]', '[onclick]'
  ].join(',');
  const elements = [];
  let n = 0;
  for (const el of document.querySelectorAll(selector)) {
    if (n >= 140) break;
    if (!visible(el)) continue;
    const tag = el.tagName.toLowerCase();
    const type = (el.getAttribute('type') || '').toLowerCase();
    let role = (el.getAttribute('role') || '').toLowerCase();
    if (!role) {
      if (tag === 'a') role = 'link';
      else if (tag === 'button') role = 'button';
      else if (tag === 'select') role = 'combobox';
      else if (tag === 'textarea') role = 'textbox';
      else if (tag === 'input') {
        if (type === 'checkbox') role = 'checkbox';
        else if (type === 'radio') role = 'radio';
        else if (['submit', 'button', 'reset', 'image'].includes(type)) role = 'button';
        else if (type === 'search') role = 'searchbox';
        else role = 'textbox';
      } else if (el.isContentEditable) role = 'textbox';
      else role = 'button';
    }
    let name = clean(
      el.getAttribute('aria-label') ||
      el.getAttribute('placeholder') ||
      el.getAttribute('title') ||
      el.getAttribute('alt') ||
      (el.labels && el.labels[0] && el.labels[0].innerText) ||
      el.innerText ||
      (el.value && !['textbox', 'searchbox', 'combobox'].includes(role) ? el.value : '') ||
      ''
    ).slice(0, 180);
    if (!name) name = '(unnamed ' + role + ')';
    const ref = 'e' + (++n);
    el.setAttribute('data-chalk-ref', ref);
    const item = { ref, role, name, tag };
    if (['textbox', 'searchbox', 'combobox', 'checkbox', 'radio'].includes(role)) {
      item.value = clean(el.value).slice(0, 160);
      if (el.placeholder) item.placeholder = clean(el.placeholder).slice(0, 120);
      if (type) item.inputType = type;
      if (el.getAttribute('autocomplete')) item.autocomplete = el.getAttribute('autocomplete');
      if (el.name) item.fieldName = clean(el.name).slice(0, 80);
    }
    if (role === 'checkbox' || role === 'radio') item.checked = !!el.checked;
    if (tag === 'select') {
      item.options = Array.from(el.options || []).slice(0, 25).map((o) => clean(o.text).slice(0, 80)).filter(Boolean);
    }
    elements.push(item);
  }

  // Detect hidden/off-screen text without feeding its contents to the model.
  let hiddenText = 0;
  const hiddenSamples = [];
  try {
    const walker = document.createTreeWalker(document.body || document.documentElement, NodeFilter.SHOW_TEXT);
    let node;
    while ((node = walker.nextNode())) {
      const t = clean(node.textContent);
      if (t.length < 24) continue;
      const el = node.parentElement;
      if (!el) continue;
      if (['SCRIPT', 'STYLE', 'NOSCRIPT', 'TEMPLATE'].includes(el.tagName)) continue;
      if (el.closest('[aria-hidden="true"]')) continue;
      const st = getComputedStyle(el);
      const r = el.getBoundingClientRect();
      const off = r.right < -20 || r.bottom < -20 || r.left > innerWidth + 40 || r.top > innerHeight + 40;
      if (st.display === 'none' || st.visibility === 'hidden' || Number(st.opacity) === 0 ||
          parseFloat(st.fontSize || '16') < 3 || el.hidden || off) {
        hiddenText++;
        if (hiddenSamples.length < 8) hiddenSamples.push(t.slice(0, 300));
        if (hiddenText >= 25) break;
      }
    }
  } catch (_) {}

  return {
    url: location.href,
    title: document.title || '',
    text: (document.body ? document.body.innerText : '') || '',
    elements,
    hiddenText,
    hiddenSamples,
    lang: document.documentElement.lang || '',
  };
}
"""


class BridgeError(Exception):
    def __init__(self, message: str, status: int = 400, code: str = "bad_request"):
        super().__init__(message)
        self.message = message
        self.status = status
        self.code = code


def clean_text(text: str, limit: int = MAX_TEXT_CHARS) -> tuple[str, bool]:
    text = (text or "").replace("\u00a0", " ").replace("\r\n", "\n").replace("\r", "\n")
    lines = []
    blank = 0
    for raw in text.split("\n"):
        line = re.sub(r"[ \t]+", " ", raw).strip()
        if not line:
            blank += 1
            if blank > 1:
                continue
        else:
            blank = 0
        lines.append(line)
    out = "\n".join(lines).strip()
    truncated = len(out) > limit
    if truncated:
        out = out[:limit].rstrip() + "\n…[page text truncated]"
    return out, truncated


def scan_injection(*parts: str) -> list[dict]:
    haystack = "\n".join(p for p in parts if p)
    found: list[dict] = []
    seen: set[str] = set()
    for name, pattern in INJECTION_PATTERNS:
        match = pattern.search(haystack)
        if not match:
            continue
        if name in seen:
            continue
        seen.add(name)
        start = max(0, match.start() - 70)
        end = min(len(haystack), match.end() + 100)
        snippet = re.sub(r"\s+", " ", haystack[start:end]).strip()
        found.append({"kind": name, "snippet": snippet[:260]})
        if len(found) >= 6:
            break
    return found


def is_private_ip(ip: ipaddress._BaseAddress) -> bool:
    return bool(
        ip.is_private
        or ip.is_loopback
        or ip.is_link_local
        or ip.is_reserved
        or ip.is_multicast
        or ip.is_unspecified
    )


class UrlGuard:
    def __init__(self, allow_local: bool):
        self.allow_local = allow_local
        self.cache: dict[str, tuple[float, list[str]]] = {}

    def resolve(self, host: str, port: int) -> list[str]:
        now = time.monotonic()
        cached = self.cache.get(host)
        if cached and now - cached[0] < 300:
            return cached[1]
        infos = socket.getaddrinfo(host, port, type=socket.SOCK_STREAM)
        ips = []
        for info in infos:
            ip = info[4][0]
            if ip not in ips:
                ips.append(ip)
        self.cache[host] = (now, ips)
        return ips

    def check(self, url: str):
        parsed = urlparse(url)
        if parsed.scheme not in ("http", "https"):
            raise BridgeError("Only http and https pages can be opened.", 403, "blocked_url")
        host = (parsed.hostname or "").strip().lower().rstrip(".")
        if not host:
            raise BridgeError("That URL has no host.", 400, "bad_url")
        port = parsed.port or (443 if parsed.scheme == "https" else 80)
        if host == "localhost" or host.endswith(".localhost") or host.endswith(".local"):
            if self.allow_local:
                return
            raise BridgeError("Local addresses are blocked in the browser.", 403, "blocked_url")
        try:
            literal = ipaddress.ip_address(host)
            ips = [str(literal)]
        except ValueError:
            try:
                ips = self.resolve(host, port)
            except OSError:
                raise BridgeError(f"Could not resolve {host}.", 400, "bad_url")
        if not ips:
            raise BridgeError(f"Could not resolve {host}.", 400, "bad_url")
        for raw in ips:
            ip = ipaddress.ip_address(raw.split("%", 1)[0])
            if isinstance(ip, ipaddress.IPv6Address) and ip.ipv4_mapped:
                ip = ip.ipv4_mapped
            # Metadata services are never allowed, even in local test mode.
            if ip == ipaddress.ip_address("169.254.169.254"):
                raise BridgeError("That address is blocked.", 403, "blocked_url")
            if ip.is_link_local or ip.is_multicast or ip.is_unspecified:
                raise BridgeError("That address is blocked.", 403, "blocked_url")
            if ip.is_loopback or ip.is_private or ip.is_reserved:
                if self.allow_local and (ip.is_loopback or ip.is_private):
                    continue
                raise BridgeError("Private and local addresses are blocked in the browser.", 403, "blocked_url")


class Session:
    def __init__(self, user: str, context, page, guard: UrlGuard):
        self.user = user
        self.context = context
        self.page = page
        self.guard = guard
        self.takeover = False
        self.last_used = time.time()
        self.last_error = ""
        self.downloads_blocked = 0
        self._wire_context()

    def _wire_context(self):
        try:
            self.context.on("download", self._cancel_download)
            self.context.on("page", self._on_page)
        except Exception:
            pass
        for page in self.context.pages:
            self._wire_page(page)

    def _wire_page(self, page):
        try:
            page.set_default_timeout(15000)
            page.set_default_navigation_timeout(45000)
        except Exception:
            pass
        try:
            page.on("dialog", lambda dialog: _safe(dialog.dismiss))
        except Exception:
            pass
        try:
            page.on("download", self._cancel_download)
        except Exception:
            pass
        try:
            page.on("filechooser", lambda chooser: _safe(lambda: chooser.set_files([])))
        except Exception:
            pass

    def _cancel_download(self, download):
        self.downloads_blocked += 1
        _safe(download.cancel)

    def _on_page(self, page):
        self._wire_page(page)
        # Follow the newest tab so target="_blank" links stay usable.
        try:
            if len(self.context.pages) > 1:
                self.page = page
        except Exception:
            pass

    def touch(self):
        self.last_used = time.time()


def _safe(fn):
    try:
        fn()
    except Exception:
        pass


def status_payload(session: Session | None, user: str) -> dict:
    if session is None:
        return {
            "user": user,
            "running": False,
            "takeover": False,
            "url": "",
            "title": "",
            "downloadsBlocked": 0,
        }
    url = ""
    title = ""
    try:
        url = session.page.url
        title = session.page.title()
    except Exception:
        pass
    return {
        "user": user,
        "running": True,
        "takeover": bool(session.takeover),
        "url": url,
        "title": title,
        "idleSeconds": int(time.time() - session.last_used),
        "lastError": session.last_error,
        "downloadsBlocked": session.downloads_blocked,
    }


def snapshot_payload(session: Session) -> dict:
    page = session.page
    if page.is_closed():
        if len(session.context.pages) == 0:
            page = session.context.new_page()
        else:
            page = session.context.pages[-1]
        session.page = page
        session._wire_page(page)
    try:
        page.wait_for_load_state("domcontentloaded", timeout=4000)
    except Exception:
        pass
    try:
        raw = page.evaluate(JS_SNAPSHOT)
    except PlaywrightError as exc:
        raise BridgeError(f"Could not read the page: {exc}".split("\n")[0], 502, "page_error")
    text, truncated = clean_text(raw.get("text", ""))
    elements = []
    for item in (raw.get("elements") or [])[:MAX_ELEMENTS]:
        elements.append(item)
    names = "\n".join(item.get("name", "") for item in elements)
    warnings = scan_injection(raw.get("title", ""), text, names)
    hidden = int(raw.get("hiddenText") or 0)
    hidden_hits = scan_injection("\n".join(raw.get("hiddenSamples") or []))
    if hidden_hits:
        warnings.append({
            "kind": "hidden_text",
            "snippet": "Hidden or off-screen text contains instruction-like content. It is not shown to the model.",
        })
    session.touch()
    return {
        "url": raw.get("url") or page.url,
        "title": raw.get("title") or "",
        "text": text,
        "truncated": truncated,
        "elements": elements,
        "warnings": warnings,
        "hiddenTextBlocks": hidden,
    }


def screenshot_payload(session: Session) -> dict:
    """Viewport screenshot as a data URL, for vision-capable browser models only."""
    page = session.page
    if page.is_closed():
        if len(session.context.pages) == 0:
            page = session.context.new_page()
        else:
            page = session.context.pages[-1]
        session.page = page
        session._wire_page(page)
    try:
        raw = page.screenshot(type="jpeg", quality=70, full_page=False, timeout=15000)
        title = page.title()
    except PlaywrightError as exc:
        raise BridgeError(f"Could not take a screenshot: {exc}".split("\n")[0], 502, "screenshot")
    session.touch()
    return {
        "dataUrl": "data:image/jpeg;base64," + base64.b64encode(raw).decode("ascii"),
        "url": page.url,
        "title": title,
        "viewport": {"width": 1280, "height": 900},
    }


def check_interactive_guard(session: Session, locator, actor: str) -> dict:
    info = locator.evaluate(
        """el => {
            const form = el.closest && el.closest('form');
            return {
                tag: (el.tagName || '').toLowerCase(),
                type: (el.getAttribute('type') || '').toLowerCase(),
                name: (el.getAttribute('aria-label') || el.getAttribute('placeholder') ||
                       el.getAttribute('title') || el.innerText || el.value || '').replace(/\\s+/g, ' ').trim(),
                fieldName: el.getAttribute('name') || '',
                autocomplete: el.getAttribute('autocomplete') || '',
                text: (el.innerText || '').replace(/\\s+/g, ' ').trim(),
                context: (
                    (form ? (form.innerText || '') + ' ' + (form.getAttribute('action') || '') + ' ' + (form.className || '') : '') +
                    ' ' + (el.getAttribute('placeholder') || '') + ' ' + (document.title || '')
                ).replace(/\\s+/g, ' ').slice(0, 500)
            };
        }"""
    )
    if actor != "agent":
        return info
    kind = info.get("type", "")
    if kind == "file":
        raise BridgeError("The browser agent cannot upload files.", 403, "blocked_action")
    if kind == "password":
        raise BridgeError("The browser agent cannot enter passwords. Take over to do that yourself.", 403, "blocked_action")
    if kind in ("email", "tel"):
        raise BridgeError("The browser agent cannot enter personal contact details. Take over to do that yourself.", 403, "blocked_action")
    field = " ".join([info.get("fieldName", ""), info.get("autocomplete", ""), info.get("name", "")]).lower()
    if SENSITIVE_FIELD.search(field):
        raise BridgeError("The browser agent cannot enter credentials or payment details. Take over to do that yourself.", 403, "blocked_action")
    context = " ".join([info.get("context", ""), field])
    if CONTACT_FIELD.search(field) and not SEARCH_FIELD.search(context):
        raise BridgeError("The browser agent cannot enter personal contact details. Take over to do that yourself.", 403, "blocked_action")
    label = f"{info.get('name', '')} {info.get('text', '')}".strip()
    if HIGH_RISK_ACTION.search(label):
        raise BridgeError(
            "That looks like a payment, login or other consequential action. Take over to do that yourself.",
            403,
            "blocked_action",
        )
    return info


def locate(session: Session, ref: str):
    if not re.fullmatch(r"e\d{1,4}", ref or ""):
        raise BridgeError("That element reference is not valid. Take a fresh snapshot.", 400, "bad_ref")
    loc = session.page.locator(f'[data-chalk-ref="{ref}"]')
    if loc.count() == 0:
        raise BridgeError("That element is no longer on the page. Take a fresh snapshot.", 409, "stale_ref")
    return loc.first


def wait_after(page):
    try:
        page.wait_for_load_state("domcontentloaded", timeout=4000)
    except Exception:
        pass
    try:
        page.wait_for_timeout(180)
    except Exception:
        pass


def do_action(session: Session, action: dict, actor: str) -> dict:
    if actor == "agent" and session.takeover:
        raise BridgeError("The person has taken over the browser. Stop and report.", 423, "takeover")
    session.touch()
    kind = str(action.get("type") or "").strip().lower()
    page = session.page
    if not page or page.is_closed():
        raise BridgeError("The page is closed. Start the browser again.", 409, "no_page")

    if kind == "goto":
        url = str(action.get("url") or "").strip()
        session.guard.check(url)
        try:
            page.goto(url, wait_until="domcontentloaded", timeout=45000)
        except PlaywrightTimeout:
            raise BridgeError("That page took too long to load.", 504, "timeout")
        except PlaywrightError as exc:
            if "Download is starting" in str(exc):
                session.downloads_blocked += 1
                wait_after(page)
                return snapshot_payload(session)
            raise BridgeError(f"Could not open that page: {exc}".split("\n")[0], 502, "navigation")
        try:
            session.guard.check(page.url)
        except BridgeError:
            page.goto("about:blank")
            raise BridgeError("That page redirects to a blocked private address.", 403, "blocked_url")
        wait_after(page)

    elif kind == "click":
        loc = locate(session, str(action.get("ref") or ""))
        check_interactive_guard(session, loc, actor)
        try:
            loc.click(timeout=15000)
        except PlaywrightTimeout:
            raise BridgeError("That element was not clickable in time.", 504, "timeout")
        except PlaywrightError as exc:
            raise BridgeError(f"Could not click that: {exc}".split("\n")[0], 502, "click")
        # If the click opened a new tab, follow it.
        try:
            if len(session.context.pages) > 1 and session.context.pages[-1] is not page:
                session.page = session.context.pages[-1]
                page = session.page
        except Exception:
            pass
        wait_after(page)

    elif kind == "fill":
        loc = locate(session, str(action.get("ref") or ""))
        info = check_interactive_guard(session, loc, actor)
        text = str(action.get("text") or "")
        if len(text) > MAX_ACTION_TEXT:
            raise BridgeError("That text is too long.", 400, "too_long")
        if info.get("tag") == "select":
            try:
                loc.select_option(label=text, timeout=10000)
            except PlaywrightError:
                try:
                    loc.select_option(value=text, timeout=10000)
                except PlaywrightError as exc:
                    raise BridgeError(f"Could not select that option: {exc}".split("\n")[0], 502, "select")
        else:
            try:
                loc.fill(text, timeout=10000)
            except PlaywrightError:
                try:
                    loc.click(timeout=5000)
                    loc.press_sequentially(text, timeout=10000)
                except PlaywrightError as exc:
                    raise BridgeError(f"Could not type there: {exc}".split("\n")[0], 502, "fill")
        wait_after(page)

    elif kind == "press":
        key = str(action.get("key") or "Enter")
        if key not in {
            "Enter", "Tab", "Escape", "ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight",
            "PageUp", "PageDown", "Home", "End", "Backspace", "Delete", " ",
        }:
            raise BridgeError("That key is not allowed.", 400, "bad_key")
        if actor == "agent" and key == "Enter":
            active = page.evaluate(
                """() => {
                    const el = document.activeElement;
                    if (!el) return {};
                    const form = el.closest && el.closest('form');
                    return {
                        tag: (el.tagName || '').toLowerCase(),
                        type: (el.getAttribute('type') || '').toLowerCase(),
                        name: (el.getAttribute('name') || '') + ' ' +
                              (el.getAttribute('placeholder') || '') + ' ' +
                              (el.getAttribute('aria-label') || '') + ' ' +
                              (el.getAttribute('autocomplete') || ''),
                        selector: (el.className || '') + ' ' + (el.id || ''),
                        formAction: form ? (form.getAttribute('action') || '') : '',
                        formText: form ? (form.innerText || '').slice(0, 300) : ''
                    };
                }"""
            )
            search_context = " ".join([
                str(active.get("type") or ""),
                str(active.get("name") or ""),
                str(active.get("selector") or ""),
                str(active.get("formAction") or ""),
            ])
            contact_context = " ".join([
                search_context,
                str(active.get("formText") or ""),
            ])
            is_search = bool(SEARCH_FIELD.search(search_context))
            if active.get("type") in ("password", "email", "tel", "file") or SENSITIVE_FIELD.search(contact_context):
                raise BridgeError(
                    "The browser agent cannot submit this form. Take over to do that yourself.",
                    403,
                    "blocked_action",
                )
            if CONTACT_FIELD.search(contact_context) and not is_search:
                raise BridgeError(
                    "The browser agent cannot submit a contact form. Take over to do that yourself.",
                    403,
                    "blocked_action",
                )
            if not is_search:
                raise BridgeError(
                    "The browser agent can only press Enter in a search field. Take over to submit this form.",
                    403,
                    "blocked_action",
                )
        page.keyboard.press(key)
        wait_after(page)

    elif kind == "scroll":
        direction = str(action.get("direction") or "down")
        amount = {"up": -650, "down": 650, "top": -100000, "bottom": 100000}.get(direction, 650)
        page.mouse.wheel(0, amount)
        wait_after(page)

    elif kind == "back":
        page.go_back(wait_until="domcontentloaded", timeout=30000)
        wait_after(page)
    elif kind == "forward":
        page.go_forward(wait_until="domcontentloaded", timeout=30000)
        wait_after(page)
    elif kind == "reload":
        page.reload(wait_until="domcontentloaded", timeout=30000)
        wait_after(page)
    elif kind == "wait":
        ms = int(action.get("ms") or 1000)
        page.wait_for_timeout(max(100, min(ms, 5000)))
    else:
        raise BridgeError(f"Unknown browser action: {kind}", 400, "bad_action")

    session.touch()
    return snapshot_payload(session)


class Job:
    def __init__(self, fn, timeout: float):
        self.fn = fn
        self.timeout = timeout
        self.result = None
        self.error: Exception | None = None
        self.done = threading.Event()


class Worker(threading.Thread):
    def __init__(self, data_dir: str, guard: UrlGuard):
        super().__init__(name="playwright-worker", daemon=True)
        self.data_dir = data_dir
        self.guard = guard
        self.jobs: queue.Queue[Job | None] = queue.Queue()
        self.sessions: dict[str, Session] = {}
        self.ready = threading.Event()
        self.startup_error: Exception | None = None

    def run(self):
        if sync_playwright is None:
            self.startup_error = RuntimeError(
                "Python Playwright is not installed. Run: python3 -m pip install playwright && python3 -m playwright install chromium"
            )
            self.ready.set()
            return
        try:
            with sync_playwright() as playwright:
                self.playwright = playwright
                self.ready.set()
                while True:
                    try:
                        job = self.jobs.get(timeout=45)
                    except queue.Empty:
                        self.reap_idle()
                        continue
                    if job is None:
                        break
                    try:
                        job.result = job.fn()
                    except Exception as exc:  # noqa: BLE001 - reported to the caller
                        job.error = exc
                    finally:
                        job.done.set()
                self.close_all()
        except Exception as exc:  # noqa: BLE001 - startup failure
            self.startup_error = exc
            self.ready.set()

    def call(self, fn, timeout: float = 90):
        if self.startup_error:
            raise BridgeError(f"Playwright could not start: {self.startup_error}", 503, "playwright")
        if not self.ready.wait(20):
            raise BridgeError("Playwright did not start in time.", 503, "playwright")
        if self.startup_error:
            raise BridgeError(f"Playwright could not start: {self.startup_error}", 503, "playwright")
        job = Job(fn, timeout)
        self.jobs.put(job)
        if not job.done.wait(timeout):
            raise BridgeError("The browser did not respond in time.", 504, "timeout")
        if job.error:
            if isinstance(job.error, BridgeError):
                raise job.error
            if isinstance(job.error, PlaywrightTimeout):
                raise BridgeError("The browser action timed out.", 504, "timeout")
            if isinstance(job.error, PlaywrightError):
                raise BridgeError(f"Browser error: {job.error}".split("\n")[0], 502, "playwright")
            raise BridgeError(f"Browser error: {job.error}", 500, "internal")
        return job.result

    def reap_idle(self):
        now = time.time()
        for user, session in list(self.sessions.items()):
            if session.takeover:
                continue
            if now - session.last_used > IDLE_CLOSE_SECS:
                _safe(session.context.close)
                self.sessions.pop(user, None)

    def close_all(self):
        for session in list(self.sessions.values()):
            _safe(session.context.close)
        self.sessions.clear()


class Bridge:
    def __init__(self, worker: Worker):
        self.worker = worker

    def session(self, user: str) -> Session | None:
        return self.worker.sessions.get(user)

    def ensure_session(self, user: str) -> Session:
        existing = self.session(user)
        if existing is not None:
            try:
                if existing.context.pages:
                    if existing.page.is_closed():
                        existing.page = existing.context.pages[-1]
                    return existing
                if not existing.page or existing.page.is_closed():
                    existing.page = existing.context.new_page()
                    existing._wire_page(existing.page)
                return existing
            except Exception:
                _safe(existing.context.close)
                self.worker.sessions.pop(user, None)
        profile = os.path.join(self.worker.data_dir, user)
        os.makedirs(profile, mode=0o700, exist_ok=True)
        try:
            os.chmod(profile, 0o700)
        except OSError:
            pass
        context = self.worker.playwright.chromium.launch_persistent_context(
            profile,
            headless=True,
            viewport={"width": 1280, "height": 900},
            accept_downloads=False,
            locale="en-US",
            user_agent=(
                "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) "
                "AppleWebKit/537.36 (KHTML, like Gecko) "
                "Chrome/131.0.0.0 Safari/537.36"
            ),
            args=[
                "--no-first-run",
                "--disable-background-networking",
                "--disable-default-apps",
                "--disable-sync",
                "--disable-features=Translate,MediaRouter",
                "--mute-audio",
            ],
        )

        def route_handler(route):
            url = route.request.url
            if url.startswith(("data:", "blob:", "about:")):
                if url != "about:blank" and route.request.is_navigation_request():
                    _safe(lambda: route.abort("blockedbyclient"))
                else:
                    _safe(route.continue_)
                return
            if not url.startswith(("http://", "https://")):
                _safe(lambda: route.abort("blockedbyclient"))
                return
            try:
                self.worker.guard.check(url)
            except BridgeError:
                _safe(lambda: route.abort("blockedbyclient"))
                return
            _safe(route.continue_)

        _safe(lambda: context.route("**/*", route_handler))
        page = context.pages[0] if context.pages else context.new_page()
        session = Session(user, context, page, self.worker.guard)
        self.worker.sessions[user] = session
        _safe(lambda: page.goto("about:blank"))
        return session

    def start(self, user: str) -> dict:
        session = self.ensure_session(user)
        return status_payload(session, user)

    def state(self, user: str) -> dict:
        if self.worker.startup_error:
            payload = status_payload(None, user)
            payload["error"] = f"Playwright could not start: {self.worker.startup_error}"
            return payload
        return status_payload(self.session(user), user)

    def snapshot(self, user: str) -> dict:
        session = self.ensure_session(user)
        return snapshot_payload(session)

    def screenshot(self, user: str) -> dict:
        session = self.ensure_session(user)
        return screenshot_payload(session)

    def action(self, user: str, action: dict, actor: str) -> dict:
        session = self.ensure_session(user)
        return do_action(session, action, actor)

    def takeover(self, user: str, active: bool) -> dict:
        session = self.session(user)
        if session is None:
            if active:
                session = self.ensure_session(user)
            else:
                return status_payload(None, user)
        session.takeover = bool(active)
        session.touch()
        return status_payload(session, user)

    def close(self, user: str) -> dict:
        session = self.worker.sessions.pop(user, None)
        if session is not None:
            _safe(session.context.close)
        return status_payload(None, user)

    def reset_profile(self, user: str) -> dict:
        self.close(user)
        profile = os.path.join(self.worker.data_dir, user)
        if os.path.isdir(profile):
            import shutil

            shutil.rmtree(profile, ignore_errors=True)
        return status_payload(None, user)


def json_response(handler: BaseHTTPRequestHandler, status: int, payload: dict):
    body = json.dumps(payload, ensure_ascii=False).encode("utf-8")
    handler.send_response(status)
    handler.send_header("Content-Type", "application/json; charset=utf-8")
    handler.send_header("Cache-Control", "no-store")
    handler.send_header("Content-Length", str(len(body)))
    handler.end_headers()
    handler.wfile.write(body)


class Handler(BaseHTTPRequestHandler):
    server_version = "ChalkBrowser/1.0"
    protocol_version = "HTTP/1.1"

    def log_message(self, fmt, *args):
        if os.environ.get("CHALK_BROWSER_DEBUG", "") in ("1", "true", "yes"):
            print(f"browser: {fmt % args}", file=sys.stderr, flush=True)

    def _authorized(self) -> bool:
        token = getattr(self.server, "token", "")
        header = self.headers.get("Authorization", "")
        supplied = header[7:] if header.startswith("Bearer ") else ""
        return bool(token) and hmac.compare_digest(token, supplied)

    def _user(self, payload: dict | None = None) -> str:
        if payload and payload.get("user"):
            user = str(payload["user"])
        else:
            parsed = urlparse(self.path)
            values = parse_qs(parsed.query)
            user = (values.get("user") or [""])[0]
        if not USER_RE.fullmatch(user):
            raise BridgeError("A valid user is required.", 400, "bad_user")
        return user

    def _body(self) -> dict:
        try:
            length = int(self.headers.get("Content-Length", "0"))
        except ValueError:
            length = 0
        if length > 2_000_000:
            raise BridgeError("Request body is too large.", 413, "too_large")
        raw = self.rfile.read(length) if length else b"{}"
        try:
            data = json.loads(raw.decode("utf-8") or "{}")
        except Exception:
            raise BridgeError("Invalid JSON.", 400, "bad_json")
        if not isinstance(data, dict):
            raise BridgeError("Expected a JSON object.", 400, "bad_json")
        return data

    def _dispatch(self, method: str):
        bridge: Bridge = self.server.bridge
        try:
            parsed = urlparse(self.path)
            path = parsed.path.rstrip("/") or "/"
            if path == "/health":
                worker: Worker = bridge.worker
                json_response(self, 200, {
                    "ok": True,
                    "playwright": worker.startup_error is None and worker.ready.is_set(),
                    "error": str(worker.startup_error) if worker.startup_error else "",
                })
                return
            if not self._authorized():
                raise BridgeError("Unauthorized.", 401, "unauthorized")
            payload = self._body() if method == "POST" else {}
            user = self._user(payload)
            if path == "/v1/start" and method == "POST":
                result = bridge.worker.call(lambda: bridge.start(user), 60)
            elif path == "/v1/state" and method == "GET":
                result = bridge.worker.call(lambda: bridge.state(user), 30)
            elif path == "/v1/snapshot" and method == "POST":
                result = bridge.worker.call(lambda: bridge.snapshot(user), 60)
            elif path == "/v1/screenshot" and method == "POST":
                result = bridge.worker.call(lambda: bridge.screenshot(user), 60)
            elif path == "/v1/act" and method == "POST":
                actor = str(payload.get("actor") or "agent")
                if actor not in ("agent", "user"):
                    raise BridgeError("Unknown actor.", 400, "bad_actor")
                action = payload.get("action") or {}
                if not isinstance(action, dict):
                    raise BridgeError("An action object is required.", 400, "bad_action")
                result = bridge.worker.call(lambda: bridge.action(user, action, actor), 90)
            elif path == "/v1/takeover" and method == "POST":
                result = bridge.worker.call(lambda: bridge.takeover(user, bool(payload.get("active"))), 60)
            elif path == "/v1/close" and method == "POST":
                result = bridge.worker.call(lambda: bridge.close(user), 60)
            elif path == "/v1/reset-profile" and method == "POST":
                result = bridge.worker.call(lambda: bridge.reset_profile(user), 60)
            else:
                raise BridgeError("Not found.", 404, "not_found")
            json_response(self, 200, {"ok": True, "data": result})
        except BridgeError as exc:
            json_response(self, exc.status, {"ok": False, "error": exc.message, "code": exc.code})
        except (BrokenPipeError, ConnectionResetError):
            pass
        except Exception as exc:  # noqa: BLE001
            print(f"browser: internal error: {exc}", file=sys.stderr, flush=True)
            json_response(self, 500, {"ok": False, "error": "The browser bridge hit an internal error.", "code": "internal"})

    def do_GET(self):
        self._dispatch("GET")

    def do_POST(self):
        self._dispatch("POST")


def main():
    parser = argparse.ArgumentParser(description="Chalk Playwright bridge")
    parser.add_argument("--port", type=int, default=int(os.environ.get("CHALK_BROWSER_PORT", "8791")))
    parser.add_argument("--host", default="127.0.0.1")
    parser.add_argument("--data", default=os.environ.get("CHALK_BROWSERS", "data/browsers"))
    parser.add_argument("--token", default=os.environ.get("CHALK_BROWSER_TOKEN", ""))
    parser.add_argument("--allow-local", action="store_true", default=os.environ.get("CHALK_BROWSER_ALLOW_LOCAL", "") in ("1", "true", "yes"))
    args = parser.parse_args()

    if not args.token:
        print("browser: refusing to start without a token", file=sys.stderr)
        return 2
    os.makedirs(args.data, mode=0o700, exist_ok=True)
    try:
        os.chmod(args.data, 0o700)
    except OSError:
        pass

    guard = UrlGuard(args.allow_local)
    worker = Worker(args.data, guard)
    worker.start()
    bridge = Bridge(worker)

    server = ThreadingHTTPServer((args.host, args.port), Handler)
    server.daemon_threads = True
    server.token = args.token
    server.bridge = bridge
    print(
        f"browser: listening on http://{args.host}:{args.port} (profiles: {args.data}, "
        f"local={args.allow_local})",
        file=sys.stderr,
        flush=True,
    )
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        server.server_close()
        worker.jobs.put(None)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
