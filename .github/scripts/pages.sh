#!/bin/sh
# Assemble the static project site from a release build of verlet-web.
set -eu
target=${1:-target}
site="$target/pages"
app="$site/app"

mkdir -p "$app"
cp site/index.html docs/assets/verlet.svg "$site/"
cp crates/verlet-web/index.html crates/verlet-web/viewer.js docs/assets/verlet.svg "$app/"
cp docs/examples/pi-gain-step.mcap "$app/example.mcap"
wasm-bindgen --target web --no-typescript --out-dir "$app" \
    "$target/wasm32-unknown-unknown/release/verlet_web.wasm"
