MEMORY
{
    FLASH : ORIGIN = 0x08000000, LENGTH = 128K /* first sector only */
    RAM   : ORIGIN = 0x20000000, LENGTH = 128K /* DTCM */
    AXI   : ORIGIN = 0x24000000, LENGTH = 320K
}

SECTIONS
{
    .axi (NOLOAD) : ALIGN(32) { *(.axi) } > AXI
} INSERT BEFORE .bss;

ASSERT(__sbss >= ORIGIN(RAM) && __ebss <= ORIGIN(RAM) + LENGTH(RAM),
       "Startup must zero only DTCM")
