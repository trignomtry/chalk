#!/usr/bin/env bash
# Build Chalk and install it on the iPhone that is plugged in (or paired over Wi-Fi).
#
#   ./ios/install.sh                  # Release build, install, launch
#   ./ios/install.sh --debug          # Debug build instead
#   ./ios/install.sh --device "Trig"  # pick a phone by name, UDID or CoreDevice id
#   ./ios/install.sh --no-launch      # install but don't open the app
#   ./ios/install.sh --build-only     # build for the device, touch nothing on it
#
# Needs Xcode 16+ with your Apple ID signed in (Xcode > Settings > Accounts), the phone
# unlocked, trusted, and Developer Mode on (Settings > Privacy & Security > Developer Mode).
# Signing is automatic with the team in the project (DEVELOPMENT_TEAM); override it with
# TEAM_ID=XXXXXXXXXX ./ios/install.sh.
set -euo pipefail

cd "$(dirname "$0")"
HERE="$(pwd -P)"
CONFIG="Release"
DEVICE=""
LAUNCH=1
INSTALL=1
BUNDLE_ID="app.chalk.ios"
BUILD="$HERE/build"

while [ $# -gt 0 ]; do
  case "$1" in
    --debug) CONFIG="Debug" ;;
    --release) CONFIG="Release" ;;
    --device) DEVICE="${2:?--device needs a name, UDID or id}"; shift ;;
    --no-launch) LAUNCH=0 ;;
    --build-only) INSTALL=0 ;;
    -h|--help) sed -n '2,13p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "Unknown option: $1 (try --help)" >&2; exit 2 ;;
  esac
  shift
done

for tool in xcrun xcodebuild python3; do
  command -v "$tool" >/dev/null 2>&1 || { echo "Missing $tool. Install Xcode and its command line tools." >&2; exit 1; }
done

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

# ---- build ----------------------------------------------------------------
ARGS=(
  -project "$HERE/Chalk.xcodeproj" -scheme Chalk -configuration "$CONFIG"
  -destination "id=$DEVICE_UDID" -derivedDataPath "$BUILD"
  -allowProvisioningUpdates
)
[ -n "${TEAM_ID:-}" ] && ARGS+=(DEVELOPMENT_TEAM="$TEAM_ID")

echo "▸ Building Chalk ($CONFIG) for the device…"
if command -v xcbeautify >/dev/null 2>&1; then
  xcodebuild "${ARGS[@]}" build 2>&1 | xcbeautify
  status=${PIPESTATUS[0]}
else
  LOG="$BUILD/build.log"
  mkdir -p "$BUILD"
  if xcodebuild "${ARGS[@]}" build >"$LOG" 2>&1; then status=0; else status=$?; fi
  [ "$status" -ne 0 ] && grep -E "error:|warning: .*[Ss]igning|BUILD FAILED" "$LOG" | head -20
fi
if [ "$status" -ne 0 ]; then
  echo "✗ The build failed. If it is about signing, open Xcode > Settings > Accounts and make" >&2
  echo "  sure you're signed in, or run with TEAM_ID=<your team id>. Full log: $BUILD/build.log" >&2
  exit 1
fi

APP="$BUILD/Build/Products/${CONFIG}-iphoneos/Chalk.app"
[ -d "$APP" ] || { echo "✗ Built, but $APP isn't there." >&2; exit 1; }
echo "✓ Built $APP"
[ "$INSTALL" -eq 1 ] || exit 0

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
