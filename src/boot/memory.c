#include "memory.h"

bool memory_range_valid(struct memory_range range)
{
    return range.start < range.end;
}

bool memory_overlaps(struct memory_range a, struct memory_range b)
{
    return a.start < b.end && b.start < a.end;
}
