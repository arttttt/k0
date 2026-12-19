OUTPUT_ARCH(arm)
ENTRY(_start)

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
        FILL(0xa5a5a5a5)
        . += __stack_bytes - 4;
        LONG(0xa5a5a5a5)
    }
    __kernel_offset = .;
    .kernel : { KEEP(*(.kernel)) }
    __image_size = .;
    ASSERT(_start == 0, "Entry must be the first byte")
    ASSERT((__kernel_offset & 7) == 0, "Stack must be 8-byte aligned")

    /DISCARD/ : { *(.ARM.exidx* .ARM.extab* .comment .note*) }
}
