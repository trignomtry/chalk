#!/usr/bin/env bash
# The Mac app is now the shared Tauri 2 client in ../app. This wrapper keeps the old
# entry point working and still writes mac/build/Chalk.app and Chalk-mac-universal.zip.
set -euo pipefail
exec "$(cd "$(dirname "$0")/.." && pwd -P)/app/build-mac.sh" "$@"
