#ifndef K0_TEGRA124_IO_H
#define K0_TEGRA124_IO_H

#include <stdint.h>

#define CAR 0x60006000u
#define TIMERUS 0x60005010u
#define PMC 0x7000e400u
#define SDMMC4 0x700b0600u
#define DC_A 0x54200000u
#define BIT(n) (1u << (n))

static inline uint32_t read32(uintptr_t addr)
{
    return *(volatile uint32_t *)addr;
}

#define DEFINE_WRITE(bits) \
    static inline void write##bits(uintptr_t addr, uint##bits##_t v) \
    { \
        *(volatile uint##bits##_t *)addr = v; \
        __asm__ volatile ("dsb sy" ::: "memory"); \
    }

DEFINE_WRITE(8)
DEFINE_WRITE(16)
DEFINE_WRITE(32)
#undef DEFINE_WRITE

#endif
