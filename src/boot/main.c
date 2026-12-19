#include "boot.h"

/* Only check the span of the FDT magic and totalsize fields here.
 * The board must establish readable RAM before any actual access.
 */
enum boot_status boot_check_input(const struct boot_input *input)
{
    const uint32_t prefix = 2 * sizeof(uint32_t);
    const uint32_t addr = input->dtb;

    if (!memory_range_valid(input->loader))
        return BOOT_INVALID_LOADER;

    if (!addr || (addr & 7u) || addr > UINT32_MAX - prefix)
        return BOOT_INVALID_DTB_ADDRESS;

    struct memory_range header = { addr, addr + prefix };
    if (memory_overlaps(input->loader, header))
        return BOOT_DTB_OVERLAP;

    return BOOT_INPUT_OK;
}
