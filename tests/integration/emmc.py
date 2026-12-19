"""Run the ARM image against a single-block SDMMC4 register model."""

import struct
import sys
from pathlib import Path

from unicorn import (Uc, UC_ARCH_ARM, UC_HOOK_MEM_READ, UC_HOOK_MEM_WRITE,
                     UC_MEM_READ, UC_MODE_ARM)
from unicorn.arm_const import UC_ARM_REG_PC, UC_ARM_REG_R2

from arm_handoff import check_alignment, sections


def check(directory, fault):
    kernel, tree = sections(directory / "control.img")
    payload, _ = sections(directory / "k0.img")
    base, dt = 0x80a00000, 0x82000000
    entry = base + len(payload) - len(kernel)
    mmc, timer = 0x700b0600, 0x60005010
    cpu = Uc(UC_ARCH_ARM, UC_MODE_ARM)
    cpu.hook_add(UC_HOOK_MEM_READ | UC_HOOK_MEM_WRITE, check_alignment)
    for addr, size in ((base, len(payload)), (dt, len(tree)), (0x60005000, 8192),
                       (0x7000e000, 4096), (0x700b0000, 4096)):
        cpu.mem_map(addr, (size + 4095) & ~4095)
    cpu.mem_write(base, payload)
    cpu.mem_write(dt, tree)
    cpu.reg_write(UC_ARM_REG_R2, dt)

    def put(addr, value):
        cpu.mem_write(addr, struct.pack("<I", value))

    def reg(offset):
        return struct.unpack("<I", cpu.mem_read(mmc + offset, 4))[0]

    put(0x60006010, 1 << 15)
    put(0x60006164, 14)
    put(mmc + 0x24, 0x01fb00f0)
    put(mmc + 0x28, 0xf20)
    put(mmc + 0x2c, 0xe0103)
    put(mmc + 0x3c, 4 << 16)
    ext = bytearray(512)
    ext[192] = 7
    struct.pack_into("<I", ext, 212, 0x0747c000)
    sector = bytes(range(256)) * 2
    commands = []
    fifo = b""
    irq = now = depth = 0
    resets = []

    def stack(cpu, access, addr, size, value, data):
        nonlocal depth
        assert entry - 4096 <= addr and addr + size <= entry
        depth = max(depth, entry - addr)

    def io(cpu, access, addr, size, value, data):
        nonlocal now, irq, fifo
        offset = addr - mmc
        if access == UC_MEM_READ:
            if addr == timer:
                now += 1000
                put(addr, now)
            elif offset == 0x2c:
                clock = reg(offset) & 0x00ffffff
                put(addr, clock | ((clock & 1) << 1))
            elif offset == 0x30:
                put(addr, irq)
            elif offset == 0x24:
                put(addr, 0x01fb00f0 | (0x800 if fifo else 0))
            elif offset == 0x20:
                assert size == 4 and fifo
                cpu.mem_write(addr, bytes(fifo[:4]))
                fifo = fifo[4:]
                if not fifo:
                    irq |= 2
            return
        if offset == 0x30:
            irq &= ~value
        elif offset == 0x2f:
            resets.append(value)
        elif offset == 0x0c:
            cmd = value >> 24
            commands.append(cmd)
            assert reg(0x3c) >> 16 == 0
            assert reg(0x2c) & 5 == 5
            assert not fifo and not irq
            put(mmc + 0x10, 0xc0ff8080 if cmd == 1 else 0x900)
            irq = 1
            if cmd in (8, 17):
                assert value & 0xffff == 0x10  # PIO read, no DMA
                assert reg(0x04) == 0x10200
                assert reg(0x08) == (1 if cmd == 17 else 0)
                if fault:
                    irq = 0x00608021
                else:
                    fifo = ext if cmd == 8 else sector
                    irq |= 32
        else:
            assert offset in (4, 8, 0x28, 0x2c, 0x34, 0x38, 0x3e)

    cpu.hook_add(UC_HOOK_MEM_WRITE, stack, begin=base, end=base + len(payload) - 1)
    for start, end in ((mmc, mmc + 511), (timer, timer + 3)):
        cpu.hook_add(UC_HOOK_MEM_READ | UC_HOOK_MEM_WRITE, io, begin=start, end=end)
    cpu.emu_start(base, entry, count=2000000)
    assert cpu.reg_read(UC_ARM_REG_PC) == entry
    assert commands == [0, 1, 2, 3, 9, 7, 13, 8] + ([] if fault else [17])
    assert not fifo and not irq
    assert resets == ([6] if fault else [])
    assert reg(0x28) == 0xf20 and reg(0x3c) == 4 << 16
    assert reg(0x2c) & 0xffff == 0x103
    assert reg(0x34) == reg(0x38) == 0
    result = cpu.mem_read(dt, len(tree))
    if fault:
        assert sector not in result and b"00000000 00000008 00608021" in result
    else:
        assert sector in result
        assert b"00000001 00000011 00000002 00000900 0747c000" in result
    return depth


if __name__ == "__main__":
    depth = max(check(Path(sys.argv[1]), fault) for fault in (False, True))
    print(f"eMMC read and error cleanup verified, deepest stack write {depth} bytes")
