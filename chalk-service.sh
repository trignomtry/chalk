#!/usr/bin/env bash
# Chalk as an always-on service that keeps itself up to date (macOS, launchd).
#
#   ./chalk-service.sh install     # install + start it; it then survives crashes and reboots
#   ./chalk-service.sh status      # running? which commit? last log lines
#   ./chalk-service.sh logs        # follow the log (.service/chalk.log)
#   ./chalk-service.sh restart     # e.g. after editing .env
#   ./chalk-service.sh uninstall
#   ./chalk-service.sh run         # what launchd runs (you can also run it by hand in a terminal)
#
# Once installed, the service checks GitHub every minute. When the branch this checkout tracks has
# new commits it fast-forwards, builds them (the old version keeps serving meanwhile), then swaps
# the new binary in. A build that fails, or a new version that dies right after starting, is
# dropped and the last working version keeps running. Nothing here needs SSH after the install.
#
# Settings go in .env next to this script (same file run-local.sh reads), plus:
#   CHECK_INTERVAL=60     seconds between update checks
#
# Written for the bash 3.2 that ships with macOS: no `wait -n`, no associative arrays.
set -u

cd "$(dirname "$0")" || exit 1
ROOT="$(pwd -P)"
SCRIPT="$ROOT/$(basename "$0")"
STATE="$ROOT/.service"
LOG="$STATE/chalk.log"
LABEL="${CHALK_LABEL:-com.chalk.server}"
PLIST="$HOME/Library/LaunchAgents/$LABEL.plist"
DOMAIN="gui/$(id -u)"

say() { printf '\n==> %s\n' "$*"; }
die() { printf '\nERROR: %s\n' "$*" >&2; exit 1; }
log() { printf '%s  %s\n' "$(date '+%Y-%m-%d %H:%M:%S')" "$*"; }
short() { printf '%s' "${1:0:7}"; }
slurp() { cat "$1" 2>/dev/null || true; }   # contents of a small state file, or nothing

# The engine picked in the app is saved in the data file. Use it unless .env explicitly sets
# MODEL_PROVIDER, so switching between Ollama and mistral.rs survives restarts.
saved_provider() {
  local file="${CHALK_DATA:-data/chalk.json}"
  [ -f "$file" ] || return 1
  sed -n 's/.*"model_provider"[[:space:]]*:[[:space:]]*"\([a-zA-Z.]*\)".*/\1/p' "$file" | head -n 1
}

# launchd starts agents with a bare PATH, so fall back to where cargo, Homebrew and Ollama usually live
# (after the existing PATH, so whatever you installed from wins).
setup_path() {
  PATH="$PATH:$HOME/.cargo/bin:/opt/homebrew/bin:/usr/local/bin:/Applications/Ollama.app/Contents/Resources"
  export PATH
}

load_env() {
  if [ -f .env ]; then
    set -a
    # shellcheck disable=SC1091
    . ./.env
    set +a
  fi
  PORT="${PORT:-8087}"
  MODEL_PROVIDER="${MODEL_PROVIDER:-$(saved_provider || true)}"
  MODEL_PROVIDER="${MODEL_PROVIDER:-mistralrs}"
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
  CHECK_INTERVAL="${CHECK_INTERVAL:-60}"
  # The embedded mistral.rs engine is large; keep release builds within 8 GB of RAM.
  CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-2}"
  export PORT MODEL MODEL_PROVIDER OLLAMA_URL CARGO_BUILD_JOBS
}

# ---- Chalk.app wrapper ---------------------------------------------------------------------
# macOS grants Full Disk Access to a process tree through the nearest app bundle above it.
# launchd starts this bundle's stable launcher, which runs the supervisor below it, so the
# Chalk server inherits the grant given to Chalk.app (Terminal is irrelevant once installed
# as a service). The launcher is deliberately tiny and never rebuilt by updates.
APP_BUNDLE="$ROOT/Chalk.app"
APP_LAUNCHER="$APP_BUNDLE/Contents/MacOS/Chalk"
APP_SERVER="$APP_BUNDLE/Contents/MacOS/chalk-server"

