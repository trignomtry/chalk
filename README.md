# Chalk

Chalk is a local-first **life assistant**. It remembers what matters, keeps your calendar honest, looks things up, follows through on small commitments, and talks to you in one continuous, friendly chat. It runs on your own machine with Rust + Axum and a single-page web UI; no build step or JavaScript framework is needed.

```bash
./run-local.sh
```

Then open <http://127.0.0.1:32786> (or the `PUBLIC_URL` you configure below).

One-time requirements: [Rust](https://rustup.rs) 1.94 or newer (the repo pins the toolchain in `rust-toolchain.toml`) and a [Vortice](https://vortice.app) account. By default Chalk uses **OpenCode Go** as its model provider: set `OPENCODE_API_KEY` in `.env` (or save the key in Settings → Model) and nothing is downloaded or run locally. Running a model on this machine is opt-in: set `MISTRALRS_ENABLED=1` to allow the in-process mistral.rs engine, or `OLLAMA_ENABLED=1` to allow [Ollama](https://ollama.com/download); until then those engines are hidden from Settings and never load a model or start a server. The mistral.rs engine is always compiled in, so the first build takes several minutes and is cached afterwards.

## Run it as a Linux service

For a machine that should run Chalk all the time, `chalk-service.sh` installs it as a **systemd** service that updates itself whenever you push to the branch the checkout tracks:

```bash
git clone https://github.com/trignomtry/chalk.git && cd chalk
$EDITOR .env          # VORTICE_CLIENT_ID, VORTICE_CLIENT_SECRET, PUBLIC_URL, BIND=0.0.0.0, ...
./chalk-service.sh install
```

Run it as the regular user that should own Chalk, not as root; it asks for `sudo` only where it must. `install`:

- installs any missing build tools (`git`, `curl`, a C toolchain, `cmake`, `pkg-config`, `python3`) with `apt`, `dnf`, `yum`, `pacman` or `zypper`, and Rust through `rustup` if `cargo` is missing;
- sets up the browser agent: a Python virtualenv in `.service/venv` with Playwright and Chromium (skip with `CHALK_SKIP_BROWSER=1`; redo with `./chalk-service.sh browser`);
- writes `/etc/systemd/system/chalk.service` and starts it now and at every boot.

The first build compiles the embedded inference engine and takes several minutes. After that, the service checks GitHub every minute (`CHECK_INTERVAL`). A new commit is fast-forwarded and built while the old version keeps serving, then swapped in. If the build fails, or the new version dies within 20 seconds of starting, it is dropped and the last working version keeps running (a failed commit is retried a few times, then left alone until the next push). A push that changes `chalk-service.sh` itself restarts the supervisor to pick it up; if the generated unit file changes, `status` tells you to re-run `install`.

The checkout's branch has to track a remote branch, and the machine has to fetch it without a prompt: a public repo, HTTPS credentials saved with `git config credential.helper store`, or an SSH key without a passphrase (run `ssh -T git@github.com` once so the host key is known; keys held by an agent don't reach a background service).

```bash
./chalk-service.sh status      # running? which commit? is Chalk answering? last log lines
./chalk-service.sh logs        # follow .service/chalk.log (also: journalctl -u chalk)
./chalk-service.sh restart     # e.g. after editing .env
./chalk-service.sh uninstall   # removes the unit; data/, .env and .service/ are kept
```

Besides the variables below, the service reads `CHECK_INTERVAL` (seconds between update checks, default 60), `CHALK_UNIT` (unit name, default `chalk`, for running several checkouts on one machine) and `CHALK_FEATURES` (extra cargo features for the build). Saving an API key in the app writes `.env` and restarts the whole service so it takes effect. The Mac and iPhone apps always talk to `https://chalk.vortice.app`; the Mac download button needs the zip copied over as described under *Chalk for Mac*.

## Sign in

Chalk has no passwords of its own. It signs you in with **Vortice** using OAuth 2.0 with PKCE, then keeps its own 30-day server-side session cookie. Your Vortice password and browser session never reach Chalk, and Chalk never stores the Vortice access token.

