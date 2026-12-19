#include <stddef.h>

/* ARM EABI helper emitted for zero-initialized, 8-byte aligned locals. */
void __aeabi_memclr8(void *buffer, size_t length)
{
    volatile unsigned char *p = buffer;
    while (length--)
        *p++ = 0;
}
