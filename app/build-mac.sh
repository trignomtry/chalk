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
OPENCODE_VERSION="2.4.6"
OPENCODE_REPO="anomalyco/opencode"
OPENCODE_SHA256_ARM64="95a6c89aa5e6a73ba96ce74ac991c2a9069e15dee55b06abc3ef0b8c8bcc952e"
OPENCODE_SHA256_X64="ecf2329ac511fa2f70931035a0e978c599d0c5691bcc6151275af1899c727129"
VENDOR="$ROOT/mac/vendor/opencode-$OPENCODE_VERSION"

# Proc macros built for macOS 12+ by the macOS 27 linker won't load; see macos-link.sh.
export CARGO_TARGET_AARCH64_APPLE_DARWIN_LINKER="$APP_DIR/macos-link.sh"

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

fetch_opencode() {
  local arch="$1" want="$2"
  local file="$VENDOR/opencode-darwin-$arch.zip"
  mkdir -p "$VENDOR"
  if [ -f "$file" ] && [ "$(shasum -a 256 "$file" | cut -d' ' -f1)" = "$want" ]; then
    return 0
  fi
  echo "    downloading OpenCode $OPENCODE_VERSION ($arch)"
  curl -fL --retry 3 -sS -o "$file.part" \
    "https://github.com/$OPENCODE_REPO/releases/download/v$OPENCODE_VERSION/opencode-darwin-$arch.zip"
  local got
  got="$(shasum -a 256 "$file.part" | cut -d' ' -f1)"
  if [ "$got" != "$want" ]; then
    rm -f "$file.part"
    echo "OpenCode $arch download does not match the pinned checksum ($got)." >&2
    exit 1
  fi
  mv "$file.part" "$file"
}

build_agent() {
  local triple="$1"
  if ! rustup target list --installed 2>/dev/null | grep -qx "$triple"; then
    echo "    adding the Rust target $triple" >&2
    rustup target add "$triple" >&2
  fi
  (cd "$AGENT_DIR" && cargo build --release --locked --target "$triple" >&2)
  echo "$AGENT_DIR/target/$triple/release/chalk-agent"
}

extract_opencode() {
  local arch="$1" out="$2" scratch
  scratch="$(mktemp -d "${TMPDIR:-/tmp}/chalk-opencode-$arch.XXXXXX")"
  ditto -x -k "$VENDOR/opencode-darwin-$arch.zip" "$scratch"
  cp "$scratch/opencode" "$out"
  rm -rf "$scratch"
  chmod 755 "$out"
  codesign --force --sign - "$out" >/dev/null
}

bundle_opencode_universal() {
  local out="$1" arm x64
  arm="$(mktemp -d "${TMPDIR:-/tmp}/chalk-opencode-arm64.XXXXXX")"
  x64="$(mktemp -d "${TMPDIR:-/tmp}/chalk-opencode-x64.XXXXXX")"
  ditto -x -k "$VENDOR/opencode-darwin-arm64.zip" "$arm"
  ditto -x -k "$VENDOR/opencode-darwin-x64.zip" "$x64"
  lipo -create "$arm/opencode" "$x64/opencode" -output "$out"
  rm -rf "$arm" "$x64"
  chmod 755 "$out"
  codesign --force --sign - "$out" >/dev/null
}

# bundle_helpers <app> <universal|host>
bundle_helpers() {
  local app="$1" mode="$2" helpers="$1/Contents/Helpers"
  command -v cargo >/dev/null 2>&1 || { echo "Missing cargo: needed to build the Chalk Desktop Agent." >&2; exit 1; }
  echo "==> Bundling the Chalk Desktop Agent and OpenCode"
  mkdir -p "$helpers"
  if [ "$mode" = "universal" ]; then
    echo "    chalk-agent (arm64, x86_64)"
    local a b
    a="$(build_agent aarch64-apple-darwin)"
    b="$(build_agent x86_64-apple-darwin)"
    lipo -create "$a" "$b" -output "$helpers/chalk-agent"
    fetch_opencode arm64 "$OPENCODE_SHA256_ARM64"
    fetch_opencode x64 "$OPENCODE_SHA256_X64"
    echo "    opencode (arm64, x86_64)"
    bundle_opencode_universal "$helpers/opencode"
  else
    local host triple
    host="$(uname -m)"
    if [ "$host" = "arm64" ]; then triple="aarch64-apple-darwin"; else triple="x86_64-apple-darwin"; fi
    echo "    chalk-agent ($host)"
    cp "$(build_agent "$triple")" "$helpers/chalk-agent"
    echo "    opencode ($host)"
    if [ "$host" = "arm64" ]; then
      fetch_opencode arm64 "$OPENCODE_SHA256_ARM64"
      extract_opencode arm64 "$helpers/opencode"
    else
      fetch_opencode x64 "$OPENCODE_SHA256_X64"
      extract_opencode x64 "$helpers/opencode"
    fi
  fi
  chmod 755 "$helpers/chalk-agent"
  codesign --force --sign - "$helpers/chalk-agent" >/dev/null
  local agent_version agent_sha
  agent_version="$(sed -n 's/^version = "\(.*\)"/\1/p' "$AGENT_DIR/Cargo.toml" | head -1)"
  agent_sha="$(shasum -a 256 "$helpers/chalk-agent" | cut -d' ' -f1)"
  cat > "$helpers/helpers.json" <<EOF
{"agent":"$agent_version","agentSha256":"$agent_sha","opencode":"$OPENCODE_VERSION"}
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
  codesign --force --deep --sign - "$APP" >/dev/null
  echo "==> Built $APP"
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
codesign --force --deep --sign - "$APP" >/dev/null

# The web download button serves this archive. `ditto` preserves the bundle and its
# extended attributes, and the parent folder is kept so unzipping produces Chalk.app.
ZIP="$BUILD/Chalk-mac-universal.zip"
rm -f "$ZIP"
ditto -c -k --norsrc --noextattr --keepParent "$APP" "$ZIP"

echo "==> Built $APP"
echo "==> Packaged $ZIP"
lipo -info "$APP/Contents/MacOS/chalk"
plutil -p "$APP/Contents/Info.plist" | sed -n 's/.*"CFBundleIdentifier" => "\(.*\)"/    bundle: \1/p'
echo "    open \"$APP\""