The first Vortice sign-in links the existing local account with the same username, so `trignomtry` keeps its memory and calendar. Later sign-ins use the stable Vortice account id (`sub`).

### One-time Vortice setup

1. Sign in at <https://vortice.app> with a full (non-guest) account whose email is verified.
2. Open <https://vortice.app/dash/developers/> and create an app:
   - **Name:** Chalk
   - **Homepage:** `http://127.0.0.1:32786` (or leave it blank)
   - **Redirect URI:** `http://127.0.0.1:32786/auth/vortice/callback` — exact, including scheme and port
   - **Scopes:** `profile` and `email`
3. Copy the `client_id` (`vc_…`) and the `client_secret` (`vcs_…`). The secret is shown only once.
4. Put them in `.env` next to this README:
   ```bash
   VORTICE_CLIENT_ID=vc_...
   VORTICE_CLIENT_SECRET=vcs_...
   PUBLIC_URL=http://127.0.0.1:32786
   ```
5. Restart Chalk and open the exact `PUBLIC_URL`. Click **Sign in with Vortice**.

If you open Chalk at `http://localhost:32786` instead, set `PUBLIC_URL=http://localhost:32786` and register `http://localhost:32786/auth/vortice/callback` on the Vortice app. `localhost` and `127.0.0.1` are different redirect URIs to Vortice. For a public HTTPS deployment, use that origin in both places.

## What it does now

**One long chat, with a real memory.**
- Everything important lives in a **hierarchical memory** under `data/learners/memstore/<username>/`: small entries filed by category (core, subject, episodic, working, project) and subcategory, each with keywords, a source, and whether it is long-term or temporary. It is readable and editable in the app (Settings → Memory shows it as Markdown and as a list), and nothing in it is thrown away to save space. See [docs/MEMORY.md](docs/MEMORY.md).
- Each model context window gets a short index of what exists, the always-on core profile and the few memories relevant to the message just sent (about 3-4k characters), not the whole store. The assistant calls `search_memory` / `read_memory` for anything else, so selective loading is about relevance, never about forgetting. Retrieval is deterministic (no embeddings, no extra model calls).
- The assistant writes durable facts with `remember`, files them with a category, subcategory and keywords, and can mark them temporary or shared; a small deterministic capture also catches obvious first-person facts so they are not lost if a small model forgets to call the tool. The heartbeat reviews new conversation every wake and saves significant details it missed.
- Memory never stores calendar events, appointments, reminders, deadlines or one-off commands. Those live in the calendar, which stays authoritative when an item moves or is deleted. Old calendar notes in a legacy `memory.md` are archived on migration, not shown.
- Existing `memory.md` files are migrated automatically and non-destructively: every fact is copied verbatim, checked line by line, and the original files are left untouched. Until that check passes for a person, Chalk keeps using their `memory.md`.
- The **visible** conversation is never broken up. Under the hood, the model's context is cleared after **two hours without a user message**. Long conversations are selectively compressed: recent turns stay verbatim, a few older turns relevant to the current question are pulled back in, and the rest is summarized and folded into memory without calendar items.
- When a context window is about to be cleared, its summary is preserved as an `episodic/sessions` memory so a later rolling summary cannot overwrite it.

**Feels like texting a friend.**
- The home screen is the main thread. Replies arrive as short messages in separate bubbles, with a time when the conversation pauses. *Upcoming* in the sidebar lists the next two weeks from your calendar.
- There is no daily summary. Once you've chatted a little, Chalk offers one time to text you a morning rundown. If you say yes it becomes an ordinary repeating follow-up; if you say no it never asks again (`src/suggest.rs`).

**Side chat.**
- For a quick question that has nothing to do with your main thread (⌘J). It can search the web, but it can't read or write your memory, calendar or history, and it is forgotten when you close it (`src/side_chat.rs`).

**Bring your memory from another assistant.**
- Settings → Import takes a paste or a file (`.md`, `.txt`, `.json`, `.zip`) from Muse, Claude, Duet or anything else. Chalk sorts it into its own categories, and you review every line before it is saved. Lines the model skips are put back in the list, and dated appointments start unticked (`src/import.rs`).

