# Chalk client API surface (2026-12)

All endpoints are JSON and require the Chalk session (browser cookie or
`Authorization: Bearer <session>`). The permanent public origin is
`https://chalk.vortice.app`.

## Shell and identity

- `GET /api/me` → `{ logged_in, user, sign_in }`
- `GET /api/bootstrap` → `{ user, profile, settings, life, memory, model, publicUrl, chatThreads, today, feed, ... }`
- `GET /api/status`, `GET /api/models`, `POST /api/models/select`,
  `POST /api/models/provider`, `POST /api/models/install`
- `PATCH /api/settings` fields:
  `{ proactiveEnabled, quietStart, quietEnd, aiCalendarWrite, tutorStyle,
     interests: string[], todayEnabled, feedEnabled, adaptiveUi (Chalk Canvas cards), todayNotify,
     heartbeatEnabled, heartbeatMinutes, calendarFeedUrl }`

## Threads

- `GET /api/threads` →
  `{ threads: [{ id, title, purpose, emoji, color, main, archived,
                 createdAt, updatedAt, messageCount, preview, kind, project }] }`
  Main thread id is always `general`. Chalk Pro accounts also get a `build` thread
  (`kind: "build"`, listed right after the main thread, never for other accounts); `project`
  is the Build project picked in it. It can't be archived or renamed.
- `POST /api/threads` `{ title, purpose, emoji, color }` → `{ thread }`
- `PATCH /api/threads/{id}` same body (empty title leaves it unchanged) → `{ thread }`.
  For `build` the only field is `{ project }` (a Build project id, or `""` for none).
- `DELETE /api/threads/{id}` archives it (204)
- `POST /api/thread/context` `{ thread, title }` starts a fresh model context and
  appends a visible divider. No memory is written.
- `GET /api/thread?thread=general&limit=120&before=…` →
  `{ thread, messages, summary, total, start, hasMore, activeTurn, memory: {chars, scope} }`
- `POST /api/chat` `{ message, thread, images: [{mime,data,name}], turnId, voice? }`
  → `{ turnId, startedAt }`. `voice: true` marks a turn spoken on a call: Chalk answers in short,
  plain spoken sentences (no Markdown, lists or links) that a text-to-speech voice can read as is.
  Everything else about the turn is the same, and it is stored in the normal thread.
- `GET /api/chat/turn/{id}?offset=0` → NDJSON events (see below)
- `POST /api/chat/stop` `{ turn }`
- `POST /api/call/end` `{ thread, seconds }` → `{ ok }` leaves a "Call · 4:12" divider in the
  thread when a Call Chalk session ends. Calls are not gated by a plan.
- Mac computer control (see [COMPUTER_CONTROL.md](COMPUTER_CONTROL.md)): the chat tool
  `use_computer` runs an AppleScript on the signed-in Chalk for Mac app after the separate
  safety reviewer allows it. The Mac app bridge is `GET /api/computer/poll` →
  `{ commands: [{ id, script }], serverNow }` and `POST /api/computer/result`
  `{ id, ok, stdout, stderr }` → `{ ok, delivered }`. Both need the person's session; each
  person has their own queue and commands are delivered at most once.
- `GET /api/activity?thread=…` → `{ activeTurn, lastMessage, thread, serverNow }`
- `GET /api/memory-file?thread=…` → `{ content, path, thread, facts, chars }`
- `POST /api/memory-file` `{ content, thread, base? }` → `{ ok, thread, facts, chars, added, removed, updated }`
  (the content is a Markdown view of the memory store; `base` is the text the editor started from,
  so lines Chalk added meanwhile are kept)
- `GET /api/memory/index?thread=`, `GET /api/memory/entries?thread=&category=&q=&include=archived&limit=`,
  `POST /api/memory/search`, `PATCH|DELETE /api/memory/entries/{id}`, `POST /api/memory/promote`,
  `POST /api/memory/clear {scope}`, `GET /api/memory/migration`, `POST /api/memory/migrate`
  — the structured memory API; see [MEMORY.md](MEMORY.md).

