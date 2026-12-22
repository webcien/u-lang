/* Minimal RV32I bare-metal startup for QEMU virt (-M virt -bios none).
 * Initializes gp, sp, zeroes .bss, copies .data (when LMA != VMA),
 * invokes main(), then parks the hart in a low-power wfi loop.
 */

    .section .text.init, "ax", @progbits
    .align 2
    .global _start
    .type _start, @function
_start:
    /* Load global pointer without linker relaxation corrupting the load itself */
    .option push
    .option norelax
    la gp, __global_pointer$
    .option pop

    /* Initialize stack pointer (16-byte aligned top of RAM) */
    la sp, _stack_top
    li s0, 0

    /* Copy .data from LMA (__data_load) to VMA (__data_start..__data_end) */
    la a0, __data_load
    la a1, __data_start
    la a2, __data_end
    beq a0, a1, 2f
1:
    bgeu a1, a2, 2f
    lw t0, 0(a0)
    sw t0, 0(a1)
    addi a0, a0, 4
    addi a1, a1, 4
    j 1b
2:

    /* Zero .bss (__bss_start..__bss_end) */
    la a0, __bss_start
    la a1, __bss_end
3:
    bgeu a0, a1, 4f
    sw zero, 0(a0)
    addi a0, a0, 4
    j 3b
4:

    /* Enter U-Lang main() */
    call main

_halt:
    wfi
    j _halt

    .size _start, . - _start
