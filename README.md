# Chalk

A small Rust chat page for a local [Ollama](https://ollama.com) model (`gemma4:e2b`), with **Log in with Vortice**, a place to save your **Canvas** access token, and a **read-only** `get_canvas_assignments` tool the model can call to see what's due this month.

```bash
./run-local.sh
```

That pulls the latest code, starts `ollama serve` if it isn't running, pulls the model if it's missing, and serves the chat UI at <http://localhost:8087>.

**One-time setup on the machine that runs it:** [Rust](https://rustup.rs) and [Ollama](https://ollama.com/download).

## Setting up login (Vortice)

Vortice isn't OAuth: Chalk sends you to Vortice's hosted login page, Vortice sends you back with a key, and Chalk checks that key server-to-server. To enable it:

1. Run Vortice (e.g. `cargo run --no-default-features --features=staging` in `../vortice`, which serves on <http://localhost:8081>) and log in.
2. Open `/dash/app/new/` on Vortice and register Chalk. For the address enter **`localhost:8087`** (bare `host:port`, no `http://`, and it must match `PUBLIC_URL` below exactly — `localhost` and `127.0.0.1` are different).
3. Copy the **public key** it shows you into a `.env` file next to `run-local.sh`:

   ```bash
   VORTICE_PUBLIC_KEY=the_public_key
   # VORTICE_URL=http://localhost:8081      # default; use https://www.vortice.app for the real one
   # PUBLIC_URL=http://localhost:8087       # where your browser reaches Chalk
   ```
4. `./run-local.sh`, open <http://localhost:8087>, click **Log in with Vortice**.

Without `VORTICE_PUBLIC_KEY`, Chalk starts but shows a "login isn't set up" screen, since everything else needs a logged-in user.

Your Chalk account is your Vortice **username**. Chalk keeps its own session (a cookie, 30 days) and never stores Vortice's key.

## Canvas (read-only)

Click **Connect Canvas** in the header and enter your school's Canvas address (like `https://yourschool.instructure.com`) and an access token (Canvas → Account → Settings → Approved Integrations → **+ New Access Token**). Chalk checks them with a read-only request, saves them, and shows what's due this month. In chat, the model calls its `get_canvas_assignments` tool whenever you ask about homework or deadlines.

- **Chalk only ever sends `GET` requests to Canvas** (`/api/v1/users/self` to verify, `/api/v1/planner/items` for assignments, quizzes and graded discussions). There's no code path for submitting or editing anything, and the model has no tool that could.
- Canvas can't make a normal access token read-only — it has the same permissions as you. Keep the token to yourself; "Disconnect" in the Canvas dialog deletes it from Chalk (revoke it in Canvas too if you want it dead).
- The token is stored on the Chalk server, **in plain text** in `data/chalk.json` (mode `0600`, git-ignored), and is never sent back to the browser. Anyone who can read that file can use the token.

## Options (environment variables)

| Variable             | Default                      | |
|----------------------|------------------------------|---|
| `PORT`               | `8087`                       | Port Chalk listens on |
| `BIND`               | `127.0.0.1`                  | Use `0.0.0.0` to reach it from other machines (put HTTPS in front, and set `PUBLIC_URL`) |
| `MODEL`              | `gemma4:e2b`                 | Any Ollama model tag (needs tool-calling support for the Canvas tool) |
| `OLLAMA_URL`         | `http://127.0.0.1:11434`     | Where Ollama is listening |
| `VORTICE_PUBLIC_KEY` | unset                        | Your app's public key from Vortice. **Required to log in.** |
| `VORTICE_URL`        | `http://localhost:8081`      | Where Vortice is |
| `PUBLIC_URL`         | `http://localhost:$PORT`     | The address you open Chalk at (used for the login callback; `https://` makes cookies `Secure`) |
| `CHALK_DATA`         | `data/chalk.json`            | Where users, sessions and Canvas settings are saved |
| `SKIP_PULL`          | unset                        | Set to `1` to skip `git pull` |

## How it works

The browser keeps the conversation and POSTs it to `/api/chat`. Chalk adds a system prompt (today's date, who you are, whether Canvas is connected) and forwards it to Ollama's `/api/chat` with the tool definition. If the model asks for a tool, Chalk runs it on the server, feeds the result back, and repeats (up to 4 rounds). Ollama's newline-delimited JSON is streamed straight to the browser, so tokens appear as they're generated, with small `{"tool": …}` events for the "Checking Canvas…" line. `GET /api/status` powers the status dot (Ollama reachable? model pulled?).

Routes: `GET /auth/login`, `GET /auth/vortice/callback`, `POST /auth/logout`, `GET /api/me`, `POST|DELETE /api/canvas`, `GET /api/canvas/assignments?month=YYYY-MM`, `POST /api/chat`.
