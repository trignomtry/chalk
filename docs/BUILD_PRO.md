# Chalk Build Pro

Build Pro is a full coding agent that is a native part of Chalk. Chalk Cloud decides *what* to do and
keeps the history; **your own computer does the work**, through the **Chalk Desktop Agent**. It is part
of **Chalk Pro**, which is invite-only (see `docs/CHALK_PRO.md`).

This file is the design contract between the four pieces. The wire protocol between the cloud and the
agent is the Rust crate `crates/chalk-protocol` (the source of truth for those types).

```
 phone / web / Mac client ──HTTPS──▶ Chalk Cloud (src/buildpro/) ◀──outbound HTTPS── Chalk Desktop Agent
   start a task, watch, approve        auth · entitlements · usage         (crates/chalk-agent)
                                        projects metadata · task history     registry · policy · worktrees
                                        task queue · event log               native Rust engine (in-process)
                                        model proxy (keys stay here)         runs git, tests, edits locally
```

## Where a task works

A task works **directly in the project folder**, like a colleague at the same desk. Its changes are
there as soon as they are made, and they stay there however the task ends: finished, cancelled, out of
time or interrupted. Nothing has to be "applied", and no test decides whether the person gets the work.

The one exception is a second editing task that would get in the way of one that is still running in the
same git repository. It gets a linked git worktree under `./.chalk-worktrees/<taskId>`, with the
uncommitted work mirrored into it. When it finishes, its changes are merged into the project, one task
at a time: `git apply`, then a three-way merge with the person's index backed up and restored around it,
then a short coding-agent pass that reconciles conflicting files (read and edit only). The worktree is
removed only after its changes are safely in the project; a task that ended early or could not be merged
keeps it, and the task says where it is. `.chalk-worktrees/` is added to the repository's local exclude
file, never to a tracked `.gitignore`.

Uncommitted changes in the project are never reset, stashed or overwritten.

The person can edit, commit or switch branch while a task runs. The task is **not** paused: the
assistant is told what moved and goes on, and the result lists changes the task did not make as somebody
else's.

## Responsibilities

| Piece | Owns | Never does |
|---|---|---|
| **Chalk Cloud** `src/buildpro/` | sign-in, Pro entitlement checks, usage metering, device pairing and tokens, project *metadata* mirror, task queue/orchestration, task + event history, the model proxy, push notifications, memory coordination | execute code, touch the user's files, hold provider keys in the agent's reach |
| **Desktop Agent** `crates/chalk-agent` | local workspace authorization, project registry, path/command policy, worktrees and merging, change monitoring, running the engine, recording what checks showed, diffs | listen on a port, accept commands except from Chalk Cloud over its own outbound connection, widen its own permissions remotely |
| **Engine adapter** `chalk-agent::engine` | start/stream/cancel one coding run behind a trait; the native Rust implementation (`engine::native`) | decide policy (the agent does) |
| **Project registry** `chalk-agent::registry` | cached project identity and knowledge (path, git identity, language, commands, summaries, freshness) | act as the source of truth: the filesystem and Git always win |
| **Memory** `src/memstore/` | durable summaries/decisions per project (`project` category) | store source code |
| **Clients** | start, watch, approve, review | execute anything |

## Security model (summary)

* The agent connects out only. Pairing: a signed-in Pro user creates a one-time code (10 min) and the
  computer exchanges it for a device token; the server stores only its hash. On a Mac, **Chalk for
  Mac does this for you**: *Build → Set up this Mac* creates the code, pairs, authorises the folder
  you pick and starts the agent at login, with no Terminal. Other computers can still run
  `chalk-agent pair <code>`. Revoking a device in any client invalidates the token at once.
* The cloud can only **narrow** the agent's permissions. Authorising folders, connecting an arbitrary
  path, and widening a grant happen locally (CLI) on the computer.
* Remote clients can connect only repositories *discovered inside folders the person authorised*.
* Ordinary work inside the project (reads, searches that cannot see a sensitive file, edits,
  builds, tests and everyday shell commands) runs quietly in the native engine without a permission
  round-trip or prompt. A search leaves sensitive files out and tells the model which ones.
