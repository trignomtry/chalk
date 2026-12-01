# Chalk architecture and UI/API contract

Chalk is an **action agent for students**, not a chatbot. The student states a goal ("get me ready for
Friday's government exam"); Chalk *does* it with tools (reads Canvas classes and materials, builds flashcards
and quizzes from the student's own files, schedules study sessions) and shows **what it did**. Everything the
agent makes lands in one **study-resources library** that the per-class tutors read from.

## Screens (one page, no routes to learn)

```
┌ top bar: Chalk · class chips (All | Gov | Bio …  +) · model pill ▾ · settings ┐
├──────────────────────────────────────────┬─────────────────────────────────────┤
│ AGENT (can go full-screen: ⤢ / Esc)      │ STUDY RESOURCES                      │
│  empty state: "What should I get done?"  │  Up next   (≤3 rows, one-tap Prepare)│
│  + context-aware one-tap suggestions     │  Ready to study (decks / quizzes)    │
│  task cards: your request, live steps,   │  Class materials (files, Canvas)     │
│  outcome cards (deck/quiz/session/event) │  + drop files / Import from Canvas   │
│  composer docked at the bottom           │                                      │
└──────────────────────────────────────────┴─────────────────────────────────────┘
```
Secondary things are overlays/drawers opened from those two panes: **Plan** (calendar), **Study**
(flashcards, quiz, timed session), **What Chalk knows** (memory, profile, goals, progress, science), **Settings**.

* "General" scope (All classes) = the Chalk agent: action-only. The model's text is a one-line outcome.
* A class scope = that class's **tutor**: same agent, resources scoped to the class, teaches/quizzes using the
  student's own materials. Its text is the content (rendered as markdown).

## Chat protocol — `POST /api/chat {message, tutor?: subjectId, sessionId?}` → NDJSON

```
{"type":"start","model":"qwen3.5:2b","tutor":null,"note":null|"Qwen is installing (43%). Using gemma4:e2b until it's ready."}
{"type":"thinking","text":"…"}                       // streamed reasoning, shown collapsed
{"type":"tool","id":"call_1","name":"prepare_exam_or_workflow","label":"Preparing your Government exam",
   "state":"running","args":{…}}
{"type":"tool","id":"call_1","name":"…","label":"…","state":"done"|"error","detail":"Made 24 flashcards"}
{"type":"artifact","kind":"deck|quiz|session|event|proposal|file|course|note","id":"…","title":"…",
   "subtitle":"…","subjectId":"…|null"}
{"type":"ui","event":{"type":"refresh","target":"library|week|calendar|study|memory|files|settings"}}
{"type":"content","text":"…"}                         // streamed reply text (final answer)
{"type":"reset"}                                      // discard `content` streamed so far this task (the model chose to use tools instead)
{"type":"notice","text":"…"}                          // a quiet system note (e.g. "this model can't call tools")
{"type":"ask","question":"…","options":["…"]}         // the agent needs one answer from the student
{"type":"error","error":"…"}
{"type":"done","steps":3,"failed":0}
```
Persisted assistant messages (`GET /api/thread?tutor=`) carry `actions` and `thinking` (string, may be absent):
`actions` is the ordered list of the **same objects the stream sent** (`type` = `tool` in its final `done`/`error`
state with `label` and `detail`, `artifact`, `ask`), so one renderer serves both the live and the reloaded timeline.

## REST additions

* `GET  /api/library?subject=<id>`  → one aggregated payload of everything the student can study
  `{subjects:[{id,name,emoji,color,counts:{files,decks,quizzes,dueCards}}],
    files:[{id,subjectId,title,fileName,kind,source,docType,status,chars,pages,size,addedAt,url?}],
    decks:[{id,subjectId,title,cards,due,updatedAt}], quizzes:[{id,subjectId,title,questions,attempts,lastScore,updatedAt}]}`
* `GET  /api/models`                → `{active,default,provider,providerId,providers:[…],thinking,canInstall,starting,phase,models:[{id,label,sizeGb,note,installed,recommended,installing:{percent,status}|null,loading:{status}|null}]}`
* `POST /api/models/select {model}` → per-account active Ollama model, or the server-wide mistral.rs model; starts the install/download if missing; returns the same listing as `GET /api/models` plus `ready:boolean`.
* `POST /api/models/provider {provider}` → switches between `ollama` and the in-process `mistralrs` engine. The choice is saved and survives restarts.
* `POST /api/models/install {model}`→ server-side `ollama pull` or mistral.rs model load/download, progress in `GET /api/models`.
* `GET  /api/canvas/courses`        → `[{id,name,code,term,imported:bool,importedAt?,items?,subjectId?}]`
* `POST /api/canvas/import {courseId?}` → imports class materials (syllabus, modules, pages, files) into the library
  as subject-linked documents (background job). `GET /api/canvas/import` →
  `{running,courseName?,done,total,imported,unchanged,skipped,errors:[],finishedAt?,coursesDone,coursesTotal}`.
  The agent tools are `canvas_list_courses`, `canvas_course_overview`, `canvas_read`, `canvas_import_course` (`course:"all"` imports every class).
* Existing endpoints keep working: `/api/bootstrap /api/week /api/calendar /api/sessions /api/reviews
  /api/materials /api/files /api/documents /api/memory /api/profile /api/settings …`.

## Server modules

| file | job |
|---|---|
| `agent.rs` | action-first agent loop: intent → tool subset → tool-call enforcement → outcome events |
| `model.rs`, `models.rs` | provider adapters (Ollama / in-process mistral.rs / OpenAI-compatible), max thinking, model registry + installer |
| `runtime.rs` | embedded mistral.rs engine, `./models` cache, automatic Ollama model import |
| `tools.rs` | study/calendar/memory/session tools |
| `resources.rs` | chunked retrieval over the student's files, decks and quizzes + resource tools |
| `canvas.rs`, `canvas_tools.rs` | **read-only** Canvas client + course-material tools |
| `worker.rs`, `workspace.rs` | background queue, recommendations, week overview |

## UI modules (all static, no build step)

`index.html` (markup) · `style.css` (design system + shell) · `app.js` (state, API, shell, agent pane,
library pane, settings) · `overlays.css` / `overlays.js` (Plan, Study, Knows). Overlays register with
`window.Chalk.overlay.register(name, {open(params), close()})`.
