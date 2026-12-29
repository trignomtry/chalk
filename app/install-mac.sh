#!/usr/bin/env bash
# Build Chalk for Mac and install it in /Applications, replacing the old copy.
#
#   ./app/install-mac.sh                    # universal release build → /Applications/Chalk.app
#   CHALK_SKIP_HELPERS=1 ./app/install-mac.sh
#   CHALK_APPLICATIONS_DIR=~/Applications ./app/install-mac.sh
#
# Builds the same app as ./app/build-mac.sh (mac/build/Chalk.app). If the old app is
# running, it is asked to quit, the new bundle replaces /Applications/Chalk.app, and
# the app is reopened when it was open before.
set -euo pipefail

while [ $# -gt 0 ]; do
  case "$1" in
    -h|--help) sed -n '2,10p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "Unknown option: $1 (try --help)" >&2; exit 2 ;;
  esac
  shift
done

cd "$(dirname "$0")"
HERE="$(pwd -P)"
ROOT="$(cd "$HERE/.." && pwd -P)"
APP="$ROOT/mac/build/Chalk.app"
DEST_DIR="${CHALK_APPLICATIONS_DIR:-/Applications}"
DEST="$DEST_DIR/Chalk.app"
BUNDLE_ID="app.chalk.mac"
RUNNING_PATTERN='/Chalk\.app/Contents/MacOS/chalk( |$)'

is_running() {
  pgrep -f "$RUNNING_PATTERN" >/dev/null 2>&1
}

# Ad-hoc builds are identified by a code hash that changes on every build, so macOS no
# longer matches the microphone permission granted to the previous copy. Reset that stale
# grant when replacing one; builds signed with the identity keep their permission.
reset_mic_permission=0
if [ -d "$DEST" ] && codesign -d -r- "$DEST" 2>&1 | grep -q 'cdhash'; then
  reset_mic_permission=1
fi

echo "==> Building Chalk for Mac"
"$HERE/build-mac.sh"
[ -d "$APP" ] || { echo "Build finished but $APP is missing." >&2; exit 1; }

was_running=0
if is_running; then
  was_running=1
  echo "==> Quitting the running Chalk app"
  osascript -e "tell application id \"$BUNDLE_ID\" to quit" >/dev/null 2>&1 || true
  for _ in {1..50}; do
    is_running || break
    sleep 0.2
  done
  if is_running; then
    echo "    still running; asking it to exit"
    pkill -f "$RUNNING_PATTERN" >/dev/null 2>&1 || true
    sleep 1
  fi
  if is_running; then
    pkill -9 -f "$RUNNING_PATTERN" >/dev/null 2>&1 || true
    sleep 0.5
  fi
fi

echo "==> Installing $DEST"
mkdir -p "$DEST_DIR"
rm -rf "$DEST"
ditto "$APP" "$DEST"
xattr -dr com.apple.quarantine "$DEST" >/dev/null 2>&1 || true
if [ "$reset_mic_permission" -eq 1 ]; then
  echo "==> Clearing the old build's microphone grant (it was tied to an ad-hoc signature)"
  tccutil reset Microphone "$BUNDLE_ID" >/dev/null 2>&1 || true
fi

if [ "$was_running" -eq 1 ]; then
  echo "==> Reopening Chalk"
  open "$DEST"
fi

echo "==> Installed $DEST"
