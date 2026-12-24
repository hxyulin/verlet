#!/bin/sh
# Package the VS Code extension around the workbench that pages.sh assembled.
#   vscode.sh [cargo target dir] [VS Code platform, verlet program]
# With a platform such as darwin-arm64, the package holds that program.
# Without one, the extension uses the program on PATH.
set -eu
dist=${1:-target}/web-dist
platform=${2:-}
mkdir -p editors/vscode/media
rm -rf editors/vscode/bin
for file in verlet_web.js verlet_web_bg.wasm; do
    cp "$dist/$file" editors/vscode/media/
done
if [ -n "$platform" ]; then
    mkdir editors/vscode/bin
    cp "$3" editors/vscode/bin/
fi
cat LICENSE-MIT LICENSE-APACHE > editors/vscode/LICENSE.txt
cd editors/vscode
npx --yes @vscode/vsce@4.1.1 package --no-dependencies ${platform:+--target "$platform"}
