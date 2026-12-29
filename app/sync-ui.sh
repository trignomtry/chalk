#!/bin/bash
# The apps use the web client's files as they are. Edit src/, then run this (the build scripts do).
# Only tauri.js, tauri.css and the call window live in app/src themselves.
set -euo pipefail
cd "$(dirname "$0")"
web=../src
cp "$web"/{app,apps,buildpro,canvas,import_ui,memory_ui,offline,pro,side,tools}.js src/
cp "$web"/{apps,buildpro,style,tools}.css src/
cp "$web"/{favicon.svg,logo-mark.svg,icon.png,icon-192.png,apple-touch-icon.png} src/
mkdir -p src/fonts && cp "$web"/fonts/* src/fonts/
# tauri.js must run first: it replaces fetch with the native one.
awk '
  /<title>/ { print; print "<script src=\"/tauri.js\"></script>"; next }
  /href="\/tools.css"/ { print; print "<link rel=\"stylesheet\" href=\"/tauri.css\">"; next }
  { print }' "$web/index.html" > src/index.html
[ "$(grep -c '/tauri\.' src/index.html)" = 2 ] || { echo "sync-ui: index.html has changed shape" >&2; exit 1; }
