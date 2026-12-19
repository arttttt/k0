#ifndef K0_TEGRA_DISPLAY_H
#define K0_TEGRA_DISPLAY_H

#include <stdint.h>

struct display_result {
    uint32_t windows;
    uint32_t first;
    uint32_t second;
    uint32_t restored;
    uint32_t stage;
};

void tegra_show_colors(struct display_result *result);

#endif
