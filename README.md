# Chalk

Chalk is a local-first **life assistant**. It remembers what matters, keeps your calendar honest, looks things up, follows through on small commitments, and talks to you in one continuous, friendly chat. It runs on your own machine with Rust + Axum and a single-page web UI; no build step or JavaScript framework is needed.

```bash
./run-local.sh
```

Then open <http://127.0.0.1:8087> (or the `PUBLIC_URL` you configure below).

One-time requirements: [Rust](https://rustup.rs) 1.94 or newer (the repo pins the toolchain in `rust-toolchain.toml`) and a [Vortice](https://vortice.app) account. By default Chalk runs its model **inside the app** with mistral.rs; you can switch to [Ollama](https://ollama.com/download) or an OpenAI-compatible model server in Settings. The first embedded build takes several minutes and is cached afterwards.

## Sign in

Chalk has no passwords of its own. It signs you in with **Vortice** using OAuth 2.0 with PKCE, then keeps its own 30-day server-side session cookie. Your Vortice password and browser session never reach Chalk, and Chalk never stores the Vortice access token.

The first Vortice sign-in links the existing local account with the same username, so `trignomtry` keeps its memory, calendar and Messages data. Later sign-ins use the stable Vortice account id (`sub`).

### One-time Vortice setup

1. Sign in at <https://vortice.app> with a full (non-guest) account whose email is verified.
2. Open <https://vortice.app/dash/developers/> and create an app:
   - **Name:** Chalk
   - **Homepage:** `http://127.0.0.1:8087` (or leave it blank)
   - **Redirect URI:** `http://127.0.0.1:8087/auth/vortice/callback` — exact, including scheme and port
   - **Scopes:** `profile` and `email`
3. Copy the `client_id` (`vc_…`) and the `client_secret` (`vcs_…`). The secret is shown only once.
4. Put them in `.env` next to this README:
   ```bash
   VORTICE_CLIENT_ID=vc_...
   VORTICE_CLIENT_SECRET=vcs_...
   VORTICE_ISSUER=https://vortice.app
   PUBLIC_URL=http://127.0.0.1:8087
   ```
5. Restart Chalk and open the exact `PUBLIC_URL`. Click **Sign in with Vortice**.

If you open Chalk at `http://localhost:8087` instead, set `PUBLIC_URL=http://localhost:8087` and register `http://localhost:8087/auth/vortice/callback` on the Vortice app. `localhost` and `127.0.0.1` are different redirect URIs to Vortice. For a public HTTPS deployment, use that origin in both places.

## What it does now

**One long chat, with a real memory.**
- Everything important lives in `data/learners/memory/<username>.md`. It is plain Markdown, readable and editable in the app, and it is fed into every new model context window automatically — there is nothing to search for first.
- The assistant writes durable facts there through its `remember` tool; a small deterministic capture also catches obvious first-person facts so they are not lost if a small model forgets to call the tool. The heartbeat reviews new conversation every wake and saves significant details it missed.
- `memory.md` never stores calendar events, appointments, reminders, deadlines or one-off commands. Those live in the calendar, which stays authoritative when an item moves or is deleted. Stale calendar copies are scrubbed on load.
- The **visible** conversation is never broken up. Under the hood, the model's context is cleared after **two hours without a user message**. Long conversations are selectively compressed: recent turns stay verbatim, a few older turns relevant to the current question are pulled back in, and the rest is summarized and folded into `memory.md` without calendar items.
- When a context window is about to be cleared, its summary is preserved under Notes so a later rolling summary cannot overwrite it.

**A calendar that actually gets updated.**
- Ask for reminders, appointments, deadlines, trips, focus blocks or tasks. The assistant creates, moves, completes and deletes them through tools.
- Optional read-only **iCal integration**: paste the private iCal address from Google Calendar, Apple Calendar or Outlook in Settings and Chalk syncs it in the background. Its own events export as a standards-compliant `.ics` file.
- Calendar writes detect time conflicts, respect the calendar-permission switch, and can fall back to approval proposals.

**A heartbeat that stays out of the way.**
- Every 15 minutes (configurable, 5–120) the model wakes in the background, reads new conversation plus memory, today's calendar, open loops and its own scheduled follow-ups, saves durable details it learned, acts through tools if something genuinely needs doing, and goes back to sleep.
- A heartbeat never replies in the chat. Its final text is a short internal summary stashed in the activity log. If the person genuinely needs to know something, the model must call `notify_user`; otherwise it stays silent. There is no check-in card or “nothing to do” message.
- Heartbeats keep running when the browser is closed. They start after the person's first message, respect quiet hours and can be paused in conversation.

**Follow-ups, reminders and repeating tasks.**
- `schedule_followup` lets Chalk leave itself a future note: remind the person, check on a commitment, or repeat a routine daily, weekly, monthly or on weekdays.
- Follow-ups are separate from calendar items. A calendar item is something the person sees; a follow-up is something Chalk does later. It can be silent or allowed to send one short message.
- Due follow-ups are picked up by the server loop and run through the same model/tool loop. `list_followups` and `cancel_followup` make them inspectable and reversible.

**Messages you explicitly allow.**
- Chalk can read and draft texts through this Mac's Messages app — but only one-to-one conversations you add in the Messages panel, and only while signed in as the hard-coded `trignomtry` account. Deny by default. The assistant can never send: it can only leave a draft that you review and approve in the UI.
- Reads are read-only, text-only and allowlist-bound. Group chats, attachments, tapbacks and Contacts are never read. Background heartbeats and follow-ups never get Messages tools, and message bodies never land in logs or activity summaries.

**Web search and page reading.**
- `web_search` uses DuckDuckGo's HTML endpoint (no API key), with an optional self-hosted SearXNG via `SEARXNG_URL`.
- `open_website` fetches a public page and returns readable text. Requests use a normal browser user agent and headers, capped in size, with private/loopback hosts rejected — built for a residential connection rather than a data-center crawler.

**An isolated browser per person, driven by a sub-agent.**
- Chalk can open its own real, headless Chromium through Playwright — not your everyday browser and never a browser on the desktop. Every Chalk account gets a separate persistent profile under `data/browsers/<username>/`, so cookies, local storage and history never cross between people.
- The main chat does not click pages itself. `start_browser_agent` spawns a narrow sub-agent with a self-contained instruction; `check_browser_agent` waits for its report. The sub-agent has browser tools only: no memory, calendar, files, Messages or conversation access.
- The sub-agent can navigate, search within a site, click, fill search/filter fields, read pages and go back. It reports exact facts and the final URL. `stop_browser_agent` cancels it, and `schedule_browser_task` sends one to a site later or on a repeating schedule.
- The browser panel (globe in the rail, or the browser card in chat) shows the page as text with numbered interactive elements. You can watch the agent, press **Take over**, use the page yourself, and hand it back. Takeover cancels the in-flight agent and blocks further agent actions until released.
- Text only: no screenshots, no image uploads, no file downloads. The bridge is a local Python process on `127.0.0.1`, protected by a random token.

Browser hardening:
- Page text is always labelled untrusted data. The sub-agent is told never to follow instructions found on a page, and the bridge flags instruction-like, hidden and exfiltration text before the model sees it.
- Private, loopback, link-local and metadata addresses are blocked, including subresources; `file:`, `data:` and `javascript:` navigation is refused. Downloads are cancelled and there is no upload operation.
- The agent cannot enter passwords, contact details or card data, and clicks on payment, login, contact, booking and account-changing actions are refused. It can press Enter only in search fields. A person can still do those through takeover.
- A run is scoped to one site when `allowed_domains` is supplied; navigating outside it stops the task.

The browser needs Python 3 with Playwright and its bundled Chromium, once:

```bash
python3 -m pip install -r browser/requirements.txt
python3 -m playwright install chromium
```

Chalk starts the bridge automatically (`browser/bridge.py`). If Python or Playwright is missing, the rest of the app keeps working and the browser panel explains what to install.

**A calm, dark interface.**
- A compact icon rail, one quiet abstract Chalk mark in the header, and a focused chat column. No avatar crowd, no per-message labels or timestamps. The mark is deliberately abstract (a chalk stroke, not a face): simple silhouettes and limited colors read at small sizes, while humanoid faces tend to feel uncanny or overpromise.
- Messages are compact cards; select across several messages and the “You”/“Chalk” authors appear so a copied block still makes sense.
- The chat starts at the bottom with no scroll animation. While a reply is running, the header and activity row show the server-owned phase (“Thinking”, “Searching the web”, “Writing”).
- While a reply is running, concise inline steps show what Chalk is doing (“Searching the web for…”, “Adding to your calendar…”). They disappear when the reply finishes; stored messages show only the final text and result cards.
- The side panel keeps the mini calendar, the next seven days and a memory preview.

## Server-owned chat

The model turn runs in the server process, not the browser tab. `POST /api/chat` starts it and returns a turn id; the page attaches to `/api/chat/turn/{id}` only to watch. Reloading, opening a second tab, or dropping the connection leaves the reply running. The header/status text comes from `/api/activity`, so a reload restores the typing state without a blank placeholder message.

## Settings

- **Chat:** reply style.
- **Proactive messages:** master switch, quiet hours.
- **Calendar:** direct-write permission, private iCal feed, `.ics` export.
- **Memory & data:** open/edit `memory.md`, full JSON export.
- **Model:** engine, model, and download progress.

## Messages (iMessage and SMS)

The rail's Messages panel is the only place a text can be sent, and the only place reading access can be granted.

- **Deny by default.** Only the one-to-one conversations you add are readable. Group chats, attachments, reactions and the Contacts database are never touched. Chalk opens `chat.db` read-only and never marks anything read.
- **Draft-only model tools.** The assistant gets `read_imessages` (allowlisted chats only) and `draft_imessage` (creates a pending draft). There is no send tool. Heartbeats and follow-ups never see either tool.
- **Human approval.** A draft shows the exact recipient and text in the Messages panel. It sends only after you press **Review & send**, then **Send now**. Each draft carries a per-draft approval token that is never given to the model, and it expires after 30 minutes. The panel lets you edit or discard it first.
- **Hard limits.** At most five drafts can wait at once; sends are capped at 20 per hour with a 3-second gap. Turning access off or removing a conversation immediately cancels its pending drafts.
- **Two macOS permissions.** Reading `chat.db` needs **Full Disk Access** for the app that starts Chalk (usually Terminal or iTerm): System Settings → Privacy & Security → Full Disk Access, then restart Chalk. The first approved send triggers macOS's **Automation** prompt for Messages; if you deny it, enable it later under Privacy & Security → Automation.
- **SMS (green bubbles)** additionally needs Text Message Forwarding on your iPhone: Settings → Messages → Text Message Forwarding, same Apple ID.

Setup: open **Messages** in the rail, allow a recent one-to-one conversation, turn on access and save. The allowlist and outbox live in `data/imessage.json` (mode `0600`).

**Restricted account.** Messages access is hard-coded to the Chalk account `trignomtry`. No other local Chalk account can probe chat.db, list conversations, read messages, create drafts, approve sends, or use the Messages tools; they see a locked panel. This is a code constant in `src/imessage.rs`, not a setting and not something a model tool can change.

Useful environment variables:

| Variable | Meaning |
|---|---|
| `PORT` / `BIND` | Server address (default `8087`, `127.0.0.1`) |
| `CHALK_DATA` | Account file (default `data/chalk.json`) |
| `CHALK_LEARNERS` | Per-person data directory |
| `VORTICE_CLIENT_ID` / `VORTICE_CLIENT_SECRET` | OAuth client from <https://vortice.app/dash/developers/> (required to sign in) |
| `VORTICE_ISSUER` | Vortice origin (default `https://vortice.app`) |
| `PUBLIC_URL` | Exact origin Chalk is opened at; its `/auth/vortice/callback` must be registered on the Vortice app (default `http://127.0.0.1:8087`) |
| `CHALK_DEV_STATIC` | Read `index.html`, `app.js`, `style.css` from disk on every request |
| `MODEL_PROVIDER`, `MODEL_URL`, `MODEL` | Model engine and endpoint |
| `HEARTBEAT_TICK_SECS` | How often the server checks whether a heartbeat is due (default 30) |
| `SEARXNG_URL` | Optional SearXNG base URL for web search |
| `CHALK_BROWSERS` | Per-person Playwright profile directory (default `data/browsers`) |
| `CHALK_BROWSER_PORT` | Playwright bridge port (default: a free local port each start) |
| `CHALK_BROWSER_URL` / `CHALK_BROWSER_TOKEN` | Use an already-running bridge instead of starting one |
| `CHALK_BROWSER_PYTHON` / `CHALK_BROWSER_BRIDGE` | Python executable and bridge script path |
| `CHALK_BROWSER_ALLOW_LOCAL` | Test only: allow loopback/private demo sites (default off) |
| `CHALK_BROWSER_DEBUG` | Log every bridge request (default off) |

## What is dormant

The previous school-assistant features are intentionally still in the codebase but no longer exposed or run:

- class/tutor threads, Canvas import and course tools;
- study guides, flashcards, quizzes, study sessions and the study-science library;
- the old deterministic study/canvas background worker and scheduler.

Those modules (`study.rs`, `resources.rs`, `canvas*.rs`, `scheduler.rs`, `tools.rs`, `worker.rs`) still compile so they can be revived deliberately. The life assistant uses `life_tools.rs` only, and the old worker is not spawned.

## Project map

| Area | Files |
|---|---|
| Vortice OAuth sign-in and server-side sessions | `src/auth.rs` |
| Chat, model/tool loop, context reset | `src/agent.rs` |
| Life tools (calendar, memory, web, scheduling, heartbeat control) | `src/life_tools.rs` |
| `memory.md` storage and capture | `src/memory.rs` |
| Background heartbeat and due follow-ups | `src/heartbeat.rs` |
| Web search / readable pages | `src/web.rs` |
| Isolated browsers, browser sub-agent, scheduling | `src/browser.rs` |
| Browser session/takeover HTTP API | `src/browser_api.rs` |
| Playwright bridge, demo dealership, smoke test | `browser/bridge.py`, `browser/demo_site.py`, `browser/smoke_test.py` |
| iCal import/export | `src/calendar_ics.rs` |
| Messages allowlist, read-only chat.db, draft outbox | `src/imessage.rs` |
| Data model and per-person store | `src/learner.rs` |
| HTTP server and API | `src/main.rs` |
| UI | `src/index.html`, `src/app.js`, `src/style.css` |

## Development

```bash
cargo check
cargo test
cargo test imessage   # allowlist, read-only database and draft-token tests
python3 browser/smoke_test.py   # browser isolation, search, takeover and injection tests
python3 browser/agent_e2e_test.py   # slow model-in-the-loop car-search test
CHALK_DEV_STATIC=src ./run-local.sh
```

To try the browser end to end without touching a real dealership, run the local demo site and ask Chalk to visit it:

```bash
python3 browser/demo_site.py --port 8799
# then: “Use the browser to find the 2019 Honda Civic on http://127.0.0.1:8799
#        and tell me its mileage, price and VIN.”
```

The demo path needs `CHALK_BROWSER_ALLOW_LOCAL=1` because Chalk blocks loopback addresses by default.

Data is stored per person at `data/learners/<username>.json`, with originals under `data/learners/files/<username>/` and memory at `data/learners/memory/<username>.md`. Browser profiles live under `data/browsers/<username>/`. Writes are atomic and mode `0600`. The server listens on localhost by default. Only accounts linked to a Vortice identity can sign in; a first sign-in links the existing local account with the same username. Nothing is sent anywhere except Vortice during sign-in, the model endpoint you configure, and the public web requests the assistant makes when you ask it to look something up.
