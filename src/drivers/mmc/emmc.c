#include "host.h"

static bool ready(struct mmc_host *h)
{
    for (unsigned i = 0; i < 100; ++i) {
        if (!mmc_command(h, 1, 0x40ff8080, R3, 0))
            return false;
        if (h->response & (1u << 31))
            return (h->response >> 29 & 3) == 2; /* sector addressing */
        if (!mmc_delay(10000))
            return false;
    }
    return false;
}

bool emmc_read_sector(struct mmc_host *h, uint32_t lba, uint8_t block[512])
{
    const uint32_t rca = 1u << 16;
    uint8_t ext[512];
    if (!mmc_command(h, 0, 0, NONE, 0) || !mmc_delay(2000) || !ready(h) ||
        !mmc_command(h, 2, 0, R2, 0) || !mmc_command(h, 3, rca, R1, 0) ||
        !mmc_command(h, 9, rca, R2, 0) || !mmc_command(h, 7, rca, R1B, 0) ||
        !mmc_command(h, 13, rca, R1, 0) || (h->response & 0x1f00) != 0x900 ||
        !mmc_command(h, 8, 0, R1, ext))
        return false;

    /* Only the 512-byte, sector-addressed user area. Never switch partitions. */
    if (ext[192] < 2 || (ext[179] & 7) || ext[61])
        return false;
    h->sectors = ext[212] | ext[213] << 8 | ext[214] << 16 | (uint32_t)ext[215] << 24;
    return lba < h->sectors && mmc_command(h, 17, lba, R1, block);
}