# Run the server from inside the bundle too, so its path and its responsible process both
# point at the app the person granted Full Disk Access to.
sync_app_binary() {
  [ -x "$APP_BUNDLE/Contents/MacOS/Chalk" ] || return 0
  [ -x "$STATE/chalk" ] || return 0
  if [ ! -x "$APP_SERVER" ] || ! cmp -s "$STATE/chalk" "$APP_SERVER"; then
    cp "$STATE/chalk" "$APP_SERVER" && chmod 755 "$APP_SERVER"
  fi
}

server_bin() {
  if [ -x "$APP_SERVER" ]; then printf '%s' "$APP_SERVER"; else printf '%s' "$STATE/chalk"; fi
}

install_app_bundle() {
  mkdir -p "$APP_BUNDLE/Contents/MacOS"
  cat >"$APP_BUNDLE/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key><string>en</string>
  <key>CFBundleExecutable</key><string>Chalk</string>
  <key>CFBundleIdentifier</key><string>app.chalk.desktop</string>
  <key>CFBundleName</key><string>Chalk</string>
  <key>CFBundleDisplayName</key><string>Chalk</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>1.0</string>
  <key>CFBundleVersion</key><string>1</string>
  <key>LSMinimumSystemVersion</key><string>12.0</string>
  <key>LSUIElement</key><true/>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST
  # Compile the launcher every time. It is tiny, and this also repairs the file if an
  # earlier layout copied a server binary over it (macOS file systems are case-insensitive).
  local src="$STATE/ChalkLauncher.c"
  mkdir -p "$STATE"
  cat >"$src" <<'LAUNCHER'
#include <mach-o/dyld.h>
#include <limits.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/wait.h>
#include <unistd.h>

static pid_t child = -1;
static void forward(int sig) { if (child > 0) kill(child, sig); }

int main(void) {
    char exe[PATH_MAX];
    uint32_t size = sizeof(exe);
    if (_NSGetExecutablePath(exe, &size) != 0) return 1;
    /* .../Chalk.app/Contents/MacOS/Chalk -> repository root */
    char *p;
    for (int i = 0; i < 4; i++) {
        p = strrchr(exe, '/');
        if (!p) return 1;
        *p = '\0';
    }
    char script[PATH_MAX];
    if (snprintf(script, sizeof(script), "%s/chalk-service.sh", exe) >= (int)sizeof(script)) return 1;
    if (chdir(exe) != 0) return 1;
    signal(SIGTERM, forward);
    signal(SIGINT, forward);
    signal(SIGHUP, forward);
    child = fork();
    if (child == 0) {
        execl("/bin/bash", "bash", script, "run", (char *)NULL);
        _exit(127);
    }
    if (child < 0) return 1;
    int status = 0;
    while (waitpid(child, &status, 0) < 0) {}
    return WIFEXITED(status) ? WEXITSTATUS(status) : 0;
}
LAUNCHER
  if command -v cc >/dev/null 2>&1; then
    cc -O2 -Wall -o "$APP_LAUNCHER" "$src" || return 1
    chmod 755 "$APP_LAUNCHER"
  else
    return 1
  fi
  touch "$APP_BUNDLE"
  return 0
}

# ---- install / uninstall / status ----------------------------------------------------------

xml_escape() { printf '%s' "$1" | sed -e 's/&/\&amp;/g' -e 's/</\&lt;/g' -e 's/>/\&gt;/g'; }

wait_until_unloaded() {
  local i=0
  while launchctl print "$DOMAIN/$LABEL" >/dev/null 2>&1 && [ "$i" -lt 50 ]; do
    sleep 0.2; i=$((i + 1))
  done
}

