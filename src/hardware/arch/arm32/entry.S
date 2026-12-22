.syntax unified
.arm

.section .text.entry, "ax", %progbits
.global _start
.type _start, %function
_start:
    cpsid   if
    @ Never touch the stack, DT, storage or a watchdog through unknown mappings.
    .equ SCTLR_M_C, (1 << 0) | (1 << 2)
    mrc     p15, 0, r3, c1, c0, 0
    tst     r3, #SCTLR_M_C
    bne     .Lstop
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
    @ The high word is zero for both an error and the embedded path.
    cmp     r1, #0
    bne     .Lrelease
    cmp     r0, #0
    bne     .Lstop
    b       .Llinux
.Lrelease:
    @ Require the Linux MMU and D-cache entry state for freshly copied code.
    mrc     p15, 0, r3, c1, c0, 0
    tst     r3, #SCTLR_M_C
    bne     .Lstop
    mov     r4, r0
    mov     r6, r1
    dsb     sy
    mov     r3, #0
    mcr     p15, 0, r3, c7, c5, 0
.Llinux:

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
@ Export the location of the size literal for the offline zImage packer.
.global __image_size_word
__image_size_word:
.Lsize:
    .word __image_size

@ Scan the unused part of the private stack without reading a live frame.
@ Return the distance from the stack top to the first changed word or SP.
.global k0_stack_used
.type k0_stack_used, %function
k0_stack_used:
    adr     r0, _start
    ldr     r1, .Lbottom
    add     r1, r0, r1
    ldr     r2, .Lkernel
    add     r0, r0, r2
    ldr     r2, .Lfill
.Lscan:
    cmp     r1, sp
    bhs     .Lused
    ldr     r3, [r1]
    cmp     r3, r2
    addeq   r1, r1, #4
    beq     .Lscan
.Lused:
    sub     r0, r0, r1
    bx      lr
.size k0_stack_used, . - k0_stack_used
.Lbottom:
    .word __stack_bottom
.Lfill:
    .word __stack_fill

.section .note.GNU-stack, "", %progbits
