#ifndef K0_BOOT_H
#define K0_BOOT_H

#include "memory.h"

struct boot_input {
    struct memory_range loader;
    uint32_t dtb;
};

enum boot_status {
    BOOT_INPUT_OK,
    BOOT_INVALID_LOADER,
    BOOT_INVALID_DTB_ADDRESS,
    BOOT_DTB_OVERLAP,
    BOOT_INVALID_KERNEL,
    BOOT_INVALID_DTB,
};

enum boot_status boot_check_input(const struct boot_input *input);

#endif
