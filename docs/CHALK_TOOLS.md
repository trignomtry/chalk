# Chalk Tools: self-generating tools

Chalk can make **tools for itself**. When the tools it already has cannot do a job, or a job keeps
coming back, Chalk designs a small program, has it built and tested in the sandbox, registers it,
and from then on calls it like any other tool, in every conversation. The person can see every
tool, what it is allowed to do, when it ran and why, and can switch it off, roll it back or delete it.

## Three things that are not the same

| | Who it is for | What it is | Where it lives |
|---|---|---|---|
| **Bits** (Chalk Build) | the person | a small *app* with a screen, drawn with Chalk Canvas | `src/build/`, `docs/CHALK_BUILD.md` |
| **Tools** (this doc) | Chalk | a *callable capability*: JSON in, JSON out, no screen | `src/gentools/` |
| **Build Pro** | the person | real software projects, run by the desktop agent on their computer | `src/buildpro/`, `docs/BUILD_PRO.md` |

They share one piece of infrastructure, the isolated Wasm sandbox (`crates/chalk-sandbox`: compile,
validate, run, broker), and nothing else: separate stores, separate permission models, separate
APIs, separate screens. A Bit can never call a tool's network access, and a tool never draws UI.

## Tool categories

| Category | Examples | Who owns it | Lifecycle |
|---|---|---|---|
| **Built-in** | calendar, memory, web search, messaging | Chalk's developers (`src/life_tools.rs`) | ships with the server; listed read-only in Settings → Tools & connections |
| **Generated** | a Vortice CPU check, a study-time planner | Chalk, for one person | created, versioned, updated and rolled back by Chalk; approved, disabled and deleted by the person |
| **Connected** | a Vortice API key, a GitHub token | the person | added and removed only by the person; a generated tool may *use* one only after being granted it, and never sees the secret |

Generated tools do not silently gain access to connections, hosts or data. Everything a tool may
touch is a *grant* the person gave to that tool.

## Lifecycle

```
recognise a gap ─► find_tools (is there already one?) ─► create_tool(design) ─► generate ─► check ─► compile ─► validate ─► test ─► register
                                                                                      ▲                                         │
                                                                                      └──── repair (bounded) ◄── problems ◄─────┘
                                                                  needs_approval ◄─ new permissions? ─► active ─► call_tool / gen_<name>
```

1. **Recognise.** The model is told when a tool is justified: it is a *genuine missing capability*,
   the work is *complex* enough that code is more reliable than reasoning, or the same job will
   *recur* (reuse). It must call `find_tools` first. `create_tool` requires a justification of one of
   those three kinds, and the server rejects a design whose name and description overlap an existing
   tool (use or update that one instead).
2. **Design.** `create_tool` carries the whole design: name, description, input and output JSON
   schemas, behaviour notes, the permissions it needs (with a reason each) and at least two
   **examples** (input, expected output, optional canned HTTP responses).
3. **Generate.** A separate, metered model call writes one Rust file against the Chalk SDK
   (`src/gentools/generate.rs`, `prompts.rs`). The chat model never has to write code.
4. **Build and validate**, the same independent checks Bits get, plus tool-specific ones:
   source policy → compile (isolated, OS-sandboxed) → independent artifact validation with kind
   `tool` → the artifact's real imports must be a subset of what the design asked for → every
   example runs in the real runner against mocked HTTP, its input and output are checked against
   the schemas, and a request to any host that was not declared fails the test. Failures go back to
   the generator as problems to fix (3 attempts by default).
5. **Register.** The first version is stored. If it needs only *private storage* it is `active`
   immediately; if it needs anything else it is stored `needs_approval` and is inert until the person
   approves each permission (a card in chat, or Tools → the tool).
6. **Reuse.** Enabled generated tools are offered to the model as first-class functions
   (`gen_<name>`, the most relevant few), through `find_tools` + `call_tool` (any), in the main chat,
   in sub-threads, in heartbeats and in follow-ups. Chalk can schedule a follow-up that calls a tool
   every ten minutes; a tool never schedules or notifies itself.
