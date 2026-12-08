#!/usr/bin/env bash
# Build Chalk Build's isolated helper (crates/chalk-sandbox): the compiler driver, the artifact
# validator and the Wasmtime runner. It has its own toolchain (crates/chalk-sandbox/rust-toolchain.toml)
# and target directory, so it never touches the server's build.
#
#   ./build-sandbox.sh            # release build
#   ./build-sandbox.sh --test     # also run the end-to-end sandbox tests (real rustc, real sandbox)
#
# To run a builder on a different machine than the server (recommended in production):
#   target/release/chalk-sandbox serve --listen 0.0.0.0:7070 --token "$(openssl rand -hex 24)"
# then give the server  CHALK_BUILDER_URL=http://builder:7070  CHALK_BUILDER_TOKEN=<that token>.
set -eu
cd "$(dirname "$0")/crates/chalk-sandbox"
cargo build --release
echo "Built $(pwd)/target/release/chalk-sandbox"
if [ "${1:-}" = "--test" ]; then
  cargo test
fi
