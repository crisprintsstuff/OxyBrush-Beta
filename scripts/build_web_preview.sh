#!/usr/bin/env bash
# Build a static package for GitHub Pages or a local HTTP server.
set -euo pipefail
repo="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$repo"
if [[ $# -ne 1 ]]; then
    echo "Usage: $0 OUTPUT_DIRECTORY" >&2
    exit 2
fi
if [[ "$(wasm-bindgen --version)" != "wasm-bindgen 0.2.130" ]]; then
    echo "Install wasm-bindgen-cli 0.2.130 to match Cargo.lock." >&2
    exit 2
fi

target_dir="${CARGO_TARGET_DIR:-target}"
# Keep the target_features section for wasm-bindgen.
CARGO_PROFILE_DIST_STRIP=none cargo build --locked --profile dist --target wasm32-unknown-unknown -p oxy-web
mkdir -p "$1/pkg"
cp crates/oxy-web/site/{index.html,styles.css,app.js,viewport.js,recovery.js} LICENSE-APACHE LICENSE-MIT "$1/"
wasm-bindgen --target web --no-typescript --out-dir "$1/pkg" \
    "$target_dir/wasm32-unknown-unknown/dist/oxy_web.wasm"
