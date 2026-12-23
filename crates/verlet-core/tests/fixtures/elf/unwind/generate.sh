#!/bin/sh
# Run in this directory with Clang and rustc.
set -eu
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
clang --target=arm-none-eabi -mcpu=cortex-m4 -mthumb -ffreestanding -O1 \
    -g -gdwarf-5 -fdebug-compilation-dir=. -c unwind.c -o "$tmp/unwind.o"
host=$(rustc -vV | sed -n 's/^host: //p')
"$(rustc --print sysroot)/lib/rustlib/$host/bin/rust-lld" -flavor gnu \
    -z max-page-size=256 -T unwind.ld --entry=Reset -o unwind.elf "$tmp/unwind.o"
chmod 644 unwind.elf
