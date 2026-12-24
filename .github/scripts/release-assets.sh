#!/usr/bin/env bash
# Source from dist in both jobs. The same files must be present before signing and uploading.
: "${TAG:?expected a release tag}"
version=${TAG#v}
assets=()
for target in x86_64-unknown-linux-gnu aarch64-apple-darwin x86_64-apple-darwin x86_64-pc-windows-msvc; do
  assets+=("verlet-$version-$target.zip")
done
assets+=(
  "Verlet-$version-Linux-x86_64.AppImage" "verlet-desktop_${version}_amd64.deb"
  "Verlet-$version-Windows-x86_64.exe"
  "Verlet-$version-macOS-aarch64.app.zip" "Verlet-$version-macOS-x86_64.app.zip"
  "Verlet-$version-macOS-aarch64.dmg" "Verlet-$version-macOS-x86_64.dmg"
)
for asset in "${assets[@]}"; do
  if [[ ! -s "$asset" ]]; then
    echo "Missing or empty release asset $asset" >&2
    return 1
  fi
done

verify_assets() {
  sha256sum "${assets[@]}" | cmp - SHA256SUMS
}