A stored message has:
`{ id, role: "user"|"assistant"|"divider", content, at, images?, proactive?,
   actions?: [...], segments?: [...], thinking? }`.
`segments` is ordered `{type:"text", text}`,
`{type:"panel", panel:{type:"card", title, accent, kind, rows:[...]}}` and
`{type:"today", text, date, title, cards}`. A `today` segment is the card Chalk posts in the
main chat when it has made the day's custom Today view (`text` is the summary, `cards` how many
widgets): render it as a prominent card, and open the full view from `GET /api/today` as a popup
when it is tapped. Today is no longer a screen of its own; chat is the home screen.
If `segments` is absent, render `content` as Markdown. `role:"divider"` is a
topic divider, not a chat message.

### Chat stream events

```
{"type":"start","model":"…","note":null}
{"type":"notice","text":"…"}
{"type":"thinking","text":"…"}                  // do not render
{"type":"tool","id":"…","name":"…","label":"…","state":"running|done|error","detail":"…"}
{"type":"panel","panel":{...}}                  // append a small UI card
{"type":"artifact","kind":"event|memory|…","id":"…","title":"…","subtitle":"…","date":"YYYY-MM-DD"}
{"type":"sources","items":[{"title":"…","url":"https://…"}]}
{"type":"ask","question":"…","options":["…"]}
{"type":"divider","title":"New topic · …"}
{"type":"content","text":"…"}                   // streamed final reply text
{"type":"ui","event":{...}}                     // refresh hints
{"type":"error","error":"…"}
{"type":"done","steps":1,"failed":0}
```

### Chalk Canvas cards: the row DSL (rendered by every client)

A panel is `{ type:"card", title, accent:"mint|coral|lilac|sun", kind, rows:[…] }`.
Row kinds:

- `check`: `{ text, done }`
- `bullet`: `{ text }`
- `agenda`: `{ value (time), text (title), detail }`
- `stat`: `{ text (label), value }`
- `progress`: `{ text (label), value, progress (0..1) }`
- `link`: `{ text (label), url }` — http(s) only
- `note`: `{ text }`
- `heading`: `{ text }`
- `action`: `{ text (button label), action (prompt to send) }`
- `divider`: `{}`

The model writes these as `<ui card="Title">…</ui>` blocks with a tiny line DSL;
the server parses them. Clients never execute generated code.

## Usage limits

- `GET /api/usage` → `{ unlimited, tier: "free"|"pro", label, meters: [{ id, label, window:
  "day"|"month", used, limit|null, resetsAt }], plan, serverNow }`. The meters and limits are those
  of the signed-in person's own plan, and only meters their plan can use are listed (Build Pro
  meters appear only with Chalk Pro). `plan` is the object from `GET /api/plan`. The same numbers
  back Settings → Usage in every client.
- Any endpoint that does counted work answers a reached limit with **HTTP 429**
  `{ error, code: "usage_limit", metric, window, limit, used, resetsAt }`. Inside a chat stream the
  same sentence arrives as the `error` event, which also carries `code`, `metric`, `window`, `limit`,
  `used` and `resetsAt`.
- Counted work that the person's plan does not include (the Build Pro quotas without Chalk Pro) is
  **HTTP 403** `{ error, code: "pro_required", metric, feature, inviteOnly: true }`, not a 429.

## Chalk Pro (plan, entitlements, admin)

Chalk Pro is invite-only. Only the server decides a plan; clients display it.

- `GET /api/plan` → `{ tier: "free"|"pro", label: "Chalk"|"Chalk Pro", status: null|"active"|
  "suspended"|"revoked", expired, invited, inviteOnly: true, isOwner, features: ["buildPro",
  "advancedModels", "higherLimits"], expiresAt|null, limits: { unlimited, daily, monthly, caps },
  message }`. `limits` is the person's resolved limits (Pro-only quotas are omitted for Free).
  The same object is `plan` in `GET /api/me`, `GET /api/bootstrap` and `GET /api/usage`; `/api/me`
  and `/api/bootstrap` also carry `isOwner`.
