#!/bin/sh
# Run here with Clang and rustc with the thumbv7em-none-eabihf target installed.
set -eu
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
for src in control.cpp control.c; do
    clang --target=arm-none-eabi -mcpu=cortex-m7 -mthumb -ffreestanding -O1 \
        -g -gdwarf-5 -fdebug-compilation-dir=. -c "$src" -o "$tmp/$src.o"
done
rustc --target thumbv7em-none-eabihf --edition=2024 --crate-type=lib --emit=obj \
    -Cpanic=abort -Cdebuginfo=2 -Csymbol-mangling-version=v0 --remap-path-prefix="$(pwd -P)"=. \
    app.rs -o "$tmp/app.o"
rustc --target thumbv7em-none-eabihf --edition=2024 --crate-type=lib --emit=obj \
    -O -Cpanic=abort -Cdebuginfo=2 --remap-path-prefix="$(pwd -P)"=. \
    mirror.rs -o "$tmp/mirror.o"
host=$(rustc -vV | sed -n 's/^host: //p')
"$(rustc --print sysroot)/lib/rustlib/$host/bin/rust-lld" -flavor gnu \
    -z max-page-size=256 -T memory.ld --build-id=sha1 --entry=sample -o app.elf "$tmp"/*.o
chmod 644 app.elf