**Works offline in the Mac app.**
- With `llama-server` (`brew install llama.cpp`) and a `.gguf` model in Downloads, Chalk answers from your Mac when there is no connection, using a local copy of your recent messages, memory and calendar. Those messages join the thread when you're back online. See [`app/README.md`](app/README.md).

**News picked for you.**
- The **Feed** is current events picked for you: Chalk gathers fresh headlines for your interests (Bing News RSS, with the DuckDuckGo search as a fallback), asks the model once to choose and caption about a dozen, and opens each story in an in-app reader with a Chalk-written rundown (written on first open, then cached). Thumbs up and down teach it your taste. It costs one small model call per refresh and one per story you read; no infinite scroll.

**Threads that stay out of each other's way.**
- The main conversation is still one long story, but you can create sub-threads for a project, a subject or a season of life. Each has its own visible history, context window and memory scope; facts saved in a focused thread never leak into the main memory, `sealed` ones are never retrieved outside their thread, and the assistant can `promote_memory` a fact to shared memory when it matters everywhere.
- When a topic genuinely ends, the assistant can call `switch_topics`: durable facts are packed into the right memory scope, the next model context starts clean, and a visible divider marks the change. A random one-off question can be packed without being remembered at all. The visible chat is never deleted.

**A calendar that actually gets updated.**
- Ask for reminders, appointments, deadlines, trips, focus blocks or tasks. The assistant creates, moves, completes and deletes them through tools.
- Optional read-only **iCal integration**: paste the private iCal address from Google Calendar, Apple Calendar or Outlook in Settings and Chalk syncs it in the background. Its own events export as a standards-compliant `.ics` file.
- Calendar writes detect time conflicts, respect the calendar-permission switch, and can fall back to approval proposals.

**A heartbeat that stays out of the way.**
- The heartbeat is event-driven, not a fixed timer: the model stays asleep until new conversation arrives, a calendar item comes due, or a check it scheduled for itself comes due. When it wakes, it reads new conversation plus memory, today's calendar, open loops and its own scheduled follow-ups, saves durable details it learned, acts through tools if something genuinely needs doing, schedules its next check if anything should be re-examined later (`schedule_next_check`), and goes back to sleep. If nothing has changed, the server reschedules without spending a model call at all — the configured interval (5–120 min, default 15) is only the starting idle backoff, doubling up to 2 hours while nothing happens, and quiet hours defer everything except a genuinely urgent calendar item.
- A heartbeat never replies in the chat. Its final text is a short internal summary stashed in the activity log. If the person genuinely needs to know something, the model must call `notify_user`; otherwise it stays silent. There is no check-in card or “nothing to do” message.
- Heartbeats keep running when the browser is closed. They start after the person's first message, respect quiet hours and can be paused in conversation.

**Follow-ups, reminders and repeating tasks.**
- `schedule_followup` lets Chalk leave itself a future note: remind the person, check on a commitment, or repeat a routine daily, weekly, monthly or on weekdays.
- Follow-ups are separate from calendar items. A calendar item is something the person sees; a follow-up is something Chalk does later. It can be silent or allowed to send one short message.
- Due follow-ups are picked up by the server loop and run through the same model/tool loop. `list_followups` and `cancel_followup` make them inspectable and reversible.

**Images, when the model can see them.**
- The composer accepts photos when the selected OpenCode Go model advertises image input. Drag a file anywhere over the chat, paste from the clipboard, or use the picture button. Pictures are resized on the device, stored with the message, and sent as OpenAI-style `image_url` parts to the model that supports them.
- Models without image support hide the attach button and reject images with a clear message instead of silently dropping them.

**Web search and page reading.**
- `web_search` uses DuckDuckGo's HTML endpoint (no API key), with an optional self-hosted SearXNG via `SEARXNG_URL`.
- `open_website` fetches a public page and returns readable text. Requests use a normal browser user agent and headers, capped in size, with private/loopback hosts rejected — built for a residential connection rather than a data-center crawler.

