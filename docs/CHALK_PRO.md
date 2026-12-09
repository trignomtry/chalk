# Chalk Pro: tiers, entitlements, limits and model routing

Chalk is open to anyone who can sign in. **Chalk Pro is invite-only**: higher usage limits, more
capable models and Build Pro (the desktop coding agent). There is no purchase and no self-service
upgrade; the owner invites people by username. Everything here is enforced on the server. Clients
(web, iPhone, Mac) only display what `GET /api/plan` says, and nothing a client sends, such as a
header, a query parameter or a body field, can change a plan.

| Concern | Where |
|---|---|
| Who the owner is, tiers, features, invites, audit log, admin API, `require_feature` | `src/entitlements.rs` |
| Limits per plan, counters, meters | `src/usage.rs` |
| Model routing by operation and plan | `src/routing.rs` |
| Shared hot-reloaded JSON files | `src/hotfile.rs` |
| Settings → Plan and the owner's panel | `src/pro.js` |

## Tiers and features

| Tier | Label | Who |
|---|---|---|
| `free` | Chalk | Everyone who is signed in |
| `pro` | Chalk Pro | The owner (implicitly), and anyone with an **active, unexpired invite** |

A feature is something only some tiers include. Today every feature needs Pro:

| Feature id | Meaning |
|---|---|
| `buildPro` | Build Pro: the desktop coding agent and its quotas |
| `advancedModels` | The more capable models and larger budgets configured for Pro in `routing.json` |
| `higherLimits` | The `tiers.pro` limits in `limits.json` |

To add one: add a variant to `Feature`, give it a `min_tier`, and guard its handler with
`entitlements::require_feature`. Nothing else in Chalk compares a tier or a username.

**The owner** is `trignomtry`, defined once as `entitlements::is_owner` (the constant
`OWNER_USERNAME`). The owner is Pro without an invite, is never limited, may use the admin API and
may change the server-wide model engine. There is nothing else to configure.

## Invites and the owner's operations

An invite is keyed by lowercase username and can be created before the person has signed up: it
applies the moment an account with that username exists. States:

| Status | Tier the person is on | How it changes |
|---|---|---|
| `active` (not expired) | Pro | `invite` |
| `active`, past `expiresAt` (shown as `expired`) | Free | renew with `invite` again, or `update` the expiry |
| `suspended` | Free | `suspend`; `reinstate` undoes it |
| `revoked` | Free | `revoke`; a new `invite` brings the person back |

Suspending, revoking or letting an invite expire takes effect on the person's **next request**.
Long-running work (a Build Pro task, a heartbeat) can poll `st.entitlements.is_active_pro(user)`
and stop as soon as it turns false; `require_feature` answers `403 pro_suspended` (suspended) or
`403 pro_required` (never invited, revoked, expired).

### In the app

Settings → **Plan** shows the person's plan. For the owner it also shows the invitation panel:
invite by username (with an optional note), the invitees with their live usage today, Suspend,
Reinstate, Revoke and the audit log.

### With the API (owner session, cookie or `Authorization: Bearer`)

```bash
H='Authorization: Bearer <owner session id>'
curl -H "$H" localhost:32786/api/admin/pro                                  # invites + live usage
curl -H "$H" -d '{"username":"ada","note":"beta","expiresAt":1893456000}' localhost:32786/api/admin/pro/invite
curl -H "$H" -X POST  localhost:32786/api/admin/pro/ada/suspend             # or reinstate / revoke
curl -H "$H" -X PATCH -d '{"overrides":{"daily":{"chatMessages":5000}}}' localhost:32786/api/admin/pro/ada
curl -H "$H" localhost:32786/api/admin/pro/ada/usage
curl -H "$H" 'localhost:32786/api/admin/pro/audit?username=ada&limit=50'
```

Full request and response shapes are in `docs/API_SURFACE.md`. Every other account gets `403
owner_only` for all of these, before the path or body is read.

### `data/entitlements.json` (`CHALK_ENTITLEMENTS`)

Created on first start, mode `0600`, written atomically, held in memory, and re-read within a couple
of seconds if you edit it by hand (an invalid edit keeps the previous invites and logs a warning; an
invalid file at start-up is an error so invites are never silently dropped).

```jsonc
{
  "version": 1,
  "invites": {
    "ada": {
      "tier": "pro", "status": "active",            // active | suspended | revoked
      "invitedBy": "trignomtry", "invitedAt": 1700000000,
      "note": "beta tester",
      "expiresAt": null,                            // Unix seconds, or null for never
      "suspendedAt": null, "revokedAt": null,
      "overrides": null,                            // sparse limits, e.g. {"daily":{"chatMessages":5000}}
      "history": [ { "at": 1700000000, "by": "trignomtry", "action": "invite", "detail": {} } ]
    }
  },
  "audit": [                                        // append-only, every admin action
    { "seq": 1, "at": 1700000000, "by": "trignomtry", "action": "invite", "username": "ada", "detail": {} }
  ]
}
```

