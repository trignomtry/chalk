#!/usr/bin/env bash
# The iPhone app is now the shared Tauri 2 client in ../app. This wrapper keeps the old
# install entry point working; see ../app/build-ios.sh for options.
set -euo pipefail
exec "$(cd "$(dirname "$0")/.." && pwd -P)/app/build-ios.sh" "$@"
