#include "image.h"

static uint32_t le32(const uint8_t *p)
{
    return p[0] | p[1] << 8 | p[2] << 16 | (uint32_t)p[3] << 24;
}

bool zimage_valid(const void *image, uint32_t length)
{
    const uint8_t *p = image;
    if (length < 48 || le32(p + 36) != 0x016f2818)
        return false;

    uint32_t start = le32(p + 40);
    uint32_t end = le32(p + 44);
    return end > start && end - start == length;
}