cmd_install() {
  [ "$(uname)" = "Darwin" ] || die "install only supports macOS (it uses launchd)."
  setup_path
  load_env

  command -v git >/dev/null 2>&1 || die "git isn't installed."
  command -v cargo >/dev/null 2>&1 || die "Rust (cargo) isn't installed. Install it with:
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
then open a new terminal and re-run this."
  if [ "$MODEL_PROVIDER" = "ollama" ]; then
    command -v ollama >/dev/null 2>&1 || die "Ollama isn't installed. Get it from https://ollama.com/download"
  fi
  git rev-parse --verify -q '@{u}' >/dev/null 2>&1 \
    || die "This checkout's branch doesn't track a remote branch. Run: git branch --set-upstream-to=origin/main"
  # launchd has no terminal, so a fetch that needs to ask for a password would hang forever.
  GIT_TERMINAL_PROMPT=0 git fetch --quiet \
    || die "'git fetch' failed without a terminal. The service needs to fetch without a prompt: a public
repo, or HTTPS credentials saved in the keychain (git credential-osxkeychain), or an SSH key with no passphrase."

  mkdir -p "$STATE" "$(dirname "$PLIST")"
  install_app_bundle || die "Couldn't build the Chalk.app wrapper (cc/clang is required; install Xcode Command Line Tools)."
  sync_app_binary || true

  # The service gets the PATH you installed from, so cargo/ollama are found wherever they live.
  local label script_ root_ state_ path_ app_
  label="$(xml_escape "$LABEL")"; script_="$(xml_escape "$SCRIPT")"
  root_="$(xml_escape "$ROOT")"; state_="$(xml_escape "$STATE")"; path_="$(xml_escape "$PATH")"
  app_="$(xml_escape "$APP_LAUNCHER")"
  cat >"$PLIST" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>$label</string>
  <key>ProgramArguments</key>
  <array>
    <string>$app_</string>
  </array>
  <key>WorkingDirectory</key><string>$root_</string>
  <key>EnvironmentVariables</key>
  <dict>
    <key>PATH</key><string>$path_</string>
  </dict>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
  <key>StandardOutPath</key><string>$state_/launchd.log</string>
  <key>StandardErrorPath</key><string>$state_/launchd.log</string>
</dict>
</plist>
EOF
  plutil -lint "$PLIST" >/dev/null || die "Generated an invalid $PLIST"

  # Replace an already-installed copy, then make sure nothing else is holding the port.
  launchctl bootout "$DOMAIN/$LABEL" >/dev/null 2>&1 || true
  wait_until_unloaded
  local holder
  holder="$(lsof -nP -iTCP:"$PORT" -sTCP:LISTEN -t 2>/dev/null | head -n 1 || true)"
  if [ -n "$holder" ]; then
    rm -f "$PLIST"
    die "Something (pid $holder) is already listening on port $PORT, probably a ./run-local.sh that's still
running. Stop it (kill $holder), then run ./chalk-service.sh install again."
  fi

  launchctl bootstrap "$DOMAIN" "$PLIST" || die "launchctl couldn't load the service.
It runs in your login session, so you need to be logged in to the Mac's desktop (turn on automatic login
in System Settings → Users & Groups so it also comes back after a reboot), then try again."
  launchctl enable "$DOMAIN/$LABEL" >/dev/null 2>&1 || true

  say "Installed and started ($LABEL)"
  cat <<EOF
Chalk will now keep itself running and up to date from $(git rev-parse --abbrev-ref '@{u}').
The first build compiles the embedded inference engine and takes several minutes; Chalk comes up at http://127.0.0.1:$PORT when it's done.

For Messages access, add this app once in System Settings → Privacy & Security →
Full Disk Access, then turn it on and restart Chalk:

  $APP_BUNDLE

(Granting Terminal is not enough while Chalk runs as a service.)

  ./chalk-service.sh status      check on it
  ./chalk-service.sh logs        watch it build and run
EOF
}

cmd_uninstall() {
  launchctl bootout "$DOMAIN/$LABEL" >/dev/null 2>&1 || true
  rm -f "$PLIST"
  say "Removed $LABEL. Your data (data/chalk.json) and .service/ are untouched."
}

cmd_restart() {
  launchctl kickstart -k "$DOMAIN/$LABEL" || die "Service isn't installed. Run: ./chalk-service.sh install"
  echo "Restarted."
}

cmd_logs() { exec tail -n 100 -f "$LOG"; }

cmd_status() {
  load_env
  local out
  if out="$(launchctl print "$DOMAIN/$LABEL" 2>&1)"; then
    printf 'service:   %s (%s)\n' "$LABEL" "$(printf '%s\n' "$out" | grep -m1 -E '^[[:space:]]*state = ' | sed -E 's/.*= //')"
  else
    printf 'service:   %s is NOT installed (run ./chalk-service.sh install)\n' "$LABEL"
  fi
  printf 'running:   %s\n' "$(short "$(slurp "$STATE/chalk.sha")")"
  printf 'app:       %s\n' "$APP_BUNDLE"
  printf 'checkout:  %s  %s\n' "$(git rev-parse --short=7 HEAD 2>/dev/null)" "$(git log -1 --format=%s 2>/dev/null)"
  printf 'chalk:     '
  curl -fsS -m 3 "http://127.0.0.1:$PORT/api/status" 2>/dev/null || printf 'not answering on port %s' "$PORT"
  printf '\n\n--- last log lines ---\n'
  tail -n 15 "$LOG" 2>/dev/null || echo "(no log yet)"
}