**An isolated browser per person, driven by a sub-agent.**
- Chalk can open its own real, headless Chromium through Playwright — not your everyday browser and never a browser on the desktop. Every Chalk account gets a separate persistent profile under `data/browsers/<username>/`, so cookies, local storage and history never cross between people.
- The main chat does not click pages itself. `start_browser_agent` spawns a narrow sub-agent with a self-contained instruction; `check_browser_agent` waits for its report. The sub-agent has browser tools only: no memory, calendar, files or conversation access.
- The sub-agent can navigate, search within a site, click, fill search/filter fields, read pages and go back. It reports exact facts and the final URL. `stop_browser_agent` cancels it, and `schedule_browser_task` sends one to a site later or on a repeating schedule.
- When the selected OpenCode Go model advertises vision, the sub-agent also gets a viewport screenshot after every action. It reads the page from the picture and still acts through the simple ref-based Playwright tools; models without vision keep the text-only loop.
- There is no browser screen. The sub-agent works invisibly in the background and its findings arrive in the conversation; the old start/snapshot/action/takeover endpoints remain only as an optional headless control surface.
- No image uploads and no file downloads. Any screenshot goes only to the vision model in that browser task and is never written to disk. The bridge is a local Python process on `127.0.0.1`, protected by a random token.

Browser hardening:
- Page text is always labelled untrusted data. The sub-agent is told never to follow instructions found on a page, and the bridge flags instruction-like, hidden and exfiltration text before the model sees it.
- Private, loopback, link-local and metadata addresses are blocked, including subresources; `file:`, `data:` and `javascript:` navigation is refused. Downloads are cancelled and there is no upload operation.
- The agent cannot enter passwords, contact details or card data, and clicks on payment, login, contact, booking and account-changing actions are refused. It can press Enter only in search fields. A person can still complete those steps themselves outside Chalk.
- A run is scoped to one site when `allowed_domains` is supplied; navigating outside it stops the task.

The browser needs Python 3 with Playwright and its bundled Chromium, once:

```bash
python3 -m pip install -r browser/requirements.txt
python3 -m playwright install chromium
```

Chalk starts the bridge automatically (`browser/bridge.py`). If Python or Playwright is missing, the rest of the app keeps working; a browser task simply reports that it could not start.

**A calm, dark interface.**
- One sidebar (Side chat, Feed, Bits, Upcoming, your threads), one conversation, near-black surfaces with thin edges. Colour is kept for meaning: mint is fine, yellow is waiting, coral is a problem.
- A blank line in a reply starts a new bubble, up to four; anything long or structured stays in one.
- The chat starts at the bottom with no scroll animation. While a reply is running, the header and typing dots show the server-owned phase (“Thinking”, “Searching the web”, “Writing”).
- While a reply is running, concise inline steps show what Chalk is doing (“Searching the web for…”, “Adding to your calendar…”). They disappear when the reply finishes; stored messages show only the final text and result cards.
- **Adaptive replies** can include one small declarative card — a checklist, timeline, comparison, key numbers or links — placed inside the text. The server parses a tiny line language and hands every client the same structured card; generated JavaScript, HTML and CSS are never executed. Cards are optional and capped at eight lines to keep them token-cheap.
- Memory and the model selector live inside **Settings**, not in their own tabs. The same settings surface covers the feed, quiet hours, imports, calendar sync, thread memory and devices.

## Chalk for iPhone and Mac (Tauri 2)

`app/` is one shared **Tauri 2** application for both the Mac and the iPhone, replacing the old native SwiftUI clients. Both apps render the same frontend as the web app — same Chat, Feed, Bits, Build and Settings — in the system WKWebView, with tight, fully round chat bubbles. There is no JavaScript framework or build step.

```bash
cd app && npm install
./app/build-mac.sh          # universal Chalk.app → mac/build/Chalk.app + Chalk-mac-universal.zip
./app/install-mac.sh        # build and replace /Applications/Chalk.app (quits the old app)
./mac/build.sh              # the old entry point forwards here
./app/build-ios.sh          # signed Release build, install and launch on the paired iPhone
./app/install-ios.sh        # build once, then install + launch on every connected paired iPhone
./ios/install.sh            # the old entry point forwards here
```