- A handler guarded by a plan feature answers **401** when signed out, **403** `{ error, code:
  "pro_required", feature, inviteOnly: true, plan }` when the plan lacks it (never invited,
  revoked or expired), and **403** `{ code: "pro_suspended", ... }` when the person's access is
  suspended. Nothing in the request other than the session can change that answer.
- **Owner-only admin API.** Signed out is 401; any other account is **403** `{ error, code:
  "owner_only" }` before the path or body is looked at, so it reveals nothing about which usernames
  exist. Usernames follow the account rules (3 to 20 letters, digits, underscores, starting with a
  letter) and are case-insensitive.
  - `GET /api/admin/pro` → `{ invites: [Invite + { signedUp, displayName?, usage }], count,
    serverNow }`; `usage` is the person's live `GET /api/usage` snapshot.
  - `POST /api/admin/pro/invite` `{ username, note?, expiresAt?, overrides? }` → 201 `{ ok, created:
    true, invite }` (200 `created: false` when inviting again after a revoke or an expiry); 409 if
    already active or suspended; 400 for the owner, a past expiry or invalid overrides. The account
    does not need to exist yet.
  - `POST /api/admin/pro/{username}/suspend | reinstate | revoke` `{ note? }` → `{ ok, invite }`;
    404 unknown invite; 409 from the wrong state (reinstate only a suspended invite; a revoked one
    needs a new invite).
  - `PATCH /api/admin/pro/{username}` `{ note?, expiresAt?: number|null, overrides?: object|null }`
    changes an invite that is not revoked (`null` clears).
  - `GET /api/admin/pro/{username}/usage` → `{ username, signedUp, invite, plan, usage }`.
  - `GET /api/admin/pro/audit?username=&limit=` → `{ audit: [{ seq, at, by, action, username,
    detail }], count }`, newest first. Actions: `invite`, `reinvite`, `suspend`, `reinstate`,
    `revoke`, `update`.
  - `Invite` = `{ username, tier, status, invitedBy, invitedAt, note, expiresAt|null,
    suspendedAt|null, revokedAt|null, overrides|null, history: [event], effective:
    "active"|"suspended"|"revoked"|"expired", currentTier }`.
- `POST /api/models/provider`, `POST /api/models/select` and `POST /api/models/install` change the
  server-wide engine and model and answer **403** `owner_only` to everyone but the owner.

## Build Pro (Chalk Pro only; full contract in `docs/BUILD_PRO.md`)

Every `/api/buildpro/*` route needs the signed-in person; ids of another account do not exist. All of
them except `GET /api/buildpro` and `GET /api/buildpro/plan` answer **403** `pro_required` /
`pro_suspended` (same bodies as above) without an active Chalk Pro, and **429** `usage_limit`
`{ metric, limit, used, resetsAt }` when a Build Pro meter is used up. JSON is camelCase.

- `GET /api/buildpro` (overview: `entitled`, `agent`, `devices`, `projects`, latest `tasks`,
  `capabilities`, Build Pro `usage` meters) · `GET /api/buildpro/plan`.
- Devices: `POST /api/buildpro/devices/pair` → `{ code, expiresAt, command }` · `GET …/devices` ·
  `PATCH|DELETE …/devices/{id}` (DELETE revokes at once and interrupts its tasks) ·
  `POST …/devices/{id}/discover` (202 `{ ok }`) · `GET …/devices/{id}/candidates` → `{ candidates, at }` ·
  `POST …/devices/{id}/connect` `{ candidateId }` (202).
- Projects: `GET …/projects` · `GET …/projects/{id}` → `{ project, tasks, memory }` ·
  `POST …/projects/{id}/refresh|disconnect|relocate|grants` (202 `{ ok }`; grants tighten only;
  disconnect is refused with 409 `project_busy` while a task works on it).
