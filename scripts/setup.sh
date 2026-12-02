#!/bin/sh
# Builds and runs the guided setup (crates/archer-setup). Safe to re-run.
set -e
cd "$(dirname "$0")/.."
if ! command -v cargo >/dev/null 2>&1; then
  echo "Rust is needed to build the setup tool. Install it from https://rustup.rs, then run make setup again."
  exit 1
fi
echo "Building the setup tool (the first run takes a few minutes, later runs start at once)..."
exec cargo run --release -q -p archer-setup -- "$@"
