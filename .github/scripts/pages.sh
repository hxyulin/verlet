#!/bin/sh
# Assemble the static project site from a release build of verlet-web.
set -eu
target=${1:-target}
site="$target/pages"
app="$site/app"

mkdir -p "$app"
cp site/index.html site/trailer.jpg site/trailer.mp4 docs/assets/verlet.svg "$site/"
cp crates/verlet-web/index.html crates/verlet-web/viewer.js docs/assets/verlet.svg "$app/"
cp docs/examples/pi-gain-step.mcap "$app/example.mcap"
wasm-bindgen --target web --no-typescript --out-dir "$app" \
    "$target/wasm32-unknown-unknown/release/verlet_web.wasm"
# Keep the license for the embedded font with both copies of the viewer.
{
    printf '\n/*! Source Sans 3\n'
    cat crates/verlet-web/fonts/SourceSans3-OFL.md
    printf '\n*/\n'
} >> "$app/verlet_web.js"

# The paired live client belongs to the CLI. Keep it outside the Pages artifact.
dist="$target/web-dist"
mkdir -p "$dist"
cp "$app/index.html" "$app/viewer.js" "$app/verlet.svg" "$app/example.mcap" \
    "$app/verlet_web.js" "$app/verlet_web_bg.wasm" \
    crates/verlet-web/live.html crates/verlet-web/live.js "$dist/"
