#!/usr/bin/env bash
# Pull the latest code, make sure Ollama + the model are ready, then run Chalk.
#
#   ./run-local.sh                      # http://127.0.0.1:8087
#   BIND=0.0.0.0 ./run-local.sh         # reachable from other machines on your network
#   SKIP_PULL=1 ./run-local.sh          # don't `git pull`
#   MODEL=gemma4:e4b PORT=9000 ./run-local.sh
#
# For a machine that should run Chalk all the time and update itself from git, use
# ./chalk-service.sh install instead (see the README).
#
# Optional settings (COOKIE_SECURE=1, CHALK_DATA=…, …) can go in a file named .env next
# to this script; it is git-ignored. See the README for the full list.
set -eu

cd "$(dirname "$0")"

# Load optional local settings from .env.
if [ -f .env ]; then
  set -a
  # shellcheck disable=SC1091
  . ./.env
  set +a
fi

export PORT="${PORT:-8087}"
export MODEL_PROVIDER="${MODEL_PROVIDER:-ollama}"
if [ "$MODEL_PROVIDER" = "ollama" ]; then
  export MODEL="${MODEL:-gemma4:e2b}"
  export OLLAMA_URL="${OLLAMA_URL:-http://127.0.0.1:11434}"
else
  export MODEL="${MODEL:-local-model}"
  export MODEL_URL="${MODEL_URL:-http://127.0.0.1:1234/v1}"
fi

say() { printf '\n==> %s\n' "$*"; }
die() { printf '\nERROR: %s\n' "$*" >&2; exit 1; }

# 1. Latest code ---------------------------------------------------------------
if [ "${SKIP_PULL:-0}" != "1" ]; then
  say "Getting latest changes"
  git pull --ff-only || die "git pull failed. Fix it (or run SKIP_PULL=1 ./run-local.sh to run what's checked out)."
fi

# 2. Tooling -------------------------------------------------------------------
# A fresh shell may not have cargo on PATH yet even if rustup is installed.
if ! command -v cargo >/dev/null 2>&1 && [ -f "$HOME/.cargo/env" ]; then
  # shellcheck disable=SC1091
  . "$HOME/.cargo/env"
fi
command -v cargo >/dev/null 2>&1 || die "Rust (cargo) isn't installed. Install it with:
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
then open a new terminal and re-run this script."

OLLAMA_PID=""
cleanup() {
  if [ -n "$OLLAMA_PID" ]; then
    echo "Stopping the ollama server this script started..."
    kill "$OLLAMA_PID" 2>/dev/null || true
  fi
}
trap cleanup EXIT

# 3-4. Local Ollama server and model (skipped for OpenAI-compatible providers) ---
if [ "$MODEL_PROVIDER" = "ollama" ]; then
  command -v ollama >/dev/null 2>&1 || die "Ollama isn't installed. Get it from https://ollama.com/download
(or: brew install ollama), then re-run this script."

  ollama_up() { curl -fsS -o /dev/null "$OLLAMA_URL/api/version" 2>/dev/null; }

  if ollama_up; then
    say "Ollama is already running at $OLLAMA_URL"
  else
    say "Starting ollama serve (log: .ollama-serve.log)"
    ollama serve >.ollama-serve.log 2>&1 &
    OLLAMA_PID=$!
    tries=0
    until ollama_up; do
      tries=$((tries + 1))
      if [ "$tries" -gt 60 ] || ! kill -0 "$OLLAMA_PID" 2>/dev/null; then
        tail -n 20 .ollama-serve.log >&2 || true
        die "ollama serve didn't come up. See .ollama-serve.log"
      fi
      sleep 0.5
    done
  fi

  if ollama show "$MODEL" >/dev/null 2>&1; then
    say "Model $MODEL is already pulled"
  else
    say "Pulling $MODEL (one-time download, several GB)"
    ollama pull "$MODEL" || die "Couldn't pull $MODEL."
  fi
else
  say "Using an OpenAI-compatible model server at ${MODEL_URL} (model: $MODEL). Ollama is not required."
fi

# 5. Run -----------------------------------------------------------------------
# Shown in the page header so you can tell which commit is running.
CHALK_VERSION="$(git rev-parse --short=7 HEAD 2>/dev/null || true)"
export CHALK_VERSION
say "Building and starting Chalk (first build takes a minute or two)"
cargo run --release
