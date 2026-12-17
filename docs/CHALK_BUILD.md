# Chalk Build, Chalk Canvas and usage limits

## What it is

**Chalk Build** lets Chalk make small apps for a person: a calculator, a tracker, a data tool that
remembers things. An app is two separate files that meet only through a versioned interface:

| Part | What it is | Who runs it |
|---|---|---|
| **Logic** | One Rust file, compiled with `rustc` to a WebAssembly *component*, linked against the trusted Chalk SDK | Wasmtime, in an isolated process |
| **Interface** | A **Chalk Canvas** document: JSON describing layout, inputs, tables, charts, buttons | Native components in every client |

The logic never draws anything. On every event (screen opened, button, form, live input,
schedule) it receives `{action, payload, inputs, trigger}` and returns a **view model**: plain
JSON. The Canvas document binds that view model to components with `{{ model.total | money }}`
style bindings. Either file can be replaced without touching the other (`Change… → Layout only`
makes a new interface version in milliseconds, with no compiler involved).

Nothing is ever built automatically. See **Approval** below.

## Architecture

```
chat / Apps screen ──► proposal (pending) ──person taps Build──► job
                                                                  │
   generate (model, metered)  ──►  policy checks  ──►  compile  ──►  validate  ──►  smoke test  ──►  install
   src/build/generate.rs           lint + canvas        isolated      independent     real sandboxed     atomic;
                                   + permissions        builder       validator       runner             old version
                                                                                                         kept on failure

button press ──► POST /api/apps/{id}/event ──► run (isolated Wasmtime process) ──► view model
                                                    │  every privileged call
                                                    ▼
                                         broker (this process): permissions, quotas,
                                         storage, AI, notify, schedule, integrations
                                                    │
                                   chalk_canvas::doc::resolve (server) ──► resolved tree ──► client renders
```

| Responsibility | Code |
|---|---|
| Application generation (prompts, parsing, repair loop) | `src/build/generate.rs`, `src/build/prompts.rs` |
| Rust compilation | `crates/chalk-sandbox` (`build` subcommand), launched by `chalk_sandbox::launcher` |
| Artifact validation | `crates/chalk-sandbox/src/validate.rs` (builder, server, and runner all run it) |
| Wasmtime execution | `crates/chalk-sandbox/src/runner.rs` |
| Canvas rendering | `src/chalk_canvas/doc.rs` (resolve) + `src/canvas.js` (shared with the Mac and iPhone apps in `app/src/canvas.js`) |
| Application storage | `src/build/store.rs` (`data/apps/<user>/<app>/…`) |
| AI requests | `src/build/broker.rs` (`ai.complete`) through the metered `ModelClient` |
| Permissions and accounting | `src/build/broker.rs`, `src/usage.rs` |
| Scheduling | `src/build/schedule.rs` |

The server crate depends on `chalk-sandbox` **without** its `engine` feature: it links only the wire
protocol, policy and launcher, never Wasmtime, the component encoder or any compiler driver. Anything
that touches untrusted code is in a separate binary.

### Where the interface lives

`wit/chalk-build.wit` (package `chalk:build@1.0.0`) is the single source of truth. A component may
import `log`, `clock`, `random` (always allowed) and `storage`, `ai`, `notify`, `schedule`,
`integrations`, `files` (each needs a granted permission), and must export
`chalk:build/app@1.0.0#handle`.
Nothing else is accepted. A breaking change would add `chalk:build@2.0.0` served alongside 1.x.

## Approval: nothing is built without a person

* The model has **no tool that builds or runs generation.** `propose_app` / `propose_app_change`
  only record a *pending proposal* and show a suggestion card. The card lists no permissions:
  Chalk works out what an app needs while building it, and you decide afterwards (see below).
* Generation starts only from a person's own request: **Build it** on a suggestion
  (`POST /api/apps/proposals/{id}/approve`), **New app** (`POST /api/apps`) or **Change…**
  (`POST /api/apps/{id}/change`) in a client.
* The proposal tools are offered only in live chat, never to heartbeats or follow-ups, so Chalk
  cannot accumulate or act on ideas in the background. At most 10 proposals wait per person;
  untouched ones expire after 14 days.

### Permissions: automatic, then reviewed one by one

Nobody picks permissions before a build. The builder may use any of `storage`, `ai`, `notify`,
`schedule`, `integrations` and `files`, told to ask for as few as it can and to give each a
plain-language reason (`permissionReasons` in its manifest). What an app *actually* needs is read
from the imports of the compiled program, so the model cannot understate it.

