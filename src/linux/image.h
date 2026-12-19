#ifndef K0_LINUX_IMAGE_H
#define K0_LINUX_IMAGE_H

#include <stdbool.h>
#include <stdint.h>

bool zimage_valid(const void *image, uint32_t length);
bool fdt_mark_handoff(void *blob, uint32_t available);

#endif