## Usage limits per plan (`data/limits.json`, `CHALK_LIMITS`)

The top-level sections (`daily`, `monthly`, `caps`, `build`) are Chalk's own (Free) limits. `tiers.pro`
is an overlay with the same shape:

* a value replaces the base value for Pro people;
* `null` inherits the base value;
* a field missing from the file takes the built-in Pro default (so editing one number never resets
  the rest);
* `0` turns a limit off (unlimited) for that plan, except for the **Pro-only** metrics (see below).

An invite's `overrides` are applied last (same shape, sparse, validated when set). Per-person
overrides only apply while the person is on Pro. `unlimitedUsers` and `tiers` cannot be set from an
overlay or an override. The file is created with every default, reloaded within seconds, and an
invalid edit (bad JSON, a wrongly typed overlay) keeps the previous limits.
A `limits.json` written by an earlier Chalk gains the settings it lacks (the Pro overlay, the new
metrics) at the next start, with everything you had set left as it was; `routing.json` does the same.

Code asks `UsageStore::limits_for(user)` for a person's limits (`limits()` still returns the base,
Free, limits). `check`, `consume` and `snapshot` resolve per person themselves.

### The limits

Per day unless noted. "Free" is the base value, "Pro" is the built-in `tiers.pro` default.

| Metric id | Counts | Free | Pro |
|---|---|---:|---:|
| `chatMessages` | Messages sent in chat | 400 | 2,000 |
| `modelTokens` | Estimated model tokens: chat, memory, heartbeats, Today, browser, Build | 2.5M | 12.5M |
| `modelTokens` (month) | the same, per calendar month | 50M | 250M |
| `webRequests` | Web searches and page reads | 600 | 3,000 |
| `browserTasks` | Browser sub-agent tasks | 40 | 200 |
| `images` | Photos attached to messages | 80 | 400 |
| `memoryOps` | Memory searches and consolidation passes | 300 | 3,000 |
| `buildGenerations` | Chalk Build code generations | 30 | 150 |
| `buildCompiles` | Chalk Build compiler runs | 100 | 500 |
| `buildRuns` | Chalk Build application runs | 10,000 | 50,000 |
| `buildAiCalls` | Model calls made by running apps | 1,000 | 5,000 |
| `buildProTasks` | Build Pro tasks started | not included | 100 |
| `buildProMinutes` | Active Build Pro agent minutes | not included | 600 |
| `buildProCommands` | Commands a Build Pro agent runs | not included | 5,000 |
| `buildProModelTokens` | Model tokens used by Build Pro | not included | 25M |
| `buildProModelTokens` (month) | the same, per calendar month | not included | 500M |

Standing caps (`caps`, per person): follow-ups 200 / 1,000, apps 100 / 500, waiting proposals
10 / 25, storage per app 5 MB / 25 MB, total app storage 64 MB / 512 MB, schedules per app 10 / 25,
notifications per app per day 12 / 30. Per-run Build resources (`build`): fuel 1.5B / 4B, memory
64 / 128 MB, CPU 10 / 20 s, run deadline 120 / 240 s, host calls 400 / 1,000, AI calls per run 8 / 20,
AI input 16k / 48k characters, AI output 6k / 16k characters, source 128 / 256 KB, compile 120 / 240 s,
generation attempts 3 / 5.

**Pro-only metrics** (`buildPro*`): the Free column is `0`, which here means *not part of the plan*,
not *unlimited*. A person whose plan lacks `buildPro` is refused for these metrics whatever the
numbers say (`403 pro_required`), and their meters are not listed in `GET /api/usage` or
`GET /api/plan`. For Pro, `0` still means unlimited.

Counting is server-side and keyed by account, so one quota covers every client. Refusals are `429
usage_limit {metric, window, limit, used, resetsAt}`, also inside chat streams (the `error` event
carries the same fields).

### Meters per metric

Model traffic is counted by a `Meter` attached to the `ModelClient`, under a single metric, so
different operations are accounted separately: chat, memory, heartbeat, Today, browser and Build
use `modelTokens`; Build Pro uses `buildProModelTokens`. A route's `tokenWeight` multiplies what the
meter counts. Memory searches and consolidation passes are counted as operations under `memoryOps`
by the code that performs them (`st.usage.consume(user, Metric::MemoryOps, 1)`).

## Model routing (`data/routing.json`, `CHALK_ROUTING`)

Which model serves a request depends on the **operation** and the person's **tier**. The file is
created with every default on first start and reloaded within seconds; an invalid edit keeps the
previous routes. It holds no secrets: provider API keys (`OPENCODE_API_KEY`, `MODEL_API_KEY`) stay in
the environment and are never written to this file or sent to a client.

