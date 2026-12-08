#!/usr/bin/env bash
# Pull the latest code, make sure the selected model engine is ready, then run Chalk.
#
#   ./run-local.sh                      # http://127.0.0.1:32786 (engine saved in the app wins)
#   BIND=0.0.0.0 ./run-local.sh         # reachable from other machines on your network
#   SKIP_PULL=1 ./run-local.sh          # don't `git pull`
#   MODEL_PROVIDER=mistralrs ./run-local.sh   # run the model inside Chalk (no Ollama)
#   MODEL=qwen3.5:4b PORT=9000 ./run-local.sh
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

# The engine picked in the app is saved in the data file. Use it unless .env explicitly sets
# MODEL_PROVIDER, so switching between Ollama and mistral.rs survives restarts.
saved_provider() {
  local file="${CHALK_DATA:-data/chalk.json}"
  [ -f "$file" ] || return 1
  sed -n 's/.*"model_provider"[[:space:]]*:[[:space:]]*"\([a-zA-Z.]*\)".*/\1/p' "$file" | head -n 1
}

MODEL_PROVIDER="${MODEL_PROVIDER:-$(saved_provider || true)}"
export MODEL_PROVIDER="${MODEL_PROVIDER:-mistralrs}"
export PORT="${PORT:-32786}"
# The embedded mistral.rs engine is a large dependency; two jobs keeps release builds within
# 8 GB of RAM. Override with CARGO_BUILD_JOBS on a bigger machine.
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-2}"
if [ "$MODEL_PROVIDER" = "ollama" ]; then
  export MODEL="${MODEL:-qwen3.5:2b}"
  export OLLAMA_URL="${OLLAMA_URL:-http://127.0.0.1:11434}"
elif [ "$MODEL_PROVIDER" = "mistralrs" ] || [ "$MODEL_PROVIDER" = "mistral.rs" ]; then
  export MODEL="${MODEL:-qwen3.5:2b}"
  export MISTRALRS_MODELS="${MISTRALRS_MODELS:-$PWD/models}"
elif [ "$MODEL_PROVIDER" = "opencode" ] || [ "$MODEL_PROVIDER" = "opencode-go" ] || [ "$MODEL_PROVIDER" = "opencodego" ]; then
  export OPENCODE_URL="${OPENCODE_URL:-https://opencode.ai/inference/go/openai/v1}"
  export OPENCODE_MODEL="${OPENCODE_MODEL:-deepseek-v4.1-flash}"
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

# 3-4. Local model engine (skipped for OpenAI-compatible providers) ---------------------
if [ "$MODEL_PROVIDER" = "ollama" ]; then
  command -v ollama >/dev/null 2>&1 || die "Ollama isn't installed. Get it from https://ollama.com/download
(macOS: brew install ollama; Linux: curl -fsSL https://ollama.com/install.sh | sh), then re-run this script."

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
elif [ "$MODEL_PROVIDER" = "mistralrs" ] || [ "$MODEL_PROVIDER" = "mistral.rs" ]; then
  mkdir -p "$MISTRALRS_MODELS"
  say "mistral.rs runs inside Chalk; models are kept in $MISTRALRS_MODELS"
  say "Existing Ollama models are reused automatically. Missing catalog models download from Hugging Face in the background."
elif [ "$MODEL_PROVIDER" = "opencode" ] || [ "$MODEL_PROVIDER" = "opencode-go" ] || [ "$MODEL_PROVIDER" = "opencodego" ]; then
  if [ -z "${OPENCODE_API_KEY:-}" ] && [ -z "${OPENCODE_GO_API_KEY:-}" ]; then
    say "No OPENCODE_API_KEY is set. Add it in Settings → OpenCode Go in the app, or in .env."
  fi
  say "Using OpenCode Go at ${OPENCODE_URL} (model: $OPENCODE_MODEL). Ollama is not required."
else
  say "Using an OpenAI-compatible model server at ${MODEL_URL} (model: $MODEL). Ollama is not required."
fi

# 5. Run -----------------------------------------------------------------------
# Shown in the page header so you can tell which commit is running.
CHALK_VERSION="$(git rev-parse --short=7 HEAD 2>/dev/null || true)"
export CHALK_VERSION
say "Building and starting Chalk (first build compiles the embedded inference engine and takes several minutes)"
cargo run --release
