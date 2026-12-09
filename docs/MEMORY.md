# Chalk memory

Chalk's memory is **hierarchical, segmented and independently retrievable**. It replaces a single
`memory.md` that was pasted into every prompt. The aim is *relevance*, not restriction: a prompt
carries the memories that matter to the message just sent, everything else stays stored and is one
tool call away, and nothing is deleted to make room.

Code: `src/memstore/` (store, retrieval, migration, tools, API), `src/memory.rs` (the facade the
rest of the server calls, with the legacy `memory.md` code as a fallback), `src/memory_ui.js`
(Settings -> Memory list).

## Data model

An **entry** is one fact:

| Field | Meaning |
|---|---|
| `id` | `mem_…`, stable. Deterministic for migrated facts, random for new ones. |
| `scope` | `general` (the main thread), `th_…` (a sub-thread) or `shared` (every thread). |
| `category` | `core`, `subject`, `episodic`, `working`, `project`, or any word the model chooses (kept as an open string). |
| `subcategory` | A short topic slug (`car-shopping`, `chemistry/unit-3`, `preferences`). |
| `title`, `text`, `summary` | The fact verbatim; an optional title and a one-line summary. |
| `keywords`, `modelKeywords` | Words the fact relates to. `modelKeywords` are the ones the model supplied; they link categories. |
| `source` | `{kind: tool\|capture\|migration\|user_edit\|summary\|promotion\|seed, thread, messageId?, turn?}` |
| `createdAt`, `updatedAt`, `lastUsedAt`, `useCount` | Timestamps in seconds; usage is counted only when an entry was actually retrieved for a prompt. |
| `temporal` | `{type: "long_term"}` or `{type: "temporary", expiresAt?}`. An expired entry is archived, not deleted. |
| `visibility` | `thread` (default), `shared`, or `sealed` (only ever returned to its own thread). |
| `refs`, `pinned`, `migratedFrom`, `status`, `archivedReason`, `originScope` | Links to related entries, pin flag, where a migrated fact came from, `active`/`archived`, and where a promoted fact started. |

Categories carry convention, not enforcement: `core` is long-term preferences, goals and
background; `subject` is specialised knowledge by topic; `episodic` is events, decisions and
outcomes (and "earlier session" recaps); `working` is current projects and plans; `project` is
coding or app project context.

### Storage

```
data/learners/memstore/<username>/
  general.json        main-thread entries
  th_<id>.json        one segment per sub-thread
  shared.json         entries available to every thread
  index.json          derived, rebuildable compact index (category/subcategory nodes)
  migration.json      manifest of imported legacy files
  tombstones.json     SHA-256 of normalised text of facts the person deleted (no text kept)
```

Writes are atomic (temp file then rename) with mode `0600`. A per-user lock serialises every
read-modify-write, and a transaction loads only the segments it needs and rewrites only the ones it
changed. Deleting is explicit (the UI, `forget_memory`, or editing a line out of the Markdown view)
and leaves a tombstone so capture or migration cannot silently bring the fact back; the tombstone
holds a hash, not the text. Everything else that leaves view (expired, superseded rolling summaries,
calendar notes) is *archived*: it stays in the segment and is shown in the UI under "Show archived".

When an entry is added: exact or contained duplicates are merged (a longer restatement upgrades an
auto-saved entry in place; otherwise the two are linked through `refs`), and the main thread
restating a thread fact only adds a ref.

## What goes into a prompt

`memory::chat_context(…, message)` builds the block, at most about 3-4k characters:

1. **Index** (about 1.4k): one line per category with its subcategories, counts and a few keywords,
   plus shared memory and a line per other thread (searchable on demand). If it does not fit it
   degrades: fewer subcategories and keywords per line, then truncation.
2. **Core profile** (about 0.8k): the pinned `core` entries the reader may see (`core/about` and
   `core/preferences` are pinned by default; anything can be pinned), `about` and `preferences`
   first. Pinned entries that do not fit are counted and stay searchable.
3. **Recent context** (about 0.45k): the newest summary-sourced entries of the reader's own scope
   (rolling summaries and earlier-session recaps), so a context reset keeps continuity.
4. **Relevant entries** (about 1.8k, at most 7): the retrieval result for the message.
5. A short "how to use memory" note telling the model to call `search_memory` before asking the
   person to repeat something, and to file new facts with a category, subcategory and keywords.

Heartbeat, follow-up and Today runs use `background_context` / `briefing_context`, which retrieve
against the run's focus (the day's agenda, the thread being reviewed) and read the main scope and
`shared` only. Runs without memory tools get a variant of the header that says more is stored than
is shown.

## Retrieval

Deterministic and local: no embedding model, no vector store, no model call inside search. A
`QueryInterpreter` trait is the single place a model-assisted rewrite could plug in; the default
`RuleInterpreter` is rule-based.

1. **Interpret** the request: tokenise, drop stop words, stem (`shopping`/`shop`, `studies`/`study`),
   weight terms by IDF over the person's own readable vocabulary, tolerate typos with character
   trigrams over that vocabulary, and expand with the keywords and subcategory words of entries that
   matched the same term (flagged `uncertain` when little is known). A request with several topics
   (split on punctuation and conjunctions) is scored per topic with quotas, so one topic cannot
   crowd out another.
2. **Choose where to look**: the request is scored against the compact index (category/subcategory
   profiles) and, for the main thread, against other threads' profiles, which yields node and thread
   affinity.
3. **Rank entries** with BM25F over fields (text 1.0, title 2.0, keywords 2.5, subcategory 2.0,
   summary 1.0), normalised by the best possible score; add small priors for node affinity, thread
   affinity, pinning, recency (about 45-day decay), use count, fresh temporary `working` items and
   the reader's own scope. Priors reorder eligible entries; they never make an ineligible one
   eligible, and a match resting only on expansion words must be strong.