```jsonc
{
  "aliases": { "chalk-chat": "chat", "chalk-memory": "memory", "chalk-heartbeat": "heartbeat",
               "chalk-today": "today", "chalk-browser": "browser", "chalk-build": "build",
               "chalk-build-pro": "buildPro" },       // alias -> operation id; null removes one
  "routes": {
    "chat": {
      "free": { "model": null, "maxTokens": null, "think": null, "tokenWeight": null, "provider": null },
      "pro":  { "model": null, "maxTokens": 16384, "think": null, "tokenWeight": null, "provider": null }
    },
    "memory": { "free": { ... }, "pro": { ... } },
    "heartbeat": { ... }, "today": { ... }, "browser": { ... }, "build": { ... }, "buildPro": { ... }
  }
}
```

| Operation | Used for | Counted under |
|---|---|---|
| `chat` | Chat with Chalk (and everything that calls `model_for_user`) | `modelTokens` |
| `memory` | Memory searches, summaries, consolidation | `modelTokens` |
| `heartbeat` | Proactive wake-ups and follow-ups | `modelTokens` |
| `today` | Today briefing and interest feed | `modelTokens` |
| `browser` | The browser sub-agent | `modelTokens` |
| `build` | Chalk Build generation and app AI calls | `modelTokens` |
| `buildPro` | Build Pro, the desktop agent (Chalk Pro only) | `buildProModelTokens` |

A route is a set of optional overrides of the server's model client; `null` or missing means "use
the server's setting":

| Field | Meaning |
|---|---|
| `model` | Model id for the provider in use |
| `maxTokens` | Longest answer, 512 to 32768 |
| `think` | `off`, `low`, `medium` or `max` |
| `tokenWeight` | Quota tokens counted per estimated token (2 counts double) |
| `provider` | `opencode`, `ollama` or `mistralrs`, used only when that engine is enabled and configured on this server; otherwise the server's engine is kept |

Like the limits file, a field the file does not mention keeps its built-in default.

**Safe by default.** No default route names a model, so until you pick one Pro people use the server's
model (with longer answers for chat, browser, Build and Build Pro) and Free people are unchanged. A
route that names a model wins over a person's own Ollama choice.

**Picking a stronger model for Pro.** Name it for the operations that matter, for the engine you
run, e.g. with OpenCode Go:

```jsonc
"chat":     { "pro": { "model": "<a stronger OpenCode Go model id>" } },
"buildPro": { "pro": { "model": "<a coding-strength model id>", "think": "max" } }
```

Save the file; it applies within seconds with no restart. To use another engine for a route, set its
`provider` (and `model`); the API key for that engine comes from the environment as always. A
`tokenWeight` above 1 makes a costlier model count for more of the quota.

### In code

* `AppState::model_for_operation(user, Operation, selected) -> ModelClient`: the server's model with
  the route for the person's tier applied and a meter on the operation's metric. `model_for_user`
  is the `Chat` route.
* `AppState::model_for_alias(user, "chalk-build-pro") -> Option<(Operation, ModelClient)>`.
* `routing::apply_route(base, &route, engine)` and `routing::resolve_alias(&table, alias, tier,
  base, engine)` are the pure functions underneath (no files, no meter).
* The server's engine and model are owner-only to change: `POST /api/models/provider`,
  `/api/models/select` and `/api/models/install` answer `403 owner_only` to everyone else, so a
  client cannot bypass routing.

## Behaviour summary

| Situation | Result |
|---|---|
| Signed out, any Pro or admin endpoint | `401` |
| Signed in, never invited, Pro feature | `403 pro_required` ("... invite-only") |
| Pro, suspended | `403 pro_suspended`; limits and models revert to Chalk's own on the next request |
| Revoked or expired | `403 pro_required`, Free from the next request |
| Non-owner, any admin or model-switching endpoint | `403 owner_only` |
| Free, Build Pro metric or model client | `403 pro_required` (not a 429) |
| Any plan, quota used up | `429 usage_limit` |
| Owner | Pro, never limited, may do everything above |

## Known gaps

* `life_tools.rs` still reads the follow-up cap with `st.usage.limits().caps.active_followups`, which
  is the base (Free) cap even for Pro people. It should read `st.usage.limits_for(&ctx.username)`.
* `heartbeat.rs` and `daily.rs` still call `model_for_user` (the chat route); they should call
  `model_for_operation(user, Operation::Heartbeat | Operation::Today, ...)` to be routed and
  metered as their own operations.
* Build Pro itself (its endpoints and the OpenAI-compatible proxy on `model_for_alias`) is not part
  of this change; guard its handlers with `require_feature(st, &headers, Feature::BuildPro)` and meter
  them with the `buildPro*` metrics.
