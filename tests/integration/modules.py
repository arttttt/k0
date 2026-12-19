"""Rebuild one port with different modules and check hardware isolation."""

from pathlib import Path
import struct
import subprocess
import sys

from unicorn import Uc, UC_ARCH_ARM, UC_MODE_ARM
from unicorn.arm_const import UC_ARM_REG_PC, UC_ARM_REG_R2

from arm_handoff import sections


def check(directory, zimage, modules):
    subprocess.run(["make", "-s", f"MODULES={modules}", f"ZIMAGE={zimage}"], check=True)
    kernel, tree = sections(directory / "control.img")
    assert b"k0,display\0" in tree and b"k0,partition\0" in tree
    payload = Path("out/mocha/k0.bin").read_bytes()
    prefix = len(payload) - len(kernel)
    assert prefix > 0 and payload.endswith(kernel)
    # A cached build must export the map for this module set too.
    lines = Path("out/mocha/k0.map").read_text().splitlines()
    offsets = [int(s.split()[0], 16) for s in lines if "__kernel_offset = ." in s]
    assert offsets == [prefix], (modules, offsets, prefix)

    cpu = Uc(UC_ARCH_ARM, UC_MODE_ARM)
    base, dt = 0x80a00000, 0x82000000
    for addr, data in ((base, payload), (dt, tree)):
        cpu.mem_map(addr, (len(data) + 4095) & ~4095)
        cpu.mem_write(addr, data)
    cpu.reg_write(UC_ARM_REG_R2, dt)

    # Advertise only the omitted peripherals as live, but leave their MMIO
    # unmapped. Even an accidental register read would fault. A RAM-only
    # build must also avoid the timer, clocks and power controller.
    if modules:
        cpu.mem_map(0x60005000, 8192)
        cpu.mem_map(0x7000e000, 4096)
        gates = 0 if "storage" in modules else 1 << 15
        if "display" not in modules:
            gates |= 0x18000000
        cpu.mem_write(0x60006010, struct.pack("<I", gates))
        cpu.mem_write(0x7000e438, struct.pack("<I", 1 << 18))
    entry = base + prefix
    cpu.emu_start(base, entry, count=2000000)
    assert cpu.reg_read(UC_ARM_REG_PC) == entry
    before = b"0-" + directory.name.encode() + b"\0"
    assert tree.count(before) == 1
    result = cpu.mem_read(dt, len(tree))
    assert b"1" + before[1:] in result
    if not modules:
        assert result == tree.replace(before, b"1" + before[1:])
    print(f"{modules or 'RAM only'}: {prefix} bytes, map and isolation verified")


if __name__ == "__main__":
    # Revisit cached outputs and leave the default build in out/mocha.
    for features in ("", "storage", "display", "storage display", "", "storage display"):
        check(Path(sys.argv[1]), Path(sys.argv[2]), features)
