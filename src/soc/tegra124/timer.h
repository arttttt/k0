#ifndef K0_TEGRA124_TIMER_H
#define K0_TEGRA124_TIMER_H

#include <stdbool.h>
#include "io.h"

/* Also bound the number of reads in case the counter stops advancing. */
static inline bool tegra_delay_us(uint32_t us)
{
    uint32_t start = read32(TIMERUS);
    for (unsigned n = 0; n < 1000000; ++n)
        if (read32(TIMERUS) - start >= us)
            return true;
    return false;
}

#endif
