#!/bin/sh
# Linker for Apple silicon builds made by build-mac.sh.
#
# The linker in macOS 27 (ld-27037) writes dynamic libraries that dyld then refuses
# to load ("mis-aligned LINKEDIT string pool") when chained fixups are on, which they
# are whenever MACOSX_DEPLOYMENT_TARGET is 12 or newer. Tauri sets it from
# minimumSystemVersion, and Rust's proc macros are dynamic libraries loaded by the
# compiler, so the release build fails part-way. Linking dynamic libraries without
# chained fixups avoids it; executables are linked as usual.
for arg in "$@"; do
  if [ "$arg" = "-dynamiclib" ]; then
    exec cc "$@" -Wl,-no_fixup_chains
  fi
done
exec cc "$@"
