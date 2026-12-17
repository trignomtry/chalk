# Chalk architecture

Chalk is a **life assistant**: one visible conversation, a durable segmented memory, a real calendar,
an internal heartbeat, scheduled follow-ups, and web access. The model is replaceable; the person's
data is not.

## The one screen

```
┌ rail ┬ header: one abstract Chalk mark · server-owned status · actions ──────────┐
│      ├──────────────────────────────────────────────┬──────────────────────────┤
│ chat │ CHAT                                          │ TODAY                    │
│ cal  │  compact text cards (no per-message avatars)  │  greeting / date         │
│ mem  │  inline activity rows + result cards          │  mini calendar           │
│ +    │  server activity line while working           │  next 7 days             │
│      │  composer pill                                │  memory preview          │
└──────┴──────────────────────────────────────────────┴──────────────────────────┘
```

There is exactly one Chalk avatar: a small abstract chalk-stroke mark in the header. It is not
anthropomorphic — no face, eyes or wandering character — and it is not repeated in messages,
typing indicators or the side panel.

The server owns the model's activity. `GET /api/activity` returns the running turn and its
`{phase, label, updatedAt}`. The header and the activity line render that snapshot; the browser
does not decide whether Chalk is thinking, writing or searching.

## Chat flow

`POST /api/chat {message, turnId?}` starts a server-side turn and returns
`{turnId, startedAt}`. The run is owned by `turn::Turns` and continues if the browser reloads or
the network drops. The UI observes it through `GET /api/chat/turn/{id}?offset=…`, which replays
the buffered events and then follows live. A blank assistant bubble is never created before
there is content or a tool step to show.

Event types used by the life UI:

```
{"type":"resume"}
{"type":"start","model":"…","note":null}
{"type":"notice","text":"…"}
{"type":"thinking","text":"…"}                 // hidden reasoning, not rendered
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
objects plus a `proactive` flag for messages that were worth delivering. The UI uses one renderer
for live and reloaded messages. Per-message authors are hidden by default and revealed only while
text is selected; timestamps are not shown.


## Context windows

`src/agent.rs` builds the model context on every turn:

1. **Memory first.** `memory::chat_context` builds a small memory block for the system prompt: an
   index of what is stored, the always-on core profile, a little recent context, and the few
   entries that match the message just received (about 3-4k characters in all). The store is never
   loaded wholesale; everything else is one `search_memory` call away. See [MEMORY.md](MEMORY.md).
2. **Current session.** `life.contextStartedAt` marks the start of the current model context.
   Messages older than that are not sent, even though they remain visible in the thread.
3. **Two-hour reset.** In `prepare`, `now - life.lastUserAt > 2h` starts a new context epoch,
   clears the thread summary, and preserves the old summary as an `episodic/sessions` memory.
4. **Long conversations.** Up to 18 messages are sent verbatim. Beyond that, the last 10 plus up
   to four older messages whose words overlap the current request are selected. The rest is
   compressed by `roll_summary` into a short summary and folded into memory (a few temporary
   `working/recent` entries; older ones are archived, not deleted).
5. **Retrieval.** The model can call `search_conversation` for details that are no longer in the
   window.

The visible feed is never truncated by the context machinery; `before` pagination and a “Show
earlier messages” button keep the illusion of one long chat.

## Memory

Memory is hierarchical, segmented and independently retrievable. Full details, scoring and the API
are in [MEMORY.md](MEMORY.md); the shape of it:

- `src/memstore/` is the store and retriever. Entries have a scope (`general`, a `th_…` thread, or
  `shared`), a category (`core`, `subject`, `episodic`, `working`, `project`, or the model's own
  word), a subcategory, keywords, a source, a temporal kind (long-term or temporary) and a
  visibility (`thread`, `shared`, `sealed`). They are saved as segmented JSON under
  `data/learners/memstore/<username>/` (one file per scope, plus a derived `index.json`), written
  atomically with mode `0600` under a per-user lock. Nothing is deleted except by an explicit
  person or tool action, and a deleted fact is remembered only as a hash so it is not re-added.
- Retrieval is deterministic and never calls a model: BM25F over the person's own vocabulary
  (stemming, typo tolerance, keyword expansion), category/thread affinity from the compact index,
  cross-category links, and a wider second pass when the first is weak. A `QueryInterpreter`
  trait is the one place a model-assisted step could plug in; the default is rule-based.
- Reader scopes decide what may be read at all: a sub-thread reads itself, shared memory and the
  core profile; the main thread also finds other threads' notes on demand; background runs read
  main and shared only; `sealed` entries are returned to their own thread and nowhere else.
- `src/memory.rs` is the facade the rest of the server calls (`chat_context`,
  `background_context`, `briefing_context`, `append_*`, `forget_scoped`, `fold_*`, capture, view
  and export). It falls back to the legacy `memory.md` code until a person's migration validates.
- Migration is lazy and non-destructive: every old `memory/<user>.md` and `<user>.<scope>.md` is
  imported verbatim, validated bullet by bullet, and kept untouched as a backup. Until it validates,
  Chalk keeps reading and writing the old files.
- Tools: `remember` (with category, subcategory, keywords, temporary, visibility), `search_memory`,
  `read_memory`, `promote_memory`, `forget_memory`. Deterministic capture of durable first-person
  statements remains as a fallback for small models. Calendar items are never stored.
- The Markdown text in Settings -> Memory is a view of the store (`GET/POST /api/memory-file`,
  grouped under `## category / subcategory`); saving reconciles edits back into entries. A
  structured list beside it (`src/memory_ui.js`, `/api/memory/*`) shows the compact index, the
  migration status, and lets a person delete, share or clear entries.