7. **Evolve.** `update_tool` produces a new version. It becomes active only if it passes the *old
   version's examples too* (so old behaviour is not lost) and asks for no permission that was not
   already granted; otherwise it waits (`update_pending`) and the old version keeps serving. A
   freshly activated version that crashes twice in its first five runs is **rolled back
   automatically**. `rollback_tool` and Settings → Tools & connections can restore any validated version.

Chalk cannot delete or disable a tool, grant a permission, create or read a connection, or create
tools from heartbeats and follow-ups. Those are the person's.

## Permissions and isolation

Execution is the Chalk Build sandbox with a `tool` profile:

* **Always available:** `log`, `clock`, `random` (they reach nothing).
* **Capabilities** (the WIT `chalk:build@1.0.0` interfaces): `storage` (the tool's own private
  key-value store), `network` (HTTP through the broker), `integrations` (read-only calendar),
  `ai` (Chalk's model, metered, no tools and no data). `notify`, `schedule` and `files` are
  **refused for tools**: a tool returns data to Chalk, Chalk decides whether to tell the person or
  schedule a follow-up, and attached files belong to a Bit's screen. Bits cannot import `network`
  at all, and `files` is Bits-only (`Tool` → files is a build error).
* **Imports are the truth.** What a tool needs is read from its compiled imports, so the model
  cannot understate it. Hosts and connections cannot be seen in WebAssembly, so they are *declared*
  in the design and enforced on every call by the broker.
* **Grants.** `permissions.granted` starts with `storage` only. The person approves per item:
  capabilities, each network host (read-only, or read and change), each connection. Anything not
  approved is turned off *inside the runner or broker* and the tool gets an error it must handle.
* **Network** (`src/gentools/net.rs`): only hosts granted to this tool; GET/HEAD unless the host was
  granted with `write`; HTTPS (plain HTTP only to a granted host the person marked, never by
  default); the host is resolved by Chalk and every address must be public (no loopback, private,
  link-local or metadata ranges, so the tool cannot reach Chalk's own services or the person's LAN),
  and the connection is made to the vetted address (no DNS rebinding); redirects are followed
  manually and each hop must be granted again; request and response size, time and call-count
  caps; response headers like `set-cookie` are dropped.
* **Secrets** (`connections.json`, mode `0600`): a connection is `{label, hosts, how to send the
  secret}` plus the secret. The tool names a connection in its request; the broker checks the tool
  was granted it and the URL's host is one of the connection's hosts, then adds the header itself.
  The secret never enters the sandbox, the model's context, the logs or a tool result: bodies
  coming back have the secret scrubbed (an echo endpoint cannot leak it).
* **Resources:** fuel, memory, wall clock, host-call and output caps from the same limits as Bits;
  an overall deadline that kills the process group; transactional storage (committed only if the
  run succeeds); runs of one tool are serialised.
* **Validation both ways:** arguments are checked against the tool's input schema before the
  sandbox starts, and the result against its output schema before the model sees it. A result is
  always labelled as data produced by a tool, never as instructions.
* **Quotas:** tool generations, tool runs and the number of tools are metered and capped per plan
  (`data/limits.json`); model use is metered by the same `ModelClient` meter as everything else.

## Persistence

`data/tools/<user>/` (directory `0700`, files `0600`, atomic writes):

```
index.json                        tool ids in creation order (derived, rebuildable)
connections.json                  connections incl. secrets
<tool>/tool.json                  ToolMeta: identity, grants, status, active/pending version, stats
<tool>/v<n>/source.rs             the version's Rust source
<tool>/v<n>/tool.wasm             the validated component
<tool>/v<n>/version.json          VersionMeta: schemas, examples, requested permissions, sha256, notes
<tool>/kv.json                    the tool's private storage
<tool>/runs.jsonl                 execution log (newest 300 kept)
```

A version directory is immutable once written. Activating, rolling back and pending approval only
move `activeVersion` / `pendingVersion` in `tool.json`.

## Agent tools (model-facing)

| Tool | Offered in | What it does |
|---|---|---|
| `find_tools` | chat, heartbeat, follow-up | search generated tools (and see which built-in areas exist); returns name, description, schemas, status |
| `call_tool` | same | call any enabled generated tool by name with `args` and a one-line `why` |
| `gen_<name>` | same | the most relevant enabled tools as first-class functions with their real input schema (plus `why`) |
| `create_tool` | live chat only | design + build + validate + register a tool (blocks while it builds, up to a few minutes) |
| `update_tool` | live chat only | new version of an existing tool, regression-tested against the old examples |
| `rollback_tool` | live chat only | make an earlier validated version the active one |

## HTTP API (`/api/tools/*`, signed-in person, camelCase)

```
GET    /api/tools                            overview
GET    /api/tools/{id}                       one tool + versions + latest runs
PATCH  /api/tools/{id}   {enabled}           switch on/off
DELETE /api/tools/{id}                       delete tool, versions, storage, logs
POST   /api/tools/{id}/permissions           {capabilities:[id], network:[{host,write}], connections:[id]}  (exactly what to ALLOW)
POST   /api/tools/{id}/versions/{n}/activate roll back to, or approve, a version
GET    /api/tools/{id}/versions/{n}          one version incl. source, schemas, examples
GET    /api/tools/{id}/runs?limit=&before=   execution history
POST   /api/tools/{id}/run     {args}        the person runs it by hand (logged as trigger "user")
GET    /api/tools/connections                connections (never the secret)
POST   /api/tools/connections                {label, hosts:[…], auth:{type,name?}, secret}
DELETE /api/tools/connections/{id}
```

Errors: `{error, code?}`; usage limits `429 {code:"usage_limit",…}`; unknown or another account's id `404`.

`GET /api/tools` →

```jsonc
{
  "available": true,            // the sandbox helper is installed (tools can run)
  "canBuild": true,             // a builder is ready (tools can be created / changed)
  "status": "",                 // plain-language reason when not available / not canBuild
  "tools": [ToolView],
  "connections": [ConnectionView],
  "builtins": [{ "id": "calendar", "label": "Calendar", "description": "…" }],
  "limits": { "tools": 60, "toolsUsed": 3 }
}
```

`ToolView`:

```jsonc
{
  "id": "vortice_cpu_check", "name": "Vortice CPU check", "description": "…",
  "category": "generated", "icon": "gauge", "tags": ["monitoring"],
  "scope": "account",                    // or "thread" (then threadId is set)
  "enabled": true,
  "status": "active",                    // active | needs_approval | update_pending | disabled | broken
  "statusLabel": "Ready",                // human text
  "activeVersion": 2, "pendingVersion": null, "versionCount": 2,
  "createdAt": 1767000000, "updatedAt": 1767000100, "lastUsedAt": 1767000200,
  "runCount": 14, "failureCount": 1, "lastError": "",
  "origin": { "createdBy": "chalk", "thread": "general", "request": "monitor my Vortice server" },
  "inputSchema": {…}, "outputSchema": {…},
  "permissions": {
    "requested": { "capabilities": [{"id":"storage","label":"Keep its own settings","reason":"…"}],
                   "network": [{"host":"api.vortice.app","write":false,"reason":"Read server metrics"}],
                   "connections": [{"id":"vortice","label":"Vortice API key","reason":"…","exists":true}] },
    "granted":   { "capabilities": ["storage"], "network": [{"host":"api.vortice.app","write":false}], "connections": ["vortice"] },
    "needsReview": false                 // something requested is still undecided
  }
}
```

`VersionView`: `{ n, status: "active"|"superseded"|"pending_approval"|"rolled_back"|"failed", createdAt, createdBy, note, sha256, sizeBytes, requested (same shape), examples: n, active: bool, error? }`.
`RunView`: `{ id, at, version, trigger: "chat"|"followup"|"heartbeat"|"user"|"test", thread, why, args (truncated), ok, crashed, error?, summary (truncated result), millis, hostCalls:[{kind:"http",host,method,status}] , fuelUsed }`.
`ConnectionView`: `{ id, label, hosts, auth:{type,name?}, hasSecret:true, createdAt, lastUsedAt, usedBy:[toolId] }`.

Chat artifact card for a new or changed tool: `{type:"artifact", kind:"tool", id, title, subtitle, tool: ToolView}`
(clients open Settings → Tools & connections on it; a card whose `tool.permissions.needsReview` is true shows
"Review permissions").

## Known limits

* **AI inside tools is untested by design.** Examples cannot depend on `ai` answers (the test
  broker refuses AI), so a tool whose core step is an AI call must be shaped so the examples
  still produce their designed result when AI errors — or, more honestly, such jobs are usually
  better done by reasoning in chat. The capability exists and is metered (`buildAiCalls`).
* **One vetted address at a time.** The broker connects to the first vetted address (trying up
  to three on connect failure) rather than racing all of them. A host whose first address is
  down will fail where a browser would succeed.
* **Plain HTTP only by explicit mark.** A grant for `host:80` is the person's mark for HTTP;
  there is no per-tool "allow HTTP" toggle for bare hostnames. HTTPS is the norm.
* **No tool-to-tool composition yet.** A tool cannot call another generated tool (the sandbox
  has no such capability). Chalk composes them in reasoning instead; storage is per-tool.
  The versioning/permission model does not prevent adding a `tools` capability later, but the
  call-graph and permission questions (whose grants apply?) need their own design.
* **Creation happens in the chat turn.** `create_tool`/`update_tool` block while building
  (a few minutes worst case, bounded by the same attempt/compile limits as Bits). There is no
  background build job or progress card for tools the way Bits have jobs.
* **Relevance is keyword-based.** The `gen_<name>` functions offered each turn are the enabled
  tools whose name/description/tags overlap the person's current message (most recently used
  breaks ties), at most six. `find_tools` + `call_tool` always remain available for the rest.
