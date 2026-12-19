#include "tegra.h"
#include "soc/tegra124/timer.h"

/* Tegra124 display registers use word indices. Only touch the active head. */
#define DC(index) (DC_A + 4u * (index))
#define ACCESS DC(0x040)
#define ACTIVATE DC(0x041)
#define HEADER DC(0x042)
#define BACKGROUND DC(0x4e4)
#define OPTIONS DC(0x700)
#define WIN_ENABLE BIT(30)

static uint32_t active(uintptr_t reg)
{
    write32(ACCESS, 1);
    uint32_t value = read32(reg);
    write32(ACCESS, 0);
    return value;
}

static bool commit(uint32_t mask)
{
    write32(ACTIVATE, mask << 8);
    (void)read32(ACTIVATE);
    write32(ACTIVATE, mask);
    uint32_t start = read32(TIMERUS);
    for (unsigned n = 0; n < 1000000; n++) {
        if (!(read32(ACTIVATE) & mask))
            return true;
        if (read32(TIMERUS) - start > 100000)
            break;
    }
    return false;
}

static bool hold_color(void)
{
    for (unsigned i = 0; i < 200; i++)
        if (!tegra_delay_us(10000))
            return false;
    return true;
}

void tegra_show_colors(struct display_result *r)
{
    if (read32(ACCESS) || read32(ACTIVATE) ||
        (active(DC(0x032)) & 0x60) != 0x20 ||
        !(active(DC(0x402)) & BIT(29)) || active(DC(0x409)) != 0x08000600)
        return;

    uint32_t header = read32(HEADER);
    uint32_t old_bg = active(BACKGROUND);
    uint32_t saved[3];
    uint32_t mask = 1;
    if (read32(BACKGROUND) != old_bg)
        return;

    /* Avoid arming pending firmware changes. Keep scanout buffers untouched. */
    for (unsigned i = 0; i < 3; i++) {
        write32(HEADER, BIT(i + 4));
        saved[i] = active(OPTIONS);
        if (saved[i] != read32(OPTIONS)) {
            write32(HEADER, header);
            return;
        }
        if (saved[i] & WIN_ENABLE)
            mask |= BIT(i + 1);
    }
    r->windows = mask >> 1;
    for (unsigned i = 0; i < 3; i++) {
        if (!(saved[i] & WIN_ENABLE))
            continue;
        write32(HEADER, BIT(i + 4));
        write32(OPTIONS, saved[i] & ~WIN_ENABLE);
    }

    /* AABBGGRR. A long hold makes each transition visible before Linux. */
    r->stage = 1;
    write32(BACKGROUND, 0xffd0c020);
    if (commit(mask)) {
        r->first = active(BACKGROUND);
        if (hold_color()) {
            r->stage = 2;
            write32(BACKGROUND, 0xffb020e0);
            if (commit(1)) {
                r->second = active(BACKGROUND);
                if (hold_color())
                    r->stage = 3;
            }
        }
    }

    write32(BACKGROUND, old_bg);
    for (unsigned i = 0; i < 3; i++) {
        if (!(saved[i] & WIN_ENABLE))
            continue;
        write32(HEADER, BIT(i + 4));
        write32(OPTIONS, saved[i]);
    }
    bool ok = commit(mask) && active(BACKGROUND) == old_bg;
    for (unsigned i = 0; i < 3; i++) {
        write32(HEADER, BIT(i + 4));
        if (active(OPTIONS) != saved[i])
            ok = false;
    }
    write32(HEADER, header);
    r->restored = ok;
}
