#!/bin/sh
# Package the VS Code extension around the viewer that pages.sh assembled.
set -eu
dist=${1:-target}/web-dist
mkdir -p editors/vscode/media
for file in index.html viewer.js verlet_web.js verlet_web_bg.wasm; do
    cp "$dist/$file" editors/vscode/media/
done
cat LICENSE-MIT LICENSE-APACHE > editors/vscode/LICENSE.txt
cd editors/vscode
npx --yes @vscode/vsce@4.1.1 package --no-dependencies