## Heartbeat and follow-ups

`src/heartbeat.rs` spawns a server-side clock. Every 30 seconds it checks which users are due,
but a due tick is not by itself a wake: `wake_reason` first asks, deterministically and with no
model call, whether anything has changed — a check the model scheduled for itself
(`schedule_next_check`, the last act of a wake that wants to re-check something later), a calendar
item overdue or starting within the hour, or new conversation since the last wake. If none of
those holds, the tick just reschedules via `compute_next_wake` (earliest of: the scheduled check,
one hour before the next timed calendar item, the end of quiet hours when messages are waiting,
or the idle interval — the configured base interval doubling per idle wake, capped at two hours)
and the model is never called. During quiet hours only the calendar condition wakes the model,
silently; new messages and scheduled checks wait for quiet hours to end (checks that must run at
an exact time belong in follow-ups, whose own loop is not deferred). When a wake does happen,
`agent::run_heartbeat` builds a compact prompt with memory, calendar, a precomputed
“due window” (`life_tools::heartbeat_context`), and any scheduled-check reason, then runs a
short tool loop:

- nothing to do → `NOOP` (or a natural “nothing needs doing”), no message and no notification;
- something to do → tools run, one short proactive message is persisted with `proactive: true`,
  and a notification is added to the inbox.

The heartbeat is internal. The UI has no check-in card, wake button or last-result text. There is
one server-owned activity surface for live chat turns only. A quiet heartbeat is invisible.

The same loop also processes due **follow-ups** stored in `LearnerData.scheduledTasks`. A
follow-up is created by the `schedule_followup` tool with a prompt, first run time, optional
`recurrence` (`daily`, `weekly`, `monthly`, `weekdays`) and a `notify` flag. One-shot tasks are
removed after they run; recurring tasks advance with `learner::next_occurrence`. A silent
follow-up can act without messaging; `notify: true` allows one short message.

`nextAt` is recomputed from completion via `compute_next_wake` (which sees a check the model
scheduled during the wake), so a slow local model never overlaps itself. A new user message pulls
the next wake in close and resets the idle streak. Quiet hours suppress delivery but let an
urgent calendar wake act silently. The module-level `WAKING` guard prevents a
heartbeat and a normal follow-up from running at the same time. Scheduled browser tasks have their
own 10-second clock and do not wait for a slow heartbeat wake.

## Life tools

`src/life_tools.rs` is the only toolbox the model sees:

`list_calendar`, `create_calendar_event`, `update_calendar_event`, `delete_calendar_event`,
`get_today`, `remember`, `forget_memory`, `search_memory`, `read_memory`, `promote_memory`,
`search_conversation`, `web_search`,
`open_website`, `start_browser_agent`, `check_browser_agent`, `stop_browser_agent`,
`schedule_browser_task`, `set_heartbeat`, `schedule_followup`, `list_followups`, `cancel_followup`,
`pause_assistant`, `resume_assistant`, plus `ask_user` injected by the agent, and — in
background wakes only — `notify_user` and `schedule_next_check` (when the next heartbeat wake
should happen). Live chat offers specialist sets (web, browser, Bits, Build Pro, generated
tools) only when the message hints at them (`gate_tools` in `agent.rs`); the core set is
always offered. Reasoning effort is capped per turn by likely complexity (`capped_think`:
short/actionable asks think less, the server's configured level is the ceiling), and when a
provider reports real token usage the meter reconciles its character estimate against it,
discounting prompt-cache hits.

Calendar writes enforce `aiCalendarWrite`, detect overlaps with `learner::conflicts_for`, stamp
provenance, produce a UI artifact and add a memory line. When the permission is off, creation
becomes an approval proposal. Relative dates are resolved on the server (`tomorrow`, weekdays,
ISO timestamps and natural times), and an update whose id no longer exists falls back to the
supplied title so a stale id does not dead-end the person.

## Today and Feed

`src/daily.rs`:

- the server prepares tomorrow's Today view during the person's quiet hours, in a `todayNext`
  slot so tonight's briefing never replaces the day the person is still living;
- at local midnight the ready view is promoted into `today`; after quiet hours end the person
  gets one APNs notification when the briefing is ready;
- a briefing is a short summary plus 3–5 declarative widgets whose rows use the same tiny DSL as
  adaptive chat cards. Only real calendar, follow-up, goal and memory data is used;
- the interest feed searches Google News RSS for fresh headlines (`when:7d`) and falls back to
  DuckDuckGo HTML search. Local cards from the calendar and goals sit alongside the links;
- manual refresh always rebuilds the requested view; a background lock prevents duplicate work.

## Web

`src/web.rs`:

- DuckDuckGo HTML/lite search; optional `SEARXNG_URL` JSON endpoint;
- realistic browser UA/Accept headers and timeouts;
- link unwrapping (`uddg=`), snippet extraction, entity decoding;
- page fetching limited to public http(s) hosts and ~2.5 MB, scripts/navigation stripped to
  readable text.

The design assumes a residential IP: it makes ordinary browser-like requests, not a crawler
fleet. Results are cited in the chat with source chips.

## Browser

`src/browser.rs`, `src/browser_api.rs` and `browser/bridge.py`:

- one persistent Playwright/Chromium profile per account under `data/browsers/<username>/`;
- the Rust server starts a localhost Python bridge with a random bearer token and never attaches
  to the person's everyday browser;
- the main model spawns a separate browser sub-agent with browser-only tools. The sub-agent cannot
  see memory, calendar, files or the main conversation, and reports exact findings through
  `check_browser_agent` or a proactive completion note;
- snapshots are text: visible text, numbered interactive elements and injection warnings. When the
  selected OpenCode Go model advertises image input, the sub-agent also receives a viewport
  screenshot after each action and still acts through the ref-based browser tools. No uploads or
  downloads;
- agent actions are refused for passwords, payment fields, login/contact/booking/account-changing
  controls, private/local/metadata hosts and file/data/javascript navigation;
- `POST /api/browser/*` is an optional headless control surface for debugging and integrations.
  There is no browser screen in any client: the person asks in chat, the sub-agent works in the
  background, and the result arrives in the conversation. User takeover remains available through
  the API but is not part of the product UI;
- `schedule_browser_task` stores a `ScheduledTask` with `kind: "browser"` and its own first URL and
  domain scope; the follow-up loop starts it without waiting for a heartbeat model wake.

## Calendar integration

`src/calendar_ics.rs`:

- optional read-only ICS subscription stored in `life.calendarFeedUrl`;
- unfolds and parses VEVENTs, all-day/timed starts, location, description, daily/weekly/monthly
  recurrence;
- upserts events by `externalId = ics:<UID>` and keeps locally completed state;
- exports Chalk’s events as `GET /api/calendar/export.ics`.

## Usage limits

`src/usage.rs` is the only place that decides how much a person may use and the only place that
counts it. Limits come from `data/limits.json` (every default written on first start, reloaded
when edited, `0` = off); counters persist in `data/usage.json`; the owner (`entitlements::is_owner`)
is counted but never limited. **Limits are per plan:** the top-level sections are Chalk's own (Free)
limits and `tiers.pro` is an overlay for Chalk Pro people (a value replaces the base, `null`
inherits it); an invite can add per-person overrides on top. `UsageStore::limits_for(user)` is the
resolved answer and `check`/`consume`/`snapshot` use it; the tier comes through a `PlanSource`
(the entitlement store) injected at start-up, so `usage.rs` never reads accounts or HTTP state.
Model use is metered inside `ModelClient` by a `Meter` that counts under one metric (clients made by
`AppState::model_for_operation`, or `model_for_user` for chat), so chat, heartbeats, Today/Feed, the
browser sub-agent and Chalk Build are all counted by construction, and Build Pro traffic is counted
apart from chat. The server enforces everything, so the web, iPhone and Mac clients share one
quota; `GET /api/usage` feeds all three Settings screens. See `docs/CHALK_PRO.md` for the metric
table and `docs/CHALK_BUILD.md` for Build.

## Chalk Pro, entitlements and model routing

Chalk is open to anyone who can sign in; **Chalk Pro is invite-only**. `src/entitlements.rs` is the
only place that decides a person's tier: an *active, unexpired invite* for their username in
`data/entitlements.json` (or being the owner, who is implicitly Pro). There are no roles on accounts
and no self-service upgrade. The owner manages invites through an owner-only admin API (invite,
suspend, reinstate, revoke, update, usage, audit log); every change is audited and effective on the
person's next request. Handlers guard Pro-only features with `entitlements::require_feature` (`401`
signed out, `403 pro_required` / `pro_suspended`), never with their own tier checks, and long-running
work polls `EntitlementStore::is_active_pro`. `GET /api/plan` (and `plan` in `/api/me`,
`/api/bootstrap` and `/api/usage`) is what clients display; they decide nothing.

