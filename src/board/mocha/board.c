#include "boot/boot.h"
#include "linux/image.h"
#include "probe.h"

/* This port only accepts a RAM payload in the first 128 MiB of DRAM. */
enum boot_status board_main(uint32_t kernel, uint32_t machine_id, uint32_t dtb,
                            const struct memory_range *image)
{
    (void)machine_id;
    const struct boot_input input = { .loader = *image, .dtb = dtb };
    enum boot_status status = boot_check_input(&input);
    if (status != BOOT_INPUT_OK)
        return status;

    if (image->start < 0x80000000u || image->end > 0x88000000u ||
        kernel <= image->start || kernel >= image->end ||
        !zimage_valid((const void *)(uintptr_t)kernel, image->end - kernel))
        return BOOT_INVALID_KERNEL;

    /* Exclude the high firmware carveouts and the entire payload. */
    if (dtb < 0x80000000u || dtb >= 0xfd000000u)
        return BOOT_INVALID_DTB_ADDRESS;
    uint32_t limit = dtb < image->start ? image->start : 0xfd000000u;
    struct probe_fields fields;
    if (!fdt_mark_handoff((void *)(uintptr_t)dtb, limit - dtb, &fields))
        return BOOT_INVALID_DTB;

    if (fields.trace)
        board_probe(&fields);
    return BOOT_INPUT_OK;
}
