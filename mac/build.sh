#!/usr/bin/env bash
# Build Chalk for Mac as one universal (Intel + Apple silicon) native app bundle.
#
#   ./mac/build.sh            # universal release build
#   ./mac/build.sh --debug    # one-architecture debug build with -DDEBUG
#   ./mac/build.sh --debug --with-helpers   # ...that also bundles the agent and OpenCode
#   open mac/build/Chalk.app
#
# The app is ad-hoc signed so it launches locally. The bearer session lives in a private file
# in Application Support (no Keychain prompt on rebuilds). For distribution, sign the bundle
# with your Developer ID in the usual way.
#
# Build Pro helpers: the release app carries everything "Set up this Mac" needs, so nobody
# installs anything by hand:
#   Contents/Helpers/chalk-agent          the Chalk Desktop Agent (built from crates/chalk-agent)
#   Contents/Helpers/opencode-*.zip       the OpenCode engine, one per architecture
#   Contents/Helpers/helpers.json         what is in there, so the app can tell when to refresh
# OpenCode is downloaded once from its GitHub release, checked against the pinned SHA-256
# below, and cached in mac/vendor/ (git-ignored). A debug build skips all of this unless you
# pass --with-helpers, or set CHALK_SKIP_HELPERS=1 on a release build to leave them out.
set -euo pipefail

