.syntax unified
.arm

.section .text.entry, "ax", %progbits
.global _start
.type _start, %function
_start:
    cpsid   if
    mov     r5, r1
    mov     r6, r2

    @ The in-place zImage starts immediately above our private stack.
    adr     r3, _start
    ldr     r4, .Lkernel
    adds    r4, r3, r4
    bcs     .Lstop
    ldr     r12, .Lsize
    adds    r12, r3, r12
    bcs     .Lstop
    mov     sp, r4
    push    {r3, r12}
    mov     r3, sp
    mov     r0, r4
    bl      board_main
    cmp     r0, #0
    bne     .Lstop

    @ Inherit the firmware's Linux entry state. No MMU or D-cache setup.
    mov     r0, #0
    mov     r1, r5
    mov     r2, r6
    dsb     sy
    isb
    bx      r4
.Lstop:
    wfi
    b       .Lstop
.size _start, . - _start

.Lkernel:
    .word __kernel_offset
.Lsize:
    .word __image_size

.section .note.GNU-stack, "", %progbits
