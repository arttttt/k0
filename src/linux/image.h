#ifndef K0_LINUX_IMAGE_H
#define K0_LINUX_IMAGE_H

#include <stdbool.h>
#include <stdint.h>

bool zimage_valid(const void *image, uint32_t length);
struct probe_fields {
    char *trace;
    uint8_t *sector;
    bool display;
};

enum { TRACE_WORDS = 40, TRACE_BYTES = 9 * TRACE_WORDS + 1 };
bool fdt_mark_handoff(void *blob, uint32_t available, struct probe_fields *out);

#endif
