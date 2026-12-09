#!/usr/bin/env bash
# Chalk as an always-on Linux service that keeps itself up to date (systemd).
#
#   ./chalk-service.sh install     # set everything up, start it; it then survives crashes and reboots
#   ./chalk-service.sh status      # running? which commit? last log lines
#   ./chalk-service.sh logs        # follow the log (.service/chalk.log)
#   ./chalk-service.sh restart     # e.g. after editing .env
#   ./chalk-service.sh uninstall
#   ./chalk-service.sh browser     # (re)install the browser agent's Python + Chromium
#   ./chalk-service.sh run         # what systemd runs (you can also run it by hand in a terminal)
#
# On a fresh machine: clone the repo as the user that should run Chalk, then run install. It asks
# for sudo only to install missing packages and to register the systemd unit. It also installs
# Rust (rustup) for that user if cargo is missing.
#
# Once installed, the service checks GitHub every minute. When the branch this checkout tracks has
# new commits it fast-forwards, builds them (the old version keeps serving meanwhile), then swaps
# the new binary in. A build that fails, or a new version that dies right after starting, is
# dropped and the last working version keeps running. Nothing here needs SSH after the install.
#
# Settings go in .env next to this script (same file run-local.sh reads), plus:
#   OPENCODE_API_KEY=...     OpenCode Go, the default engine (or save the key in Settings)
#   MISTRALRS_ENABLED=1      allow the in-process mistral.rs engine (off by default; loads models)
#   OLLAMA_ENABLED=1         allow Ollama (off by default; this script then also runs `ollama serve`)
#   CHECK_INTERVAL=60        seconds between update checks
#   CHALK_UNIT=chalk         systemd unit name, to run several checkouts on one machine
#   CHALK_FEATURES=          extra cargo features, e.g. mistralrs/cuda for an NVIDIA GPU
#   CHALK_SKIP_BROWSER=1     don't set up the browser agent during install
#   CHALK_ALLOW_ROOT=1       allow installing as root (not recommended)
set -u

cd "$(dirname "$0")" || exit 1
ROOT="$(pwd -P)"
SCRIPT="$ROOT/$(basename "$0")"
STATE="$ROOT/.service"
LOG="$STATE/chalk.log"
UNIT_NAME="${CHALK_UNIT:-chalk}"
UNIT_NAME="${UNIT_NAME%.service}"
UNIT="$UNIT_NAME.service"
UNIT_PATH="/etc/systemd/system/$UNIT"
VENV="$STATE/venv"

say() { printf '\n==> %s\n' "$*"; }
die() { printf '\nERROR: %s\n' "$*" >&2; exit 1; }
log() { printf '%s  %s\n' "$(date '+%Y-%m-%d %H:%M:%S')" "$*"; }
short() { printf '%s' "${1:0:7}"; }
slurp() { cat "$1" 2>/dev/null || true; }   # contents of a small state file, or nothing

# The engine picked in the app is saved in the data file. Use it unless .env explicitly sets
# MODEL_PROVIDER, so the engine you pick survives restarts.
saved_provider() {
  local file="${CHALK_DATA:-data/chalk.json}"
  [ -f "$file" ] || return 1
  sed -n 's/.*"model_provider"[[:space:]]*:[[:space:]]*"\([a-zA-Z.]*\)".*/\1/p' "$file" | head -n 1
}

# 1, true, yes or on (any case) turn a switch on; the server reads these the same way.
flag_on() {
  case "$(printf '%s' "${1:-}" | tr '[:upper:]' '[:lower:]' | tr -d '[:space:]')" in
    1|true|yes|on) return 0 ;;
    *) return 1 ;;
  esac
}

# systemd starts services with a bare PATH, so add where cargo, pipx tools and Ollama usually live
# (after the existing PATH, so whatever you installed from wins).
setup_path() {
  case ":$PATH:" in *":$HOME/.cargo/bin:"*) return 0 ;; esac
  PATH="$PATH:$HOME/.cargo/bin:$HOME/.local/bin:/usr/local/bin:/usr/local/sbin:/usr/sbin:/sbin"
  export PATH
}