cd "$(dirname "$0")"
ROOT="$(pwd -P)"
BUILD="$ROOT/build"
SDK="$(xcrun --sdk macosx --show-sdk-path)"
MIN_MACOS="13.0"
SOURCES=(Chalk/*.swift)

AGENT_DIR="$ROOT/../crates/chalk-agent"
OPENCODE_VERSION="2.4.6"
OPENCODE_REPO="anomalyco/opencode"
OPENCODE_SHA256_ARM64="95a6c89aa5e6a73ba96ce74ac991c2a9069e15dee55b06abc3ef0b8c8bcc952e"
OPENCODE_SHA256_X64="ecf2329ac511fa2f70931035a0e978c599d0c5691bcc6151275af1899c727129"
VENDOR="$ROOT/vendor/opencode-$OPENCODE_VERSION"

for tool in xcrun lipo codesign plutil; do
  command -v "$tool" >/dev/null 2>&1 || {
    echo "Missing $tool. Install Xcode Command Line Tools." >&2
    exit 1
  }
done

copy_resources() {
  local app="$1"
  cp "$ROOT/Chalk/Info.plist" "$app/Contents/Info.plist"
  plutil -lint "$app/Contents/Info.plist" >/dev/null

  if [ -f "$ROOT/Chalk/AppIcon.icns" ]; then
    cp "$ROOT/Chalk/AppIcon.icns" "$app/Contents/Resources/AppIcon.icns"
  fi
  cp "$ROOT/Chalk/ChalkMark.png" "$app/Contents/Resources/ChalkMark.png"

  # Liquid Glass icon: macOS 26+ draws the layered design/AppIcon.icon from the Assets.car that
  # actool writes here (plus a matching AppIcon.icns for older macOS). Without Xcode 26+ the
  # pre-rendered icns copied above stays, so the build never depends on this step.
  if [ -d "$ROOT/../design/AppIcon.icon" ]; then
    local partial
    partial="$(mktemp -t chalk-icon)"
    xcrun actool "$ROOT/../design/AppIcon.icon" --compile "$app/Contents/Resources" \
      --platform macosx --minimum-deployment-target "$MIN_MACOS" --app-icon AppIcon \
      --output-partial-info-plist "$partial" >/dev/null 2>&1 \
      || echo "    (actool could not compile the Liquid Glass icon; keeping the pre-rendered AppIcon.icns)" >&2
    rm -f "$partial"
  fi
}


# ── Build Pro helpers ──────────────────────────────────────────────────────────

# Download one OpenCode release (arm64 or x64) into the vendor cache and verify it.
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

# Build chalk-agent for one Rust target and print the path of the binary.
build_agent() {
  local triple="$1"
  if ! (cd "$AGENT_DIR" && rustup target list --installed 2>/dev/null | grep -qx "$triple"); then
    echo "    adding the Rust target $triple" >&2
    (cd "$AGENT_DIR" && rustup target add "$triple" >&2)
  fi
  (cd "$AGENT_DIR" && cargo build --release --locked --target "$triple" >&2)
  echo "$AGENT_DIR/target/$triple/release/chalk-agent"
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
    cp "$VENDOR/opencode-darwin-arm64.zip" "$helpers/opencode-arm64.zip"
    cp "$VENDOR/opencode-darwin-x64.zip" "$helpers/opencode-x64.zip"
  else
    local host triple
    host="$(uname -m)"
    if [ "$host" = "arm64" ]; then triple="aarch64-apple-darwin"; else triple="x86_64-apple-darwin"; fi
    echo "    chalk-agent ($host)"
    cp "$(build_agent "$triple")" "$helpers/chalk-agent"
    if [ "$host" = "arm64" ]; then
      fetch_opencode arm64 "$OPENCODE_SHA256_ARM64"
      cp "$VENDOR/opencode-darwin-arm64.zip" "$helpers/opencode-arm64.zip"
    else
      fetch_opencode x64 "$OPENCODE_SHA256_X64"
      cp "$VENDOR/opencode-darwin-x64.zip" "$helpers/opencode-x64.zip"
    fi
  fi
  chmod 755 "$helpers/chalk-agent"
  # The agent gets its own signature; OpenCode travels as an archive and is unpacked (and checked)
  # by the app when it sets the Mac up.
  codesign --force --sign - "$helpers/chalk-agent" >/dev/null
  local agent_version agent_sha
  agent_version="$(sed -n 's/^version = "\(.*\)"/\1/p' "$AGENT_DIR/Cargo.toml" | head -1)"
  agent_sha="$(shasum -a 256 "$helpers/chalk-agent" | cut -d' ' -f1)"
  cat > "$helpers/helpers.json" <<EOF
{"agent":"$agent_version","agentSha256":"$agent_sha","opencode":"$OPENCODE_VERSION"}
EOF
}

if [ "${1:-}" = "--debug" ]; then
  ARCH="$(uname -m)"
  APP="$BUILD/ChalkDebug.app"
  echo "==> Compiling Chalk debug for $ARCH"
  rm -rf "$APP"
  mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
  xcrun swiftc \
    -DDEBUG \
    -parse-as-library \
    -Onone \
    -g \
    -swift-version 5 \
    -sdk "$SDK" \
    -target "$ARCH-apple-macos$MIN_MACOS" \
    -o "$APP/Contents/MacOS/Chalk" \
    "${SOURCES[@]}"
  chmod 755 "$APP/Contents/MacOS/Chalk"
  copy_resources "$APP"
  if [ "${2:-}" = "--with-helpers" ]; then
    bundle_helpers "$APP" host
  fi
  codesign --force --deep --sign - "$APP" >/dev/null
  echo "==> Built $APP"
  echo "    CHALK_DEV_SERVER=http://127.0.0.1:8088 CHALK_DEV_SESSION=<token> \"$APP/Contents/MacOS/Chalk\""
  exit 0
fi

APP="$BUILD/Chalk.app"

echo "==> Compiling Chalk for Intel and Apple silicon"
rm -rf "$APP" "$BUILD/x86_64" "$BUILD/arm64"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources" "$BUILD/x86_64" "$BUILD/arm64"

compile_arch() {
  local arch="$1"
  local out="$BUILD/$arch/Chalk"
  echo "    $arch"
  xcrun swiftc \
    -parse-as-library \
    -O \
    -whole-module-optimization \
    -swift-version 5 \
    -sdk "$SDK" \
    -target "$arch-apple-macos$MIN_MACOS" \
    -o "$out" \
    "${SOURCES[@]}"
}

compile_arch x86_64
compile_arch arm64

echo "==> Combining slices"
lipo -create "$BUILD/x86_64/Chalk" "$BUILD/arm64/Chalk" -output "$APP/Contents/MacOS/Chalk"
chmod 755 "$APP/Contents/MacOS/Chalk"

copy_resources "$APP"

if [ "${CHALK_SKIP_HELPERS:-}" != "1" ]; then
  bundle_helpers "$APP" universal
fi

# Ad-hoc signing gives the app a stable local identity and is enough to launch from
# Finder on this Mac. Replace with your Developer ID for shipping.
codesign --force --deep --sign - "$APP" >/dev/null

# The web download button serves this archive. `ditto` preserves the bundle and its
# extended attributes, and the parent folder is kept so unzipping produces Chalk.app.
ZIP="$BUILD/Chalk-mac-universal.zip"
rm -f "$ZIP"
ditto -c -k --norsrc --noextattr --keepParent "$APP" "$ZIP"

echo "==> Built $APP"
echo "==> Packaged $ZIP"
lipo -info "$APP/Contents/MacOS/Chalk"
plutil -p "$APP/Contents/Info.plist" | sed -n 's/.*"CFBundleIdentifier" => "\(.*\)"/    bundle: \1/p'
echo "    open \"$APP\""
