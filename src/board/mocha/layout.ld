OUTPUT_ARCH(arm)
ENTRY(_start)

/* link.rs supplies the literal required by LLD and the absolute scan value. */
__stack_fill = @STACK_FILL@;

SECTIONS
{
    /* Zero-based offsets. The actual load address comes from the PC. */
    . = 0;
    .text : {
        KEEP(*(.text.entry))
        *(.text .text.*)
    }
    .rodata : { *(.rodata .rodata.*) }
    .data.rel.ro : { *(.data.rel.ro .data.rel.ro.*) }
    ASSERT(SIZEOF(.data.rel.ro) == 0, "Absolute data pointers require runtime relocation")
    .data : { *(.data .data.*) }
    .bss : { *(.bss .bss.*) *(COMMON) }
    ASSERT(SIZEOF(.bss) == 0, "Add BSS initialization before using static storage")

    /* Include the stack in the file so it cannot spill past the payload. */
    .stack ALIGN(8) : {
        __stack_bottom = .;
        FILL(@STACK_FILL@)
        . += __stack_bytes - 4;
        LONG(__stack_fill)
    }
    __kernel_offset = .;
    .kernel : { KEEP(*(.kernel)) }
    __image_size = .;
    ASSERT(_start == 0, "Entry must be the first byte")
    ASSERT((__kernel_offset & 7) == 0, "Stack must be 8-byte aligned")

    /DISCARD/ : { *(.ARM.exidx* .ARM.extab* .comment .note*) }
}