load_env() {
  if [ -f .env ]; then
    set -a
    # shellcheck disable=SC1091
    . ./.env
    set +a
  fi
  PORT="${PORT:-32786}"
  MODEL_PROVIDER="${MODEL_PROVIDER:-$(saved_provider || true)}"
  # OpenCode Go is the default. mistral.rs and Ollama load models / start a server, so they are
  # only used when MISTRALRS_ENABLED / OLLAMA_ENABLED is set; otherwise fall back to OpenCode Go.
  case "$MODEL_PROVIDER" in
    ollama) flag_on "${OLLAMA_ENABLED:-}" || MODEL_PROVIDER="opencode" ;;
    mistralrs|mistral.rs|mistral) flag_on "${MISTRALRS_ENABLED:-}" || MODEL_PROVIDER="opencode" ;;
  esac
  MODEL_PROVIDER="${MODEL_PROVIDER:-opencode}"
  if [ "$MODEL_PROVIDER" = "ollama" ]; then
    MODEL="${MODEL:-qwen3.5:2b}"
    OLLAMA_URL="${OLLAMA_URL:-http://127.0.0.1:11434}"
  elif [ "$MODEL_PROVIDER" = "mistralrs" ] || [ "$MODEL_PROVIDER" = "mistral.rs" ]; then
    MODEL="${MODEL:-qwen3.5:2b}"
    MISTRALRS_MODELS="${MISTRALRS_MODELS:-$ROOT/models}"
    export MISTRALRS_MODELS
  elif [ "$MODEL_PROVIDER" = "opencode" ] || [ "$MODEL_PROVIDER" = "opencode-go" ] || [ "$MODEL_PROVIDER" = "opencodego" ]; then
    OPENCODE_URL="${OPENCODE_URL:-https://opencode.ai/inference/go/openai/v1}"
    OPENCODE_MODEL="${OPENCODE_MODEL:-deepseek-v4.1-flash}"
    export OPENCODE_URL OPENCODE_MODEL
  else
    MODEL="${MODEL:-local-model}"
    MODEL_URL="${MODEL_URL:-http://127.0.0.1:1234/v1}"
    export MODEL_URL
  fi
  # The browser agent runs in the virtualenv `install` / `browser` created, if there is one.
  if [ -z "${CHALK_BROWSER_PYTHON:-}" ] && [ -x "$VENV/bin/python" ]; then
    CHALK_BROWSER_PYTHON="$VENV/bin/python"
    export CHALK_BROWSER_PYTHON
  fi
  CHECK_INTERVAL="${CHECK_INTERVAL:-60}"
  CHALK_FEATURES="${CHALK_FEATURES:-}"
  # The mistral.rs engine is compiled in (it is large), even when MISTRALRS_ENABLED is off; keep
  # release builds within 8 GB of RAM.
  CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-2}"
  export PORT MODEL MODEL_PROVIDER OLLAMA_URL CARGO_BUILD_JOBS
}

# No terminal under systemd: a git prompt would hang forever, and an SSH key behind an agent
# or passphrase would only work while you're logged in. Fail fast instead, in install and in run.
git_noninteractive() {
  export GIT_TERMINAL_PROMPT=0
  GIT_SSH_COMMAND="${GIT_SSH_COMMAND:-ssh -o BatchMode=yes}"
  export GIT_SSH_COMMAND
}

# ---- install helpers -----------------------------------------------------------------------

as_root() {
  if [ "$(id -u)" -eq 0 ]; then "$@"; else sudo "$@"; fi
}

need_root_ok() {
  [ "$(id -u)" -eq 0 ] && return 0
  command -v sudo >/dev/null 2>&1 \
    || die "This step needs root and sudo isn't installed. Install sudo, or run this as root with CHALK_ALLOW_ROOT=1."
  # Ask once, up front, rather than halfway through the install.
  sudo -v || die "sudo failed. The install needs it to add packages and register the systemd unit."
}

pkg_manager() {
  local m
  for m in apt-get dnf yum pacman zypper; do
    command -v "$m" >/dev/null 2>&1 && { printf '%s' "$m"; return 0; }
  done
  return 1
}

