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

**A 15-minute heartbeat.**
- Every 15 minutes (configurable, 5–120) the model wakes in the background, looks at memory, today's calendar and open loops, decides whether anything genuinely needs doing, acts through its tools if so, leaves at most one short note, and goes back to sleep.
- Check-ins start after the person's first message, so old dormant accounts on the same machine do not wake the model. A manual “Wake now” always works.
- Quiet hours, a pause switch and a “Wake now” button are built in. A check-in that finds nothing does not send a message.
- Heartbeats keep running when the browser is closed; the status is visible in the side panel.

**Web search and page reading.**
- `web_search` uses DuckDuckGo's HTML endpoint (no API key), with an optional self-hosted SearXNG via `SEARXNG_URL`.
- `open_website` fetches a public page and returns readable text. Requests use a normal browser user agent and headers, capped in size, with private/loopback hosts rejected — built for a residential connection rather than a data-center crawler.

**A calm, expressive interface.**
- Chat is made of real text bubbles, not a wall of same-looking text.
- “Chalky”, a hand-drawn chalk-stick avatar, wanders around its perch when idle, blinks, follows your cursor, scribbles while working, pulls out a magnifier while searching, and sleeps between check-ins.
- The current activity sits in an iMessage-style bubble at the top, with a typing indicator below the conversation.
- Inline activity cards show what Chalk is doing (“Searching the web for…”, “Adding to your calendar…”), and result cards open the calendar, memory file or source page.
- The side panel holds today's agenda, a mini calendar, the next seven days, check-in status and a memory preview.

## Settings

- **Companion:** automatic check-ins on/off and interval, reply style.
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
| Life tools (calendar, memory, web, heartbeat control) | `src/life_tools.rs` |
| `memory.md` storage and capture | `src/memory.rs` |
| Background self-check | `src/heartbeat.rs` |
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
