#!/usr/bin/env bash
# Build Chalk for Mac as one universal (Intel + Apple silicon) Tauri 2 app bundle.
#
#   ./app/build-mac.sh                     # universal release build + zip
#   ./app/build-mac.sh --debug             # one-architecture debug build
#   ./app/build-mac.sh --debug --with-helpers
#   CHALK_SKIP_HELPERS=1 ./app/build-mac.sh
#
# Output matches the old Mac app paths so the web download button keeps working:
#   mac/build/Chalk.app
#   mac/build/Chalk-mac-universal.zip
# Debug builds go to mac/build/ChalkDebug.app.
set -euo pipefail

cd "$(dirname "$0")"
APP_DIR="$(pwd -P)"
ROOT="$(cd "$APP_DIR/.." && pwd -P)"
BUILD="$ROOT/mac/build"
TARGET_DIR="$APP_DIR/src-tauri/target"

AGENT_DIR="$ROOT/crates/chalk-agent"
ENTITLEMENTS="$APP_DIR/src-tauri/entitlements.plist"

# A stable signing identity keeps macOS microphone permission across rebuilds: ad-hoc
# signing hashes the binary, so every rebuild looks like a new app to TCC and silently
# drops the microphone grant. Prefer an explicit identity, then any valid Apple Development
# certificate, and fall back to ad-hoc (still with entitlements) when none is installed.
codesign_identity() {
  if [ -n "${CHALK_CODESIGN_IDENTITY:-}" ]; then printf '%s' "$CHALK_CODESIGN_IDENTITY"; return; fi
  local listing id
  listing="$(security find-identity -v -p codesigning 2>/dev/null | grep -v CSSMERR || true)"
  # Print the hash, not the name: a revoked certificate can share the same name.
  id="$(printf '%s\n' "$listing" \
    | sed -n 's/^[[:space:]]*[0-9][0-9]*) \([0-9A-Fa-f]\{40\}\) "Apple Development:.*"$/\1/p' \
    | head -n 1)"
  if [ -z "$id" ]; then
    id="$(printf '%s\n' "$listing" \
      | sed -n 's/^[[:space:]]*[0-9][0-9]*) \([0-9A-Fa-f]\{40\}\) ".*"$/\1/p' \
      | head -n 1)"
  fi
  printf '%s' "${id:--}"
}

codesign_identity_label() {
  local hash="$1" name
  if [ "$hash" = "-" ]; then printf 'ad-hoc'; return; fi
  name="$(security find-identity -v -p codesigning 2>/dev/null \
    | sed -n "s/^[[:space:]]*[0-9][0-9]*) $hash \"\\(.*\\)\"\$/\\1/p" | head -n 1)"
  printf '%s' "${name:-$hash}"
}

sign_app() {
  local app="$1" identity="$2"
  codesign --force --deep --entitlements "$ENTITLEMENTS" --sign "$identity" "$app" >/dev/null
}

# Proc macros built for macOS 12+ by the macOS 27 linker won't load; see macos-link.sh.
export CARGO_TARGET_AARCH64_APPLE_DARWIN_LINKER="$APP_DIR/macos-link.sh"

"$APP_DIR/sync-ui.sh"

for tool in xcodebuild lipo codesign ditto npm; do
  command -v "$tool" >/dev/null 2>&1 || {
    echo "Missing $tool. Install Xcode and Node.js." >&2
    exit 1
  }
done

if [ ! -d "$APP_DIR/node_modules/@tauri-apps/cli" ]; then
  echo "==> Installing the Tauri CLI"
  (cd "$APP_DIR" && npm install --no-audit --no-fund)
fi

# ── Build Pro helpers ──────────────────────────────────────────────────────────

build_agent() {
  local triple="$1"
  if ! rustup target list --installed 2>/dev/null | grep -qx "$triple"; then
    echo "    adding the Rust target $triple" >&2
    rustup target add "$triple" >&2
  fi
  (cd "$AGENT_DIR" && cargo build --release --locked --target "$triple" >&2)
  echo "$AGENT_DIR/target/$triple/release/chalk-agent"
}