* **Nothing is granted by asking.** A finished app stores `requested` (what it imports), and
  `permissions` (granted) starts empty. While any requested permission is undecided the app is
  **inert**: `run_app` refuses it from every entry point (its screen, chat, schedules), it is not
  even opened once at install, and it cannot be changed. The web client opens a review dialog
  when the build finishes ("Review permissions" on its card until then).
* **Per permission, accept or deny.** `POST /api/apps/{id}/permissions {permissions: [...]}` lists
  the ones to *allow*; every other requested permission is turned off. The same call changes
  your mind later (Details → Permissions).
* **A turned-off permission does not break the app.** The runner is told which permissions are
  `declined`: the app may still import them, but calls to them fail *inside the runner*, never
  reaching the server (`storage.set`, `ai`, `notify`, `schedule`, `integrations`, `files` return an
  `Err`; `storage.get`, `keys` and `files.list` return nothing). Apps are told to handle every
  `Err`, so they carry on without that one feature. A permission that is neither granted nor declined still stops
  the run. Turning `schedule` off also removes the app's schedules.
* **Changes.** Decisions carry over to a rebuilt app for the capabilities it still uses; a
  capability the new version adds waits for review again, and denied ones are not asked for
  again unless the change needs them.
* **While testing**, a new build gets every capability it imports, but a smoke run can reach no
  model, notify no one, read no calendar or attached files (it gets empty lists) and saves
  nothing.
* Native iPhone and Mac clients do not have the review screen yet: opening an app that is waiting
  for review there shows a message to review it on the web.
* Running an app that already exists (`run_app`) is allowed in chat because the person approved
  creating it; every run still passes through the broker and usage limits.

## Security model

### Compilation (untrusted source → artifact)

`rustc` is not a security boundary: `include_str!("/path/to/secret")`, `#[path]`, diagnostics
that echo file contents and compiler bugs all read or leak files. So:

1. **Never on the server.** The server process never runs a compiler. In production Chalk Build
   is `off` unless an operator chooses a builder: `CHALK_BUILDER_URL` (a separate machine running
   `chalk-sandbox serve`) or, explicitly, `CHALK_BUILD_MODE=local`. Only when `PUBLIC_URL` is
   loopback (development) does `auto` mean local.
2. **OS sandbox.** The local builder runs the driver inside `sandbox-exec` (macOS) or `bwrap`
   (Linux): deny-by-default, no network, reads only the toolchain, the compiled SDK and one
   scratch directory, writes only that scratch directory. Tested: an `include_str!` of a secret
   file succeeds unsandboxed and fails with "Operation not permitted" sandboxed. If no OS sandbox
   exists the local builder refuses to start.
3. **No secrets.** The child's environment is cleared. It sees none of Chalk's keys, sessions,
   data directory or model credentials.
4. **No Cargo, no build scripts, no procedural macros, no dependencies.** Applications are one
   file compiled by `rustc` directly against two reviewed libraries (`chalk_sdk`, and optionally
   `chalk_csv` / `chalk_stats`) that the builder compiles itself and verifies against a hash
   manifest before every build. Procedural macros need an external crate; none can be named.
5. **Source policy** (`chalk_sandbox::lint`): a tokenising pre-filter refuses `unsafe`,
   `extern`, `include!`/`include_str!`/`include_bytes!`, `env!`, `asm!`, `mod x;`, `#[path]`,
   `#[no_mangle]`, `#[link]`, `#![feature]`, `#![recursion_limit]` and similar. It is a fast,
   explainable pre-filter, not the boundary: a bypass of it must not matter to 2 or 3.
