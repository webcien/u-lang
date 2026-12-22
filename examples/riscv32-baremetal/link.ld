/* Linker script for QEMU riscv32 virt machine (-M virt -bios none).
 * Single 128 KiB RAM region starting at 0x80000000.
 */

OUTPUT_ARCH(riscv)
ENTRY(_start)

MEMORY
{
    RAM (rwx) : ORIGIN = 0x80000000, LENGTH = 128K
}

SECTIONS
{
    .text : ALIGN(4)
    {
        KEEP(*(.text.init))
        *(.text .text.*)
        . = ALIGN(4);
    } > RAM

    .rodata : ALIGN(4)
    {
        *(.rodata .rodata.*)
        *(.srodata .srodata.*)
        . = ALIGN(4);
    } > RAM

    .data : ALIGN(4)
    {
        __data_start = .;
        *(.data .data.*)
        . = ALIGN(4);
        PROVIDE(__global_pointer$ = . + 0x800);
        *(.sdata .sdata.*)
        . = ALIGN(4);
        __data_end = .;
    } > RAM

    PROVIDE(__data_load = LOADADDR(.data));

    .bss (NOLOAD) : ALIGN(4)
    {
        __bss_start = .;
        *(.sbss .sbss.*)
        *(.bss .bss.*)
        *(COMMON)
        . = ALIGN(4);
        __bss_end = .;
    } > RAM

    _stack_top = (ORIGIN(RAM) + LENGTH(RAM)) & ~15;

    ASSERT(_stack_top > __bss_end + 4096, "RAM overflow: insufficient stack space")

    /DISCARD/ :
    {
        *(.eh_frame*)
        *(.comment)
        *(.note.*)
    }
}
