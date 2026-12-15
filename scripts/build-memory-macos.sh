#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
export PATH="$HOME/.cargo/bin:$PATH"
sh scripts/fetch-embeddings.sh
cd apps/desktop
pnpm install --frozen-lockfile
pnpm tauri build --bundles app --config src-tauri/tauri.memory.conf.json
app="../../target/release/bundle/macos/Archer.app"
codesign --force --sign - "$app"
codesign --verify --strict "$app"
