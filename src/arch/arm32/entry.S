.syntax unified
.arm

.section .text.entry, "ax", %progbits
.global _start
.type _start, %function
_start:
    cpsid if

    @ Keep the firmware arguments in r0-r2. The image includes its stack.
    adr     r3, _start
    ldr     r12, .Lsize
    add     r12, r3, r12
    mov     sp, r12

    @ Pass a pointer to { image_start, image_end } as the fourth argument.
    push    {r3, r12}
    mov     r3, sp
    bl      board_main

    @ Leave the check result in r0 for a debugger.
.Lstop:
    wfi
    b       .Lstop
.size _start, . - _start

.Lsize:
    .word __image_size

.section .note.GNU-stack, "", %progbits
