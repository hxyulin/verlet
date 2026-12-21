#!/bin/sh
# Run in this directory with Clang and rustc.
set -eu
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
clang --target=arm-none-eabi -mcpu=cortex-m7 -mthumb -ffreestanding -O1 \
    -g -gdwarf-5 -fdebug-compilation-dir=. -c paged.c -o "$tmp/paged.o"
host=$(rustc -vV | sed -n 's/^host: //p')
"$(rustc --print sysroot)/lib/rustlib/$host/bin/rust-lld" -flavor gnu \
    -z max-page-size=256 -T ../memory.ld --build-id=sha1 --entry=0 -o paged.elf "$tmp/paged.o"
chmod 644 paged.elf
