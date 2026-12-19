#ifndef K0_BOOT_MEMORY_H
#define K0_BOOT_MEMORY_H

#include <stdbool.h>
#include <stdint.h>

/* Physical addresses. The upper bound is exclusive. */
struct memory_range {
    uint32_t start;
    uint32_t end;
};

bool memory_range_valid(struct memory_range range);
bool memory_overlaps(struct memory_range a, struct memory_range b);

#endif