# Names of the packages that provide git, curl, a C toolchain, cmake, pkg-config, Python and
# bubblewrap (the OS sandbox Chalk Build compiles apps inside; the package is `bubblewrap` everywhere).
pkg_list() {
  case "$1" in
    apt-get) echo "git curl ca-certificates build-essential pkg-config cmake python3 python3-venv bubblewrap" ;;
    dnf|yum) echo "git curl ca-certificates gcc gcc-c++ make pkgconf-pkg-config cmake python3 bubblewrap" ;;
    pacman)  echo "git curl ca-certificates base-devel cmake python bubblewrap" ;;
    zypper)  echo "git curl ca-certificates gcc gcc-c++ make pkg-config cmake python3 bubblewrap" ;;
  esac
}

# Install build tools only when something is actually missing, so a prepared machine isn't touched.
ensure_packages() {
  local missing="" tool
  for tool in git curl cc make cmake pkg-config python3 bwrap; do
    command -v "$tool" >/dev/null 2>&1 || missing="$missing $tool"
  done
  # Debian/Ubuntu split `python3 -m venv` into its own package.
  if command -v python3 >/dev/null 2>&1 && ! python3 -c 'import ensurepip, venv' >/dev/null 2>&1; then
    missing="$missing python3-venv"
  fi
  [ -n "$missing" ] || return 0

  local pm
  pm="$(pkg_manager)" || die "Missing:$missing, and no known package manager (apt, dnf, yum, pacman, zypper) was found.
Install git, curl, a C compiler, make, cmake, pkg-config, python3 and bubblewrap, then re-run this."
  say "Installing build tools with $pm (missing:$missing)"
  need_root_ok
  # shellcheck disable=SC2046
  case "$pm" in
    apt-get) as_root env DEBIAN_FRONTEND=noninteractive apt-get update -qq \
               && as_root env DEBIAN_FRONTEND=noninteractive apt-get install -y -qq $(pkg_list "$pm") ;;
    dnf|yum) as_root "$pm" install -y -q $(pkg_list "$pm") ;;
    pacman)  as_root pacman -S --needed --noconfirm $(pkg_list "$pm") ;;
    zypper)  as_root zypper --non-interactive install $(pkg_list "$pm") ;;
  esac || die "Couldn't install packages with $pm. Install git, curl, a C compiler, make, cmake, pkg-config, python3 and bubblewrap yourself, then re-run."
}

