# Chalk

Chalk is a local-first AI study workspace: subject tutors, persistent memory, adaptive study sessions, a calendar you and the AI can edit together, and a research-backed learning engine. It runs on your own machine with Rust + Axum and a single-page web UI. No build step or JavaScript framework is needed.

```bash
./run-local.sh
```

Then open <http://localhost:8087>.

One-time requirements on the machine that runs Chalk: [Rust](https://rustup.rs) and, for the default local setup, [Ollama](https://ollama.com/download). If you use an OpenAI-compatible model server instead, Ollama is not required.

## What is here

- **Onboarding and an adaptive profile.** Goals, subjects, study habits, explanation preferences, motivation, organisation and desired structure are captured once. They become low-confidence hypotheses, not permanent labels. Every hypothesis can be confirmed, revised or deleted, and sessions adjust confidence.
- **Four memory systems.** Core (personal facts, preferences, goals, commitments), subject (course knowledge, misconceptions, resources), episodic (important events and decisions) and working (current tutor, active session, focus and open questions). All persist independently of the model.
- **Memory retrieval and correction.** Relevant items are retrieved locally by lexical relevance, recency and confidence. Near-duplicates are merged with provenance. The Memory view shows every item, confidence, sources and timestamps; you can edit, pin, archive or delete it. Rolling conversation summaries can also be inspected and corrected.
- **Persistent conversations.** The browser never has to replay the whole chat. Chalk stores each thread, sends the last ~10 turns plus a rolling summary and retrieved memories to the model, and keeps the full history for the UI. When the model context is reset or reconstructed, the conversation continues.
- **Separate subject tutors.** Each subject has its own tutor, thread, review cards and memory. Core memory is shared across all tutors. Tutors can teach, explain, quiz, diagnose misconceptions and adapt to session outcomes.
- **Subject notes and documents.** Save course notes, summaries, rubrics and resource links per subject. They live in the student's own JSON file and tutors can retrieve them with the `search_documents` tool. They are not uploaded to the model provider or stored in model-specific state.
- **Evidence-based study science.** A structured internal library of techniques with evidence ratings, conditions, caveats and citations, plus a substantial research review (`src/study_science_review.md`). The tutor can call `search_study_science` / `get_study_technique`; the Study science page exposes the same library. Methods are selected from material, accuracy, confidence, assessment proximity and available time — not applied blindly.
- **Study sessions with a real lifecycle.** Create, schedule, start, pause, resume, finish and cancel. The server records elapsed time and attempts, generates a time-bounded plan from due reviews and weak areas, and logs questions/accuracy/confidence. Every completion requires a short reflection, which updates subject memory and the next plan.
- **Spaced retrieval.** Review cards use an explainable SM-2-inspired schedule (interval, ease, repetitions, lapses, due date, history). Misses reset to tomorrow; successful recall lengthens the interval. Forecasts and retention estimates are transparent and editable through the underlying data.
- **Interactive calendar.** Month view, events, recurring commitments, study sessions, deadlines, conflict detection, reminder data, completion tracking and Canvas import. Every event records its source (`user`, `ai`, `canvas`, `session`) and whether its date is confirmed or inferred. AI calendar changes can be executed only when permission is on; otherwise they are proposals that you approve or decline.
- **Canvas, read-only.** Connect a Canvas address and access token; Chalk imports assignments, quizzes and graded discussions as *inferred* calendar dates. It only ever sends GET requests.
- **Celebrations from real data.** Completed sessions, recorded streaks, cleared review queues and completed goals can trigger milestones and confetti. Upcoming exams are used for contextual encouragement. The server rejects celebrations for unfinished or invented progress.
- **Data ownership.** Accounts live in `data/chalk.json`; each student's learning data lives in `data/learners/<username>.json`, atomic writes, mode 0600. Export your complete learning data as JSON from Settings. The model provider can be swapped without touching either file.

## Accounts

Open Chalk and choose **Create an account**: a username (3–20 letters, numbers or underscores, case-insensitive) and a password (at least 8 characters). There is no email or password reset; if you forget a password, the account can only be removed from the data file by whoever runs the server.

- Passwords are stored as **Argon2id** hashes with a random salt, never in plain text.
- Logging in starts a server-side session (30 days). The browser holds a random id in an `HttpOnly`, `SameSite=Lax` cookie. **Log out** ends it.
- Failed logins are rate limited per username and address. New sign-ups are rate limited too.
- Anyone who can reach the page can create an account and use the configured model, so keep the app on `127.0.0.1` or behind a restricted proxy unless you intend to share it.

## Model independence

The model is an inference adapter, not a storage layer. The same data works with any supported provider; Chalk never writes conversations, memory, review state, calendar events or profile data into model-specific storage.

Two adapters are included:

| Provider | Protocol | Typical use |
|---|---|---|
| `ollama` (default) | Ollama `/api/chat` | local Ollama models |
| `openai` | OpenAI-compatible `/v1/chat/completions` | LM Studio, llama.cpp server, vLLM, hosted compatible APIs |

```bash
# Ollama (default)
MODEL=gemma4:e2b ./run-local.sh

# OpenAI-compatible local server (example: LM Studio on port 1234)
MODEL_PROVIDER=openai \
MODEL_URL=http://127.0.0.1:1234/v1 \
MODEL=local-model \
./run-local.sh

# Remote provider with a key
MODEL_PROVIDER=openai \
MODEL_URL=https://your-provider.example/v1 \
MODEL=your-model \
MODEL_API_KEY=... \
./run-local.sh
```

Notes:

- Chalk needs a model that supports **tool calls** for memory, calendar, study and Canvas tools. Plain chat still works without them, but the full workspace does not.
- For Ollama, `MODEL_CONTEXT` defaults to 16384 so the tutor prompt and tool schemas fit. Increase it if your model and machine support more. `MODEL_MAX_TOKENS` defaults to 900 generated tokens per reply.
- Hidden reasoning is off by default for Ollama (`MODEL_THINK=1` enables it) because it can multiply local CPU latency. Reasoning content, when enabled, is streamed into the collapsible "thinking" section.
- Changing `MODEL_PROVIDER`, `MODEL_URL` or `MODEL` changes only the next inference call. Existing data is untouched.
- The model receives the current prompt: profile facts, retrieved memories, recent conversation, document excerpts and tool results that are relevant. If `MODEL_URL` points at a remote provider, that context leaves this machine. Use Ollama or a local compatible server if the material must stay local.

## How context works

1. The browser sends only the new user message, the tutor id and (optionally) the active session id.
2. Chalk appends the message to the persistent thread immediately.
3. For the model, Chalk constructs a compact working context:
   - a system prompt with the real date, active subject, profile and hypotheses;
   - retrieved core/subject/episodic memories with confidence and provenance;
   - the rolling summary of older conversation;
   - the last ~10 stored messages;
   - real due-review, streak, upcoming-exam and calendar state;
   - the evidence-based tutoring policy and tool instructions.
4. Tool calls run on the server; results are treated as data, not instructions.
5. The reply is streamed with a small NDJSON protocol (`content`, `thinking`, `tool`, `ui`, `error`, `done`) and stored. After enough turns, a background summary call folds the oldest turns into the rolling summary. If the model is offline, a deterministic extractive fallback keeps context management working.

The full message history is still in `data/learners/<username>.json`; the chat UI can load earlier messages, and the Memory → Conversations tab shows the summary used for older context.

## Memory systems

| System | Holds | Examples |
|---|---|---|
| Core | Durable personal facts, preferences, goals and commitments | Preferred name; “prefers diagrams”; “wants a B in calculus”; “biology paper due Friday” |
| Subject | Course-specific knowledge, observed misconceptions and resources | “Needs another pass: chain rule”; “teacher requires all work shown”; a textbook link |
| Episodic | Important events, decisions and session outcomes | “Completed first session”; “approved a calendar change”; “strong retrieval session on respiration” |
| Working | Current tutor, active session, focus, open questions, recent topics | “Calculus tutor”, “session in progress”, “unclear on nested functions” |

Every stored item has a confidence, a source/provenance list, timestamps and optional subject/tags. The tutor can save and correct memories through tools; explicit statements such as “I prefer…” are also captured deterministically so adaptation does not depend on the model remembering to call a tool. Subject session results create progress and weak-area memories automatically. Deduplication compares normalised text and merges near-duplicates rather than growing contradictory copies.

The Memory view lets you inspect all systems, search, add, edit confidence, pin, archive, delete, correct profile hypotheses, edit goals and correct rolling summaries. Working memory has an editable focus and open-questions field.

## Study sessions, review schedule and progress

- **Plan generation** (`study::generate_plan`) uses due cards, recent incorrect attempts, observed weak areas, upcoming exams, session length, structure preference and current accuracy. It produces bounded steps: retrieval warm-up, a brief model/worked example when accuracy is low, interleaved practice, calibration and a break on longer sessions.
- **Review scheduling** (`study::grade_review`) resets a miss to 1 day, adjusts ease, lengthens intervals after success and stores every grade with a source session. The schedule is intentionally explainable rather than a black-box memory model.
- **Suggestions** score subjects by due reviews, recent misses, exam proximity and days since practice. “Plan my week” creates up to four short conflict-free sessions around real due work and existing commitments; you can cancel any of them or create a replacement.
- **Progress** reports only recorded facts: completed sessions, focused time, streak, accuracy from logged answers, review counts, estimated retention, per-subject mastery estimates and milestones. It labels estimates as estimates.
- **Reflection** is required at completion. The answers update subject memory, profile hypotheses, weak-area notes and future plans. The completion response includes only achievements the server actually recorded.

## Calendar and AI changes

- Event sources are preserved: `user`, `ai`, `canvas`, `session`.
- `confirmed: false` means a date is inferred or has not been accepted. Canvas imports start inferred; approved AI proposals become confirmed; AI edits to existing events are marked unconfirmed unless the student confirms them.
- Recurring events support daily, weekly and weekday patterns with an end date. Occurrences are expanded for the calendar and conflict checks, including long-running series.
- Conflicts are real overlaps with other events **and scheduled study sessions**. The API returns 409 with the conflicting items instead of silently double-booking. The UI offers a deliberate “save anyway”.
- Calendar editing has a setting. When off, the model is told to use `propose_calendar_change`; proposals appear in Calendar and Today for approval or decline. When on, the model may create/update/delete after the student asks, but AI-created details remain visibly unconfirmed until accepted.
- Canvas sync imports due assignments for the visible month, de-duplicates by Canvas external id, marks completed work, and never overwrites a user's confirmed flag.
- Deadline reminders: events can carry a reminder offset. While Chalk is open, the UI can show a browser notification for upcoming events with reminders enabled. This is honestly limited to an open page; Chalk does not claim background push.

## Research library

The full review is `src/study_science_review.md` and is also served to the Study science page. It covers:

- retrieval practice, spaced practice, interleaving, self-explanation, elaborative interrogation, metacognitive calibration, feedback, worked examples, error correction and weak/conditional techniques;
- systematic reviews and meta-analyses with DOIs (Dunlosky et al., Roediger & Karpicke, Cepeda et al., Rohrer et al., Chi et al., Bisra et al., Hattie & Timperley, Wisniewski et al., Pashler et al., and others);
- explicit conditions, caveats and implementation mapping;
- the selection rules used by the tutor and session generator.

Techniques with weak support are described as such (rereading/highlighting, summarizing as a primary method, learning-style matching). The library is not a list of tricks; the tutor instructions require choosing based on material, assessment, performance and time.

## API overview

All endpoints are on the same server. Auth is the server-side session cookie.

| Method | Path | Purpose |
|---|---|---|
| `POST` | `/api/signup`, `/api/login`, `/api/logout` | accounts and sessions |
| `GET` | `/api/bootstrap` | user, profile, settings, subjects, stats, model info |
| `POST` | `/api/onboarding` | questionnaire, subjects, hypotheses, memories |
| `GET/PATCH` | `/api/profile` | profile facts |
| `PATCH/DELETE` | `/api/profile/hypotheses/{id}` | correct a hypothesis |
| `POST/PATCH/DELETE` | `/api/goals`, `/api/goals/{id}` | goals |
| `POST` | `/api/subjects`, `PATCH /api/subjects/{id}` | subject tutors |
| `GET/POST` | `/api/memory` | all four memory systems + threads + documents |
| `PATCH/DELETE` | `/api/memory/{id}` | inspect/correct a memory |
| `GET/POST` | `/api/documents` | subject notes and resource links |
| `PATCH/DELETE` | `/api/documents/{id}` | edit/delete a document |
| `PATCH` | `/api/working` | edit working focus/open questions |
| `GET` | `/api/thread?tutor=...` | paged persistent conversation |
| `PATCH` | `/api/thread/summary` | correct a rolling summary |
| `POST` | `/api/chat` | streamed tutor + tool loop |
| `GET/POST` | `/api/calendar` | month/range view and user event creation |
| `PATCH/DELETE` | `/api/calendar/{id}` | edit/delete event |
| `POST` | `/api/calendar/sync-canvas` | import Canvas deadlines |
| `POST` | `/api/calendar/proposals/{id}/approve`, `/decline` | review AI proposals |
| `GET/POST` | `/api/sessions` | study sessions |
| `POST` | `/api/sessions/plan-week` | create a personalized week |
| `POST` | `/api/sessions/{id}/start`, `/pause`, `/resume`, `/attempts`, `/steps` | session lifecycle |
| `POST` | `/api/sessions/{id}/complete` | reflection + completion |
| `GET/POST` | `/api/reviews` | review cards |
| `PATCH/DELETE` | `/api/reviews/{id}` | correct/remove a card |
| `POST` | `/api/reviews/{id}/grade` | reschedule after retrieval |
| `GET` | `/api/study-science` | research library and review |
| `GET` | `/api/progress`, `/api/today` | real records and dashboard |
| `PATCH` | `/api/settings` | tutor, calendar, celebration, reminder preferences |
| `GET` | `/api/export` | complete learning-data export (no Canvas token) |
| `POST/DELETE` | `/api/canvas` | connect/disconnect Canvas |
| `GET` | `/api/canvas/assignments?month=YYYY-MM` | read-only due work |

Tutor tools include memory search/save/correct/forget, profile hypotheses, goal completion, calendar read/create/update/delete/propose, study-session creation, due reviews, review creation/grading, attempt logging, weekly planning, progress, the study-science library, Canvas assignments and validated celebrations.

## Subject notes and documents

The Memory → Documents tab stores per-subject notes, summaries, rubrics or resource links. A document has a title, optional body, optional URL, subject, source and timestamps. Notes are included in the data export and are searchable by the tutor with `search_documents`; they are not sent anywhere unless they are retrieved into a model prompt. This is the persistent "documents" layer that remains intact when the model provider changes.

## Data files and backups

- `data/chalk.json` — accounts, password hashes, sessions, Canvas credentials. Mode 0600, atomic writes.
- `data/learners/<username>.json` — profile, hypotheses, goals, subjects, all conversation threads and summaries, memories, subject documents/notes, working memory, review cards/history, study sessions/reflections, calendar, proposals and milestones. Mode 0600, atomic writes, one file per student.
- Back up the whole `data/` directory. Export is available from Settings (`/api/export`) and excludes the Canvas token and password hash.
- Canvas access tokens are stored in plain text in `data/chalk.json`, as before. The token is never sent to the model or the browser.

## Running as an always-on macOS service

`run-local.sh` is for trying things. For a Mac that should keep Chalk running and update itself from git, install the launchd service:

```bash
./chalk-service.sh install
./chalk-service.sh status
./chalk-service.sh logs
./chalk-service.sh restart
./chalk-service.sh uninstall
```

It fast-forwards the tracked branch about once a minute, builds in the background, swaps in successful builds, keeps the last working version on failure, and can start/pull Ollama when `MODEL_PROVIDER=ollama`. With an OpenAI-compatible provider it skips Ollama and uses `MODEL_URL`. The running commit appears in Settings → Model connection and on `GET /api/status`.

The service runs as a login-session agent, so the Mac must be logged in. Turn on automatic login if it should recover after a power cut. `git fetch` must work without a terminal (public repo, saved HTTPS credentials, or an unpassphrased SSH key). Only fast-forwards are applied. Logs and build state live in `.service/` (git-ignored). The data files and `.env` are shared with `run-local.sh`.

## Configuration

Put variables in `.env` next to the scripts; both scripts load it.

| Variable | Default | Meaning |
|---|---|---|
| `PORT` | `8087` | HTTP port |
| `BIND` | `127.0.0.1` | Use `0.0.0.0` to expose on the network (put HTTPS in front for public use) |
| `MODEL_PROVIDER` | `ollama` | `ollama` or `openai` (OpenAI-compatible) |
| `MODEL` | `gemma4:e2b` (Ollama) / `local-model` (OpenAI) | Model name |
| `OLLAMA_URL` | `http://127.0.0.1:11434` | Ollama endpoint |
| `MODEL_URL` | from `OLLAMA_URL`, or `http://127.0.0.1:1234/v1` | OpenAI-compatible base URL |
| `MODEL_API_KEY` | unset | Bearer key for OpenAI-compatible providers |
| `MODEL_CONTEXT` | `16384` | Ollama num_ctx (and sensible context budget hint) |
| `MODEL_MAX_TOKENS` | `900` | Max generated tokens per tutor reply |
| `MODEL_THINK` | unset | `1` enables Ollama hidden reasoning (slower) |
| `CHALK_DATA` | `data/chalk.json` | Accounts/session/Canvas file |
| `CHALK_LEARNERS` | sibling `learners/` directory | Per-student learning data directory |
| `COOKIE_SECURE` | unset | Always mark cookies Secure |
| `SKIP_PULL` | unset | Skip `git pull` in `run-local.sh` |
| `CHECK_INTERVAL` | `60` | Service update check interval |

## Architecture

```text
src/main.rs          HTTP routes, JSON payloads, persistence-facing handlers
src/store.rs         accounts, password hashing, sessions, Canvas credentials
src/learner.rs       learner data types, per-user atomic store, memory retrieval, calendar expansion/conflicts
src/study.rs         evidence library, plan generation, review scheduling, weekly planning, completion/milestones
src/model.rs         provider-independent streamed chat interface (Ollama + OpenAI-compatible)
src/agent.rs         context reconstruction, rolling summaries, tutor prompt, tool loop streaming
src/tools.rs         all tutor tools and their real backend effects
src/canvas.rs        read-only Canvas client
src/index.html       layout, views, dialogs, styling
src/app.js          client rendering and API interaction
src/study_science_review.md   full research review, embedded by the server
```

Persistent data is deliberately outside the model layer: swapping `src/model.rs` configuration cannot affect the learner store. Tools are the only way the model can write, and every write validates permissions and records provenance.

## Tests

```bash
cargo test
```

The tests cover username/password validation, password hashing, rate limiting, Canvas URL/parser safety, memory deduplication, recurrence expansion (including long-running events), calendar conflicts (including study sessions), session planning bounds, spaced-review scheduling, completion memory/milestones, weekly planning, model tool-call normalisation, and the research library's citation completeness.

## Honest limitations

- The model itself can be slow or unavailable; the UI surfaces that instead of faking an answer. Tool calls and chat require a tool-capable model for the full feature set.
- Reminders only work while Chalk is open in a browser and notification permission is granted.
- Retention and mastery are transparent heuristics, not validated grade predictions. The review scheduler is deliberately simple and inspectable.
- AI calendar changes are permissioned and conflict-checked, but the model can still propose a bad plan; you remain the authority and can decline or edit it.
- Canvas tokens carry the permissions of the account that created them. Chalk only issues GETs; Canvas cannot make a normal token read-only. Protect the data file.
- The tutor cannot verify that study happened; it records what you log. Milestones and encouragement are derived from that record, never invented.
- Contextual encouragement uses real exams, assignments, completed sessions and goals. Chalk does not ship a holiday calendar, so it does not invent holiday-themed milestones.
