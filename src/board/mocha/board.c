#include "boot/boot.h"

/* Firmware is expected to pass the device tree address in r2. */
enum boot_status board_main(uint32_t r0, uint32_t machine_id, uint32_t r2,
                            const struct memory_range *loader)
{
    (void)r0;
    (void)machine_id;

    const struct boot_input input = {
        .loader = *loader,
        .dtb = r2,
    };

    return boot_check_input(&input);
}
