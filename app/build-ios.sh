#!/usr/bin/env bash
# Build Chalk for iPhone (Tauri 2) and install it on the plugged-in or paired phone.
#
#   ./app/build-ios.sh                  # Release build, install, launch
#   ./app/build-ios.sh --debug          # Debug build instead
#   ./app/build-ios.sh --device "Trig"  # pick a phone by name, UDID or CoreDevice id
#   ./app/build-ios.sh --no-launch      # install but don't open the app
#   ./app/build-ios.sh --build-only     # build for the device, touch nothing on it
#   ./app/build-ios.sh --no-sign        # unsigned archive (CI / compile check)
#
# Needs Xcode 16+ with your Apple ID signed in, the phone unlocked, trusted and
# Developer Mode on. Signing uses the team in src-tauri/gen/apple/project.yml
# (7Y788PX4L7); override it with TEAM_ID=XXXXXXXXXX ./app/build-ios.sh.
set -euo pipefail

cd "$(dirname "$0")"
HERE="$(pwd -P)"
GEN="$HERE/src-tauri/gen/apple"
CONFIG="Release"
DEVICE=""
LAUNCH=1
INSTALL=1
NO_SIGN=0
BUNDLE_ID="app.chalk.ios"
BUILD="$HERE/build-ios"
BUNDLE_NAME="Chalk"

while [ $# -gt 0 ]; do
  case "$1" in
    --debug) CONFIG="Debug" ;;
    --release) CONFIG="Release" ;;
    --device) DEVICE="${2:?--device needs a name, UDID or id}"; shift ;;
    --no-launch) LAUNCH=0 ;;
    --build-only) INSTALL=0 ;;
    --no-sign) NO_SIGN=1 ;;
    -h|--help) sed -n '2,13p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "Unknown option: $1 (try --help)" >&2; exit 2 ;;
  esac
  shift
done

"$HERE/sync-ui.sh"

for tool in xcrun python3 npm xcodegen; do
  command -v "$tool" >/dev/null 2>&1 || { echo "Missing $tool. Install Xcode and its command line tools." >&2; exit 1; }
done

if [ ! -d "$HERE/node_modules/@tauri-apps/cli" ]; then
  echo "▸ Installing the Tauri CLI…"
  (cd "$HERE" && npm install --no-audit --no-fund)
fi

# Keep the generated Xcode project in sync with our project.yml (Info.plist keys,
# usage strings, frameworks and the Objective-C++ bridge).
if [ -f "$GEN/project.yml" ]; then
  (cd "$GEN" && xcodegen generate >/dev/null)
fi
[ -f "$GEN/chalk-app.xcodeproj/project.pbxproj" ] || {
  echo "Missing the Xcode project in $GEN. Restore app/src-tauri/gen/apple (or run npx tauri ios init)." >&2
  exit 1
}

# ---- build ----------------------------------------------------------------
ARGS=(ios build --ci --target aarch64 --archive-only)
[ "$CONFIG" = "Debug" ] && ARGS+=(-d)
[ "$NO_SIGN" -eq 1 ] && ARGS+=(--no-sign)

echo "▸ Building Chalk ($CONFIG) for iPhone…"
mkdir -p "$BUILD"
LOG="$BUILD/build.log"
export APPLE_DEVELOPMENT_TEAM="${TEAM_ID:-7Y788PX4L7}"
if (cd "$HERE" && CI=true npx tauri "${ARGS[@]}" >"$LOG" 2>&1); then
  status=0
else
  status=$?
fi
if [ "$status" -ne 0 ]; then
  grep -E "error:|Error|BUILD FAILED|failed to archive|failed to compile|signing" "$LOG" | head -25
  echo "✗ The build failed. If it is about signing, open Xcode > Settings > Accounts and make" >&2
  echo "  sure you're signed in, or run with TEAM_ID=<your team id>. Full log: $LOG" >&2
  exit 1
fi

APP="$(find "$GEN/build" -path "*${CONFIG}*.xcarchive/Products/Applications/${BUNDLE_NAME}.app" -type d 2>/dev/null | head -1)"
[ -n "$APP" ] || APP="$(find "$GEN/build" -path "*.xcarchive/Products/Applications/${BUNDLE_NAME}.app" -type d 2>/dev/null | head -1)"
[ -d "$APP" ] || { echo "✗ Built, but couldn't find ${BUNDLE_NAME}.app in $GEN/build." >&2; exit 1; }
echo "✓ Built $APP"
[ "$INSTALL" -eq 1 ] || exit 0

# ---- find the phone -------------------------------------------------------
LIST="$(mktemp -t chalk-devices).json"
trap 'rm -f "$LIST"' EXIT
xcrun devicectl list devices --json-output "$LIST" >/dev/null 2>&1 || {
  echo "Couldn't list devices. Is Xcode 15+ installed and selected (xcode-select -p)?" >&2
  exit 1
}

PICK="$(DEVICE="$DEVICE" python3 - "$LIST" <<'PY'
import json, os, sys

want = os.environ.get("DEVICE", "").strip().lower()
devices = json.load(open(sys.argv[1]))["result"]["devices"]
rows = []
for d in devices:
    hw, dp, cp = d.get("hardwareProperties", {}), d.get("deviceProperties", {}), d.get("connectionProperties", {})
    if hw.get("reality", "physical") != "physical" or hw.get("platform") != "iOS":
        continue
    if cp.get("pairingState") != "paired":
        continue
    rows.append(dict(
        id=d["identifier"], udid=hw.get("udid", ""), name=dp.get("name", "iPhone"),
        connected=cp.get("tunnelState") in ("connected", "connecting"),
    ))
if want:
    rows = [r for r in rows if want in (r["name"].lower(), r["udid"].lower(), r["id"].lower())
            or want in r["name"].lower()]
if not rows:
    sys.exit(3)
rows.sort(key=lambda r: not r["connected"])     # a phone that is actually connected first
r = rows[0]
print(f'{r["id"]}\t{r["udid"]}\t{r["name"]}')
PY
)" || {
  echo "No paired iPhone found. Plug it in, unlock it, tap Trust, and try again." >&2
  echo "(Wi-Fi works too once it has been paired: Xcode > Window > Devices and Simulators.)" >&2
  exit 1
}

DEVICE_ID="$(printf '%s' "$PICK" | cut -f1)"
DEVICE_UDID="$(printf '%s' "$PICK" | cut -f2)"
DEVICE_NAME="$(printf '%s' "$PICK" | cut -f3)"
echo "▸ iPhone: $DEVICE_NAME"

# ---- install + launch -----------------------------------------------------
echo "▸ Installing on ${DEVICE_NAME}…"
if ! xcrun devicectl device install app --device "$DEVICE_ID" "$APP"; then
  echo "✗ Install failed. Unlock the phone, make sure Developer Mode is on, and that you've" >&2
  echo "  trusted this Mac. First install of a developer-signed app also needs" >&2
  echo "  Settings > General > VPN & Device Management > trust your developer profile." >&2
  exit 1
fi
echo "✓ Installed"

if [ "$LAUNCH" -eq 1 ]; then
  echo "▸ Launching…"
  xcrun devicectl device process launch --device "$DEVICE_ID" --terminate-existing "$BUNDLE_ID" \
    || echo "  (Couldn't launch it. The phone may be locked; open Chalk yourself.)"
fi
