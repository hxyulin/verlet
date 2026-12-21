/* Link with --build-id=sha1 after the main script. Keep the GNU note in
   flash next to the read-only data, clear of the vector table and RAM. */
SECTIONS
{
  .note.gnu.build-id : ALIGN(4)
  {
    __verlet_build_id_note = .;
    KEEP(*(.note.gnu.build-id .note.gnu.build-id.*))
  } > FLASH
}
INSERT AFTER .rodata;
ASSERT(SIZEOF(.note.gnu.build-id) == 36, "Verlet needs one --build-id=sha1 note");