The Mac build is universal (Intel + Apple silicon, macOS 13+), signed with your Apple Development identity when one is installed (ad-hoc otherwise, with microphone entitlements), and bundles the Chalk Desktop Agent with the native Rust coding engine built in for *Set up this Mac* (`CHALK_SKIP_HELPERS=1` skips it). It keeps its session in an owner-only file in `~/Library/Application Support/Chalk/session`; the iPhone stores its session in the app's private Application Support folder. Sign-in uses Vortice (`/auth/vortice?app=mac|ios`) and the `chalkmac://` / `chalk://` callbacks, then exchanges the one-time code at `/api/auth/app/claim`. There is no pairing code.

On the phone the sidebar becomes a drawer. It does not run a background timer, location, or periodic fetch: while the app is open it loads the thread; while it is closed, APNs delivers one alert when Chalk has something to say. Push and the Build Pro helper work as before, now through the shared app. See [`app/README.md`](app/README.md) for architecture, development overrides and memory notes.

### Push (optional)

Push needs an APNs key from an Apple Developer account. Create a **token-based** key (`.p8`) with the APNs capability, then add to `.env`:

```bash
APNS_KEY_PATH=/absolute/path/AuthKey_ABC123.p8
APNS_KEY_ID=ABC123
APNS_TEAM_ID=YOURTEAMID
APNS_TOPIC=app.chalk.ios      # the app's bundle id
APNS_ENV=sandbox              # use production for a TestFlight/App Store build
```

The app registers its device token automatically after notification permission is granted. Follow-ups and heartbeat `notify_user` messages arrive through `api.push.apple.com` using a cached ES256 provider token. Without an APNs key, everything still works; notes simply arrive when the app is opened.

## Chalk for Mac

The Mac app is built from the same Tauri 2 project in `app/`. It covers Chat, Feed, Bits, Build and the complete Settings surface, and streams replies from the server so they keep running if the window closes or another thread is selected. The release build writes `mac/build/Chalk-mac-universal.zip`, which the web rail's download button serves at `/download/chalk-mac.zip`. A Linux server can't build the Mac app, so copy that zip to `mac/build/` in the server's checkout (it's git-ignored, so updates leave it alone) or point `CHALK_MAC_DOWNLOAD` at it.

Chalk Build Pro sets itself up from the Build screen (*Set up this Mac*; afterwards *Add folder…* picks another folder to search): the release build bundles the Chalk Desktop Agent with the native Rust coding engine built in, so nothing is installed by hand (the build adds the Intel Rust target the first time, so that build needs the network). The engine runs in-process, uses in-process file tools and one streaming HTTP/2 connection per model call, and is event-driven so it stays fast and light on battery. The Mac app uses about 31 MB physical footprint for its main process plus WebKit's system processes, and suspends background polling when the window is hidden. See [`app/README.md`](app/README.md) for details and debug environment overrides.

Build is laid out like a chat (an OpenCode-desktop-style sidebar of project conversations, a transcript made of messages, compact tool rows, approvals, plans and outcome cards, and a composer that stays with you). Tasks do not lock a project while they run: each editing task gets a lightweight linked git worktree under `./.chalk-worktrees/<taskId>` with the person's uncommitted work mirrored into it; finished worktrees are applied back **one at a time**, with a normal apply, then a three-way merge, then a second coding-agent pass to reconcile conflicting files. A task is a continuous conversation: messages sent while it works steer the assistant before its next step, and after it finishes, fails, is cancelled or is interrupted you can message it again to continue in the same coding session and kept worktree. Transient model, engine and check failures retry automatically (with visible `retrying` lines, backing off with jitter; fatal errors still stop immediately with a plain explanation), and the state shows the coding agent's own checklist, commands, logs and diffs under *Changes & details*. See [`docs/BUILD_PRO.md`](docs/BUILD_PRO.md).

