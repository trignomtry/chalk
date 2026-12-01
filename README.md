# Chalk

A tiny Rust chat page for testing a local [Ollama](https://ollama.com) model (`gemma4:e2b`).

```bash
./run-local.sh
```

That pulls the latest code, starts `ollama serve` if it isn't running, pulls the model if it's missing, and serves the chat UI at <http://127.0.0.1:8087>.

**One-time setup on the machine that runs it:** [Rust](https://rustup.rs) and [Ollama](https://ollama.com/download).

## Options (environment variables)

| Variable     | Default                  | |
|--------------|--------------------------|---|
| `PORT`       | `8087`                   | Port Chalk listens on |
| `BIND`       | `127.0.0.1`              | Use `0.0.0.0` to reach it from other machines (there is no auth) |
| `MODEL`      | `gemma4:e2b`             | Any Ollama model tag |
| `OLLAMA_URL` | `http://127.0.0.1:11434` | Where Ollama is listening |
| `SKIP_PULL`  | unset                    | Set to `1` to skip `git pull` |

## How it works

The browser keeps the conversation and POSTs it to `/api/chat`. Chalk adds the model name, forwards it to Ollama's `/api/chat`, and streams Ollama's newline-delimited JSON straight back, so tokens appear as they're generated. `GET /api/status` powers the status dot (Ollama reachable? model pulled?).
