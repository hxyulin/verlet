#!/bin/sh
# CI builds the public site and the local gateway bundle from one Wasm module.
set -eu
rustup target add wasm32-unknown-unknown
cargo build --locked --release --target wasm32-unknown-unknown -p verlet-web
version=$(python3 -c '
import tomllib
packages = tomllib.load(open("Cargo.lock", "rb"))["package"]
print(next(p["version"] for p in packages if p["name"] == "wasm-bindgen"))
')
cargo install wasm-bindgen-cli --version "=$version" --locked
sh .github/scripts/pages.sh
node .github/scripts/check-pages.mjs target/pages "$@"
node --input-type=module --check < target/web-dist/viewer.js
node --input-type=module --check < target/web-dist/live.js
