/* Keep .text at +0x24 so the captured exception frame matches unwind.c. */
SECTIONS {
  . = 0x08000000;
  .vectors : {
    LONG(0x24001000)
    LONG(Reset)
    LONG(0)
    LONG(HardFault)
    . += 20;
  }
  .text : { *(.text*) }
  .bss 0x24000000 (NOLOAD) : { *(.bss*) }
  /DISCARD/ : { *(.ARM.exidx*) }
}
