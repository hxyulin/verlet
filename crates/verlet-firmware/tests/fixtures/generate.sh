#!/bin/sh
# Rebuild the checked-in images of examples/motor. Needs the
# thumbv7em-none-eabihf target.
set -eu
cd "$(dirname "$0")"
fixtures=$(pwd -P)
crate=$(cd ../.. && pwd -P)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
cd "$crate/examples/motor"
sources=$(rustc --print sysroot)/lib/rustlib/src/rust
export RUSTFLAGS="--remap-path-prefix=$sources=/rust --remap-path-prefix=$crate=. --remap-path-prefix=$tmp=/target -Clink-arg=-zmax-page-size=256"
build() {
    "${VERLET_CARGO:-cargo}" build --release --locked --target thumbv7em-none-eabihf \
        --target-dir "$tmp" --no-default-features --features "$2"
    cp "$tmp/thumbv7em-none-eabihf/release/motor" "$fixtures/$1.elf"
    chmod 644 "$fixtures/$1.elf"
}
build baseline ""
build declarations declarations
build motor declarations,mirrors
build parameters declarations,mirrors,parameters
build swd swd
build identity identity
build signals identity,direct,watch
build stm32 declarations,mirrors,stm32
build can declarations,mirrors,can
build modes modes
build variants variants
