# Chalk architecture

Chalk is a **life assistant**: one visible conversation, a durable Markdown memory, a real calendar,
a periodic self-check, and web access. The model is replaceable; the person's data is not.

## The one screen

```
┌ top bar: Chalk · status bubble · calendar · memory · settings · model · account ┐
├──────────────────────────────────────────────┬─────────────────────────────────┤
│ CHAT                                          │ TODAY                           │
│  companion strip: animated Chalky + check-in  │  greeting / date                │
│  text bubbles (assistant left, you right)     │  check-in card + Wake now       │
│  inline activity rows + result cards          │  mini calendar                  │
│  iMessage-style status bubble at the top      │  next 7 days                    │
│  typing indicator below                       │  memory.md preview              │
│  composer with suggestions                    │                                 │
└──────────────────────────────────────────────┴─────────────────────────────────┘
```

The avatar ("Chalky") is inline SVG driven by `data-mood`:

| mood | motion |
|---|---|
| `idle` | wanders inside its perch, blinks, eyes follow the cursor |
| `working` | scribbles, leans, throws chalk dust |
| `searching` | pulls out a magnifier and scans |
| `typing` | nibbles and talks while text streams |
| `sleeping` | closes its eyes between check-ins |
| `happy` | bounces after a finished turn |

The top status bubble (`#status-bubble`) is the activity surface: it shows the current tool label
with animated dots and fades back to “Here with you” when idle. The typing indicator
(`#typing`) sits below the feed.

## Chat flow

`POST /api/chat {message, turnId?}` returns NDJSON. A turn is owned by the server (`turn::Turns`)
and keeps running if the browser reloads; the UI reattaches with
`GET /api/chat/turn/{id}?offset=…`.

Event types used by the life UI:

```
{"type":"resume"}
{"type":"start","model":"…","note":null}
{"type":"notice","text":"…"}
{"type":"tool","id":"call_1","name":"web_search","label":"Searching the web for “…”",
 "state":"running","args":{…}}
{"type":"tool","id":"call_1","name":"web_search","state":"done","detail":"…"}
{"type":"artifact","kind":"event|memory|…","id":"…","title":"…","subtitle":"…","date":"YYYY-MM-DD"}
{"type":"sources","items":[{"title":"…","url":"https://…"}]}
{"type":"ask","question":"…","options":["…"]}
{"type":"content","text":"…"}                  // streamed final reply
{"type":"ui","event":{"type":"refresh","target":"calendar|memory|heartbeat"}}
{"type":"error","error":"…"}
{"type":"done","steps":1,"failed":0}
```

Persisted assistant messages (`GET /api/thread?limit=…&before=…`) carry the same `actions`
objects plus a `proactive` flag for heartbeat messages. The UI uses one renderer for live and
reloaded messages.

## Context windows

`src/agent.rs` builds the model context on every turn:

1. **Memory first.** `memory.md` is read from `data/learners/memory/<username>.md` and placed in
   the system prompt. It is capped at 12k characters in the prompt while the file itself can grow
   to 24k.
2. **Current session.** `life.contextStartedAt` marks the start of the current model context.
   Messages older than that are not sent, even though they remain visible in the thread.
3. **Two-hour reset.** In `prepare`, `now - life.lastUserAt > 2h` starts a new context epoch,
   clears the thread summary, and preserves the old summary under Notes in memory.md.
4. **Long conversations.** Up to 18 messages are sent verbatim. Beyond that, the last 10 plus up
   to four older messages whose words overlap the current request are selected. The rest is
   compressed by `roll_summary` into a short summary and folded into memory.md.
5. **Retrieval.** The model can call `search_conversation` for details that are no longer in the
   window.

The visible feed is never truncated by the context machinery; `before` pagination and a “Show
earlier messages” button keep the illusion of one long chat.

## Memory

`src/memory.rs` owns the Markdown file:

- bootstrap from profile/goals/legacy memories on first use;
- sections: About, Preferences, People, Goals & projects, Important dates, Notes, Recent context;
- `remember` / `forget_memory` tools write and remove bullets;
- deterministic capture of durable first-person statements (preferences, plans, dates) as a
  fallback for small models;
- calendar writes add a short line to Notes;
- context resets preserve an “Earlier session” recap under Notes;
- the full file is editable in the UI via `GET/POST /api/memory-file`.

## Heartbeat

`src/heartbeat.rs` spawns a server-side clock. Every 30 seconds it checks which users are due.
When due, `agent::run_heartbeat` builds a compact prompt with memory, calendar, and a precomputed
“due window” (`life_tools::heartbeat_context`), then runs a short tool loop:

- nothing to do → `NOOP`, no message;
- something to do → tools run, one short proactive message is persisted with `proactive: true`,
  and a notification is added to the inbox.

`nextAt` is recomputed from completion, so a slow local model never overlaps itself. Manual
“Wake now” bypasses pause/quiet. Quiet hours suppress delivery but let the model act silently.
The static `WAKING` flag prevents two check-ins at once.

## Life tools

`src/life_tools.rs` is the only toolbox the model sees:

`list_calendar`, `create_calendar_event`, `update_calendar_event`, `delete_calendar_event`,
`get_today`, `remember`, `forget_memory`, `search_memory`, `search_conversation`, `web_search`,
`open_website`, `set_heartbeat`, `pause_assistant`, `resume_assistant`, plus `ask_user` injected
by the agent.

Calendar writes enforce `aiCalendarWrite`, detect overlaps with `learner::conflicts_for`, stamp
provenance, produce a UI artifact and add a memory line. When the permission is off, creation
becomes an approval proposal.

## Web

`src/web.rs`:

- DuckDuckGo HTML/lite search; optional `SEARXNG_URL` JSON endpoint;
- realistic browser UA/Accept headers and timeouts;
- link unwrapping (`uddg=`), snippet extraction, entity decoding;
- page fetching limited to public http(s) hosts and ~2.5 MB, scripts/navigation stripped to
  readable text.

The design assumes a residential IP: it makes ordinary browser-like requests, not a crawler
fleet. Results are cited in the chat with source chips.

## Calendar integration

`src/calendar_ics.rs`:

- optional read-only ICS subscription stored in `life.calendarFeedUrl`;
- unfolds and parses VEVENTs, all-day/timed starts, location, description, daily/weekly/monthly
  recurrence;
- upserts events by `externalId = ics:<UID>` and keeps locally completed state;
- exports Chalk’s events as `GET /api/calendar/export.ics`.

## Dormant school modules

`study.rs`, `resources.rs`, `canvas.rs`, `canvas_tools.rs`, `scheduler.rs`, `tools.rs` and
`worker.rs` still compile but are not offered to the model, not linked from the UI, and the old
worker is not spawned. See `README.md` for the full list.

## Data

- accounts: `data/chalk.json`
- person: `data/learners/<username>.json`
- memory: `data/learners/memory/<username>.md`
- uploads: `data/learners/files/<username>/`
- atomic writes, mode `0600`
- full JSON export from Settings
