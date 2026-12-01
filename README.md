# Chalk

A small Rust chat page for a local [Ollama](https://ollama.com) model (`gemma4:e2b`), with **Log in with Vortice**, a place to save your **Canvas** access token, and a **read-only** `get_canvas_assignments` tool the model can call to see what's due this month.

```bash
./run-local.sh
```

That pulls the latest code, starts `ollama serve` if it isn't running, pulls the model if it's missing, and serves the chat UI at <http://localhost:8087>.

**One-time setup on the machine that runs it:** [Rust](https://rustup.rs) and [Ollama](https://ollama.com/download).

## Setting up login (Vortice)

Vortice isn't OAuth: Chalk sends you to Vortice's hosted login page, Vortice sends you back with a key, and Chalk checks that key server-to-server. To enable it:

By default Chalk assumes the deployed setup: Vortice at **<https://www.vortice.app>** and Chalk served at **<https://chalk.vortice.app>**, the address registered with Vortice. After logging in, Vortice sends the browser back to `https://chalk.vortice.app/auth/vortice/callback`.

1. Register Chalk on Vortice at `/dash/app/new/`. The address is a bare `host[:port]` with no scheme, here **`chalk.vortice.app`**. It must match `PUBLIC_URL` (below) exactly.
2. Copy the **public key** it shows you into a `.env` file next to `run-local.sh` (or into the server's environment):

   ```bash
   VORTICE_PUBLIC_KEY=the_public_key
   ```
3. Run Chalk where `chalk.vortice.app` points (behind HTTPS, e.g. nginx → `127.0.0.1:8087`), open it, and click **Log in with Vortice**.

**Trying it on your own machine instead?** Vortice only redirects back to a registered address, so for a local run register a local one (for a local Vortice: `cargo run --no-default-features --features=staging` in `../vortice`, then `/dash/app/new/` with `localhost:8087`) and override the defaults in `.env`:

```bash
VORTICE_PUBLIC_KEY=the_local_apps_public_key
VORTICE_URL=http://localhost:8081
PUBLIC_URL=http://localhost:8087
```

(`localhost` and `127.0.0.1` count as different hosts.)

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
| `BIND`               | `127.0.0.1`                  | Use `0.0.0.0` to reach it from other machines. For a public site, keep `127.0.0.1` and put an HTTPS reverse proxy in front |
| `MODEL`              | `gemma4:e2b`                 | Any Ollama model tag (needs tool-calling support for the Canvas tool) |
| `OLLAMA_URL`         | `http://127.0.0.1:11434`     | Where Ollama is listening |
| `VORTICE_PUBLIC_KEY` | unset                        | Your app's public key from Vortice. **Required to log in.** |
| `VORTICE_URL`        | `https://www.vortice.app`    | Where Vortice is |
| `PUBLIC_URL`         | `https://chalk.vortice.app`  | The public address Chalk is served at, used for the login callback. Its host must be the one registered with Vortice. `https://` makes cookies `Secure` |
| `CHALK_DATA`         | `data/chalk.json`            | Where users, sessions and Canvas settings are saved |
| `SKIP_PULL`          | unset                        | Set to `1` to skip `git pull` |

## How it works

The browser keeps the conversation and POSTs it to `/api/chat`. Chalk adds a system prompt (today's date, who you are, whether Canvas is connected) and forwards it to Ollama's `/api/chat` with the tool definition. If the model asks for a tool, Chalk runs it on the server, feeds the result back, and repeats (up to 4 rounds). Ollama's newline-delimited JSON is streamed straight to the browser, so tokens appear as they're generated, with small `{"tool": …}` events for the "Checking Canvas…" line. `GET /api/status` powers the status dot (Ollama reachable? model pulled?).

Routes: `GET /auth/login`, `GET /auth/vortice/callback`, `POST /auth/logout`, `GET /api/me`, `POST|DELETE /api/canvas`, `GET /api/canvas/assignments?month=YYYY-MM`, `POST /api/chat`.
