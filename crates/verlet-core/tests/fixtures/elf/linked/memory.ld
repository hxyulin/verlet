ENTRY(entry)
SECTIONS {
    .vectors 0 : { KEEP(*(.vectors)) }
    .text 0x08000000 : { *(.text*) }
    .data 0x24000000 : AT(0x08001000) { *(.data*) *(.RamFunc*) }
    .bss (NOLOAD) : { *(.bss*) }
    /DISCARD/ : { *(.ARM.exidx*) }
}
