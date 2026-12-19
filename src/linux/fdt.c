#include "image.h"

/* In-place probe for a trusted firmware tree. No resizing or allocation. */
enum { BEGIN_NODE = 1, END_NODE = 2, PROP = 3, NOP = 4, END = 9 };

static uint32_t be32(const uint8_t *p)
{
    return (uint32_t)p[0] << 24 | p[1] << 16 | p[2] << 8 | p[3];
}

static bool named(const uint8_t *p, uint32_t space, const char *name)
{
    while (space--) {
        if (*p != *name)
            return false;
        if (!*name)
            return true;
        p++;
        name++;
    }
    return false;
}

static bool valid_probe(const uint8_t *p, uint32_t len)
{
    /* "0-" followed by eight lower-case hexadecimal digits and NUL. */
    if (len != 11 || p[0] != '0' || p[1] != '-' || p[10] != 0)
        return false;
    for (unsigned i = 2; i < 10; ++i)
        if (!((p[i] >= '0' && p[i] <= '9') || (p[i] >= 'a' && p[i] <= 'f')))
            return false;
    return true;
}

bool fdt_mark_handoff(void *blob, uint32_t available, struct probe_fields *out)
{
    uint8_t *b = blob;
    if (available < 40 || be32(b) != 0xd00dfeed || be32(b + 20) != 17)
        return false;

    uint32_t total = be32(b + 4), pos = be32(b + 8), strings = be32(b + 12);
    uint32_t strsize = be32(b + 32), size = be32(b + 36);
    if (total > available || total > 2 * 1024 * 1024 ||
        pos < 40 || (pos & 3) || strings > total || strsize > total - strings ||
        pos > strings || size > strings - pos)
        return false;

    const uint32_t end = pos + size;
    unsigned depth = 0;
    bool root = false, chosen = false;
    uint8_t *marker = 0;
    struct probe_fields fields = { 0 };
    while (pos + 4 <= end) {
        uint32_t token = be32(b + pos);
        pos += 4;
        switch (token) {
        case BEGIN_NODE:
            if (!depth) {
                if (root || pos == end || b[pos])
                    return false;
                root = true;
            }
            if (++depth == 2)
                chosen = named(b + pos, end - pos, "chosen");
            while (pos < end && b[pos])
                pos++;
            if (pos == end)
                return false;
            pos = (pos + 4) & ~3u;
            break;
        case END_NODE:
            if (!depth)
                return false;
            depth--;
            break;
        case PROP: {
            if (!depth || end - pos < 8)
                return false;
            uint32_t len = be32(b + pos), key = be32(b + pos + 4);
            pos += 8;
            if (len > end - pos || key >= strsize)
                return false;
            uint8_t *name = b + strings + key;
            if (depth == 2 && chosen && named(name, strsize - key, "k0,probe")) {
                if (marker || !valid_probe(b + pos, len))
                    return false;
                marker = b + pos;
            } else if (depth == 2 && chosen && named(name, strsize - key, "k0,trace")) {
                if (fields.trace || len != TRACE_BYTES || b[pos + len - 1])
                    return false;
                fields.trace = (char *)(b + pos);
            } else if (depth == 2 && chosen && named(name, strsize - key, "k0,sector")) {
                if (fields.sector || len != 512)
                    return false;
                fields.sector = b + pos;
            } else if (depth == 2 && chosen && named(name, strsize - key, "k0,display")) {
                if (fields.display || len != 4 || be32(b + pos) != 1)
                    return false;
                fields.display = true;
            }
            pos += (len + 3) & ~3u;
            break;
        }
        case NOP:
            break;
        case END:
            if (!root || depth || !marker)
                return false;
            *marker = '1';
            if (out) {
                out->trace = fields.trace;
                out->sector = fields.sector;
                out->display = fields.display;
            }
            return true;
        default:
            return false;
        }
    }
    return false;
}