`src/routing.rs` maps *operation* (chat, memory, heartbeat, today, browser, build, buildPro, safety) times
*tier* to optional overrides of the server's model (`model`, `maxTokens`, `think`, `tokenWeight`,
`provider`) from `data/routing.json`, hot-reloaded. `AppState::model_for_operation(user, op,
selected)` applies the route for the person's tier and attaches the meter for the operation;
`model_for_user` is the chat route. Providers and models are configuration, not code, and API keys
stay in the environment. `/api/models/provider`, `/api/models/select` and `/api/models/install` are
owner-only, so a client cannot choose its way around routing. See `docs/CHALK_PRO.md`.

## Chalk Canvas and Chalk Build

Chalk Canvas is how Chalk shows interactive things: `src/chalk_canvas/cards.rs` (the `<ui card>`
block in replies) and `src/chalk_canvas/doc.rs` (the full document format, protocol 1, validated
and resolved on the server into a tree of concrete values that clients draw with native
components). Chalk Build (`src/build/`) uses Canvas as the front end of small apps whose logic is
Rust compiled to WebAssembly and run by Wasmtime in an isolated process (`crates/chalk-sandbox/`).
Logic and interface are separate, versioned files joined by a view model. Nothing is built without
a person tapping Build. Everything privileged goes through `src/build/broker.rs`. Details,
security model and limitations: `docs/CHALK_BUILD.md`.

## Dormant school modules

`study.rs`, `resources.rs`, `instructure.rs` (the Canvas LMS client), `instructure_tools.rs`, `scheduler.rs`, `tools.rs` and
`worker.rs` still compile but are not offered to the model, not linked from the UI, and the old
worker is not spawned. See `README.md` for the full list.

## Clients

- `src/index.html`, `src/app.js`, `src/canvas.js`, `src/apps.js`, `src/pro.js`, `src/style.css`, `src/apps.css`: the responsive web client, compiled into the
  server binary (or read from disk with `CHALK_DEV_STATIC`). It is the visual source of truth.
- `ios/`: a native SwiftUI iPhone client with Today, Chat, Feed and Settings. Vortice sign-in uses
  `ASWebAuthenticationSession` and the `chalk://` callback; the session lives in the Keychain.
- `mac/`: a native SwiftUI/AppKit Mac client with Today, Chat, Feed, Bits, Build and Settings and no WebKit. It uses the
  `chalkmac://` callback, an owner-only session file in Application Support and AppKit windows; Liquid Glass is used on
  macOS 26+ with a visual-effect fallback on older systems.
- Clients never execute model-generated code. Chalk Canvas cards are the declarative row DSL in
  `docs/API_SURFACE.md`, parsed on the server; Chalk Build screens are resolved Canvas trees of
  concrete values drawn by trusted native components (`ChalkBuild.swift` on iPhone and Mac).

## Data

- accounts: `data/chalk.json`
- Chalk Pro invites and the admin audit log: `data/entitlements.json` (`CHALK_ENTITLEMENTS`)
- limits (with the Pro overlay): `data/limits.json` (`CHALK_LIMITS`); model routing: `data/routing.json` (`CHALK_ROUTING`)
- person: `data/learners/<username>.json`
- memory: `data/learners/memstore/<username>/` (segments, `index.json`, `migration.json`,
  `tombstones.json`); the legacy `data/learners/memory/<username>[.<scope>].md` files are kept as
  the untouched migration backup
- uploads: `data/learners/files/<username>/`
- browser profiles: `data/browsers/<username>/` (mode `0700`)
- atomic writes, mode `0600`
- full JSON export from Settings
