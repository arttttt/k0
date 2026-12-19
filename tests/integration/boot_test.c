#include <assert.h>

#include "boot/boot.h"

int main(void)
{
    struct boot_input input = { .loader = { 0x1000, 0x2000 }, .dtb = 0xff8 };
    assert(boot_check_input(&input) == BOOT_INPUT_OK);

    input.dtb = 0x2000;
    assert(boot_check_input(&input) == BOOT_INPUT_OK);
    input.dtb = 0x1000;
    assert(boot_check_input(&input) == BOOT_DTB_OVERLAP);
    input.dtb = 0;
    assert(boot_check_input(&input) == BOOT_INVALID_DTB_ADDRESS);
    input.dtb = 0x2001;
    assert(boot_check_input(&input) == BOOT_INVALID_DTB_ADDRESS);
    input.dtb = UINT32_MAX - 7;
    assert(boot_check_input(&input) == BOOT_INVALID_DTB_ADDRESS);

    input.loader.end = input.loader.start;
    assert(boot_check_input(&input) == BOOT_INVALID_LOADER);
}