# bundle_helpers <app> <universal|host>
bundle_helpers() {
  local app="$1" mode="$2" helpers="$1/Contents/Helpers"
  command -v cargo >/dev/null 2>&1 || { echo "Missing cargo: needed to build the Chalk Desktop Agent." >&2; exit 1; }
  echo "==> Bundling the Chalk Desktop Agent (native Rust coding engine built in)"
  mkdir -p "$helpers"
  if [ "$mode" = "universal" ]; then
    echo "    chalk-agent (arm64, x86_64)"
    local a b
    a="$(build_agent aarch64-apple-darwin)"
    b="$(build_agent x86_64-apple-darwin)"
    lipo -create "$a" "$b" -output "$helpers/chalk-agent"
  else
    local host triple
    host="$(uname -m)"
    if [ "$host" = "arm64" ]; then triple="aarch64-apple-darwin"; else triple="x86_64-apple-darwin"; fi
    echo "    chalk-agent ($host)"
    cp "$(build_agent "$triple")" "$helpers/chalk-agent"
  fi
  chmod 755 "$helpers/chalk-agent"
  codesign --force --sign - "$helpers/chalk-agent" >/dev/null
  local agent_version agent_sha
  agent_version="$(sed -n 's/^version = "\(.*\)"/\1/p' "$AGENT_DIR/Cargo.toml" | head -1)"
  agent_sha="$(shasum -a 256 "$helpers/chalk-agent" | cut -d' ' -f1)"
  cat > "$helpers/helpers.json" <<EOF
{"agent":"$agent_version","agentSha256":"$agent_sha"}
EOF
}

mkdir -p "$BUILD"

# ── Debug build ────────────────────────────────────────────────────────────────
if [ "${1:-}" = "--debug" ]; then
  echo "==> Building Chalk debug (Tauri 2)"
  (cd "$APP_DIR" && CI=true npx tauri build --debug --bundles app)
  SRC_APP="$TARGET_DIR/debug/bundle/macos/Chalk.app"
  APP="$BUILD/ChalkDebug.app"
  rm -rf "$APP"
  ditto "$SRC_APP" "$APP"
  if [ "${2:-}" = "--with-helpers" ]; then
    bundle_helpers "$APP" host
  fi
  dev_identity="$(codesign_identity)"
  sign_app "$APP" "$dev_identity"
  echo "==> Built $APP (signed with $(codesign_identity_label "$dev_identity"))"
  echo "    CHALK_DEV_SERVER=http://127.0.0.1:8088 CHALK_DEV_SESSION=<token> \"$APP/Contents/MacOS/chalk\""
  exit 0
fi

# ── Universal release build ────────────────────────────────────────────────────
echo "==> Building Chalk for Intel and Apple silicon (Tauri 2)"
(cd "$APP_DIR" && CI=true npx tauri build --target universal-apple-darwin --bundles app)

SRC_APP="$TARGET_DIR/universal-apple-darwin/release/bundle/macos/Chalk.app"
[ -d "$SRC_APP" ] || {
  # Fall back to whatever bundle path the CLI produced.
  SRC_APP="$(find "$TARGET_DIR" -path '*/release/bundle/macos/Chalk.app' -maxdepth 6 -type d | head -1)"
}
[ -d "$SRC_APP" ] || { echo "Couldn't find the built Chalk.app" >&2; exit 1; }

APP="$BUILD/Chalk.app"
rm -rf "$APP"
ditto "$SRC_APP" "$APP"

if [ "${CHALK_SKIP_HELPERS:-}" != "1" ]; then
  bundle_helpers "$APP" universal
fi

# Trim local symbols from the app binary (helpers keep their own signatures), then sign.
strip -x "$APP/Contents/MacOS/chalk" 2>/dev/null || true
SIGN_IDENTITY="$(codesign_identity)"
sign_app "$APP" "$SIGN_IDENTITY"

# The web download button serves this archive. `ditto` preserves the bundle and its
# extended attributes, and the parent folder is kept so unzipping produces Chalk.app.
ZIP="$BUILD/Chalk-mac-universal.zip"
rm -f "$ZIP"
ditto -c -k --norsrc --noextattr --keepParent "$APP" "$ZIP"

echo "==> Built $APP (signed with $(codesign_identity_label "$SIGN_IDENTITY"))"
echo "==> Packaged $ZIP"
lipo -info "$APP/Contents/MacOS/chalk"
plutil -p "$APP/Contents/Info.plist" | sed -n 's/.*"CFBundleIdentifier" => "\(.*\)"/    bundle: \1/p'
echo "    open \"$APP\""