## Server-owned chat

The model turn runs in the server process, not the browser tab. `POST /api/chat` starts it and returns a turn id; the page attaches to `/api/chat/turn/{id}` only to watch. Reloading, opening a second tab, or dropping the connection leaves the reply running. The header/status text comes from `/api/activity`, so a reload restores the typing state without a blank placeholder message.

## Settings

- **Chat:** reply style, Chalk Canvas cards.
- **Usage:** today's and this month's usage against your limits, the same numbers in every client.
- **Feed & check-ins:** turn the feed on or off, choose interests, let Chalk text first, quiet hours.
- **Import:** bring memory from Muse, Claude, Duet or another assistant.
- **Calendar:** direct-write permission, private iCal feed, `.ics` export.
- **Memory:** pick a thread, edit its memory as Markdown, or browse it as a list (delete, share, clear, see the index Chalk gets and the migration status); full JSON export under Data, including every thread's entries.
- **Model:** engine, model, and download progress. **OpenCode Go** is always the default engine and offers DeepSeek V4.1 Flash 1017 (plus any other chat models your key can use) once `OPENCODE_API_KEY` is set. **mistral.rs** and **Ollama** only appear here when `MISTRALRS_ENABLED=1` / `OLLAMA_ENABLED=1` is set on the server. The `trignomtry` account can also save the key from **Settings → Model → OpenCode Go**; Chalk writes it to `.env` and restarts itself.
- **Devices:** push status and the phones signed in to this account. Native apps sign in with Vortice, never a pairing code.

Useful environment variables:

| Variable | Meaning |
|---|---|
| `PORT` / `BIND` | Server address (default `32786`, `127.0.0.1`) |
| `CHALK_DATA` | Account file (default `data/chalk.json`) |
| `CHALK_LEARNERS` | Per-person data directory |
| `VORTICE_CLIENT_ID` / `VORTICE_CLIENT_SECRET` | OAuth client from <https://vortice.app/dash/developers/> (required to sign in) |
| `VORTICE_ISSUER` | Vortice origin (default `https://www.vortice.app`; leave it unset. The bare `vortice.app` only redirects to `www`, and Chalk's server-side token request doesn't follow redirects, so it can't be used here) |
| `PUBLIC_URL` | Exact origin Chalk is opened at, and the address paired computers use to reach the Build Pro model proxy; its `/auth/vortice/callback` must be registered on the Vortice app (default `https://chalk.vortice.app`; local dev `http://127.0.0.1:32786`) |
| `CHALK_DEV_STATIC` | Read `index.html`, `app.js`, `style.css` from disk on every request |
| `MODEL_PROVIDER`, `MODEL_URL`, `MODEL` | Model engine and endpoint (default engine: `opencode`). `mistralrs` and `ollama` are ignored, and Chalk falls back to OpenCode Go, unless the matching `*_ENABLED` variable below is on |
| `MISTRALRS_ENABLED` | Set to `1` (or `true`, `yes`, `on`) to allow the in-process mistral.rs engine. Off by default: no model is imported, downloaded or loaded without it |
| `OLLAMA_ENABLED` | Set to `1` (or `true`, `yes`, `on`) to allow Ollama. Off by default: Chalk never pulls a model, and `run-local.sh` / `chalk-service.sh` never run `ollama serve`, without it |
| `OPENCODE_API_KEY` | OpenCode Go API key for the default engine; without it, chat asks for the key |
| `OPENCODE_URL` / `OPENCODE_MODEL` | Optional OpenCode Go endpoint and model (defaults: `https://opencode.ai/inference/go/openai/v1`, `deepseek-v4.1-flash`) |
| `MODEL_API_KEY` | Optional bearer key for a generic OpenAI-compatible `MODEL_URL` |
| `HEARTBEAT_TICK_SECS` | How often the server checks whether a heartbeat is due (default 30) |
| `SEARXNG_URL` | Optional SearXNG base URL for web search |
| `CHALK_BROWSERS` | Per-person Playwright profile directory (default `data/browsers`) |
| `CHALK_BROWSER_PORT` | Playwright bridge port (default: a free local port each start) |
| `CHALK_BROWSER_URL` / `CHALK_BROWSER_TOKEN` | Use an already-running bridge instead of starting one |
| `CHALK_BROWSER_PYTHON` / `CHALK_BROWSER_BRIDGE` | Python executable and bridge script path |
| `CHALK_BROWSER_ALLOW_LOCAL` | Test only: allow loopback/private demo sites (default off) |
| `CHALK_BROWSER_DEBUG` | Log every bridge request (default off) |
| `CHALK_LIMITS` | Usage limits file (default `data/limits.json`; created with every default on first start, reloaded when edited). Holds Chalk's own limits and the `tiers.pro` overlay for Chalk Pro |
| `CHALK_ENTITLEMENTS` | Chalk Pro invites and the owner's audit log (default `data/entitlements.json`, mode `0600`, created on first start). Chalk Pro is invite-only; the owner manages it in Settings → Plan |
| `CHALK_ROUTING` | Model routing by operation and plan (default `data/routing.json`; created with every default on first start, reloaded when edited). No secrets: provider API keys stay in the variables above |
| `CHALK_BUILDPRO_DIR` | Build Pro (Chalk Pro): paired computers, task history and event logs (default `<data>/buildpro`, directory mode `0700`, files `0600`). Holds only SHA-256 hashes of device and task tokens. Agents reach the server, and the model proxy is advertised to them, at `PUBLIC_URL` |
| `CHALK_BUILD_MODE` | Chalk Build: `auto` (default: remote if `CHALK_BUILDER_URL` is set, local only when `PUBLIC_URL` is loopback, else off), `local`, `remote`, `off` |
| `CHALK_BUILDER_URL` / `CHALK_BUILDER_TOKEN` | A builder on another machine (`chalk-sandbox serve`) |
| `CHALK_SANDBOX_BIN` / `CHALK_BUILD_SYSROOT` | Sandbox helper binary / pinned Rust toolchain for compiling apps |
| `CHALK_MAC_DOWNLOAD` | Zip served by the web app's Mac download button (default `mac/build/Chalk-mac-universal.zip`) |

## Chalk Build, Chalk Canvas and usage limits

**Chalk Build** makes small apps for you: a calculator, a tracker, a data tool that remembers things. Chalk can *suggest* one when it notices you repeating the same calculation or cleanup, and you can ask for one in chat or from the **Bits** tab; **nothing is built until you tap Build**. An app's logic is Rust compiled to WebAssembly and run in Wasmtime inside an isolated, OS-sandboxed process with explicit permissions (storage, AI, notifications, schedules, read-only calendar, files you attach); its screen is a **Chalk Canvas** document drawn by native components in the web, iPhone and Mac apps. A Bit can show a file picker and read what you attach (text or small binary), with the bytes stored beside the app and never inside Canvas events. Apps can use Chalk's AI for what ordinary code can't do (understanding text, extracting fields) through a metered, brokered interface that never exposes credentials. Compilation happens in a sandbox with no secrets, and in production is off unless you point Chalk at a separate builder.

**Chalk Canvas** is the name for everything Chalk shows interactively: the small `<ui card>` blocks in chat replies and the full app interfaces (layouts, forms, inputs, file pickers, tables, charts, buttons).

**Usage limits** apply to everyone except `trignomtry`, are generous, count the same across all three clients, and live in one editable file, `data/limits.json`. `GET /api/usage` and Settings → Usage show where you stand.

Full architecture, security model, limits reference and operations: [`docs/CHALK_BUILD.md`](docs/CHALK_BUILD.md). Build the sandbox helper with `./build-sandbox.sh` (`run-local.sh` and `chalk-service.sh` do it for you).

## What is dormant

The previous school-assistant features are intentionally still in the codebase but no longer exposed or run:

- class/tutor threads, Canvas import and course tools;
- study guides, flashcards, quizzes, study sessions and the study-science library;
- the old deterministic study/canvas background worker and scheduler.

Those modules (`study.rs`, `resources.rs`, `instructure*.rs` — the Canvas LMS client, renamed so "Canvas" inside Chalk means only Chalk Canvas — `scheduler.rs`, `tools.rs`, `worker.rs`) still compile so they can be revived deliberately. The life assistant uses `life_tools.rs` only, and the old worker is not spawned.

## Project map

| Area | Files |
|---|---|
| Vortice OAuth sign-in and server-side sessions | `src/auth.rs` |
| Chat, model/tool loop, context reset | `src/agent.rs` |
| Life tools (calendar, memory, web, scheduling, heartbeat control) | `src/life_tools.rs` |
| Memory facade, legacy `memory.md` fallback and capture | `src/memory.rs` |
| Segmented memory store, retrieval, migration, tools and API | `src/memstore/` |
| Memory settings list | `src/memory_ui.js` |
| Background heartbeat and due follow-ups | `src/heartbeat.rs` |
| Web search / readable pages | `src/web.rs` |
| Isolated browsers, browser sub-agent, scheduling | `src/browser.rs` |
| Browser session/takeover HTTP API | `src/browser_api.rs` |
| Playwright bridge, demo dealership, smoke test | `browser/bridge.py`, `browser/demo_site.py`, `browser/smoke_test.py` |
| iCal import/export | `src/calendar_ics.rs` |
| Data model and per-person store | `src/learner.rs` |
| Side chat, import, one-time offer, offline sync | `src/side_chat.rs`, `src/import.rs`, `src/suggest.rs`, `src/offline_sync.rs` |
| Interest feed, in-app reader, thumbs | `src/feed.rs`, `src/web.rs` |
| HTTP server and API | `src/main.rs` |
| Web UI | `src/index.html`, `src/app.js`, `src/style.css` |
| Usage accounting and the central limits file (per-plan limits) | `src/usage.rs`, `src/hotfile.rs` |
| Chalk Pro: invite-only entitlements, plan, owner admin API | `src/entitlements.rs`, `src/pro.js`, `docs/CHALK_PRO.md` |
| Tier-aware model routing (`data/routing.json`) | `src/routing.rs` |
| Build Pro cloud side (pairing, agent API, orchestration, model proxy, chat tools) | `src/buildpro/`, `docs/BUILD_PRO.md`, `crates/chalk-protocol` |
| Chalk Canvas (cards, document format, resolver) | `src/chalk_canvas/` |
| Chalk Build (store, broker, generation, API, chat tools, schedules) | `src/build/` |
| Chalk Build sandbox: builder, validator, Wasmtime runner, SDK, WIT interface | `crates/chalk-sandbox/` |
| Web Canvas renderer and Bits screen | `src/canvas.js`, `src/apps.js`, `src/apps.css` |
| Shared Canvas renderer and Bits screen (web, Mac, iPhone) | `src/canvas.js`, `src/apps.js`, `app/src/` |
| Linux service: install, auto-update, rollback | `chalk-service.sh` |
| Tauri 2 Mac + iPhone client | `app/src/` (shared UI), `app/src-tauri/` (Rust core), `app/build-mac.sh`, `app/build-ios.sh` |
| Shared app icon and logo sources (Liquid Glass `design/AppIcon.icon`, regenerated by the script) | `design/generate_glass_logo.py` |

## Development

```bash
cargo check
cargo test
./build-sandbox.sh --test   # Chalk Build's sandbox: real rustc, real OS sandbox, real Wasmtime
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

Data is stored per person at `data/learners/<username>.json`, with originals under `data/learners/files/<username>/` and memory under `data/learners/memstore/<username>/` (the old `data/learners/memory/<username>.md` files are kept untouched as the migration backup). Browser profiles live under `data/browsers/<username>/`. Writes are atomic and mode `0600`. The server listens on localhost by default. Only accounts linked to a Vortice identity can sign in; a first sign-in links the existing local account with the same username. Nothing is sent anywhere except Vortice during sign-in, the model endpoint you configure, and the public web requests the assistant makes when you ask it to look something up.
