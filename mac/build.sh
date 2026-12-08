#!/usr/bin/env bash
# Build Chalk for Mac as one universal (Intel + Apple silicon) native app bundle.
#
#   ./mac/build.sh            # universal release build
#   ./mac/build.sh --debug    # one-architecture debug build with -DDEBUG
#   open mac/build/Chalk.app
#
# The app is ad-hoc signed so it launches locally. The bearer session lives in the
# macOS Keychain. For distribution, sign the bundle with your Developer ID in the
# usual way.
set -euo pipefail

cd "$(dirname "$0")"
ROOT="$(pwd -P)"
BUILD="$ROOT/build"
SDK="$(xcrun --sdk macosx --show-sdk-path)"
MIN_MACOS="13.0"
SOURCES=(Chalk/*.swift)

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
