SECTIONS {
  . = 0x08000000;
  .text : { *(.text*) }
  .rodata : { *(.rodata*) }
  .dtcm 0x20010000 (NOLOAD) : { *(.bss.mirror) }
  . = 0x24000000;
  .data : AT(0x08001000) { *(.data*) }
  .bss (NOLOAD) : { *(.bss*) }
  /DISCARD/ : { *(.ARM.exidx*) }
}
