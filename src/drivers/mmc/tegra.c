#include "host.h"
#include "soc/tegra124/io.h"

enum {
    BLOCK = 0x04, ARG = 0x08, COMMAND = 0x0c, RESPONSE = 0x10,
    FIFO = 0x20, PRESENT = 0x24, CONTROL = 0x28, CLOCK = 0x2c,
    IRQ = 0x30, ENABLE = 0x34, SIGNAL = 0x38
};

static bool wait_mask(uintptr_t addr, uint32_t mask, uint32_t wanted)
{
    uint32_t start = read32(TIMERUS);
    for (unsigned n = 0; n < 2000000; ++n) {
        uint32_t v = read32(addr);
        if ((v & mask) == wanted)
            return true;
        if (read32(TIMERUS) - start >= 100000)
            break;
    }
    return false;
}

bool mmc_delay(uint32_t us)
{
    uint32_t start = read32(TIMERUS);
    for (unsigned n = 0; n < 1000000; ++n)
        if (read32(TIMERUS) - start >= us)
            return true;
    return false;
}

static bool event(struct mmc_host *h, uint32_t bit)
{
    uintptr_t addr = h->base + IRQ;
    bool ok = wait_mask(addr, bit | 0xffff8000u, bit);
    h->status = read32(addr);
    if (!ok || (h->status & 0xffff8000u))
        return false;
    write32(addr, bit);
    return true;
}

bool mmc_command(struct mmc_host *h, unsigned index, uint32_t arg,
                 enum mmc_response type, uint8_t *block)
{
    uintptr_t base = h->base;
    h->last_cmd = index;
    if (!wait_mask(base + PRESENT, 3, 0))
        return false;
    write32(base + IRQ, 0xffffffffu);
    uint32_t cmd = (index << 24) | ((uint32_t)type << 16);
    if (block) {
        write32(base + BLOCK, (1u << 16) | 512);
        cmd |= BIT(21) | BIT(4); /* data present, PIO read */
    }
    write32(base + ARG, arg);
    write32(base + COMMAND, cmd); /* Tegra needs a single combined write. */
    if (!event(h, BIT(0)))
        return false;
    h->response = read32(base + RESPONSE);
    if ((type == R1 || type == R1B) && (h->response & 0xfff9a080u))
        return false;
    if (!block)
        return type != R1B || wait_mask(base + PRESENT, BIT(1), 0);

    if (!event(h, BIT(5)) || !wait_mask(base + PRESENT, BIT(11), BIT(11)))
        return false;
    for (unsigned i = 0; i < 512; i += 4) {
        uint32_t v = read32(base + FIFO);
        block[i] = v;
        block[i + 1] = v >> 8;
        block[i + 2] = v >> 16;
        block[i + 3] = v >> 24;
    }
    return event(h, BIT(1)) && wait_mask(base + PRESENT, 3, 0);
}

/* Limited to the idle, powered SDMMC4 configuration observed at entry.
 * Preserve the physical rails, pinmux, PLLs and vendor calibration.
 */
bool tegra_read_header(struct mmc_host *h, uint8_t block[512])
{
    uintptr_t b = h->base;
    uint32_t ctrl = read32(b + CONTROL);
    uint32_t clk = read32(b + CLOCK);
    if ((read32(b + PRESENT) & 3) || !(ctrl & BIT(8)) || (clk & 7) != 3 ||
        (clk >> 24) || read32(b + IRQ) || !mmc_delay(10))
        return false;

    uint16_t timing = read32(b + 0x3c) >> 16;
    write32(b + SIGNAL, 0);
    write32(b + ENABLE, 0x03ff0023);
    write32(b + CONTROL, ctrl & ~0x3eu); /* legacy, 1-bit */
    /* 51 MHz from PLLP, host divider 128 gives 398437.5 Hz. */
    write16(b + CLOCK, 0);
    /* A card reset also leaves any DDR/high-speed mode. Match it on the host. */
    write16(b + 0x3e, timing & ~0x80c7u);
    write16(b + CLOCK, 0x4001);
    bool ok = wait_mask(b + CLOCK, 2, 2);
    if (ok) {
        write16(b + CLOCK, 0x4005);
        ok = mmc_delay(1000) && emmc_read_sector(h, 1, block);
    }

    /* No command uses DMA or enables interrupt signalling. */
    if (!ok) {
        write8(b + CLOCK + 3, 6);
        wait_mask(b + CLOCK, 6u << 24, 0);
    }
    write16(b + CLOCK, 0);
    write32(b + IRQ, 0xffffffffu);
    write32(b + ENABLE, 0);
    write32(b + CONTROL, ctrl);
    write16(b + 0x3e, timing);
    write16(b + CLOCK, clk & 0xffc1);
    return ok;
}