6. **Limits.** CPU time, file size, open files, wall clock; compile output is size-capped.
7. **Pinned toolchain.** The builder uses an explicit sysroot (`CHALK_BUILD_SYSROOT` or the
   sandbox crate's `rust-toolchain.toml`), never whatever `rustc` happens to be on `PATH`.

### Validation (compiled artifact → accepted artifact)

Compiling successfully proves nothing. Every artifact is validated three times, independently of
how it was produced: by the builder, by the server (a separate sandboxed `chalk-sandbox validate`
process, so a remote builder is not taken at its word, and its reported hash must match), and by
the runner right before each run:

* well-formed WebAssembly *component* under a restricted feature set (no threads, SIMD, memory64,
  multiple memories, tail calls, GC, exceptions, custom page sizes);
* every import is one of Chalk's versioned interfaces and every import that needs a capability is
  granted; **any other import, e.g. `wasi:*`, is rejected**;
* exports exactly `chalk:build/app@1.0.0` with the single function `handle`;
* size limits. The component's own claim about its interface is **discarded**: the builder
  embeds the trusted WIT and re-encodes the module.

Then **smoke tests run in the real runner** before installation: the app is opened, its interface
is drawn from the result, and every action the interface offers is fired with empty inputs (AI
and notifications disabled). A crash, runaway computation or capability violation is sent back to
the model as a problem to fix; a returned `Err("enter a number")` is fine.

### Execution (Wasmtime)

Each run is a short-lived `chalk-sandbox run` process: empty environment, OS-sandboxed (no
network, no files), and no policy or secrets of its own. Inside Wasmtime:

* **No WASI.** No filesystem, sockets, environment, clocks, randomness or processes exist. Time
  comes from `clock` (fixed per run plus elapsed), randomness from `random` (seeded by the server).
* **Fuel** (instruction budget), **epoch deadline** (wall clock for pure computation), **linear
  memory cap**, table and instance caps, a **privileged-call cap**, an **output-size cap**, and an
  **overall deadline** enforced by the server by killing the process group.
* **Capabilities are checked on every call**, in the runner and again in the broker.
* **Transactional state.** Storage writes, schedules and notifications are staged and committed
  by the server only if the run returns `ok`; a trap, limit or application error leaves persisted
  state untouched. Runs of one app are serialised, writes are atomic, and per-app and total storage
  are capped.
* Applications are isolated from each other and from the server: another account's app id does not
  exist, and the runner can reach nothing the broker does not hand it.

### AI

Apps use Chalk's model only through `ai.complete`, brokered by the server:

* the app supplies only a **task** and **data**; it cannot choose a model, a system prompt, tools,
  memory or context, and never sees an endpoint or key;
* the server builds a fixed system prompt that tells the model the input is untrusted, frames the
  data between markers it cannot close, gives the model **no tools and none of the person's data**;
* it goes through the person's metered `ModelClient` and `buildAiCalls` quota, with per-run
  call, input and output caps and a 90 s timeout;
* answers are **untrusted**: `classify` accepts only an exact option (a padded sentence that merely
  mentions an option is refused), JSON answers must really parse, text is capped. The SDK's docs
  and the generator's rules tell apps to validate AI output and handle failure.

### Interface

Canvas draws a closed set of native components from data. There is no HTML, CSS, script, image
fetch or expression language: text is always set as plain text (never as markup), links are
`http(s)` only, unknown components draw nothing, and the server bounds depth, node count, loop
size, table rows and chart points. Client events carry only `{action, payload, inputs}`; the
trigger is set by the server, so a client cannot pretend to be the scheduler.

## Usage limits

All limits live in **`data/limits.json`** (override with `CHALK_LIMITS`). The file is created with
every default on first start and re-read within seconds of being saved; a missing field keeps its
default and `0` turns a limit off. An invalid file keeps the previous limits and logs a warning.
The sections below are Chalk's own (Free) limits. People with Chalk Pro get the `tiers.pro` overlay
on top of them (and an invite can add per-person overrides); the Build sections here all read the
signed-in person's own limits (`UsageStore::limits_for`). The full table, including the Pro values
and the Build Pro quotas, is in `docs/CHALK_PRO.md`.

```jsonc
{
  "unlimitedUsers": [],              // extra exempt accounts; the owner is always exempt
  "daily":   { "chatMessages": 400, "modelTokens": 2500000, "webRequests": 600, "browserTasks": 40,
               "images": 80, "buildGenerations": 30, "buildCompiles": 100, "buildRuns": 10000,
               "buildAiCalls": 1000, "memoryOps": 300,
               "buildProTasks": 0, "buildProMinutes": 0, "buildProCommands": 0,
               "buildProModelTokens": 0 },     // Build Pro: 0 = not part of Chalk's own plan
  "monthly": { "modelTokens": 50000000, "buildProModelTokens": 0 },
  "caps":    { "activeFollowups": 200, "buildApps": 100, "buildPendingProposals": 10,
               "buildStorageBytesPerApp": 5242880, "buildStorageBytesTotal": 67108864,
               "buildSchedulesPerApp": 10, "buildNotificationsPerAppPerDay": 12,
               "buildFilesBytesPerApp": 10485760, "buildFileBytes": 5242880,
               "buildFilesPerApp": 20 },
  "build":   { "fuel": 1500000000, "memoryMb": 64, "cpuSeconds": 10, "runSeconds": 120,
               "hostCallsPerRun": 400, "aiCallsPerRun": 8, "aiInputChars": 16000,
               "aiOutputChars": 6000, "sourceKb": 128, "compileSeconds": 120,
               "generationAttempts": 3 },
  "tiers":   { "pro": { "daily": { ... }, "monthly": { ... }, "caps": { ... }, "build": { ... } } }
}
```

The defaults are deliberately generous (a person would have to send a message every ~3 minutes
around the clock to hit the chat limit) and exist to stop runaway loops and abuse.

* **One counter for every client.** Counting is server-side and keyed by account, so the web app,
  iPhone and Mac share one quota. Counters persist in `data/usage.json` (flushed every 5 s).
* **Model use is metered at the model client**, not at call sites: a `ModelClient` made with
  `AppState::model_for_user(user, …)` counts the prompt before the call (refusing with a friendly
  error once the quota is gone) and the generated text as it streams. Chat, heartbeats, follow-ups,
  Today and Feed, summaries, the browser sub-agent, Chalk Build generation and app AI calls all
  use it, so a new feature cannot forget to be counted. Tokens are estimated (4 characters ≈ 1
  token; inline images count as a flat 1,000 characters).
* **Other enforcement points:** chat messages and photos (`POST /api/chat`), web searches and page
  reads, browser tasks, follow-up count, and every Chalk Build step (generation, compile, run, AI
  call, storage, schedules, notifications, apps, proposals).
* **The owner is never limited.** The owner (`entitlements::is_owner`) is counted but never
  refused, and the limits file cannot remove that.
* **Errors are uniform:** HTTP 429 with `{error, code:"usage_limit", metric, window, limit, used,
  resetsAt}`; inside a chat stream the same sentence arrives as the error event.
* **`GET /api/usage`** → `{unlimited, tier, label, meters:[{id,label,window,used,limit,resetsAt}],
  plan}` feeds the Usage section in Settings in all three clients; the meters are those of the
  person's own plan.

## Operating it

```bash
./build-sandbox.sh --test        # build the helper and run the end-to-end sandbox tests
CHALK_BUILD_MODE=local ./run-local.sh   # development: compile in the OS sandbox on this machine
```

| Variable | Meaning |
|---|---|
| `CHALK_BUILD_MODE` | `auto` (default), `local`, `remote`, `off` |
| `CHALK_BUILDER_URL` / `CHALK_BUILDER_TOKEN` | A separate builder (`chalk-sandbox serve --listen ADDR --token T`); token ≥ 24 characters |
| `CHALK_SANDBOX_BIN` | Path to `chalk-sandbox` (default: next to the server binary, or `crates/chalk-sandbox/target/{release,debug}`) |
| `CHALK_BUILD_SYSROOT` | Pin the Rust toolchain apps are compiled with (default: the sandbox crate's `rust-toolchain.toml`) |
| `CHALK_LIMITS` | Path of the limits file (default `data/limits.json`) |
| `CHALK_ENTITLEMENTS` / `CHALK_ROUTING` | Chalk Pro invites (`data/entitlements.json`) and model routing (`data/routing.json`); see `docs/CHALK_PRO.md` |

Data: `data/apps/<user>/proposals.json`, `data/apps/<user>/<app>/{app.json, storage.json,
model.json, files.json, files/<id>.bin, logic/<n>/{source.rs,app.wasm,build.json}, ui/<n>.json}`,
`data/build/` (compiled SDK and scratch), `data/usage.json`, `data/limits.json`.

## The SDK (version 1.0.0)

`crates/chalk-sandbox/sdk/chalk_sdk` is plain Rust compiled for `wasm32-unknown-unknown`. It
provides `Json` + `json!`, `Event`, `Cx` (`store`, `ai`, `schedule`, `notify`, `calendar_events`,
`files`, `now`/`today`, `new_id`, `toast`), `Date`/`DateTime`, `math` (statistics, rounding, money,
loan payments, regression), `Chart` data builders, and the optional reviewed packages `csv` and
`stats`. `bindings.rs` is generated from the WIT by `wit-bindgen`; regenerate it with:

```bash
wit-bindgen rust crates/chalk-sandbox/wit/chalk-build.wit --out-dir crates/chalk-sandbox/sdk/chalk_sdk \
  --format --pub-export-macro --default-bindings-module chalk_sdk::bindings --runtime-path crate::rt
mv crates/chalk-sandbox/sdk/chalk_sdk/chalk_app.rs crates/chalk-sandbox/sdk/chalk_sdk/bindings.rs
```

The generator's prompt (`src/build/prompts.rs`) documents the SDK; the end-to-end tests compile
the prompt's own example with the real toolchain so they cannot drift apart.

## Chalk Canvas protocol 1

A document is `{"canvas": 1, "title": "…", "root": node}`. Components: `column`, `row`, `grid`,
`card`, `section`, `tabs`, `divider`, `spacer`, `text`, `stat`, `progress`, `badge`, `link`,
`list`, `table`, `chart` (`bar`, `line`, `area`, `pie`), `input`, `select`, `toggle`, `slider`,
`button`, `file`, `form`, and the structural `for` / `if`. Reference: `src/chalk_canvas/doc.rs`.

The server resolves a document against a view model and returns a tree of concrete values
(`GET /api/apps/{id}/canvas`, and the `canvas` field of every `POST …/event` reply). Clients draw
the tree and send events back: `{action, payload, inputs}`, where a button sends all named
inputs, a form only its own, and a `live` input sends on change (debounced). What a person typed
survives a redraw unless the application changed that value itself.

A `file` component is the one exception to event-only data: the client uploads the chosen bytes
straight to `POST /api/apps/{id}/files` (raw body, `x-file-name` and `content-type` headers),
then sends the event with `payload.files` = metadata (`id`, `name`, `size`, `type`, `createdAt`).
Contents never travel in a Canvas event. The logic reads them with `cx.files.read_text` /
`read_base64` and may `delete` them (staged until the run commits). `GET /api/apps/{id}/files`
lists attachments and total bytes; `DELETE /api/apps/{id}/files/{file_id}` removes one, and three
usage caps bound per-file bytes, per-app bytes and file count.

The older `<ui card="…">` block in chat replies is Canvas's lightest surface (**Chalk Canvas
cards**, `src/chalk_canvas/cards.rs`); the Settings switch that controls it is named accordingly.

## Known limitations and security concerns

* **The Linux sandbox path (`bwrap`) is implemented but was not exercised.** All development and the
  isolation tests ran on macOS (`sandbox-exec`, which Apple has deprecated but still ships). Run
  `./build-sandbox.sh --test` on the deployment OS before relying on local builds there; the
  `the_os_sandbox_blocks_compile_time_file_reads` test is the one that matters.
* **Local builds still compile on the server's machine** (inside the sandbox, with no secrets). A
  rustc or kernel sandbox bug would be a real escape. Run the builder on a separate host or VM
  (`CHALK_BUILDER_URL`) for anything public. That is why production defaults to `off`.
* **macOS does not enforce `RLIMIT_AS`**, so a compile memory bomb is bounded by the compile timeout
  and CPU limit, not by memory. Linux builds set an 8 GiB address-space limit.
* **If no OS sandbox exists, the runner still runs** (Wasmtime is its main boundary) with a cleared
  environment but without the second layer; the *builder* refuses to run in that case.
* **Wasmtime and the toolchain must be kept current.** The sandbox crate has its own lockfile and
  tracks current stable so security releases can be taken without moving the server's pinned
  compiler. Run `cargo audit` in `crates/chalk-sandbox` regularly.
* **Token counts are estimates** (the in-process engine reports none), and counters are held in one
  server process and flushed every 5 seconds: a crash can lose a few seconds of counting, and two
  server instances would not share counters.
* **Generation quality depends on the model.** The repair loop is bounded (3 attempts by default),
  and small local models will often fail to produce a working Rust+Canvas pair; larger remote
  models do much better. Failures leave nothing installed and say why.
* **A proposal's text is written by the model from chat context**, which may include web content.
  That text becomes the generator's brief, so an injected page could try to steer what gets
  proposed. The person sees the description on the card before anything is built, and the
  permissions the finished app asks for before it can run; the sandbox, validation and permission
  model bound what a built app can do.
* **An approved app with `ai` can spend the owner's AI quota** (capped per run, per day and by the
  per-user limits) and, with `integrations`, can hand calendar text to the model. It cannot reach
  the network, files or any other data.
* **Native clients show a suggestion card in chat after the reply finishes** (they reload the
  thread then); they do not decode live `artifact` events. The Canvas renderer was verified in a
  browser against a real resolved tree; the iPhone and Mac builds compile but were not exercised
  against a signed-in server in this environment.
* **Optional packages:** `csv` and `stats` exist; image processing was not implemented.
* **Rust's compile-time macro expansion is not sandboxed against CPU or memory inside rustc**
  beyond the rlimits and timeout above (deeply recursive `macro_rules!` is capped by rustc's own
  recursion limit, which applications cannot raise).
