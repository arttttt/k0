#include <assert.h>
#include <string.h>
#include "drivers/mmc/host.h"

static unsigned step, fault;
static const unsigned sequence[] = { 0, 1, 1, 2, 3, 9, 7, 13, 8, 17 };

bool mmc_delay(uint32_t us)
{
    assert(us == 2000 || us == 10000);
    return true;
}

bool mmc_command(struct mmc_host *h, unsigned cmd, uint32_t arg,
                 enum mmc_response type, uint8_t *block)
{
    assert(step < sizeof(sequence) / sizeof(*sequence));
    assert(cmd == sequence[step++]);
    assert((block != NULL) == (cmd == 8 || cmd == 17));
    if (cmd == 1) {
        assert(type == R3);
        h->response = step == 2 ? 0 : (fault == 1 ? 0x80000000u : 0xc0000000u);
    } else if (cmd == 13) {
        h->response = fault == 2 ? 0x800 : 0x900;
    } else if (cmd == 8) {
        memset(block, 0, 512);
        block[192] = 7;
        block[179] = fault == 3;
        block[61] = fault == 4;
        block[212] = fault == 5 ? 1 : 2;
    } else if (cmd == 17) {
        assert(arg == 1 && type == R1);
        block[0] = 42;
    }
    return true;
}

int main(void)
{
    for (fault = 0; fault <= 5; fault++) {
        struct mmc_host host = { 0 };
        uint8_t data[512] = { 0 };
        step = 0;
        assert(emmc_read_sector(&host, 1, data) == (fault == 0));
        assert(data[0] == (fault == 0 ? 42 : 0));
    }
}
