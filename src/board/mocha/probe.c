#include "probe.h"
#include "drivers/mmc/host.h"
#include "drivers/display/tegra.h"
#include "soc/tegra124/timer.h"

/* Stable 8-digit slots let the initramfs report pre-Linux state over USB. */
static void record(char *trace, unsigned slot, uint32_t value)
{
    char *p = trace + slot * 9;
    for (unsigned i = 0; i < 8; i++) {
        unsigned digit = value >> 28;
        p[i] = digit < 10 ? '0' + digit : 'a' + digit - 10;
        value <<= 4;
    }
    p[8] = ' ';
}

void board_probe(struct probe_fields *fields)
{
    char *t = fields->trace;
    uint32_t gates = read32(CAR + 0x10);
    uint32_t reset = read32(CAR + 0x04);
    uint32_t powered = read32(PMC + 0x38);

    record(t, 0, gates);
    record(t, 1, reset);
    record(t, 2, read32(CAR + 0x14));
    record(t, 3, read32(CAR + 0x18));
    record(t, 4, powered);
    record(t, 5, read32(CAR + 0x164));
    record(t, 6, read32(TIMERUS));

    /* Never access a peripheral with its clock gated or reset asserted. */
    uint32_t live = gates & ~reset;
    if (live & BIT(15)) {
        record(t, 7, read32(SDMMC4 + 0x24));
        record(t, 8, read32(SDMMC4 + 0x28));
        record(t, 9, read32(SDMMC4 + 0x2c));
        record(t, 10, read32(SDMMC4 + 0x30));
        record(t, 11, read32(SDMMC4 + 0x100));
    }
    bool dc = (live & BIT(27)) && !(reset & BIT(28)) && (powered & BIT(18));
    bool enable_host = dc && !(gates & BIT(28));
    if (enable_host) {
        write32(CAR + 0x320, BIT(28));
        dc = (read32(CAR + 0x10) & BIT(28)) && tegra_delay_us(10);
    }
    if (dc) {
        record(t, 12, read32(DC_A + 4 * 0x032));
        record(t, 13, read32(DC_A + 4 * 0x036));
        record(t, 14, read32(DC_A + 4 * 0x040));
        record(t, 15, read32(DC_A + 4 * 0x041));
        record(t, 16, read32(DC_A + 4 * 0x042));
        record(t, 17, read32(DC_A + 4 * 0x402));
        record(t, 18, read32(DC_A + 4 * 0x409));
        record(t, 19, read32(DC_A + 4 * 0x4e4));
        if (fields->display && (read32(CAR + 0x14) & BIT(16)) &&
            (read32(CAR + 0x18) & BIT(18))) {
            struct display_result r = { 0 };
            tegra_show_colors(&r);
            record(t, 30, r.windows);
            record(t, 31, r.first);
            record(t, 32, r.second);
            record(t, 33, r.restored);
            record(t, 34, r.stage);
        }
    }
    if (enable_host)
        write32(CAR + 0x324, BIT(28));
    record(t, 20, read32(TIMERUS));
    if (fields->sector && (live & BIT(15)) && read32(CAR + 0x164) == 14) {
        record(t, 29, read32(SDMMC4 + 0x3c));
        struct mmc_host host = { .base = SDMMC4 };
        bool ok = tegra_read_header(&host, fields->sector);
        record(t, 21, ok);
        record(t, 22, host.last_cmd);
        record(t, 23, host.status);
        record(t, 24, host.response);
        record(t, 25, host.sectors);
        record(t, 26, read32(SDMMC4 + 0x24));
        record(t, 27, read32(SDMMC4 + 0x2c));
        record(t, 28, read32(TIMERUS));
    }
}