- Tasks: `POST …/tasks` → 202 `{ task }` (409 `agent_offline` | `project_unavailable`,
  404, 429, 503 `model_unavailable`; tasks in the same project run in separate worktrees and do not
  block each other) · `GET …/tasks?projectId=&limit=&before=` · `GET …/tasks/{id}` (includes the
  coding agent's plain-language `plan` and per-step status) ·
  `GET …/tasks/{id}/events?offset=` (NDJSON, replay then `{"type":"resume"}` then live until final) ·
  `POST …/tasks/{id}/cancel` · `POST …/tasks/{id}/approvals/{approvalId}`
  `{ decision, answer? }` (400 `cannot_always_allow` for destructive, push, deploy and question
  approvals; a question approval needs an `answer` object or 400 `missing_answer`).
- **Desktop Agent routes** (`/api/agent/*`, authenticated by the **device token** from pairing, never
  by a session): `POST /api/agent/claim` (the only unauthenticated one: pairing code → device token;
  rate limited) · `POST /api/agent/hello` · `GET /api/agent/commands?after=&wait=` (long poll and
  heartbeat) · `POST /api/agent/events` (≤ 200 events, idempotent) ·
  `POST /api/agent/llm/v1/chat/completions` and `GET /api/agent/llm/v1/models` (the metered model
  proxy, authenticated by a **task token**). They answer 426 `protocol_mismatch` when the agent speaks
  another protocol version, 401 `invalid_token` / `device_revoked`, and 403 when the owner no longer
  has Chalk Pro. Not for clients.
- Chat: Pro people's Chalk gets the tools `buildpro_projects`, `buildpro_project_context`,
  `buildpro_start_task`, `buildpro_task_status`, `buildpro_cancel_task`; a started task is a chat
  artifact `{ type: "artifact", kind: "buildpro_task", id, title, subtitle }`.

## Chalk Build and Chalk Canvas

All routes need the signed-in person; ids of another account do not exist.

- `GET /api/apps` → `{ build: {available, canRun, mode, reason}, apps: [App], proposals: [Proposal]
  (pending), jobs: [Job], capabilities: [{id,label}], canvasVersion }`
- `POST /api/apps` `{ description, name? }` → 202 `{ appId, job }` (a person's own
  request; counts as approval)
- `GET /api/apps/{id}` · `DELETE /api/apps/{id}` · `GET /api/apps/{id}/source`
- `POST /api/apps/{id}/change` `{ instruction, scope: "ui"|"both" }` → 202
- `POST /api/apps/{id}/permissions` `{ permissions }`: the ones to allow; every other permission
  the app asks for is turned off (the app keeps running without it). An app JSON carries
  `needsReview` and `permissionReview: [{id, label, reason, state: pending|granted|denied}]`;
  while `needsReview` the app does not run
- `GET /api/apps/{id}/canvas` → `{ ok, app, canvas }` (409 with `needsReview: true` while the
  app waits for its permission review)
- `POST /api/apps/{id}/event` `{ action, payload?, inputs? }` →
  `{ ok:true, canvas, toast?, fuelUsed }` or `{ ok:false, error, crashed }`
- `POST /api/apps/proposals/{id}/approve` → 202 ·
  `POST /api/apps/proposals/{id}/dismiss`
- `GET /api/apps/jobs/{id}` → `{ stage, message, attempt, attempts, done, ok, error, log }`

`App`: `{ id, name, description, icon, accent, status: "building"|"ready"|"failed", lastError,
permissions: [{id,label}], packages, schedules, logicVersion, uiVersion, storageBytes, … }`.
`Proposal`: `{ id, kind: "new"|"update"|"ui", appId, name, description, why, permissions, status,
requestedBy }`.

A chat reply that suggests an app carries an action
`{ type:"artifact", kind:"app_proposal", id, title, subtitle, proposal: Proposal }` in
`actions`. Clients show a card with **Build it** / **Not now**; nothing is built otherwise.

## Chalk Tools (tools Chalk made for itself)

Full contract in `docs/CHALK_TOOLS.md`. All routes need the signed-in person; ids of another
account do not exist.

- `GET /api/tools` → `{ available, canBuild, status, tools: [ToolView], connections: [ConnectionView],
  builtins: [{id,label,description}], limits: { tools, toolsUsed } }`
- `GET /api/tools/{id}` → ToolView + `versions: [VersionView]`, `latestRuns: [RunView]`
- `PATCH /api/tools/{id}` `{ enabled }` · `DELETE /api/tools/{id}`
- `POST /api/tools/{id}/permissions` `{ capabilities: [id], network: [{host,write}], connections: [id] }`:
  exactly what to ALLOW; everything else the tool asks for stays off. When every requested item
  is decided, a waiting version goes live
- `POST /api/tools/{id}/versions/{n}/activate` → roll back to, or approve, a version (409 while
  its permissions are still undecided)
- `GET /api/tools/{id}/versions/{n}` → VersionView + `source`, `behavior`, `inputSchema`,
  `outputSchema`, `packages`, `examples`
- `GET /api/tools/{id}/runs?limit=&before=` → `{ runs: [RunView] }`
- `POST /api/tools/{id}/run` `{ args }` → `{ ok, crashed, error, result, summary, version, millis, hostCalls }`
  (trigger `user`; 400 with `error` when the tool cannot run at all)
- `GET /api/tools/connections` · `POST /api/tools/connections`
  `{ id?, label, hosts: […], auth: { type: bearer|header|basic|query, name? }, secret }` ·
  `DELETE /api/tools/connections/{id}` — views never carry the secret

`ToolView`: `{ id, name, description, category: "generated", icon, tags, scope, threadId, enabled,
status: "active"|"needs_approval"|"update_pending"|"disabled"|"broken", statusLabel, activeVersion,
pendingVersion, versionCount, createdAt, updatedAt, lastUsedAt, runCount, failureCount, lastError,
storageBytes, origin, inputSchema, outputSchema, inputFields, outputFields,
permissions: { requested: { capabilities: [{id,label,reason}], network: [{host,write,reason}],
connections: [{id,label,reason,exists}] }, granted, denied, needsReview } }`.

A chat action `{ type:"artifact", kind:"tool", id, title, subtitle, tool: ToolView }` is shown as
a card; tapping it opens Tools on that tool. When `tool.permissions.needsReview` is true the card
says “Review permissions”.

### Chalk Canvas resolved tree (protocol 1)

`{ canvas: 1, title, root: Node }`. `Node` is `{ type, …props, children? }` with all data already
bound. Types: `column{gap,align,children}`, `row{gap,wrap,align,justify,children}`,
`grid{min,gap,children}`, `card{title,subtitle,accent,children}`, `section{title,children}`,
`tabs{tabs:[{label,children}]}`, `divider`, `spacer{size}`, `text{text,style,tone,align}`,
`stat{label,value,hint,tone}`, `progress{label,value,caption}`, `badge{text,tone}`,
`link{text,url}`, `list{items:[{title,subtitle,trailing,icon,tone,event?}],empty}`,
`table{columns:[{label,align}],rows:[[string]],empty}`, `chart{kind,title,format,labels,series}`,
`input{name,label,kind,placeholder,value,multiline,live,event?}`,
`select{name,label,options,value,event?}`, `toggle{name,label,value,event?}`,
`slider{name,label,min,max,step,value,event?}`, `button{label,style,confirm?,event}`,
`form{children,submit:{label,event}}`. An `event` is `{ action, payload }`. Unknown types must draw
nothing. A button sends every named input on the screen; a form sends its own; `live` inputs send
on change. Values the person typed should survive a redraw unless the app changed them.

## Today

- `GET /api/today` →
  `{ greeting, name, dateLabel, date, ready, view: TodayView,
     agenda: [{id,title,date,startTime,endTime,kind,location,notes,completed,recurrence,reminderMinutes,subtasks}],
     pendingProposals, memoryFacts, live: TodayLive, feedEnabled, serverNow }`
- `POST /api/today/refresh` → `{ ok, status:"generating" }`
- `POST /api/today/one {kind:"task|event|goal", id}` pins the one thing; `DELETE /api/today/one` unpins.
- Focus blocks: `GET /api/focus`, `POST /api/focus {title?,source?,sourceId?,minutes?,steps?}` (409 `focus_active`
  if one runs), `PATCH /api/focus/{id} {addMinutes?,plannedMinutes?,note?,addStep?,toggleStep?}`,
  `POST /api/focus/{id}/(pause|resume|complete|cancel)` (`complete` takes `{completeTask?}`).

`live` is derived from real data on every request, with no model call:
`{ serverNow, next:{id,title,startsAt,endsAt,inProgress,prep[]}, suggestion:{kind,text,actionLabel,action},
   one:{source,id,title,why,pinned,progress,progressLabel,focusedMinutes}, tasks[], cues[{memoryId,text,why,learned}],
   briefingAt, calendarSyncedAt, refreshedAt, focus:{active,todayMinutes,blocksToday} }`.
The agenda, focus, tasks and memory widgets in `view.widgets` are rewritten from it; widget rows carry
`id`, `ref` (event|task|memory|focus) and `learned`. Accents: mint = time, coral = the one thing,
lilac = memory, sun = open loops.

`TodayView`:
`{ date, generatedAt, readyAt, notifiedAt, status:"generating|preparing|ready|failed",
   summary, widgets:[TodayWidget] }`

`TodayWidget`:
`{ id, kind:"agenda|focus|tasks|note|stat|links|idea|routine",
   title, subtitle, accent, size:"wide|tall|small|",
   rows:[same row shape as panels] }`

Chalk generates the view during quiet hours for the upcoming day, keeping it in an
internal `todayNext` slot until local midnight so the current day is never replaced
early. After quiet hours end it sends one phone notification when the view is ready.

## Feed

Current events picked for the person: fresh headlines for their interests, one model call to
choose and caption about a dozen, and a Chalk-written rundown per story that is generated the
first time it is opened and cached. Thumbs teach `FeedTaste`.

- `GET /api/feed` → `{ feed: FeedState, enabled, interests, learnedTopics, serverNow }`
- `POST /api/feed/refresh` → `{ ok, status:"refreshing" }`, or `{ ok, status:"ready", message }`
  when the feed is already fresh (the call is rate-limited)
- `POST /api/feed/items/{id}/vote` `{ vote:"up"|"down"|"none" }` → `{ ok, item }`
- `GET /api/feed/items/{id}/story` → `{ item, story }`, `404` when the item is gone

`FeedState`:
`{ date, generatedAt, status:"ready|refreshing|failed", topics:[string], note,
   items:[FeedItem], version }`

`FeedItem`:
`{ id, title, summary, url, source, topic, kind:"story", accent, why, action, createdAt,
   publishedAt, image, vote:"up|down|" }`
Tapping a story opens the in-app reader; `url` is only the link to the original article at the
bottom of it.

`story`:
`{ tldr, sections:[{ title, paragraphs:[string], bullets:[string] }], limited, sources:[string],
   readMinutes, generatedAt }`. `limited` is true when only the headline and snippet were
available, so the rundown is short.

## Native sign-in (no pairing code)

1. Open `GET /auth/vortice?app=ios` (or `app=mac`) in an
   `ASWebAuthenticationSession` / system browser sheet with callback scheme
   `chalk` (iOS) or `chalkmac` (macOS).
2. After Vortice, the server redirects to `chalk://auth?code=…` (or
   `chalkmac://auth?code=…`).
3. `POST /api/auth/app/claim` `{ code, deviceName }` →
   `{ ok, session, username, displayName, expiresAt }`.
4. Store `session` (Keychain on iOS; an owner-only file in Application Support on macOS, so rebuilds
   never prompt) and send
   `Authorization: Bearer <session>` on every request.

The web app keeps using the normal HttpOnly session cookie.

## Push

`POST /api/push/register` `{ token, environment, bundleId, deviceName }`.
Today-ready and proactive notes use APNs. `GET /api/push/status` →
`{ configured, count }`.

## UI rules

- Remove the old individual calendar view and browser view from every client.
  Calendar data appears through Today and chat artifacts; browser work stays a
  background tool whose result arrives in chat.
- Memory and the model selector live inside Settings, not in their own tabs or
  dialogs.
- The web app is the visual source of truth. iOS follows the same dark palette,
  type scale and card rhythm; use Liquid Glass where the SDK supports it with a
  material fallback.
