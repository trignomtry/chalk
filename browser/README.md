# Chalk's browser

Chalk gives every account its own headless Playwright browser. The Rust server starts this
Python bridge automatically; you normally never run it by hand.

```
Chalk chat
  └─ start_browser_agent  ──►  isolated browser sub-agent (browser tools only)
                                   │
                                   ▼
                         browser/bridge.py  (localhost + bearer token)
                                   │
                                   ▼
                    headless Chromium with per-user profile
```

## Setup

```bash
python3 -m pip install -r browser/requirements.txt
python3 -m playwright install chromium
```

Unlike most Playwright projects, Chalk only ever uses Playwright's **bundled** Chromium.
There is no `channel="chrome"`, no CDP attach and no headed window, so it cannot touch the
person's everyday browser, tabs or desktop.

## What the bridge exposes

- one persistent Chromium profile per user at `data/browsers/<username>/`;
- a text snapshot: visible page text, numbered interactive elements, and security warnings;
- navigation, search, click, fill/select, press, back, reload and scroll;
- a takeover flag that blocks agent actions while a person drives;
- localhost-only HTTP with a random bearer token per bridge process.

The bridge does not expose screenshots, uploads, downloads, console evaluation or arbitrary
JavaScript. Only the Rust server calls it; the web UI talks to Rust endpoints that always derive
the user from the session cookie.

## Takeover

Open the globe in Chalk's rail or a browser card in chat. The panel shows the current URL, page
text and numbered interactive elements. Press **Take over** (or simply act) to pause the agent.
The in-flight sub-agent is cancelled and further agent actions are refused until you hand the
browser back.

## Security notes

- **Trust boundary.** Web pages are untrusted input. The sub-agent gets page text separated by
  `<<<PAGE_CONTENT` markers, a system prompt that forbids following page instructions, and a
  tool set with no access to memory, calendar, files, messages or the main conversation. This
  is structural: a successful injection still cannot reach personal data or another tool.
- **No local network.** `http(s)` only; loopback, private, link-local, multicast and metadata
  addresses are refused, including redirects and subresources. `file:`, `data:` and
  `javascript:` are refused. Tests can opt into loopback with `CHALK_BROWSER_ALLOW_LOCAL=1`.
- **Consequential actions.** The agent cannot type passwords, contact details or payment fields,
  cannot submit non-search forms, and cannot click payment, login, contact, booking, application
  or account-changing controls. A person can do those through takeover.
- **No files.** Downloads are cancelled. There is no upload endpoint.
- **Injection canaries.** The snapshot flags instruction overrides, fake system prompts,
  exfiltration requests and hidden/off-screen text. The model sees the warning as data.
- **Isolation.** Separate persistent profiles, separate cookies/localStorage/history. The bridge
  validates usernames and the Rust API scopes every task to the signed-in user.

## Tests

```bash
python3 browser/smoke_test.py
```

The test starts a local demo dealership and a bridge, then verifies:

- searching inventory and reading the 2019 Honda Civic's mileage, price and VIN;
- Alice and Bob having separate cookies, localStorage and profile directories;
- Alice's history surviving a browser restart;
- prompt-injection warnings and ignoring injected navigation;
- blocking agent clicks on “Contact seller” and typing into password fields;
- human takeover blocking the agent;
- private/loopback/metadata/file URL blocks and download cancellation.

For a manual demo:

```bash
python3 browser/demo_site.py --port 8799
CHALK_BROWSER_ALLOW_LOCAL=1 ./run-local.sh
```

Then ask Chalk: “Use the browser to find the 2019 Honda Civic on http://127.0.0.1:8799 and tell me
its mileage, price and VIN.”

There is also a model-in-the-loop end-to-end test. It starts a temporary Chalk server, the demo
dealership and an isolated bridge, asks Chalk to find the car, and checks the exact facts:

```bash
python3 browser/agent_e2e_test.py
```

It uses `target/debug/chalk`, Ollama and `qwen3.5:2b` by default; pass `--chalk`, `--provider` and
`--model` to change those. It is deliberately not part of `cargo test` because it needs a real
model and takes a few minutes.
