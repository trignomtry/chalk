#!/usr/bin/env bash
# Build Chalk for iPhone and install it on every connected, paired iPhone.
#
#   ./app/install-ios.sh                  # Release build, install + launch on all connected iPhones
#   ./app/install-ios.sh --debug          # Debug build instead
#   ./app/install-ios.sh --device "Trig"  # only this phone (name, UDID or CoreDevice id)
#   ./app/install-ios.sh --no-launch      # install but don't open the app
#   ./app/install-ios.sh --no-build       # install the last built app without rebuilding
#
# Builds with ./app/build-ios.sh. Needs Xcode 16+ with your Apple ID signed in, each phone
# unlocked, trusted and Developer Mode on. Signing uses the team in
# src-tauri/gen/apple/project.yml (7Y788PX4L7); override it with TEAM_ID=XXXXXXXXXX.
set -euo pipefail

CONFIG="Release"
DEVICE=""
LAUNCH=1
DO_BUILD=1

while [ $# -gt 0 ]; do
  case "$1" in
    --debug) CONFIG="Debug" ;;
    --release) CONFIG="Release" ;;
    --device) DEVICE="${2:?--device needs a name, UDID or id}"; shift ;;
    --no-launch) LAUNCH=0 ;;
    --no-build) DO_BUILD=0 ;;
    -h|--help) sed -n '2,12p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "Unknown option: $1 (try --help)" >&2; exit 2 ;;
  esac
  shift
done

cd "$(dirname "$0")"
HERE="$(pwd -P)"
GEN="$HERE/src-tauri/gen/apple"
BUNDLE_ID="app.chalk.ios"
BUNDLE_NAME="Chalk"

if [ "$DO_BUILD" -eq 1 ]; then
  BUILD_ARGS=(--build-only)
  [ "$CONFIG" = "Debug" ] && BUILD_ARGS+=(--debug)
  "$HERE/build-ios.sh" "${BUILD_ARGS[@]}"
fi

APP="$(find "$GEN/build" -path "*${CONFIG}*.xcarchive/Products/Applications/${BUNDLE_NAME}.app" -type d 2>/dev/null | head -1)"
[ -n "$APP" ] || APP="$(find "$GEN/build" -path "*.xcarchive/Products/Applications/${BUNDLE_NAME}.app" -type d 2>/dev/null | head -1)"
[ -d "$APP" ] || {
  echo "✗ Couldn't find a built ${BUNDLE_NAME}.app in $GEN/build. Run without --no-build." >&2
  exit 1
}
echo "✓ Using $APP"

# ---- find connected iPhones -----------------------------------------------
LIST="$(mktemp -t chalk-devices).json"
trap 'rm -f "$LIST"' EXIT
xcrun devicectl list devices --json-output "$LIST" >/dev/null 2>&1 || {
  echo "Couldn't list devices. Is Xcode 15+ installed and selected (xcode-select -p)?" >&2
  exit 1
}

PICKS="$(DEVICE="$DEVICE" python3 - "$LIST" <<'PY'
import json, os, sys

want = os.environ.get("DEVICE", "").strip().lower()
devices = json.load(open(sys.argv[1]))["result"]["devices"]
found, offline = [], []
for d in devices:
    hw, dp, cp = d.get("hardwareProperties", {}), d.get("deviceProperties", {}), d.get("connectionProperties", {})
    if hw.get("reality", "physical") != "physical" or hw.get("platform") != "iOS":
        continue
    if cp.get("pairingState") != "paired":
        continue
    r = dict(
        id=d["identifier"], udid=hw.get("udid", ""), name=dp.get("name", "iPhone"),
        connected=cp.get("tunnelState") in ("connected", "connecting"),
    )
    if want and not (
        want == r["id"].lower() or want == r["udid"].lower() or want == r["name"].lower()
        or want in r["name"].lower()
    ):
        continue
    (found if r["connected"] else offline).append(r)

if not found:
    if offline:
        names = ", ".join(f'{r["name"]} ({r["udid"] or r["id"]})' for r in offline)
        print(f"No connected iPhone found. Paired but offline: {names} — plug it in or connect it over Wi-Fi and try again.")
    elif want:
        print(f"No paired iPhone matches '{want}'.")
    else:
        print("No paired iPhone found. Plug it in, unlock it, tap Trust, and try again.")
    sys.exit(3)

found.sort(key=lambda r: r["name"].lower())
for r in found:
    print(f'{r["id"]}\t{r["udid"]}\t{r["name"]}')
PY
)" || {
  echo "$PICKS" >&2
  exit 1
}

# ---- install + launch -----------------------------------------------------
echo "▸ Installing on connected iPhone(s):"
while IFS=$'\t' read -r DEVICE_ID DEVICE_UDID DEVICE_NAME; do
  [ -n "$DEVICE_ID" ] || continue
  echo "▸ $DEVICE_NAME ($DEVICE_UDID)"
done <<< "$PICKS"

failed=0
while IFS=$'\t' read -r DEVICE_ID DEVICE_UDID DEVICE_NAME; do
  [ -n "$DEVICE_ID" ] || continue
  echo "▸ Installing on ${DEVICE_NAME}…"
  if ! xcrun devicectl device install app --device "$DEVICE_ID" "$APP"; then
    echo "✗ Install failed on ${DEVICE_NAME}. Unlock the phone, make sure Developer Mode is on, and that" >&2
    echo "  you've trusted this Mac. First install of a developer-signed app also needs" >&2
    echo "  Settings > General > VPN & Device Management > trust your developer profile." >&2
    failed=1
    continue
  fi
  echo "✓ Installed on ${DEVICE_NAME}"

  if [ "$LAUNCH" -eq 1 ]; then
    echo "▸ Launching on ${DEVICE_NAME}…"
    xcrun devicectl device process launch --device "$DEVICE_ID" --terminate-existing "$BUNDLE_ID" \
      || echo "  (Couldn't launch it. The phone may be locked; open Chalk yourself.)"
  fi
done <<< "$PICKS"

if [ "$failed" -ne 0 ]; then
  echo "✗ One or more installs failed." >&2
  exit 1
fi
