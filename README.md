# Chalk

A small Rust chat page for a local [Ollama](https://ollama.com) model (`gemma4:e2b`), with simple **username + password accounts**, a place to save your **Canvas** access token, and a **read-only** `get_canvas_assignments` tool the model can call to see what's due this month.

```bash
./run-local.sh
```

That pulls the latest code, starts `ollama serve` if it isn't running, pulls the model if it's missing, and serves the chat UI at <http://localhost:8087>.

**One-time setup on the machine that runs it:** [Rust](https://rustup.rs) and [Ollama](https://ollama.com/download).

## Always-on service that updates itself (macOS)

`run-local.sh` is for trying things. For a Mac that should just keep running Chalk (say the iMac at home, while you push changes from school), install it as a service once:

```bash
# on the iMac, inside the chalk checkout
# 1. stop any ./run-local.sh that's still running (the service needs the port)
./chalk-service.sh install
```

From then on, launchd keeps Chalk running (it comes back after crashes and reboots) and **no SSH is needed**:

1. About once a minute it runs `git fetch`. When the branch it tracks (`main`) has new commits it fast-forwards and builds them in the background. The old version keeps serving while that happens.
2. When the build succeeds it swaps the new version in (a second or two of downtime; chats in progress are cut off). The commit now running shows in the page header, so from school you can check the push landed. Reload the page to pick up UI changes.
3. If the build fails, or the new version crashes right after starting, it's dropped and the last working version keeps running (or is put back). The next commit you push gets a fresh try.
4. Edits to `chalk-service.sh` itself are picked up too, by restarting the supervisor after that update.

It also starts `ollama serve` if it isn't running and pulls the model if it's missing, and keeps the Mac from idle-sleeping (the display can still sleep).

```bash
./chalk-service.sh status      # running? which commit? last log lines
./chalk-service.sh logs        # follow .service/chalk.log (builds and build errors show up here)
./chalk-service.sh restart     # after editing .env
./chalk-service.sh uninstall
```

Things to know:

- It runs as a login-session agent (`~/Library/LaunchAgents`), so the iMac has to be **logged in**. Turn on *System Settings → Users & Groups → Automatically log in as…* so it also recovers after a power cut.
- `git fetch` has to work with no terminal: a public repo, or HTTPS credentials saved in the keychain, or an SSH key without a passphrase. `install` checks this.
- It only **fast-forwards**. If you've edited tracked files on the iMac in a way that clashes with an incoming change, it logs "Can't fast-forward" and keeps the current version; `git stash` (or `git checkout .`) in the checkout fixes that.
- Whatever lands on the tracked branch gets built and run on that Mac, so anyone with push access to the repo can run code there.
- It reads the same `.env` as `run-local.sh` (plus `CHECK_INTERVAL`, seconds between checks, default 60) and uses the same `data/chalk.json`, so accounts carry over. Log files and build state live in `.service/` (git-ignored).

## Accounts

Open Chalk and choose **Create an account**: pick a username (3–20 letters, numbers or underscores, case-insensitive) and a password (at least 8 characters). There's no email or password reset, so if you forget a password the account can only be removed from the data file by whoever runs the server.

- Passwords are stored as **Argon2id** hashes (random salt), never in plain text.
- Logging in starts a server-side session (30 days). The browser only holds a random id in an `HttpOnly`, `SameSite=Lax` cookie. **Log out** ends it.
- Failed logins are rate limited (5 wrong passwords per username and 20 per address in 15 minutes), as are new sign-ups (10 per address per hour).
- Anyone who can reach the page can create an account and use your Ollama model, so keep it on `127.0.0.1` or behind something that restricts access unless you want that.

**Running it on the internet:** keep `BIND=127.0.0.1` and put an HTTPS reverse proxy in front (e.g. nginx → `127.0.0.1:8087`). Have the proxy send `X-Forwarded-Proto` and `X-Forwarded-For` (`proxy_set_header X-Forwarded-Proto $scheme;` and `proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;`) so cookies are marked `Secure` and the rate limits see the real client address. Or set `COOKIE_SECURE=1` to always mark them `Secure`.

**Upgrading from the old Vortice login:** accounts created that way have no password. They can't log in, and their usernames stay reserved so nobody can claim them (and the Canvas token saved on them). To reuse a name, delete that user's entry from `data/chalk.json` while Chalk is stopped. Chalk prints a note at startup if any exist.

## Canvas (read-only)

Click **Connect Canvas** in the header and enter your school's Canvas address (like `https://yourschool.instructure.com`) and an access token (Canvas → Account → Settings → Approved Integrations → **+ New Access Token**). Chalk checks them with a read-only request, saves them, and shows what's due this month. In chat, the model calls its `get_canvas_assignments` tool whenever you ask about homework or deadlines.

- **Chalk only ever sends `GET` requests to Canvas** (`/api/v1/users/self` to verify, `/api/v1/planner/items` for assignments, quizzes and graded discussions). There's no code path for submitting or editing anything, and the model has no tool that could.
- Canvas can't make a normal access token read-only — it has the same permissions as you. Keep the token to yourself; "Disconnect" in the Canvas dialog deletes it from Chalk (revoke it in Canvas too if you want it dead).
- The token is stored on the Chalk server, **in plain text** in `data/chalk.json` (mode `0600`, git-ignored), and is never sent back to the browser. Anyone who can read that file can use the token.

## Options (environment variables)

You can put these in a `.env` file next to `run-local.sh` (it's git-ignored and loaded automatically).

| Variable        | Default                  | |
|-----------------|--------------------------|---|
| `PORT`          | `8087`                   | Port Chalk listens on |
| `BIND`          | `127.0.0.1`              | Use `0.0.0.0` to reach it from other machines. For a public site, keep `127.0.0.1` and put an HTTPS reverse proxy in front |
| `MODEL`         | `gemma4:e2b`             | Any Ollama model tag (needs tool-calling support for the Canvas tool) |
| `OLLAMA_URL`    | `http://127.0.0.1:11434` | Where Ollama is listening |
| `CHALK_DATA`    | `data/chalk.json`        | Where accounts, sessions and Canvas settings are saved |
| `COOKIE_SECURE` | unset                    | Set to `1` to always mark the session cookie `Secure` (otherwise it is when the proxy sends `X-Forwarded-Proto: https`) |
| `SKIP_PULL`     | unset                    | Set to `1` to skip `git pull` |
| `CHECK_INTERVAL`| `60`                     | Only for `chalk-service.sh`: seconds between checks for new commits |

## How it works

The browser keeps the conversation and POSTs it to `/api/chat`. Chalk adds a system prompt (today's date, who you are, whether Canvas is connected) and forwards it to Ollama's `/api/chat` with the tool definition. If the model asks for a tool, Chalk runs it on the server, feeds the result back, and repeats (up to 4 rounds). Ollama's newline-delimited JSON is streamed straight to the browser, so tokens appear as they're generated, with small `{"tool": …}` events for the "Checking Canvas…" line. `GET /api/status` powers the status dot (Ollama reachable? model pulled?).

Routes: `POST /api/signup`, `POST /api/login`, `POST /api/logout`, `GET /api/me`, `POST|DELETE /api/canvas`, `GET /api/canvas/assignments?month=YYYY-MM`, `POST /api/chat`.
