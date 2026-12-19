#include <assert.h>
#include <string.h>
#include "linux/image.h"

static void test_zimage(void)
{
    uint8_t z[64] = { [36] = 0x18, 0x28, 0x6f, 0x01, [44] = 64 };
    assert(zimage_valid(z, sizeof(z)));
    assert(!zimage_valid(z, 47));
    assert(!zimage_valid(z, 63));
    z[40] = 65;
    assert(!zimage_valid(z, sizeof(z)));
    z[40] = 0;
    z[36] = 0;
    assert(!zimage_valid(z, sizeof(z)));
}

static void test_marker(void)
{
    /* Header, empty reservation list, root, chosen and one string property. */
    uint8_t tree[121] = {
        0xd0, 0x0d, 0xfe, 0xed, [7] = 121, [11] = 56, [15] = 112,
        [19] = 40, [23] = 17, [27] = 16, [35] = 9, [39] = 56,
        [59] = 1, [67] = 1, [79] = 3, [83] = 11,
        [103] = 2, [107] = 2, [111] = 9
    };
    memcpy(tree + 68, "chosen", 7);
    memcpy(tree + 88, "0-0123abcd", 11);
    memcpy(tree + 112, "k0,probe", 9);
    uint8_t copy[sizeof(tree)];
    for (unsigned i = 0; i < sizeof(tree); i++)
        assert(!fdt_mark_handoff(tree, i, NULL));

    const unsigned offsets[] = { 0, 11, 15, 23, 39, 68, 83, 87, 88, 97, 98, 111, 112 };
    for (unsigned i = 0; i < sizeof(offsets) / sizeof(*offsets); i++) {
        memcpy(copy, tree, sizeof(tree));
        copy[offsets[i]] = 0xff;
        assert(!fdt_mark_handoff(copy, sizeof(copy), NULL));
        assert(copy[88] != '1');
    }
    memcpy(copy, tree, sizeof(tree));
    assert(fdt_mark_handoff(tree, sizeof(tree), NULL));
    copy[88] = '1';
    assert(!memcmp(tree, copy, sizeof(tree)));
    assert(!fdt_mark_handoff(tree, sizeof(tree), NULL));
}

int main(void)
{
    test_zimage();
    test_marker();
}
