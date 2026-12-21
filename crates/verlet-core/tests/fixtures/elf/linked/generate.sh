#!/bin/sh
# Run here with Arm GNU Toolchain 15.3.
set -eu
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
flags="-mcpu=cortex-m7 -mthumb -mfloat-abi=hard -mfpu=fpv5-d16 -ffreestanding -g -gdwarf-4 -O2 -ffunction-sections -fdata-sections"
for src in main.cpp second.cpp; do
    arm-none-eabi-g++ $flags -std=c++17 -fdebug-prefix-map="$PWD"=. -c "$src" -o "$tmp/$src.o"
done
arm-none-eabi-gcc $flags -fdebug-prefix-map="$PWD"=. -c filter.c -o "$tmp/filter.o"
# Intentionally mix functions and objects in executable .data.
arm-none-eabi-ld --gc-sections -u state -T memory.ld -z max-page-size=256 \
    -o linked.elf "$tmp"/*.o
chmod 644 linked.elf
