#!/bin/sh
# Open recordings in a separate VS Code with its own profile. Set CODE to the
# command to use, and VERLET_TEST_WEBGPU=1 to require the WebGPU viewer.
set -eu
cd "$(dirname "$0")/.."
# macOS limits the length of a socket path inside the profile.
dir=$(mktemp -d /tmp/verlet-vscode.XXXXXX)
trap 'rm -rf "${dir:?}"' EXIT
export VERLET_TEST_DIR="$dir" VERLET_TEST_MCAP="$PWD/../../docs/examples/pi-gain-step.mcap"
"${CODE:-code}" --user-data-dir "$dir/user" --extensions-dir "$dir/extensions" \
    --disable-workspace-trust --skip-welcome --skip-release-notes \
    --extensionDevelopmentPath="$PWD" --extensionTestsPath="$PWD/test/index.js" "$@"
# The command can return while the window still runs.
for _ in $(seq 60); do
    [ -s "$dir/result" ] && break
    sleep 1
done
# VS Code writes to its profile until it exits.
for _ in $(seq 10); do
    pgrep -f "$dir/user" > /dev/null || break
    sleep 1
done
cat "$dir/result"
grep -q '^ok' "$dir/result"
