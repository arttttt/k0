#ifndef K0_MMC_HOST_H
#define K0_MMC_HOST_H

#include <stdbool.h>
#include <stdint.h>

enum mmc_response { NONE = 0, R1 = 0x1a, R1B = 0x1b, R2 = 9, R3 = 2 };

struct mmc_host {
    uintptr_t base;
    uint32_t last_cmd;
    uint32_t status;
    uint32_t response;
    uint32_t sectors;
};

bool mmc_command(struct mmc_host *host, unsigned index, uint32_t arg,
                 enum mmc_response type, uint8_t *block);
bool mmc_delay(uint32_t us);
bool emmc_read_sector(struct mmc_host *host, uint32_t lba, uint8_t block[512]);
bool tegra_read_header(struct mmc_host *host, uint8_t block[512]);

#endif
