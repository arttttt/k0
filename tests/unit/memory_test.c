#include <assert.h>

#include "boot/memory.h"

int main(void)
{
    struct memory_range a = { 16, 32 };
    struct memory_range adjacent = { 32, 48 };
    struct memory_range crossing = { 31, 48 };
    struct memory_range inside = { 18, 19 };

    assert(memory_range_valid(inside));
    assert(!memory_range_valid((struct memory_range){ 32, 32 }));
    assert(!memory_range_valid((struct memory_range){ 32, 16 }));
    assert(!memory_overlaps(a, adjacent));
    assert(!memory_overlaps(adjacent, a));
    assert(memory_overlaps(a, crossing));
    assert(memory_overlaps(crossing, a));
    assert(memory_overlaps(a, inside));
    assert(memory_overlaps(a, a));
}
