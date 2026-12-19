#include "probe.h"
#include "soc/tegra124/io.h"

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
    uint32_t dc = BIT(27) | BIT(28);
    if ((live & dc) == dc && (powered & BIT(18))) {
        record(t, 12, read32(DC_A + 4 * 0x032));
        record(t, 13, read32(DC_A + 4 * 0x036));
        record(t, 14, read32(DC_A + 4 * 0x040));
        record(t, 15, read32(DC_A + 4 * 0x041));
        record(t, 16, read32(DC_A + 4 * 0x042));
        record(t, 17, read32(DC_A + 4 * 0x402));
        record(t, 18, read32(DC_A + 4 * 0x409));
        record(t, 19, read32(DC_A + 4 * 0x4e4));
    }
    record(t, 20, read32(TIMERUS));
}
