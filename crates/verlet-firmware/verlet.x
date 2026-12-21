/* Keep capability declarations in the ELF and out of the flashed image.
   Pass this after the main linker script. */
SECTIONS
{
  .verlet 0 (INFO) :
  {
    KEEP(*(.verlet));
  }
}