* Anything the fast local checks flag — sensitive files (`.env`, keys, credentials), writes outside
  the project, destructive commands (reset --hard, clean, rm -rf outside build dirs, force push,
  branch switches…), pushes, deploys, network access, installs, remote code, privilege escalation
  and unclear commands — is first looked at by a separate **safety reviewer agent** (a small model
  call with the person's request and the exact action). The reviewer allows expected, safe work
  quietly; when it thinks the action could be dangerous it escalates an approval to the person, and
  it can refuse clearly malicious requests outright. If the reviewer is unavailable or its answer
  is unclear, the action falls back to asking the person. Sensitive-file approvals are never
  remembered and their content stays redacted from logs, events and diffs (listed as "changed
  (content hidden)"). The only hard refusals are the project's own grants set to `deny` (and a
  reviewer's clear refusal).
* Shell commands run in the person's own login environment (their real `HOME`, `PATH` and tool settings),
  because builds, git and package managers don't work without it. Variables whose names look like
  secrets (tokens, keys, passwords) are removed first, and every command still goes through the checks
  above.
* Push/deploy/destructive approvals and questions can never be pre-approved forever: the person is
  asked each time the safety reviewer escalates one. A question approval carries `form.fields`; its
  answer is sent back as `answer` (an object keyed by field) and relayed to the coding engine.
* The engine runs inside the agent process and keeps its files inside the agent's dev directory. The model
  is reached only through the cloud's metered proxy.
* The working tree is never reset, stashed or cleaned by Chalk.

## Task lifecycle

`queued → preflight → running ⇄ waiting_approval → (applying) → (final)`; a final task can be reopened into a new turn by a chat message (`queued` again, same history). Final states: `succeeded` (finished, and
the assistant's last build or test run after its last edit passed), `completed_unverified` (finished,
shown as "Done": no check ran, or the last one failed; the outcome says which), `failed` (the engine
could not go on, or a limit was reached), `cancelled`, `interrupted` (agent or connection lost),
`rejected` (refused before starting). `applying` only occurs for a task with its own worktree. `paused`
is no longer used by current agents.

**Checks are the assistant's job**, as in OpenCode: it runs what fits the change, reads the output and
fixes what it broke. Chalk runs no build or test of its own and never sends a finished answer back for
another round. It watches the commands the assistant runs, recognises builds and tests (and the project's
own known commands), and records the last result of each; a result from before the last edit doesn't
count. The cloud never reports success because the agent process stopped; it reports what was seen.

If the agent is offline, a task is **not** started: the client gets `409 agent_offline` with a plain
explanation ("I can still talk about the project from what I last knew, but I can't read, change or test
the repository until the Chalk Desktop Agent is running on <computer>"), unless `queueIfOffline` is set, in
which case the task waits up to 30 minutes.

## Client API (`/api/buildpro/*`)

All routes need a signed-in person; ids of another account do not exist. Everything except
`GET /api/buildpro` and `GET /api/buildpro/plan` requires an **active Chalk Pro entitlement** and answers
`403 {error, code:"pro_required"|"pro_suspended"}` otherwise. Usage limits answer `429 {code:"usage_limit",…}`.
JSON is camelCase.

### Overview
`GET /api/buildpro` →
```
{ entitled: bool, inviteOnly: true, message: string,           // message explains Pro in plain words
  plan: {tier,label,status,…},                                  // same object as /api/plan
  agent: { state: "none"|"offline"|"online", deviceId?, deviceName?, lastSeenAt?, explanation },
  devices: [Device], projects: [ProjectView], tasks: [TaskSummary],   // latest 25, newest first
  capabilities: [{id,label,description}],                       // from chalk-protocol Capability::describe
  usage: [meter],                                               // Build Pro meters only (same shape as /api/usage)
  serverNow }
```
Non-entitled people get `entitled:false`, empty lists and an invite-only message (HTTP 200) so a client can
explain the feature honestly.

`Device` = `{ id, name, platform, agentVersion, online, lastSeenAt, createdAt, engines:[EngineInfo],
authorizedRoots:[string], revokedAt? }`.
`ProjectView` = chalk-protocol `ProjectReport` + `{ deviceId, deviceName, online, usable, lastSeenAt,
activeTaskId? }` (`usable` = device online and freshness not `unavailable`).

### Devices
* `POST /api/buildpro/devices/pair` → `{ code, expiresAt, command }` (`command` is the shell line to run).
* `GET /api/buildpro/devices` → `{ devices: [Device] }`
* `PATCH /api/buildpro/devices/{id}` `{ name }` · `DELETE /api/buildpro/devices/{id}` (revoke; running tasks of
  the device become `interrupted`).
* `POST /api/buildpro/devices/{id}/discover` → 202 (agent scans only its authorised roots) ·
  `GET /api/buildpro/devices/{id}/candidates` → `{ candidates: [DiscoveredProject], at }` ·
  `POST /api/buildpro/devices/{id}/connect` `{ candidateId }` → 202.

### Projects
* `GET /api/buildpro/projects` → `{ projects:[ProjectView] }` · `GET /api/buildpro/projects/{id}` → `{ project, tasks:[TaskSummary], memory:[…] }`
* `POST /api/buildpro/projects/{id}/refresh` → 202 · `POST …/disconnect` → 202
* `POST /api/buildpro/projects/{id}/relocate` `{ candidateId }` → 202
* `POST /api/buildpro/projects/{id}/grants` `{ capability, mode: "ask"|"deny" }` (tighten only; the agent decides
  anything wider locally)

### Tasks
* `POST /api/buildpro/tasks` `{ projectId, instruction, kind?: "edit"|"inspect", intentPaths?: [string],
  parentTaskId?, queueIfOffline?: bool }` → `202 { task: Task }`. Errors: `409 agent_offline`,
  `409 project_unavailable`, `404`, `429 usage_limit`. Another task in the same project does not block it.
* `GET /api/buildpro/tasks?projectId=&limit=&before=` → `{ tasks:[TaskSummary] }`
* `GET /api/buildpro/tasks/{id}` → `{ task: Task }` (includes `outcome` and, when present, `outcome.diff.patch`).
* `GET /api/buildpro/tasks/{id}/events?offset=0` → NDJSON, one `EventEnvelope` per line (`{seq,at,event}` with
  the chalk-protocol `AgentEvent` shapes; server-made notices use `notice`/`task_state`). Replays from `offset`,
  emits `{"type":"resume"}` once, then follows live until the task is final (the same contract as
  `/api/chat/turn/{id}`). Safe to reconnect with the number of lines already received.
* `POST /api/buildpro/tasks/{id}/messages` `{ message, queueIfOffline?: bool }` → `202 { task }`. While
  the task is live this steers the coding assistant before its next model call (`steer_task` command,
  also shown as a `user_message` event); after the task ended it reopens the same task as a new chat
  turn (`continue_task`), keeping its event history, sequence watermark, coding session and kept
  worktree, with a fresh task token. `409 agent_offline` without `queueIfOffline` (waiting up to 30
  minutes with it for a finished task), `409 task_stopping`, `400 bad_request` for an empty message.
* `POST /api/buildpro/tasks/{id}/cancel` → `{ task }`
* `POST /api/buildpro/tasks/{id}/approvals/{approvalId}` `{ decision: "approve"|"approve_always"|"deny", answer?: object }` → `{ task }`
  (`answer` is required for a `question` approval and is an object keyed by the question's field keys)
* `GET /api/buildpro/plan` → `{ entitled, plan }` (cheap check for clients).

`TaskSummary` = `{ id, projectId, projectName, deviceId, deviceName, kind, instruction (≤200 chars),
state, stateLabel, needsAttention: bool, createdAt, updatedAt, finishedAt?, changedFileCount,
planDone, planTotal, turnCount, summary? }`. `turnCount` counts the first request plus follow-up
messages sent in the same task chat.
`Task` = `TaskSummary` + `{ parentTaskId?, instruction (full), activity?: {label,tool?,at}, plan: [PlanStep],
pendingApprovals: [Approval], changedFiles:[FileChange], outcome?: Outcome, branch?, headBefore?,
headAfter?, commandsRun, elapsedSecs, offlineNote? }`. `PlanStep` is `{title, status}` with status
`pending|in_progress|done|skipped`: the coding agent's own plain-language checklist, updated as it works.
A `question` approval carries `form: { fields: [{ key, label, description?, type, options?, multiple?,
custom?, required?, default? }] }`; answer it with `answer: { <key>: value }`.
`stateLabel` is human text ("Working…", "Waiting for your OK", "Done — verified", "Done",
"Stopped: your computer went offline", …).

### Model proxy (agent only)
`POST /api/agent/llm/v1/chat/completions` (+ `GET …/models`) with the task token: OpenAI-compatible, streaming
passthrough. The server checks the task is live and the owner is still an active Pro user, routes the alias to
the concrete model through the central routing config, meters `buildProModelTokens`, and never returns a provider
key. Provider keys are never present on the computer.

#### Chat, steering and resilient retrying

A task is a chat: the client shows it as a conversation and keeps the composer available at all
times. Messages sent while the task is live are queued as `steer_task` commands and handed to the
engine before its next model call. Messages sent after it ended reopen the same task with
`continue_task`: the agent resumes the saved engine session, reuses a kept worktree when the last
turn did not reach the project, and verifies/report a new outcome while the server continues the
event sequence and keeps the earlier turns in the log. A follow-up that fails before starting ends
the turn as failed with the reason. Retries are visible to the person as `retry` events and are
never hidden: the native engine retries transient model errors (429, 408, 5xx, dropped or silent
connections) up to 20 times with jittered backoff and `Retry-After`, and the runner restarts a failed
engine start or nudges a transiently failed turn. Fatal problems (bad credentials, exhausted allowance, refused requests) still fail at once
with a plain explanation.

## Chat integration
Pro users get a **Build** thread (`id: "build"`, `kind: "build"`) beside the main conversation. Its
assistant is a relay, not a coder: it has only the Build tools below, passes what the person says to the
desktop agent as tasks, reports what the agent did, and never writes code itself. The person picks the
project it works in with `PATCH /api/threads/build {project}`; that choice lives on the thread so every
client shows the same one. When a task finishes, fails or needs approval, the server posts an assistant
message with the task artifact into the Build thread, so the person is told without asking. The thread
stays out of memory capture.

The Build page in each client is one screen (the computer, what needs the person's OK, the projects with
their latest tasks); there are no tabs and no New task screen. Tasks are started by messaging the thread.

Tools: `buildpro_projects`, `buildpro_project_context`, `buildpro_start_task` (uses the thread's picked
project when `project` is omitted), `buildpro_task_status`, `buildpro_cancel_task`. A started task appears in
chat as an artifact `{type:"artifact", kind:"buildpro_task", id, title, subtitle}` that clients open in the
Build task screen. Project
summaries and decisions are written to the `project` memory category (never source code) and retrieved on
demand.

## Desktop agent

`chalk-agent` (crates/chalk-agent) — CLI: `pair <code> [--server URL] [--name N]`, `run`, `status`, `revoke`,
`roots add|list|remove`, `project add|list|move|remove|refresh|discover`, `grants show|set`,
`install-service --enable`. Its dev directory is `~/.chalk/build-pro/` (`CHALK_AGENT_HOME` overrides).
See that crate's docs for the registry, policy, worktrees and engine details.

### One-click setup on a Mac

Chalk for Mac carries everything Build Pro needs, so a person never installs the agent or an engine:

* `app/build-mac.sh` builds `chalk-agent` (both architectures, `lipo`ed) with the native Rust
  coding engine compiled in and places it at `Contents/Helpers/chalk-agent` beside
  `Contents/Helpers/helpers.json`. There is no external engine binary to download, unpack or copy.
  A debug build leaves the helper out unless you pass `--with-helpers`; `CHALK_SKIP_HELPERS=1`
  leaves it out of a release build. Building the Intel half adds the `x86_64-apple-darwin` Rust
  target for you the first time (it needs the network).
* *Set up this Mac* (`app/src-tauri/src/local_agent.rs`) copies `chalk-agent` to
  `~/Library/Application Support/Chalk/Agent/` (removing stale copies of the old external engine
  and rewriting a legacy service file that named it). It pairs the device through the same pairing
  API, asks for the projects folder with the standard Open panel (that choice is the
  authorisation, exactly like `roots add`), and runs `chalk-agent install-service --enable` so it
  starts at login. The LaunchAgent gets a `PATH` that includes the usual git/Node/Homebrew
  locations. Opening Chalk later refreshes the agent and rewrites the service if the app moved or
  has a newer version.
* The Mac app is ad-hoc signed, so macOS shows its normal "background item added" notice for the
  login helper. A Developer ID signed and notarized build removes the Gatekeeper warnings.

## Contract clarifications

* `GET /api/buildpro/tasks?before=` takes a unix-seconds `createdAt` (tasks strictly older, newest first).
* `…/tasks/{id}/events?offset=N`: `offset` counts **events**, not lines; the `{"type":"resume"}` marker is
  sent once after the replay and is never counted. Reconnect with the number of events already received.
* Each entry of a task's `pendingApprovals` carries `canAlwaysAllow: bool`, computed by the server (false
  for `destructive`, `push` and `deploy` kinds, which can never be pre-approved).
* `project.memory[]` entries are `{ id, text, category?, at? }` (prose only, never source code).
* `devices/{id}/candidates.at` is the unix time the agent **finished** the scan; clients treat a result as
  current only if `at` is after the time they asked for discovery. `expiresAt` values are unix seconds.
* `grants`, `connect`, `relocate`, `disconnect`, `refresh` and `discover` answer 202 with `{ok:true}`; the
  new state arrives through the project mirror on the next read.
* **Inspect tasks** end `succeeded` only when the engine finished and the agent verified the repository was
  not modified (`verification.repoChanged == false`, build/tests `not_available`). If an Inspect task changed
  anything it is `failed` with an explanation. Edit tasks end `succeeded` only when at least one check
  passed and none failed, and `completed_unverified` otherwise. A failed check never makes an edit `failed`.
* `Verification.undeclaredChanges` are changes the task itself made beyond its declared `intentPaths`
  (shown as "also changed beyond the files you listed"); `externalChanges` are changes the agent could not
  attribute to the task (shown as "something changed outside this task"). Neither names who made them.

## Cloud implementation (`src/buildpro/`)

| File | Role |
|---|---|
| `mod.rs` | `BuildProHub` (one mutex over all state, the controllable clock), routes, the 10 s watchdog |
| `store.rs` | persistence (`<data>/buildpro/`, or `CHALK_BUILDPRO_DIR`): `hub.json` (devices, mirrors, queues, codes), `tasks/<id>.json`, `<id>.log` (event lines), `<id>.patch` (diff text). Directory `0700`, files `0600`, atomic writes |
| `devices.rs` | pairing codes, device tokens, presence, the per-device command queue |
| `agent_api.rs` | `/api/agent/*` |
| `client_api.rs` | `/api/buildpro/*` and the NDJSON stream |
| `tasks.rs` | orchestration: create, events, approvals, cancel, verdict guard, watchdog |
| `proxy.rs` | the metered model proxy |
| `sanitize.rs` | everything an agent sends is cleaned here before it is stored or shown |
| `memory.rs` | the only file that names the memory system (see below) |
| `tools.rs` | the chat tools |

### Agent API (device token as `Authorization: Bearer cdt.<device>.<secret>`)

* `POST /api/agent/claim` `{code, deviceName, platform, agentVersion, protocol}` → `{deviceId, token, username,
  pollSecs, serverTime}`. The only unauthenticated route. A code is 10 characters, valid 10 minutes, single
  use, stored hashed. Wrong, used and expired codes all answer `400 invalid_code`. Ten attempts per address per
  ten minutes, then `429 rate_limited` with `Retry-After`. The owner must still be Chalk Pro when it is
  claimed. At most 10 computers per account (`409 device_limit`).
* `POST /api/agent/hello` `Hello` → `{deviceId, pollSecs, serverTime, latestCommandSeq}`. Replaces the
  project mirror and capabilities, and reconciles tasks: a live task the agent does not list becomes
  `interrupted` ("restarted"); a task interrupted for being silent that the agent lists again is revived;
  a task the server cut off that the agent still runs gets a `cancel_task`.
* `GET /api/agent/commands?after=N&wait=S` is the heartbeat and the command channel. Delivery is at least
  once, with a per-device monotonic `seq`; everything up to `after` is acknowledged and dropped, but only
  up to the highest sequence the server has actually delivered, so a wrong `after` cannot swallow commands
  queued later. `wait` defaults to 25 and is capped at 30 seconds; the call wakes as soon as a command is
  queued and ends with `401` if the computer is revoked while it waits.
* Commands also include `steer_task` `{taskId, message}` (deliver a message to a running task's
  engine) and `continue_task` `{taskId, projectId, kind, message, context?, intentPaths, expectedBranch?,
  engine?, llm?, limits}` (run another turn of an ended task, reusing its saved session and kept
  worktree). Rejected continuations finalize the task as failed with the agent's reason.
* `POST /api/agent/events` `{events:[{seq,at,event}]}` → `{accepted, duplicates, rejected, errors}` (at most
  200 events, `413 batch_too_large`). `seq` is per task and must increase; anything at or below the
  watermark is counted as a duplicate and changes nothing (no state, no usage). `rejected` counts events for
  tasks that are not this computer's, unknown, malformed or refused by the verdict guard; `errors` says why.
  Device-level events (`discovery_result`, `project_updated`, `project_removed`, `notice`,
  `command_rejected`) use `seq: 0`.
* Every agent route answers `426 {code:"protocol_mismatch", serverProtocol, agentProtocol}` for another
  protocol version (on claim, before the code is spent), `401 invalid_token`, `401 device_revoked`
  (revoked devices keep their token hash for exactly this message), and `403 pro_required|pro_suspended`
  when the owner is no longer Chalk Pro (no tier information in the request is read).

### Orchestration rules

* **Start.** `POST /tasks` checks, in this order: Pro; input (instruction capped at 8000 characters, at most 50
  `intentPaths`, no absolute or `..` paths); the model route is usable (`503 model_unavailable`);
  the project and parent task belong to the caller; the computer is online (else `409 agent_offline`, or the
  task waits up to 30 minutes with `queueIfOffline`); the project is not `unavailable`; every Build
  Pro meter has room; only then is a task counted (`buildProTasks`) and the `start_task` command queued.
  A refusal costs nothing and queues nothing. An online start must be picked up within 2 minutes (then
  `rejected`); once delivered it has 3 further minutes to report.
* **No project lock.** Editing tasks no longer block each other (see *Where a task works* above).
  `intentPaths` remain advisory: they tell the person and the change monitor what the task expected to
  touch, and whether two running tasks would get in each other's way.
* **Task token.** `ctt.<task>.<secret>`, scoped to one task, valid until three times the task's time limit
  (the clock backstop below) plus ten minutes from its start, dead the moment the task is final or its owner
  loses Chalk Pro. Only its hash is stored; the
  plaintext travels once, inside the `start_task` command, and leaves the queue when the agent acknowledges it.
* **Verdict guard.** The server does not repeat a claim the evidence does not support (see the Inspect/Edit
  rules above). A `Finished` event is the only way to a final state; a plain `task_state` of a final state
  is rejected. Final states are sticky, except that a late `Finished` replaces `interrupted`.
* **Approvals.** `approve_always` is refused (`400 cannot_always_allow`) for `destructive`, `push`,
  `deploy` and `question`. A `question` approval must include an `answer` object (`400 missing_answer`
  otherwise); it is relayed as `resolve_approval.answer`. An answer is relayed once and is idempotent; a
  different second answer is `409 already_answered`; if the agent rejects the command
  (`command_rejected`) the question reopens.
* **Cancel.** Queues `cancel_task` and moves the task to `cancelling`. If the agent never confirms within 90 s
  the server closes it itself: `cancelled` when the person asked, `interrupted` (with the reason) otherwise.
  A task that was never delivered is cancelled at once and its `start_task` is dropped.
* **Watchdog** (every 10 s; `BuildProHub::tick` can be called directly with the hub clock moved). Per live
  task: stop at the maximum duration (90 min) or command count (800), or when a Build Pro minutes, commands or
  model-token quota is exhausted (`offlineNote` says which). The maximum duration is **working time**: the
  agent leaves out waiting for the person, waiting for another task's engine to start, and time the
  computer slept, and reports it as
  `progress.limitSecs`; the agent stops the task itself when it runs out, and the server steps in two minutes
  after that (older agents: the server's own active time). Whatever is reported, a task is stopped once three
  times its limit has passed by the clock. 15 minutes before the time limit the agent
  sends the engine a wrap-up reminder to finish the change it is making, remove temporary files and report; after 90 s of silence add a "lost contact" note
  (a running task is **not** declared dead while the agent may still be running it); after 10 minutes of
  silence mark it `interrupted` ("your computer went offline"). Anything the computer reports later revives
  it. Finished logs leave memory after 5 minutes (they stay on disk and stream from there); finished tasks are
  pruned after 90 days. Queued commands past their expiry are dropped and their tasks `rejected`.
* **Pro cut-off.** When the owner stops being active Chalk Pro (suspended, revoked, expired), within one
  tick every live task gets a `cancel_task` and moves to `cancelling` (reason: "your Chalk Pro access
  ended"). If the computer is unreachable it is closed as `interrupted` at once. The agent routes answer
  `403` from the moment access ends, so the agent holds its outbox: after reinstatement a late `Finished` is
  accepted and replaces `interrupted`. The model proxy refuses immediately, without waiting for the tick, and
  aborts a stream that is in flight (re-checked every second).
* **Metering.** `buildProTasks` at creation. `buildProMinutes` from the **server clock**, only while the task is
  `preflight`, `running` or `cancelling` and its computer is online (waiting for a person or an offline gap
  is free); whole minutes are recorded each tick, the last partial minute is rounded up when the task
  ends, and a single step is capped at 5 minutes. `buildProCommands` from `progress` and `finished` events,
  never twice. `buildProModelTokens` by the proxy.

### Streams and diffs

The NDJSON stream sends the `{"type":"resume"}` marker exactly once after the replay, whether or not
there was anything to replay, and never counts it in `offset`. Server-made lines (the queued/started/stopped
notes, resolved approvals, "lost contact") have `seq: 0`; agent lines keep the agent's `seq`, which clients
use to dedupe. The `finished` event on the stream carries `outcome.diff.patch: ""`: the diff text is stored
once on its own and served in `GET /tasks/{id}` as `outcome.diff.patch` (the client refetches the task on
`finished`). Sensitive paths are removed from diffs on the server whatever the agent sent: they are listed
in `omittedPaths`, their changed-file entries are marked `redacted`, a diff section naming an unsafe path
(absolute, `..`) is dropped, private-key blocks are redacted from every text field, and a diff is cut at
400 KB (`truncated`).

### Model proxy

`POST /api/agent/llm/v1/chat/completions` (task token): JSON body of at most 4 MB (`413`), `Content-Type`
JSON (`415`), only whitelisted OpenAI fields are forwarded (`model` is replaced by the route's model,
`max_tokens` is clamped to the route's cap, `stream_options.include_usage` is forced on for streams; `user`,
`logit_bias`, `n`, `store`, `metadata` and anything unknown are dropped). Streams pass through chunk by chunk.
The call is checked against every quota before it is forwarded (`429 usage_limit`, `403` without Pro) and
metered afterwards from the provider's `usage` block (times the route's `tokenWeight`), or estimated from
the characters sent and received when the provider sends none. At most 4 calls per task at once. Provider
key, provider headers, provider error text and internal addresses never reach the agent; failures come back as
OpenAI-shaped `{error:{message,type,code}, code, message}` with a generic message: `401 invalid_token`;
`429 upstream_busy` for a provider rate limit; `400 upstream_rejected` when the provider refuses the request
itself; `502` (`upstream_refused`, `upstream_error`, `upstream_unavailable`) for a refused key, a provider
fault or an unreachable provider; `503 provider_unsupported` for the on-device engine.

### Memory

Notes about a project live in the person's memory store in the scope `buildpro-<projectId>`, category
`project`, so they appear in Settings -> Memory (and can be deleted there) and never mix into the main thread.
When a task ends `succeeded` or `completed_unverified`, one line of prose (the summary's first paragraph, code
blocks removed, at most 400 characters) is added, once per task. The newest notes plus those matching the
instruction go to the next task as `start_task.context` (at most 2400 characters), and `GET /projects/{id}`
returns them as `memory[]`. If the memory store is not active for a person the same notes go to
`<user>.buildpro-<projectId>.md`.

### Known limits

* Worktrees need a git repository with at least one commit. A non-git folder (or a repository with no
  commits yet) can't have a second copy, so an edit that overlaps a running one is refused with the reason.
* A conflicting apply is reconciled by a second coding-agent pass. If no model is available for that
  pass, the apply fails, the task says so, and the worktree is kept so nothing is lost.
* **Build caches.** Ignored caches that already exist in the project (`target/`,
  `node_modules/`, Gradle/Next/etc.) are symlinked into the task's worktree so it starts warm.
  Sensitive ignored files such as `.env` are never linked. Chalk does not manage Cargo build
  directories itself: if several tasks build the same Rust project at once they share Cargo's lock.
* **Load.** By default the agent runs one task per 8 GB of memory (one to three) and holds up to five more
  as `queued` (a `task_state` of `queued`: the server keeps it, counts no time and extends its start window);
  a queued task can be cancelled before it starts. Coding engines start one at a time. While any task runs or
  waits, macOS is kept from idle sleep (`caffeinate -i`), and the Mac app defers updating (and so restarting)
  the agent until it has no tasks.
* **Follow-ups.** `start_task.parentTaskId` names the task a follow-up continues. If that task kept a
  worktree with unmerged work, a follow-up edit first puts that work into the project (when it still
  fits), or tells the engine where it is.
* **Continuous chats.** `steer_task` messages are buffered by the runner while the engine starts,
  or waits for an approval, then delivered before the next model call. `continue_task`
  resumes the engine's saved session id and works where the previous turn left off, so "keep going"
  continues from the same files and conversation instead of starting over. The outcome covers all turns
  since the task's baseline.
* **Native coding engine.** `chalk-agent::engine::native` runs the whole coding loop inside the agent
  process and follows OpenCode's Build agent: the same kind of prompt, tools and loop, at maximum
  reasoning. Tools: `read`, `glob`, `grep`, `edit`, `write`, `patch`, `shell`, `webfetch`, `websearch`,
  `todowrite`, `question`, `subagent`, and `skill` when the project has skills. Independent calls in one
  answer run in parallel. What makes it dependable:
  * *An answer counts as finished only when it is.* One cut off by the output limit is continued, a tool
    call that was cut off is not run but asked for again, a connection that ends early is retried, an
    empty answer is questioned, and so is a final message that only announces the next step or leaves the
    assistant's own to-do list open (once each). The same call 12 times in a row stops the task.
  * *Long conversations.* The history is compacted before it exceeds the context window or 900 KB per
    request (old tool output first, then a summary that keeps the person's own words). A request refused as
    too large is shortened and sent again instead of ending the task. nginx refuses bodies over 1 MB unless
    `client_max_body_size` is raised, hence the 900 KB.
  * *Speed.* The LaunchAgent's `ProcessType` is `Interactive`. Everything a task runs inherits it, and
    `Background` confines builds to the efficiency cores (about 14 times slower in a measurement).
  * *Commands.* Output goes to a file; the model sees its beginning and end. A command that takes longer
    than two minutes (or a shorter `timeout` it asked for) moves to the background and its result is delivered
    when it ends; the task doesn't finish while one is awaited. A shell loop that waits for a running
    command is not run; the result is delivered the same way. Scripts are replaced by renaming, so an
    edit never breaks a build that is running them.
  * *Edits* match exactly, or with only typographic, trailing-space or whole-block indentation differences;
    a patch is applied completely or not at all; `write` refuses to replace a file somebody else changed
    since it was read.
  * Sessions are saved (mode 0600) after every step, so an interrupted task resumes with its history. The
    task token lives only in memory and is redacted from events and logs. Commands run in process groups of
    their own and are stopped with the task. A model call with no data for 5 minutes is retried twice.
* **Context window.** The cloud tells the agent the model's context window (`contextWindow` on the
  route in `routing.json`, else the known size of the model), so the engine compacts its history
  only when it is really full. Too small a window made it forget what it had just read, re-read
  it, and compact again every minute.
* The task token sits in the persisted command queue (`hub.json`, mode `0600`) until the agent acknowledges
  the command; it is task-scoped, hashed everywhere else, and short-lived.
* State is one JSON snapshot rewritten on change behind one lock: fine for an invite-only tier, not meant for
  thousands of devices.
* The proxy checks quotas before a call and records usage after it, so concurrent calls can overshoot a quota
  by the size of the calls in flight (at most 4 per task).
* An agent that is Pro-suspended cannot report, so a task it finished in that window stays `interrupted` until
  the agent can report again.
* A task's event log holds at most 20 000 lines or 24 MB; past that only important lines (state changes,
  approvals, the outcome) are kept, so a chatty task cannot grow the log without bound.
