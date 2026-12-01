# Chalk

Chalk is a local-first AI study workspace: subject tutors, persistent memory, adaptive study sessions, a calendar you and the AI can edit together, and a research-backed learning engine. It runs on your own machine with Rust + Axum and a single-page web UI. No build step or JavaScript framework is needed.

```bash
./run-local.sh
```

Then open <http://localhost:8087>.

One-time requirements on the machine that runs Chalk: [Rust](https://rustup.rs) 1.94 or newer (the repo pins the toolchain in `rust-toolchain.toml`, so rustup installs it automatically). The default local setup uses [Ollama](https://ollama.com/download); you can also run models **inside Chalk** with mistral.rs (no separate server, no Ollama), or point Chalk at an OpenAI-compatible model server. The first build compiles the embedded inference engine; it takes several minutes (10–20 on an older CPU) and is cached afterwards.

## What is here

- **This Week, one workspace.** The landing page is a chronological, prioritized academic week: today's schedule, assignments, exams, study sessions, prepared materials, recent files, recommendations, progress and an observable background queue. Chalk and every subject tutor live in a persistent right-hand rail, so opening a tutor never means leaving the academic overview.
- **A real background agent.** A server-side worker owns a persistent job queue (pending, running, waiting for information, completed, failed, skipped, cancelled). It plans work from exams, deadlines, missed sessions, uploaded files, quiz misses and Canvas changes, runs bounded retries, deduplicates jobs, records artifacts, and goes explicitly idle rather than inventing activity. It keeps running when the browser is closed.
- **Shared academic context for tutors.** Structured tutor context (exam topics and dates, teacher emphasis, observed struggles, constraints and source material) is stored separately from chat summaries. The general agent, document pipeline and subject tutors all read and contribute to it, so a student never has to repeat the same fact to a different agent.
- **Automatic study preparation.** For an upcoming exam, Chalk retrieves the student's own files and notes, extracts grounded facts, generates a persistent flashcard deck and practice quiz with explanations and source excerpts, updates the subject tutor, and prepares a conflict-free study session. If it has no usable source, it asks for material instead of inventing questions.
- **Spaced flashcards and quizzes.** Decks are backed by the existing SM-2-inspired review schedule. Multiple-choice and short-answer quizzes are persistent; results update topic-level performance, review cards, subject memory and the next recommendation.
- **Universal Dropbox.** Drop a PDF, Word document, PowerPoint, spreadsheet, text/markdown file, HTML page, image or notes file anywhere in Chalk. Originals are stored locally; text extraction, subject inference, document classification, assignment/syllabus date extraction, requirement checklists, tutor context and study-material generation run asynchronously. Duplicate files are reused by content hash.
- **Feedback that changes behaviour.** Accepted and dismissed recommendations, completed and missed sessions, quiz outcomes and time preferences are recorded. Chalk adjusts session length, advance notice and recommendation ordering within bounded, inspectable rules. It never rewrites its own code or permissions.
- **Onboarding and an adaptive profile.** Goals, subjects, study habits, explanation preferences, motivation, organisation and desired structure are captured once. They become low-confidence hypotheses, not permanent labels. Every hypothesis can be confirmed, revised or deleted, and sessions adjust confidence.
- **Four memory systems.** Core (personal facts, preferences, goals, commitments), subject (course knowledge, misconceptions, resources), episodic (important events and decisions) and working (current tutor, active session, focus and open questions). All persist independently of the model.
- **Memory retrieval and correction.** Relevant items are retrieved locally by lexical relevance, recency and confidence. Near-duplicates are merged with provenance. The Memory view shows every item, confidence, sources and timestamps; you can edit, pin, archive or delete it. Rolling conversation summaries can also be inspected and corrected.
- **Persistent conversations.** The browser never has to replay the whole chat. Chalk stores each thread, sends the last ~10 turns plus a rolling summary and retrieved memories to the model, and keeps the full history for the UI. When the model context is reset or reconstructed, the conversation continues.
- **Separate subject tutors.** Each subject has its own tutor, thread, review cards, shared structured context and memory. Core memory is shared across all tutors. Tutors can teach, explain, quiz, diagnose misconceptions and adapt to session outcomes.
- **Evidence-based study science.** A structured internal library of techniques with evidence ratings, conditions, caveats and citations, plus a substantial research review (`src/study_science_review.md`). The tutor can call `search_study_science` / `get_study_technique`; the Study science page exposes the same library.
- **Study sessions with a real lifecycle.** Create, schedule, start, pause, resume, finish and cancel. AI-prepared sessions are labeled `suggested` until started when calendar writing is off, and `scheduled` when it is on. The server records elapsed time and attempts, generates a time-bounded plan from due reviews and weak areas, and logs questions/accuracy/confidence. Completing a session requires a short reflection.
- **Spaced retrieval.** Review cards use an explainable SM-2-inspired schedule (interval, ease, repetitions, lapses, due date, history). Misses reset to tomorrow; successful recall lengthens the interval.
- **Interactive calendar.** Month view, events, recurring commitments, study sessions, deadlines, conflict detection, reminder data, completion tracking and Canvas import. Every event records its source (`user`, `ai`, `canvas`, `session`) and whether its date is confirmed or inferred. AI calendar changes can be executed only when permission is on; otherwise they are proposals that you approve or decline. Prepared sessions move when their exam date changes.
- **Canvas, read-only.** Connect a Canvas address and access token; Chalk imports assignments, quizzes and graded discussions as *inferred* calendar dates. It only ever sends GET requests. The background worker checks Canvas status changes and surfaces newly missing or returned work without reading a score the planner API does not provide.
- **Data ownership.** Accounts live in `data/chalk.json`; each student's learning data lives in `data/learners/<username>.json`; uploaded originals live in `data/learners/files/<username>/`. Atomic writes, mode 0600. Export your complete learning data as JSON from Settings.

## This Week and proactive work

`This Week` is the default view. It is built from real records, not a generated dashboard:

- today's date, schedule and active session;
- every event and study session in the current week, grouped chronologically;
- a prioritized list where exams and overdue work outrank ordinary deadlines;
- expandable task rows with source, notes, requirement subtasks, linked files, observed weak topics and prepared materials;
- prepared decks and quizzes with due counts and one-click review;
- recent files and their processing status;
- recommendations, tutor suggestions, progress and an activity panel;
- one consolidated update strip, with overload and calendar-conflict detection.

The right rail keeps the general Chalk agent and every subject tutor available without navigating away. It has two tabs: **Chat** (thread, tutor switcher, active-session chip, composer) and **At work** (queue, prepared resources, unread updates and a plain-language explanation of how the agent is adapting). On narrow screens it becomes a drawer.

### Background queue

The queue is stored per student in their learner file. Each job records:

- objective and reason;
- priority, status, source (scheduler, event, upload, chat, connector);
- source references (event, document or session IDs) and a stable dedupe key;
- attempts, retry limit, next-run timestamp, creation/start/completion timestamps;
- whether student input is required, the question, error text and result;
- produced artifacts (flashcard deck, quiz, study session, note, proposal).

The worker runs every `WORKER_INTERVAL_SECS` (default 120) and is also nudged by uploads, calendar changes and Settings updates. It is serialized per student, so two triggers cannot race. It caps work per pass, retries transient failures with backoff, deduplicates repeated work, and never creates a job merely to appear active.

Planned jobs include exam preparation, assignment breakdown, document processing, missed-session rescheduling, daily grouped digest, Canvas status checks and targeted practice after recurring misses. When the queue is empty and no recommendation is waiting, the UI says so explicitly and lists what is already prepared.

### Learning from outcomes

Chalk records recommendation acceptance/dismissal, session completion/miss, quiz results, topic-level accuracy and extracted-date declines. Bounded rules use that record to adjust:

- the preferred session length (median of completed sessions once there is enough evidence);
- how far ahead to prepare (within 3–14 days);
- which recommendation kinds are succeeding;
- recorded method outcomes (sessions, graded answers and accuracy by study technique);
- which topics recur as weak areas, which triggers a real targeted-practice job.

It does not edit production code, change its permissions, or make external changes. Older unaccepted recommendations expire after seven days and are recorded as ignored.

## Study-material generation

Generated materials are persistent records linked to a subject, event and source documents:

- **Flashcard decks** contain review cards using the existing spaced-repetition schedule.
- **Practice quizzes** mix multiple-choice and short-answer questions with the correct answer, explanation, topic, source title and source excerpt.
- **Short answer grading** is explainable: exact/key-term overlap, not a hidden black box.
- **Wrong answers** update topic statistics, subject memory and the next recommendation, and create a due review card so the same gap returns.
- **Duplicate prevention** extends an existing deck/quiz for the same subject/event instead of generating a second copy.

The deterministic generator extracts definitions, explicit Q/A pairs and cloze statements from the student's own material. A quality gate refuses to build a deck from fewer than three clear facts. It does not use generic internet knowledge when course material exists. If a scanned PDF or image has no text layer, Chalk stores it, says extraction was limited, and asks for notes rather than guessing.

## Universal files

The universal uploader is available from the top bar, This Week, the Files view, the chat composer and by dropping files anywhere in the app.

Supported extraction: PDF (text layer), DOCX, PPTX, XLSX, HTML, TXT, Markdown, CSV/TSV, JSON, RTF and plain-text formats. Images are stored with an honest OCR limitation. A background document job then:

1. stores and hashes the original (duplicates are reused);
2. extracts text and estimates pages;
3. classifies the file (syllabus, review guide, assignment, slides, notes, worksheet, other);
4. infers the subject and matches an existing exam/assignment where possible;
5. extracts syllabus dates as **unconfirmed proposals**, never silent calendar edits;
6. extracts requirement bullets into real subtasks on the linked task;
7. updates structured tutor context;
8. generates or extends flashcards and a quiz for review material;
9. notifies the student only when there is an artifact or a question.

## Accounts

Open Chalk and choose **Create an account**: a username (3–20 letters, numbers or underscores, case-insensitive) and a password (at least 8 characters). There is no email or password reset; if you forget a password, the account can only be removed from the data file by whoever runs the server.

- Passwords are stored as **Argon2id** hashes with a random salt, never in plain text.
- Logging in starts a server-side session (30 days). The browser holds a random id in an `HttpOnly`, `SameSite=Lax` cookie. **Log out** ends it.
- Failed logins are rate limited per username and address. New sign-ups are rate limited too.
- Anyone who can reach the page can create an account and use the configured model, so keep the app on `127.0.0.1` or behind a restricted proxy unless you intend to share it.

## Model independence

The model is an inference adapter, not a storage layer. The same data works with any supported provider; Chalk never writes conversations, memory, review state, calendar events or profile data into model-specific storage.

Three adapters are included:

| Provider | Protocol | Typical use |
|---|---|---|
| `ollama` (default) | Ollama `/api/chat` | local Ollama models |
| `mistralrs` | in-process `mistralrs` crate | models run inside Chalk; weights in `./models` |
| `openai` | OpenAI-compatible `/v1/chat/completions` | LM Studio, llama.cpp server, vLLM, hosted compatible APIs |

**Switching engines** happens in the model menu at the top of the app (or Settings → Runs with). Ollama and mistral.rs are both local; switching keeps every conversation, memory, calendar event and study record. Chalk saves the engine you picked and uses it on the next start.

```bash
# Ollama (default)
MODEL=gemma4:e2b ./run-local.sh

# mistral.rs runs inside the Chalk process. Models live in ./models.
MODEL_PROVIDER=mistralrs MODEL=qwen3.5:2b ./run-local.sh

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
- The mistral.rs engine is compiled into Chalk (no separate `mistralrs` binary or server process). It loads one model at a time and drops it when you switch back to Ollama, so it does not hold RAM in the background.
- With mistral.rs, Chalk first **imports the models already in Ollama** by hard-linking their GGUF (and projector) files into `./models/ollama` (copying when the two locations are on different filesystems). Chalk loads the text weights only, which keeps an 8 GB machine usable; set `MISTRALRS_VISION=1` to load the projector too. Models that are not in Ollama download as pre-quantized GGUF files from Hugging Face into `./models/hub`; missing catalog models are fetched automatically in the background. `./models` is git-ignored.
- For local engines, `MODEL_CONTEXT` defaults to 16384 so the tutor prompt and tool schemas fit; it also caps the mistral.rs context window. Increase it if your model and machine support more. `MODEL_MAX_TOKENS` defaults to 8192 generated tokens per reply.
- Hidden reasoning runs at the maximum by default for every engine. Set `MODEL_THINK=off` (or `low`/`medium`) to reduce latency on a CPU.
- Changing the engine or model changes only inference. Existing data is untouched.
- The model receives the current prompt: profile facts, retrieved memories, recent conversation, document excerpts and tool results that are relevant. If you use a remote OpenAI-compatible provider, that context leaves this machine. Use Ollama or the in-process mistral.rs engine if the material must stay local.

## How context works

1. The browser sends only the new user message, the tutor id and (optionally) the active session id.
2. Chalk appends the message to the persistent thread immediately.
3. For the model, Chalk constructs a compact working context:
   - a system prompt with the real date, active subject, profile and hypotheses;
   - retrieved core/subject/episodic memories with confidence and provenance;
   - the rolling summary of older conversation;
   - the last ~10 stored messages;
   - structured shared tutor context (exam topics, teacher emphasis, struggles, constraints, material);
   - the observable background queue and prepared material counts;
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
| `GET` | `/api/week` | prioritized This Week workspace, queue, resources and suggestions |
| `GET` | `/api/models` | models, current engine, import/download/load status |
| `POST` | `/api/models/select`, `/api/models/provider` | choose the model or switch between Ollama and mistral.rs |
| `GET` | `/api/agent` | observable queue, prepared artifacts, pending question and adaptation state |
| `POST` | `/api/agent/run` | ask the worker to look for useful work now |
| `GET` | `/api/notifications` | durable notification inbox |
| `POST` | `/api/notifications/{id}/read`, `/api/notifications/read-all` | mark updates read |
| `POST` | `/api/recommendations/{id}/accept`, `/dismiss` | record real recommendation outcomes |
| `GET/POST` | `/api/materials`, `/api/materials/generate` | persistent decks, quizzes and grounded generation |
| `POST` | `/api/quizzes/{id}/submit` | grade a quiz, update topic history and queue follow-up |
| `GET` | `/api/files` | persistent documents and processing status |
| `POST` | `/api/files/upload` | universal raw-file upload |
| `POST` | `/api/jobs/{id}/cancel`, `/api/jobs/{id}/answer` | cancel work or answer a waiting job |
| `PATCH` | `/api/events/{id}/subtasks/{subtask_id}` | toggle an extracted requirement |
| `GET` | `/api/progress`, `/api/today` | real records and legacy dashboard |
| `PATCH` | `/api/settings` | tutor, calendar, proactive, quiet-hours, celebration and reminder preferences |
| `GET` | `/api/export` | complete learning-data export (no Canvas token) |
| `POST/DELETE` | `/api/canvas` | connect/disconnect Canvas |
| `GET` | `/api/canvas/assignments?month=YYYY-MM` | read-only due work |

Tutor tools include memory search/save/correct/forget, profile hypotheses, goal completion, calendar read/create/update/delete/propose, study-session creation, due reviews, review creation/grading, attempt logging, weekly planning, progress, the study-science library, Canvas assignments and validated celebrations. The orchestration tools add `get_week_overview`, `get_study_materials`, `generate_study_materials`, `read_document`, `share_tutor_context`, `prepare_exam_or_workflow`, `list_background_jobs`, `queue_background_work`, `cancel_background_job` and `request_material`. They have real backend effects; the agent is instructed to verify results before reporting success.

## Subject notes and documents

The Memory → Documents tab stores per-subject notes, summaries, rubrics or resource links. The Files view stores uploaded originals plus extracted text, classification, the inferred subject, linked task, processing status and generated-resource references. Both are searchable by the tutor with `search_documents` / `read_document`; they are not sent anywhere unless retrieved into a model prompt. Uploaded originals remain in `data/learners/files/` even if the model provider changes.

## Data files and backups

- `data/chalk.json` — accounts, password hashes, sessions, Canvas credentials. Mode 0600, atomic writes.
- `data/learners/<username>.json` — profile, hypotheses, goals, subjects, all conversation threads and summaries, memories, subject documents/notes, working memory, review cards/history, study sessions/reflections, calendar, proposals, milestones, background jobs, notifications, recommendations, shared tutor context, decks, quizzes, quiz attempts and adaptation state. Mode 0600, atomic writes, one file per student.
- `data/learners/files/<username>/` — original uploaded files, mode 0700 directory / 0600 files. Extracted text and metadata live in the learner JSON; originals are never sent to the model unless explicitly chosen as context.
- `models/` — mistral.rs models: GGUF files imported from Ollama and downloads from Hugging Face. Git-ignored; safe to delete (they are re-imported or re-downloaded).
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

It fast-forwards the tracked branch about once a minute, builds in the background, swaps in successful builds, keeps the last working version on failure, and can start/pull Ollama when `MODEL_PROVIDER=ollama`. With the in-process mistral.rs provider no external model server is needed; with an OpenAI-compatible provider it skips Ollama and uses `MODEL_URL`. The running commit appears in Settings → Model connection and on `GET /api/status`.

The service runs as a login-session agent, so the Mac must be logged in. Turn on automatic login if it should recover after a power cut. `git fetch` must work without a terminal (public repo, saved HTTPS credentials, or an unpassphrased SSH key). Only fast-forwards are applied. Logs and build state live in `.service/` (git-ignored). The data files and `.env` are shared with `run-local.sh`.

## Configuration

Put variables in `.env` next to the scripts; both scripts load it.

| Variable | Default | Meaning |
|---|---|---|
| `PORT` | `8087` | HTTP port |
| `BIND` | `127.0.0.1` | Use `0.0.0.0` to expose on the network (put HTTPS in front for public use) |
| `MODEL_PROVIDER` | `ollama` | `ollama`, `mistralrs` (in-process) or `openai`; the engine picked in the app wins unless this is set |
| `MODEL` | `qwen3.5:2b` (Ollama/mistral.rs) / `local-model` (OpenAI) | Model name |
| `OLLAMA_URL` | `http://127.0.0.1:11434` | Ollama endpoint |
| `MISTRALRS_MODELS` | `./models` | Where mistral.rs keeps imported GGUF and downloaded models (git-ignored) |
| `MISTRALRS_LOG` | unset | `1` prints mistral.rs engine logs to the server output |
| `MISTRALRS_PREFETCH` | on | `0` disables the background download of missing catalog models |
| `MISTRALRS_VISION` | off | `1` loads the model's vision/audio projector too (needs more RAM) |
| `MODEL_URL` | from `OLLAMA_URL`, or `http://127.0.0.1:1234/v1` | OpenAI-compatible base URL |
| `MODEL_API_KEY` | unset | Bearer key for OpenAI-compatible providers |
| `MODEL_CONTEXT` | `16384` | Ollama num_ctx and mistral.rs context cap |
| `MODEL_MAX_TOKENS` | `8192` | Max generated tokens per tutor reply |
| `MODEL_THINK` | `max` | `off`, `low`, `medium` or `max` reasoning effort |
| `CHALK_DATA` | `data/chalk.json` | Accounts/session/Canvas file |
| `CHALK_LEARNERS` | sibling `learners/` directory | Per-student learning data directory |
| `COOKIE_SECURE` | unset | Always mark cookies Secure |
| `SKIP_PULL` | unset | Skip `git pull` in `run-local.sh` |
| `CHECK_INTERVAL` | `60` | Service update check interval |
| `WORKER_INTERVAL_SECS` | `120` | Background-agent scan interval (20–3600) |

## Architecture

```text
src/main.rs          HTTP routes, JSON payloads, persistence-facing handlers
src/store.rs         accounts, password hashing, sessions, Canvas credentials
src/learner.rs       learner data types, per-user atomic store, memory retrieval, calendar expansion/conflicts
src/study.rs         evidence library, plan generation, review scheduling, weekly planning, completion/milestones
src/model.rs         provider-independent streamed chat interface (Ollama + OpenAI-compatible + in-process mistral.rs)
src/runtime.rs       embedded mistral.rs engine, ./models cache, automatic Ollama model import
src/agent.rs         context reconstruction, rolling summaries, tutor prompt, tool loop streaming
src/tools.rs         all tutor tools and their real backend effects
src/workspace.rs     job queue, notifications, recommendations, shared context, This Week
src/worker.rs        persistent background worker and job executors
src/docs.rs          file storage, text extraction, classification, date/requirement extraction
src/materials.rs     grounded flashcards, quizzes, grading and duplicate prevention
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

The tests cover username/password validation, password hashing, rate limiting, Canvas URL/parser safety, memory deduplication, recurrence expansion (including long-running events), calendar conflicts (including study sessions), session planning bounds, spaced-review scheduling, completion memory/milestones, weekly planning, model tool-call normalisation, the research library's citation completeness, file-name safety and hashing, Unicode text extraction, syllabus date/requirement extraction, grounded material generation, refusal to invent from thin sources, duplicate material prevention, job deduplication, prioritization, quiet hours and recommendation feedback. The ignored test `runtime::tests::loads_a_real_ollama_model` loads an existing Ollama model through the embedded mistral.rs engine; run it with `cargo test runtime::tests::loads_a_real_ollama_model -- --ignored`.

## Honest limitations

- The model itself can be slow or unavailable; the UI surfaces that instead of faking an answer. Tool calls and chat require a tool-capable model for the full feature set.
- Reminders and browser notifications only fire while Chalk is open in a browser and notification permission is granted. The server worker still runs and fills the durable notification inbox while the browser is closed; there is no Web Push/VAPID delivery in this build, and the UI does not pretend otherwise.
- Images and scanned PDFs without a text layer are stored but not OCRed. Chalk says extraction was limited and asks for notes instead of guessing.
- Canvas's planner feed exposes submission status, not scores. Chalk can flag newly missing or returned work honestly; it does not claim to know a numeric grade it cannot read.
- Retention and mastery are transparent heuristics, not validated grade predictions. The review scheduler is deliberately simple and inspectable.
- AI calendar changes are permissioned and conflict-checked, but the model can still propose a bad plan; you remain the authority and can decline or edit it.
- Canvas tokens carry the permissions of the account that created them. Chalk only issues GETs; Canvas cannot make a normal token read-only. Protect the data file.
- The tutor cannot verify that study happened; it records what you log. Milestones and encouragement are derived from that record, never invented.
- Contextual encouragement uses real exams, assignments, completed sessions and goals. Chalk does not ship a holiday calendar, so it does not invent holiday-themed milestones.
