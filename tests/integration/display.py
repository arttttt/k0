"""Check the register sequence for a live head and an ineligible mode."""

import struct
import sys
from pathlib import Path

from unicorn import Uc, UC_ARCH_ARM, UC_HOOK_MEM_READ, UC_HOOK_MEM_WRITE, UC_MODE_ARM
from unicorn.arm_const import UC_ARM_REG_R2, UC_ARM_REG_PC

from arm_handoff import check_alignment, sections


def check(directory, live):
    kernel, tree = sections(directory / "control.img")
    payload, _ = sections(directory / "k0.img")
    cpu = Uc(UC_ARCH_ARM, UC_MODE_ARM)
    cpu.hook_add(UC_HOOK_MEM_READ | UC_HOOK_MEM_WRITE, check_alignment)
    base, dt = 0x80a00000, 0x82000000
    dc, timer = 0x54200000, 0x60005010
    for addr, size in ((base, len(payload)), (dt, len(tree)), (dc, 0x3000),
                       (0x60005000, 8192), (0x7000e000, 4096)):
        cpu.mem_map(addr, (size + 4095) & ~4095)
    cpu.mem_write(base, payload)
    cpu.mem_write(dt, tree)
    cpu.reg_write(UC_ARM_REG_R2, dt)

    def put(addr, value):
        cpu.mem_write(addr, struct.pack("<I", value))

    put(0x60006010, 0x18000000)
    put(0x60006014, 1 << 16)
    put(0x60006018, 1 << 18)
    put(0x7000e438, 1 << 18)
    put(0x60006180, 4 << 29)  # HOST1X from PLLP_OUT0
    put(0x600060a0, 0x48000000)  # PLLP enabled and locked
    put(0x600060ac, 1 << 18)  # PLLP lock detection
    put(0x60006138, 2 << 29)  # DISP1 from PLLD_OUT0
    put(0x600060d0, 0x4802840c)  # PLLD_BASE
    put(0x600060dc, 0x40400910)  # PLLD_MISC
    put(dc + 4 * 0x032, 0x20 if live else 0)
    put(dc + 4 * 0x402, 1 << 29)
    put(dc + 4 * 0x409, 0x08000600)
    put(dc + 4 * 0x042, 0x40)
    windows = {0x10: 0x40000001, 0x20: 2, 0x40: 3}
    before = windows.copy()
    selected, now = 0x40, 0
    colors = []

    def io(cpu, access, addr, size, value, data):
        nonlocal selected, now
        from unicorn import UC_MEM_READ
        if access == UC_MEM_READ:
            if addr == timer:
                now += 10000
                put(addr, now)
            if addr == dc + 4 * 0x041:
                put(addr, 0)
            if addr == dc + 4 * 0x700:
                put(addr, windows[selected])
        elif addr == dc + 4 * 0x042:
            selected = value
        elif addr == dc + 4 * 0x700:
            windows[selected] = value
        elif addr == dc + 4 * 0x4e4:
            colors.append(value)
        else:
            assert addr in (dc + 4 * 0x040, dc + 4 * 0x041)

    for start, end in ((dc, dc + 0x3000), (timer, timer + 3)):
        cpu.hook_add(UC_HOOK_MEM_READ | UC_HOOK_MEM_WRITE, io, begin=start, end=end)
    entry = base + len(payload) - len(kernel)
    cpu.emu_start(base, entry, count=2000000)
    assert cpu.reg_read(UC_ARM_REG_PC) == entry
    assert (windows, selected) == (before, 0x40)
    assert colors == ([0xffd0c020, 0xffb020e0, 0] if live else [])
    if live:
        assert b"00000001 ffd0c020 ffb020e0 00000001 00000003" in cpu.mem_read(dt, len(tree))


if __name__ == "__main__":
    for active in (False, True):
        check(Path(sys.argv[1]), active)
    print("Display handoff verified for active and stopped heads")
