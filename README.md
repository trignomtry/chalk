# Chalk

Chalk is a local-first **life assistant**. It remembers what matters, keeps your calendar honest, looks things up, follows through on small commitments, and talks to you in one continuous, friendly chat. It runs on your own machine with Rust + Axum and a single-page web UI; no build step or JavaScript framework is needed.

```bash
./run-local.sh
```

Then open <http://localhost:8087>.

One-time requirements: [Rust](https://rustup.rs) 1.94 or newer (the repo pins the toolchain in `rust-toolchain.toml`). By default Chalk runs its model **inside the app** with mistral.rs; you can switch to [Ollama](https://ollama.com/download) or an OpenAI-compatible model server in Settings. The first embedded build takes several minutes and is cached afterwards.

## What it does now

**One long chat, with a real memory.**
- Everything important lives in `data/learners/memory/<username>.md`. It is plain Markdown, readable and editable in the app, and it is fed into every new model context window.
- The assistant writes durable facts there through its `remember` tool; a small deterministic capture also catches obvious first-person facts so they are not lost if a small model forgets to call the tool.
- The **visible** conversation is never broken up. Under the hood, the model's context is cleared after **two hours without a user message**. Long conversations are selectively compressed: recent turns stay verbatim, a few older turns relevant to the current question are pulled back in, and the rest is summarized and folded into `memory.md`.
- When a context window is about to be cleared, its summary is preserved under Notes so a later rolling summary cannot overwrite it.

**A calendar that actually gets updated.**
- Ask for reminders, appointments, deadlines, trips, focus blocks or tasks. The assistant creates, moves, completes and deletes them through tools.
- Optional read-only **iCal integration**: paste the private iCal address from Google Calendar, Apple Calendar or Outlook in Settings and Chalk syncs it in the background. Its own events export as a standards-compliant `.ics` file.
- Calendar writes detect time conflicts, respect the calendar-permission switch, and can fall back to approval proposals.

**A heartbeat that stays out of the way.**
- Every 15 minutes (configurable, 5–120) the model wakes in the background, looks at memory, today's calendar, open loops and its own scheduled follow-ups, decides whether anything genuinely needs doing, acts through tools if so, and goes back to sleep.
- A heartbeat is internal. If nothing needs doing, it replies `NOOP`, stores no message, and the person never knows it ran. There is no check-in card or status in the UI.
- Heartbeats keep running when the browser is closed. They start after the person's first message, respect quiet hours and can be paused in conversation.

**Follow-ups, reminders and repeating tasks.**
- `schedule_followup` lets Chalk leave itself a future note: remind the person, check on a commitment, or repeat a routine daily, weekly, monthly or on weekdays.
- Follow-ups are separate from calendar items. A calendar item is something the person sees; a follow-up is something Chalk does later. It can be silent or allowed to send one short message.
- Due follow-ups are picked up by the server loop and run through the same model/tool loop. `list_followups` and `cancel_followup` make them inspectable and reversible.

**Web search and page reading.**
- `web_search` uses DuckDuckGo's HTML endpoint (no API key), with an optional self-hosted SearXNG via `SEARXNG_URL`.
- `open_website` fetches a public page and returns readable text. Requests use a normal browser user agent and headers, capped in size, with private/loopback hosts rejected — built for a residential connection rather than a data-center crawler.

**A calm, dark interface.**
- A compact icon rail, one quiet abstract Chalk mark in the header, and a focused chat column. No avatar crowd, no per-message labels or timestamps. The mark is deliberately abstract (a chalk stroke, not a face): simple silhouettes and limited colors read at small sizes, while humanoid faces tend to feel uncanny or overpromise.
- Messages are compact cards; select across several messages and the “You”/“Chalk” authors appear so a copied block still makes sense.
- The chat starts at the bottom with no scroll animation. While a reply is running, the header and activity row show the server-owned phase (“Thinking”, “Searching the web”, “Writing”).
- Inline activity cards show what Chalk is doing (“Searching the web for…”, “Adding to your calendar…”), and result cards open the calendar, memory file or source page.
- The side panel keeps the mini calendar, the next seven days and a memory preview.

## Server-owned chat

The model turn runs in the server process, not the browser tab. `POST /api/chat` starts it and returns a turn id; the page attaches to `/api/chat/turn/{id}` only to watch. Reloading, opening a second tab, or dropping the connection leaves the reply running. The header/status text comes from `/api/activity`, so a reload restores the typing state without a blank placeholder message.

## Settings

- **Chat:** reply style.
- **Proactive messages:** master switch, quiet hours.
- **Calendar:** direct-write permission, private iCal feed, `.ics` export.
- **Memory & data:** open/edit `memory.md`, full JSON export.
- **Model:** engine, model, and download progress.

Useful environment variables:

| Variable | Meaning |
|---|---|
| `PORT` / `BIND` | Server address (default `8087`, `127.0.0.1`) |
| `CHALK_DATA` | Account file (default `data/chalk.json`) |
| `CHALK_LEARNERS` | Per-person data directory |
| `CHALK_DEV_STATIC` | Read `index.html`, `app.js`, `style.css` from disk on every request |
| `MODEL_PROVIDER`, `MODEL_URL`, `MODEL` | Model engine and endpoint |
| `HEARTBEAT_TICK_SECS` | How often the server checks whether a heartbeat is due (default 30) |
| `SEARXNG_URL` | Optional SearXNG base URL for web search |

## What is dormant

The previous school-assistant features are intentionally still in the codebase but no longer exposed or run:

- class/tutor threads, Canvas import and course tools;
- study guides, flashcards, quizzes, study sessions and the study-science library;
- the old deterministic study/canvas background worker and scheduler.

Those modules (`study.rs`, `resources.rs`, `canvas*.rs`, `scheduler.rs`, `tools.rs`, `worker.rs`) still compile so they can be revived deliberately. The life assistant uses `life_tools.rs` only, and the old worker is not spawned.

## Project map

| Area | Files |
|---|---|
| Chat, model/tool loop, context reset | `src/agent.rs` |
| Life tools (calendar, memory, web, scheduling, heartbeat control) | `src/life_tools.rs` |
| `memory.md` storage and capture | `src/memory.rs` |
| Background heartbeat and due follow-ups | `src/heartbeat.rs` |
| Web search / readable pages | `src/web.rs` |
| iCal import/export | `src/calendar_ics.rs` |
| Data model and per-person store | `src/learner.rs` |
| HTTP server and API | `src/main.rs` |
| UI | `src/index.html`, `src/app.js`, `src/style.css` |

## Development

```bash
cargo check
cargo test
CHALK_DEV_STATIC=src ./run-local.sh
```

Data is stored per person at `data/learners/<username>.json`, with originals under `data/learners/files/<username>/` and memory at `data/learners/memory/<username>.md`. Writes are atomic and mode `0600`. The server listens on localhost by default. Nothing is sent anywhere except the model endpoint you configure and the public web requests the assistant makes when you ask it to look something up.