* **Scope is account or one thread.** A thread-scoped tool is invisible outside its thread
  (including heartbeats). There is no per-person sharing, because tools live under one account.
* **Connections are bearer/header/basic/query only**, one secret per connection, granted per
  tool. OAuth flows, token refresh and per-user credentials inside one service are out of scope;
  the person pastes a current secret and replaces it when it expires.

## What was verified

* `cargo test` for the server (unit tests for the schema subset, spec/host matching, store
  isolation and bounds, the network policy — public-address vetting, grant coverage, mocked
  runs, secret scrubbing — the design parser, and grant computation) and for the sandbox crate.
* End-to-end tests (`src/gentools/e2e_tests.rs`, skipped when no builder is available) drive
  the real pipeline with a scripted model: a first program that tries `notify` is rejected for
  the tool kind and repaired; the corrected HTTP+storage program compiles in the sandbox,
  passes its examples against canned answers, registers as `needs_approval`, goes live when
  its permissions are granted, refuses bad arguments before the sandbox starts, fails cleanly
  offline through the real broker, and leaves no secret in its run history. A storage-only
  tool goes live immediately and commits storage between runs.
* The sandbox binary was rebuilt with the stable toolchain its `rust-toolchain.toml` pins, so
  the helper carries the `tool` kind, the `http` guest interface and the updated SDK; the
  sandbox's own pipeline tests were updated for the new `kind` field and run against it.
  (Production deploys should still run `./build-sandbox.sh` for a release binary.)

**Not verified here:** a real model creating a real tool end-to-end (needs a configured model
and a person to approve), and any native-client tools screen (the API above is the contract;
the web screen under `src/tools.js` is the reference client).
