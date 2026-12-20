"""Model loss of APP and a pending bootloader request before a RAM-only test."""
import argparse
from pathlib import Path
import struct
from unicorn import Uc, UC_ARCH_ARM, UC_MODE_ARM
from unicorn.arm_const import UC_ARM_REG_PC, UC_ARM_REG_R0, UC_ARM_REG_R2

from probe_image import unpack
from ram_pair import overlay, repack

BASE, TREE, PMC = 0x80a00000, 0x83400000, 0x7000e400
BOOTLOADER = 1 << 30


def check(payload, kernel, tree, old, watchdog=None):
    cpu = Uc(UC_ARCH_ARM, UC_MODE_ARM)
    for addr, length in ((BASE, len(payload)), (TREE, len(tree)), (0x60005000, 8192),
                         (0x7000e000, 4096)):
        cpu.mem_map(addr, (length + 4095) & ~4095)
    cpu.mem_write(BASE, payload)
    cpu.mem_write(TREE, tree)
    cpu.mem_write(PMC + 0x50, struct.pack("<I", old))
    cpu.reg_write(UC_ARM_REG_R2, TREE)
    entry = BASE + len(payload) - len(kernel)
    if watchdog:
        from unicorn import UC_HOOK_MEM_READ, UC_HOOK_MEM_WRITE
        ticks = 0
        kicks = []
        def timer(cpu, access, addr, size, value, data):
            nonlocal ticks
            if addr == 0x60005010:
                ticks += 100000
                cpu.mem_write(addr, struct.pack("<I", ticks))
            elif addr == 0x60005104 and kicks:
                cpu.mem_write(addr, struct.pack("<I", (ticks // 250000 % 3) << 4))
        def kick(cpu, access, addr, size, value, data):
            assert value == 1
            kicks.append(ticks)
        cpu.hook_add(UC_HOOK_MEM_READ, timer, begin=0x60005010, end=0x60005104)
        cpu.hook_add(UC_HOOK_MEM_WRITE, kick, begin=0x60005108, end=0x60005108)
    cpu.emu_start(BASE, entry, count=10_000_000)
    if watchdog:
        expected = [0, 1100000] if watchdog == "service" else [0]
        assert kicks == ([] if old & BOOTLOADER else expected), kicks
    assert cpu.reg_read(UC_ARM_REG_PC) != entry
    assert cpu.reg_read(UC_ARM_REG_R0) == 7, cpu.reg_read(UC_ARM_REG_R0)
    assert cpu.mem_read(PMC + 0x50, 4) == struct.pack("<I", old | BOOTLOADER)
    assert cpu.mem_read(PMC, 4) == struct.pack("<I", 0 if old & BOOTLOADER else 16)


def main(args):
    control, payload = args.control.read_bytes(), args.binary.read_bytes()
    kernel, _, tree = unpack(control)
    assert payload.endswith(kernel) and repack(control, kernel, tree) == control
    assert b"k0,handoff\0" not in tree
    tree = overlay(tree, """
        k0,boot-source = "APP", "/nonexistent/kernel.zip", "boot.img";
        k0,manifest = "/nonexistent/latest.json";
        k0,kernel-version = "unknown";
        k0,archive-sha256 = [""" + "00 " * 32 + """];
        k0,on-failure = "bootloader";
        k0,handoff = <2>;
    """)
    if args.watchdog:
        tree = overlay(tree, f'k0,wdt-probe = "{args.watchdog}";')
    for old in (1, 1 | BOOTLOADER):
        check(payload, kernel, tree, old, args.watchdog)
    print("APP unavailable, bootloader requested once, no Linux entry")
    if args.image:
        args.image.write_bytes(repack(control, payload, tree))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("control", type=Path)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--watchdog", choices=["expire", "service"])
    parser.add_argument("--image", type=Path)
    main(parser.parse_args())
