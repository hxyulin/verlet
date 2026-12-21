/* An offline layout with no vector table or startup code. On a board, use the
   script from your runtime crate. It must zero .bss before publishing. */
ENTRY(control_step)
SECTIONS
{
  .text 0x08000000 : { *(.text .text.*) }
  .rodata : { *(.rodata .rodata.*) }
  . = 0x20000000;
  .data : { *(.data .data.*) }
  .bss (NOLOAD) : { *(.bss .bss.*) }
  /DISCARD/ : { *(.ARM.exidx .ARM.exidx.*) }
}
