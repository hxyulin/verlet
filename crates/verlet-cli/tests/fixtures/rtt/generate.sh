#!/bin/sh
# Build a metadata-only Arm ELF. The first defmt entry has index zero.
set -eu
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
clang --target=arm-none-eabi -mcpu=cortex-m7 -mthumb -c -x assembler -o "$tmp/rtt.o" - <<'ASM'
.bss
.balign 4
.global _SEGGER_RTT
.type _SEGGER_RTT, %object
_SEGGER_RTT:
.space 48
.size _SEGGER_RTT, 48

.section .defmt,"",%progbits
"{\"package\":\"test\",\"disambiguator\":\"0\",\"tag\":\"defmt_info\",\"data\":\"speed={=u8}\"}":
.byte 0
"_defmt_version_ = 4":
.byte 0
"_defmt_encoding_ = rzcobs":
.byte 0
ASM
host=$(rustc -vV | sed -n 's/^host: //p')
"$(rustc --print sysroot)/lib/rustlib/$host/bin/rust-lld" -flavor gnu \
    -z max-page-size=256 -Tbss=0x20000000 --entry=0 -o rtt.elf "$tmp/rtt.o"
chmod 644 rtt.elf
