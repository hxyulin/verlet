#!/bin/sh
# Run here with Clang and rustc with the thumbv7em-none-eabihf target installed.
set -eu
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
clang="clang --target=arm-none-eabi -mcpu=cortex-m7 -mthumb -ffreestanding -O1 \
    -g -gdwarf-5 -fdebug-compilation-dir=."
$clang -fshort-enums -c modes.c -o "$tmp/modes.o"
$clang -std=c++17 -c states.cpp -o "$tmp/states.o"
rustc --target thumbv7em-none-eabihf --edition=2024 --crate-type=lib --emit=obj \
    -Cpanic=abort -Cdebuginfo=2 -Csymbol-mangling-version=v0 --remap-path-prefix="$(pwd -P)"=. \
    commands.rs -o "$tmp/commands.o"
host=$(rustc -vV | sed -n 's/^host: //p')
"$(rustc --print sysroot)/lib/rustlib/$host/bin/rust-lld" -flavor gnu \
    -z max-page-size=256 -T ../memory.ld --build-id=sha1 --entry=0 -o enums.elf "$tmp"/*.o
chmod 644 enums.elf