# ---- the supervisor (what launchd runs) ----------------------------------------------------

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

provider_is_ollama() { [ "${MODEL_PROVIDER:-mistralrs}" = "ollama" ]; }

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
  local sha bin
  sha="$(slurp "$STATE/chalk.sha")"
  bin="$(server_bin)"
  CHALK_VERSION="$(short "$sha")" CHALK_APP_BUNDLE="$APP_BUNDLE" CHALK_LAUNCHD_LABEL="$LABEL" "$bin" &
  CHILD_PID=$!
  CHILD_STARTED=$(date +%s)
  log "Started chalk $(short "$sha") from $bin (pid $CHILD_PID, port $PORT)"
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
  [ -x "$(server_bin)" ] || return 0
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
  sync_app_binary || true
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
  if ! job nice -n 10 cargo build --release --locked --quiet; then
    if [ "$FAIL_SHA" = "$sha" ]; then FAIL_COUNT=$((FAIL_COUNT + 1)); else FAIL_SHA="$sha"; FAIL_COUNT=1; fi
    FAIL_AT=$(date +%s)
    log "Build of $(short "$sha") FAILED (see above); still serving $(short "$(slurp "$STATE/chalk.sha")")"
    return 1
  fi
  cp target/release/chalk "$STATE/chalk.new" || { log "Couldn't copy the new binary"; return 1; }

  # Keep the old binary for a rollback until the new one proves itself.
  if [ -x "$STATE/chalk" ]; then
    mv -f "$STATE/chalk" "$STATE/chalk.prev"
    mv -f "$STATE/chalk.sha" "$STATE/chalk.prev.sha" 2>/dev/null || true
  fi
  mv -f "$STATE/chalk.new" "$STATE/chalk"
  printf '%s\n' "$sha" >"$STATE/chalk.sha"
  install_app_bundle >/dev/null 2>&1 || true
  sync_app_binary || log "Couldn't refresh the binary inside Chalk.app; the next start will retry"
  log "Built $(short "$sha") in $(( $(date +%s) - t0 ))s"

  # A new supervisor script only takes effect in a new process. Exiting makes launchd start it, and
  # it starts the binary we just installed.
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
  install_app_bundle >/dev/null 2>&1 || true
  sync_app_binary >/dev/null 2>&1 || true
  rotate_log
  exec >>"$LOG" 2>&1
  trap 'exit 143' TERM INT HUP
  trap cleanup EXIT

  # A prompt would hang forever without a terminal, and a stalled network shouldn't wedge us.
  export GIT_TERMINAL_PROMPT=0 GIT_HTTP_LOW_SPEED_LIMIT=1000 GIT_HTTP_LOW_SPEED_TIME=30

  log "Chalk service starting (pid $$) in $ROOT"
  local missing=""
  for tool in git cargo; do command -v "$tool" >/dev/null 2>&1 || missing="$missing $tool"; done
  if provider_is_ollama; then command -v ollama >/dev/null 2>&1 || missing="$missing ollama"; fi
  if [ -n "$missing" ]; then
    log "Missing:$missing. Install them and the service will pick up next start."
    sleep 60   # launchd restarts us; don't hammer
    exit 1
  fi

  SELF_SUM="$(cksum <"$SCRIPT")"
  # Keep the Mac awake (no idle/AC sleep) for as long as this process lives; the display may still sleep.
  caffeinate -i -s -w $$ >/dev/null 2>&1 &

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
  app)       install_app_bundle && sync_app_binary || true; printf 'Chalk.app is at %s\nAdd it in System Settings → Privacy & Security → Full Disk Access.\n' "$APP_BUNDLE" ;;
  *) echo "usage: $0 {install|status|logs|restart|uninstall|app|run}" >&2; exit 2 ;;
esac; exit $?