4. **Cross-category context**: strong keyword overlap with the best hits pulls in facts from other
   categories (a car question also finds the budget and commute), each with a `why`.
5. **Second pass** when the first is weak, or when `deep` is requested: every readable scope,
   relaxed thresholds and whole-string trigram coverage (so `adaptive cruise control` finds
   `adaptivecruisecontrol`).
6. Results are cut by the renderer's budget and carry an `omitted` count and a `why`; the response
   always says what was left out.

### Who may read what

- A **sub-thread** reads its own scope, `shared`, and the person's non-sealed core profile. Never
  another sub-thread.
- The **main thread** reads `general` and `shared`, and finds other threads' `thread`-visibility
  entries on demand (`search_memory` with `scope: "all"` or `thread:<title>`), or automatically when
  the request is clearly about that thread's subject.
- **Background** runs (heartbeat, follow-ups, Today) read `general` and `shared` only.
- **`sealed`** entries are returned to the thread that owns them and nowhere else; they are not even
  summarised in the index.
- **Archived threads'** entries are readable only by an explicit person action (the UI), never by
  the model.

## Tools

| Tool | Purpose |
|---|---|
| `remember` | Save a fact: `text`, `category`, `subcategory`, `keywords`, `temporary` + `expires_in_days`, `visibility`; legacy `section` still works. Calendar-like text is refused. |
| `search_memory` | `query`, `categories`, `subcategories`, `scope` (`this`, `shared`, `all`, `thread:<id or title>`), `deep`, `limit`. Returns ranked entries with ids and `why`. |
| `read_memory` | Full text by `id`/`ids`, or list a `subcategory`. |
| `promote_memory` | Move a thread fact to `shared` (default), the shared core profile or the main thread, without copying. |
| `forget_memory` | Delete by `id` or a distinctive phrase; leaves a tombstone. |

If the store is not active for a person (see Migration), each tool uses the legacy `memory.md` path
instead, so nothing breaks.

Metering: the tool bodies are one call each in `life_tools.rs` through `memory_env_run`, so a usage
metric can be added at one call site.

## Migration

Lazy, per person, and non-destructive. The first time a person's memory is touched, every
`data/learners/memory/<user>.md` and `<user>.<scope>.md` is imported:

- **Originals are never modified or deleted.** They remain as the backup.
- **Nothing is invented.** Category and subcategory come only from the file's own `##` headings;
  each entry's text is the original bullet verbatim and its keywords are words that occur in it.
  Content under an unknown heading or before any heading is kept in `core/uncategorised`.
- **Idempotent.** Ids are deterministic from scope, section and normalised text, so a rerun adds
  nothing; unchanged files are skipped by hash; a changed file is upserted. A fact the person deleted
  since (a tombstone) is not resurrected.
- **Validated before use.** Every legacy bullet must be present in the store (by normalised text,
  by its recorded origin if it was edited since, or as a tombstone). Only then is the store marked
  `validated` and `primary`. Until then reads and writes use `memory.md`, and the import is retried
  on later requests. If the store cannot be written (permissions, disk) the same fallback applies.
- **Calendar notes** that leaked into old files ("Scheduled …", "Removed from the calendar …") are
  stored but archived, because the calendar is authoritative; they still count as present.

Status and a manual re-check are in Settings -> Memory ("Move from memory.md") and in
`GET /api/memory/migration` / `POST /api/memory/migrate`.

## Markdown view

`GET /api/memory-file` renders a scope as Markdown grouped `## category / subcategory`.
`POST /api/memory-file` reads the edited text back and reconciles it: a line removed is deleted (an
explicit edit, with a tombstone), a new line becomes a `user_edit` entry filed under its heading, an
unchanged line is left alone, and nothing outside the scope or outside the lines the person was shown
is touched. The client sends `base`, the text it loaded, so a fact Chalk saved while the editor was
open is kept rather than treated as deleted. An empty save is refused.

## API

All endpoints require a signed-in user and only touch that user's data. Every endpoint except the two
migration ones returns `503` with a plain message while a person's store is not yet active (memory then
keeps working from `memory.md`).

- `GET /api/memory/index?thread=` returns the rendered index, per-scope nodes and totals.
- `GET /api/memory/entries?thread=&category=&q=&include=archived&limit=` where `thread` is a thread id,
  `general`, `shared` or `all`.
- `POST /api/memory/search` `{query, thread?, categories?, subcategories?, scope?, deep?, limit?}`
  returns hits with `why`, `score`, `pass`, plus `omitted` and `secondPass`.
- `PATCH /api/memory/entries/{id}` edits text, category, subcategory, title, keywords, pinned,
  visibility and temporal. `DELETE` removes one entry (tombstoned).
- `POST /api/memory/promote` `{id, to: shared|core|general}`.
- `POST /api/memory/clear` `{scope}` deletes every entry of one scope. A scope is required;
  clearing everything at once is not offered.
- `GET /api/memory/migration` and `POST /api/memory/migrate` return the manifest and (re)run the import.
- `GET /api/memory-file`, `POST /api/memory-file` as above.
- `GET /api/export` includes `memoryMd` (the main Markdown view, as before) and `memoryStore`, every
  scope's entries (archived threads and sub-thread memory included).

## Tests

`cargo test memstore` covers the store, tokenising and stemming, the interpreter, retrieval,
prompt rendering, migration, the Markdown round trip and the tools. `src/memstore/scenario_tests.rs`
holds the end-to-end retrieval scenarios (focused queries, cross-category links, several topics in one
message, second pass and typos, sub-thread isolation, background readers, sealed entries, archived
threads, shared entries, small talk). `cargo test memory::` covers the facade and the legacy fallback.