# rustup 1.28+ no longer fetches the toolchain named in rust-toolchain.toml on its own, so make
# sure that exact one is installed. (Without rustup, the system cargo is used as it is.)
ensure_toolchain() {
  command -v rustup >/dev/null 2>&1 || return 0
  local channel
  channel="$(sed -n 's/^[[:space:]]*channel[[:space:]]*=[[:space:]]*"\([^"]*\)".*/\1/p' rust-toolchain.toml 2>/dev/null | head -n 1)"
  [ -n "$channel" ] || return 0
  rustup run "$channel" rustc --version >/dev/null 2>&1 && return 0
  log "Installing the Rust toolchain $channel"
  rustup toolchain install "$channel" --profile minimal
}

ensure_rust() {
  if ! command -v cargo >/dev/null 2>&1; then
    say "Installing Rust (rustup) for $(id -un)"
    curl --proto '=https' --tlsv1.2 -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain none \
      || die "rustup failed to install. Install Rust from https://rustup.rs and re-run this."
    # shellcheck disable=SC1091
    [ -f "$HOME/.cargo/env" ] && . "$HOME/.cargo/env"
    command -v cargo >/dev/null 2>&1 || die "cargo still isn't on the PATH after installing rustup."
  fi
  ensure_toolchain || die "Couldn't install the Rust toolchain pinned in rust-toolchain.toml."
}

# Port holder, if any: pid and command, one line. Needs `ss` or `lsof`; skipped when neither exists.
port_holder() {
  if command -v ss >/dev/null 2>&1; then
    ss -H -ltnp "sport = :$PORT" 2>/dev/null | head -n 1
  elif command -v lsof >/dev/null 2>&1; then
    lsof -nP -iTCP:"$PORT" -sTCP:LISTEN 2>/dev/null | sed -n 2p
  fi
}

# The browser agent is a Python Playwright bridge. A virtualenv keeps it clear of the system
# Python (Debian and Ubuntu refuse system-wide pip installs) and survives distro upgrades.
cmd_browser() {
  setup_path
  command -v python3 >/dev/null 2>&1 || die "python3 isn't installed."
  mkdir -p "$STATE"
  say "Setting up the browser agent in $VENV"
  python3 -m venv "$VENV" \
    || die "Couldn't create a virtualenv. On Debian/Ubuntu: sudo apt install python3-venv"
  "$VENV/bin/python" -m pip install --quiet --upgrade pip \
    && "$VENV/bin/python" -m pip install --quiet -r browser/requirements.txt \
    || die "Couldn't install Playwright into $VENV."
  # Chromium needs a handful of shared libraries; Playwright knows the package names for the
  # distros it supports. Failing here is not fatal: the rest of Chalk doesn't need a browser.
  if [ "$(id -u)" -eq 0 ] || command -v sudo >/dev/null 2>&1; then
    say "Installing Chromium's system libraries"
    as_root env "PATH=$PATH" "$VENV/bin/python" -m playwright install-deps chromium \
      || printf 'WARNING: could not install Chromium'"'"'s system libraries; the browser agent may not start.\n' >&2
  fi
  say "Downloading Chromium for Playwright"
  "$VENV/bin/python" -m playwright install chromium \
    || die "Couldn't download Chromium. Re-run ./chalk-service.sh browser once you're online."
  say "Browser agent ready. Restart Chalk to use it: ./chalk-service.sh restart"
}

# ---- systemd unit --------------------------------------------------------------------------

# Systemd splits Environment= and ExecStart= on whitespace and expands % (and, in ExecStart, $), so
# quote what we put in those. WorkingDirectory= takes one raw path: quotes would become part of it.
unit_quote() {
  local s="$1"
  s="${s//\\/\\\\}"; s="${s//\"/\\\"}"; s="${s//%/%%}"
  printf '"%s"' "$s"
}
exec_quote() {
  local s="$1"
  s="${s//\\/\\\\}"; s="${s//\"/\\\"}"; s="${s//%/%%}"; s="${s//\$/\$\$}"
  printf '"%s"' "$s"
}

unit_text() {
  local bash_bin
  bash_bin="$(command -v bash)"
  cat <<EOF
[Unit]
Description=Chalk life assistant (self-updating from git)
Wants=network-online.target
After=network-online.target

[Service]
Type=simple
User=$(id -un)
Group=$(id -gn)
WorkingDirectory=${ROOT//%/%%}
Environment=$(unit_quote "PATH=$HOME/.cargo/bin:$HOME/.local/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin")
Environment=$(unit_quote "CHALK_SERVICE_UNIT=$UNIT")
ExecStart=$(exec_quote "$bash_bin") $(exec_quote "$SCRIPT") run
# The supervisor restarts the server and the build; anything that makes the supervisor itself
# exit (new script version, a settings change saved in the app) should bring it straight back.
Restart=always
RestartSec=5
TimeoutStopSec=30
KillMode=control-group
SyslogIdentifier=$UNIT_NAME
LimitNOFILE=65536

[Install]
WantedBy=multi-user.target
EOF
}

unit_installed() { [ -f "$UNIT_PATH" ]; }

cmd_install() {
  [ "$(uname -s)" = "Linux" ] || die "chalk-service.sh install only supports Linux (it uses systemd)."
  [ -d /run/systemd/system ] || die "This machine isn't running systemd, which the service needs."
  command -v systemctl >/dev/null 2>&1 || die "systemctl isn't available."
  if [ "$(id -u)" -eq 0 ] && [ "${CHALK_ALLOW_ROOT:-0}" != "1" ]; then
    die "Run the install as the regular user that should run Chalk (it uses sudo where it must), not as root.
Chromium and the build are better off without root. To really run as root: CHALK_ALLOW_ROOT=1 $0 install"
  fi

  setup_path
  need_root_ok
  ensure_packages
  ensure_rust
  setup_path
  load_env

  if [ "$MODEL_PROVIDER" = "ollama" ] && ! command -v ollama >/dev/null 2>&1; then
    die "Ollama isn't installed. Install it with:
  curl -fsSL https://ollama.com/install.sh | sh
or drop OLLAMA_ENABLED from .env and use OpenCode Go (the default)."
  fi

  git rev-parse --verify -q '@{u}' >/dev/null 2>&1 \
    || die "This checkout's branch doesn't track a remote branch. Run: git branch --set-upstream-to=origin/main"
  git_noninteractive
  git fetch --quiet || die "'git fetch' failed without a terminal. The service has to fetch on its own: use a
public repo, HTTPS credentials saved with 'git config credential.helper store', or an SSH key with no
passphrase (and run 'ssh -T git@github.com' once so the host key is known). Agent-held keys don't work
for a background service."

  mkdir -p "$STATE"
  if [ "${CHALK_SKIP_BROWSER:-0}" != "1" ] && [ ! -x "$VENV/bin/python" ]; then
    # In a subshell: its failures `exit`, and Chalk works fine without a browser.
    ( cmd_browser ) || printf '\nWARNING: browser agent setup failed; Chalk will work without it. Retry: ./chalk-service.sh browser\n' >&2
  fi

  # Replace an already-installed copy, then make sure nothing else is holding the port.
  if unit_installed; then
    as_root systemctl stop "$UNIT" >/dev/null 2>&1 || true
  fi
  local holder
  holder="$(port_holder)"
  if [ -n "$holder" ]; then
    die "Something is already listening on port $PORT, probably a ./run-local.sh that's still running:
  $holder
Stop it, then run ./chalk-service.sh install again."
  fi

  local tmp
  tmp="$(mktemp "$STATE/unit.XXXXXX")" || die "Couldn't write to $STATE"
  unit_text >"$tmp"
  as_root install -m 0644 -o root -g root "$tmp" "$UNIT_PATH" \
    || { rm -f "$tmp"; die "Couldn't write $UNIT_PATH"; }
  rm -f "$tmp"
  as_root systemctl daemon-reload || die "systemctl daemon-reload failed."
  as_root systemctl enable --now "$UNIT" || die "systemd couldn't start $UNIT. Check: journalctl -u $UNIT -e"

  say "Installed and started ($UNIT)"
  cat <<EOF
Chalk will now keep itself running and up to date from $(git rev-parse --abbrev-ref '@{u}'),
and it starts again after a reboot.
The first build compiles the embedded inference engine and takes several minutes (more on a small
machine); Chalk comes up on port $PORT when it's done.

  ./chalk-service.sh status      check on it
  ./chalk-service.sh logs        watch it build and run

Chalk listens on 127.0.0.1 unless BIND is set in .env. To reach it from other devices set
BIND=0.0.0.0 (and PUBLIC_URL, and VORTICE_CLIENT_ID / VORTICE_CLIENT_SECRET) in .env, put it
behind HTTPS, then run: ./chalk-service.sh restart
EOF
}

cmd_uninstall() {
  if unit_installed; then
    as_root systemctl disable --now "$UNIT" >/dev/null 2>&1 || true
    as_root rm -f "$UNIT_PATH"
    as_root systemctl daemon-reload || true
  fi
  say "Removed $UNIT. Your data (data/chalk.json), .env and .service/ are untouched."
}

cmd_restart() {
  unit_installed || die "Service isn't installed. Run: ./chalk-service.sh install"
  as_root systemctl restart "$UNIT" || die "Couldn't restart $UNIT."
  echo "Restarted."
}

cmd_logs() { exec tail -n 100 -f "$LOG"; }

cmd_status() {
  setup_path
  load_env
  if unit_installed; then
    printf 'service:   %s (%s, %s at boot)\n' "$UNIT" \
      "$(systemctl is-active "$UNIT" 2>/dev/null || true)" \
      "$(systemctl is-enabled "$UNIT" 2>/dev/null || echo 'not enabled')"
    if [ "$(unit_text)" != "$(cat "$UNIT_PATH" 2>/dev/null)" ]; then
      printf 'note:      the installed unit differs from this script; re-run ./chalk-service.sh install to refresh it\n'
    fi
  else
    printf 'service:   %s is NOT installed (run ./chalk-service.sh install)\n' "$UNIT"
  fi
  printf 'running:   %s\n' "$(short "$(slurp "$STATE/chalk.sha")")"
  printf 'checkout:  %s  %s\n' "$(git rev-parse --short=7 HEAD 2>/dev/null)" "$(git log -1 --format=%s 2>/dev/null)"
  printf 'chalk:     '
  curl -fsS -m 3 "http://127.0.0.1:$PORT/api/status" 2>/dev/null || printf 'not answering on port %s' "$PORT"
  printf '\n\n--- last log lines ---\n'
  tail -n 15 "$LOG" 2>/dev/null || echo "(no log yet)"
}

# ---- the supervisor (what systemd runs) ----------------------------------------------------

CHILD_PID=""       # the chalk server
CHILD_STARTED=0
NEXT_START=0       # don't (re)start chalk before this epoch second
OLLAMA_PID=""      # an `ollama serve` that *we* started (we leave an existing one alone)
OLLAMA_TRY=0
PULL_PID=""
JOB_PID=""         # a long foreground step (git/cargo/sleep) so SIGTERM can interrupt it
LAST_WARN=""
FAIL_SHA=""        # commit whose build failed, how many times, and when
FAIL_COUNT=0
FAIL_AT=0
SELF_SUM=""

PROBATION=20       # a freshly built version must stay up this long, or we roll back to the last one
TICK=5             # seconds between liveness checks
MAX_BUILD_TRIES=3  # per commit, 5 minutes apart (a network blip shouldn't pin us to an old build)

# Bash defers traps until the current foreground command finishes. Run slow things in the
# background and `wait`, which a trap interrupts immediately.
job() {
  "$@" &
  JOB_PID=$!
  wait "$JOB_PID"
  local rc=$?
  JOB_PID=""
  return "$rc"
}

warn_once() {
  [ "$1" = "$LAST_WARN" ] || log "$1"
  LAST_WARN="$1"
}

rotate_log() {
  [ -f "$LOG" ] || return 0
  [ "$(wc -c <"$LOG" | tr -d ' ')" -gt 2097152 ] || return 0
  mv -f "$LOG" "$LOG.1"
  exec >>"$LOG" 2>&1   # re-open by path; the running chalk keeps its old fd until its next restart
}

local_ollama() {
  case "$OLLAMA_URL" in http://127.0.0.1:*|http://localhost:*) return 0 ;; *) return 1 ;; esac
}
ollama_up() { curl -fsS -m 3 -o /dev/null "$OLLAMA_URL/api/version" 2>/dev/null; }

# Only true when Ollama was explicitly switched on; OpenCode Go is the default.
provider_is_ollama() { [ "${MODEL_PROVIDER:-opencode}" = "ollama" ] && flag_on "${OLLAMA_ENABLED:-}"; }

ensure_ollama() {
  provider_is_ollama || return 0
  local_ollama || return 0
  ollama_up && return 0
  if [ -n "$OLLAMA_PID" ] && kill -0 "$OLLAMA_PID" 2>/dev/null; then return 0; fi  # still starting
  [ $(( $(date +%s) - OLLAMA_TRY )) -ge 30 ] || return 0
  OLLAMA_TRY=$(date +%s)
  log "Ollama isn't running at $OLLAMA_URL; starting 'ollama serve'"
  ollama serve >"$STATE/ollama-serve.log" 2>&1 &
  OLLAMA_PID=$!
}

ensure_model() {
  provider_is_ollama || return 0
  local_ollama || return 0
  ollama_up || return 0
  ollama show "$MODEL" >/dev/null 2>&1 && return 0
  if [ -n "$PULL_PID" ] && kill -0 "$PULL_PID" 2>/dev/null; then return 0; fi
  log "Model $MODEL isn't pulled; pulling it in the background (progress: .service/ollama-pull.log)"
  ollama pull "$MODEL" >"$STATE/ollama-pull.log" 2>&1 &
  PULL_PID=$!
}

start_child() {
  local sha
  sha="$(slurp "$STATE/chalk.sha")"
  # CHALK_SUPERVISOR_PID lets the server ask for a full restart (e.g. after saving a key in the
  # app): it stops this supervisor, and systemd starts a fresh one that re-reads .env.
  CHALK_VERSION="$(short "$sha")" CHALK_SUPERVISOR_PID="$$" "$STATE/chalk" &
  CHILD_PID=$!
  CHILD_STARTED=$(date +%s)
  log "Started chalk $(short "$sha") (pid $CHILD_PID, port $PORT)"
}

stop_child() {
  [ -n "$CHILD_PID" ] || return 0
  kill "$CHILD_PID" 2>/dev/null
  local i=0
  while kill -0 "$CHILD_PID" 2>/dev/null && [ "$i" -lt 50 ]; do sleep 0.1; i=$((i + 1)); done
  kill -0 "$CHILD_PID" 2>/dev/null && kill -9 "$CHILD_PID" 2>/dev/null
  wait "$CHILD_PID" 2>/dev/null
  CHILD_PID=""
}

ensure_child() {
  [ -z "$CHILD_PID" ] || return 0
  [ -x "$STATE/chalk" ] || return 0
  [ "$(date +%s)" -ge "$NEXT_START" ] || return 0
  start_child
}

# Put the previous binary back after a new one died during its probation.
rollback() {
  local bad
  bad="$(slurp "$STATE/chalk.sha")"
  log "chalk $(short "$bad") crashed right after starting; rolling back to $(short "$(slurp "$STATE/chalk.prev.sha")")"
  mv -f "$STATE/chalk.prev" "$STATE/chalk"
  mv -f "$STATE/chalk.prev.sha" "$STATE/chalk.sha"
  FAIL_SHA="$bad"; FAIL_COUNT=99   # never retry this commit; the next commit will be tried
  NEXT_START=0
}

check_child() {
  [ -n "$CHILD_PID" ] || return 0
  local now alive rc=0
  now=$(date +%s)
  alive=$((now - CHILD_STARTED))
  if kill -0 "$CHILD_PID" 2>/dev/null; then
    # Up long enough: this version is good, so the rollback copy can go.
    if [ "$alive" -ge "$PROBATION" ] && [ "$(slurp "$STATE/chalk.sha")" != "$(slurp "$STATE/healthy.sha")" ]; then
      cp "$STATE/chalk.sha" "$STATE/healthy.sha"
      rm -f "$STATE/chalk.prev" "$STATE/chalk.prev.sha"
    fi
    return 0
  fi
  wait "$CHILD_PID" 2>/dev/null || rc=$?
  CHILD_PID=""
  log "chalk exited (status $rc) after ${alive}s"
  if [ "$(slurp "$STATE/chalk.sha")" != "$(slurp "$STATE/healthy.sha")" ] && [ -x "$STATE/chalk.prev" ]; then
    rollback
  elif [ "$alive" -lt 30 ]; then
    NEXT_START=$((now + 30))   # crashing at startup: don't spin
  fi
}

build_and_install() {
  local sha="$1" t0
  t0=$(date +%s)
  log "Building $(short "$sha")..."
  local features=()
  [ -z "$CHALK_FEATURES" ] || features=(--features "$CHALK_FEATURES")
  job ensure_toolchain || log "Couldn't make sure the pinned Rust toolchain is installed; trying the build anyway"
  if ! job nice -n 10 cargo build --release --locked --quiet ${features[@]+"${features[@]}"}; then
    if [ "$FAIL_SHA" = "$sha" ]; then FAIL_COUNT=$((FAIL_COUNT + 1)); else FAIL_SHA="$sha"; FAIL_COUNT=1; fi
    FAIL_AT=$(date +%s)
    log "Build of $(short "$sha") FAILED (see above); still serving $(short "$(slurp "$STATE/chalk.sha")")"
    return 1
  fi
  cp target/release/chalk "$STATE/chalk.new" || { log "Couldn't copy the new binary"; return 1; }

  # Chalk Build's isolated helper (compiler driver, validator, Wasmtime runner). It is a separate
  # crate with its own, current toolchain and target directory (crates/chalk-sandbox). Best effort:
  # Chalk runs without it; apps simply can't be built or run until it exists.
  if [ -d crates/chalk-sandbox ]; then
    if ! (cd crates/chalk-sandbox && nice -n 10 cargo build --release --locked --quiet); then
      log "Chalk Build's sandbox helper failed to build; apps will be unavailable (see above)"
    fi
  fi

  # Keep the old binary for a rollback until the new one proves itself.
  if [ -x "$STATE/chalk" ]; then
    mv -f "$STATE/chalk" "$STATE/chalk.prev"
    mv -f "$STATE/chalk.sha" "$STATE/chalk.prev.sha" 2>/dev/null || true
  fi
  mv -f "$STATE/chalk.new" "$STATE/chalk"
  printf '%s\n' "$sha" >"$STATE/chalk.sha"
  log "Built $(short "$sha") in $(( $(date +%s) - t0 ))s"

  # A new supervisor script only takes effect in a new process. Exiting makes systemd start it
  # (Restart=always), and it starts the binary we just installed.
  if [ "$(cksum <"$SCRIPT")" != "$SELF_SUM" ]; then
    log "chalk-service.sh itself changed; restarting the supervisor to pick it up"
    exit 0
  fi
  stop_child
  NEXT_START=0
  start_child
}

# Fetch, fast-forward, and build whatever is new. Never touches the running server unless a build succeeds.
update_check() {
  job git fetch --quiet \
    || { warn_once "git fetch failed (offline?); staying on the current version"; return 0; }
  local up head out
  up="$(git rev-parse --verify -q '@{u}')" || { warn_once "This branch no longer tracks a remote branch"; return 0; }
  head="$(git rev-parse HEAD)"
  # Behind (not just different): fast-forward. If we're ahead or equal there's nothing to pull.
  if [ "$up" != "$head" ] && ! git merge-base --is-ancestor "$up" "$head"; then
    if ! out="$(git merge --ff-only "$up" 2>&1)"; then
      warn_once "Can't fast-forward to $(short "$up") (local edits or a diverged branch): $(printf '%s' "$out" | head -n 3 | tr '\n' ' ')"
      return 0
    fi
    log "Updated checkout $(short "$head") -> $(short "$up")"
    head="$(git rev-parse HEAD)"
  fi
  LAST_WARN=""

  [ "$head" != "$(slurp "$STATE/chalk.sha")" ] || return 0           # already built
  if [ "$head" = "$FAIL_SHA" ]; then                                  # failed before: slow retries
    [ "$FAIL_COUNT" -lt "$MAX_BUILD_TRIES" ] || return 0
    [ $(( $(date +%s) - FAIL_AT )) -ge 300 ] || return 0
  fi
  build_and_install "$head"
}

cleanup() {
  trap '' TERM INT HUP
  [ -z "$JOB_PID" ] || kill "$JOB_PID" 2>/dev/null
  stop_child
  [ -z "$PULL_PID" ] || kill "$PULL_PID" 2>/dev/null
  [ -z "$OLLAMA_PID" ] || kill "$OLLAMA_PID" 2>/dev/null
  log "Chalk service stopped"
}

cmd_run() {
  mkdir -p "$STATE"
  setup_path
  load_env
  rotate_log
  exec >>"$LOG" 2>&1
  trap 'exit 143' TERM INT HUP
  trap cleanup EXIT

  # A prompt would hang forever without a terminal, and a stalled network shouldn't wedge us.
  git_noninteractive
  export GIT_HTTP_LOW_SPEED_LIMIT=1000 GIT_HTTP_LOW_SPEED_TIME=30

  log "Chalk service starting (pid $$) in $ROOT"
  local missing=""
  for tool in git cargo; do command -v "$tool" >/dev/null 2>&1 || missing="$missing $tool"; done
  if provider_is_ollama; then command -v ollama >/dev/null 2>&1 || missing="$missing ollama"; fi
  if [ -n "$missing" ]; then
    log "Missing:$missing. Install them and the service will pick up on its next start."
    sleep 60   # systemd restarts us; don't hammer
    exit 1
  fi

  SELF_SUM="$(cksum <"$SCRIPT")"

  local since_check=$CHECK_INTERVAL   # check for updates right away
  while true; do
    rotate_log
    ensure_ollama
    check_child
    ensure_child
    if [ "$since_check" -ge "$CHECK_INTERVAL" ]; then
      since_check=0
      ensure_model
      update_check
    fi
    job sleep "$TICK"
    since_check=$((since_check + TICK))
  done
}

case "${1:-}" in
  run)       cmd_run ;;
  install)   cmd_install ;;
  uninstall) cmd_uninstall ;;
  restart)   cmd_restart ;;
  status)    cmd_status ;;
  logs)      cmd_logs ;;
  browser)   cmd_browser ;;
  *) echo "usage: $0 {install|status|logs|restart|uninstall|browser|run}" >&2; exit 2 ;;
esac; exit $?
