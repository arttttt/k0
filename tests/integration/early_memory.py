"""Replay the kernel-1 ARM Image through the release of early boot memory."""

import argparse
import hashlib
import io
import os
from pathlib import Path
import struct
import tempfile
import zipfile
import zlib

from unicorn import Uc, UC_ARCH_ARM, UC_HOOK_CODE, UC_MODE_ARM
from unicorn.arm_const import (
    UC_CPU_ARM_CORTEX_A15, UC_ARM_REG_CPSR, UC_ARM_REG_LR, UC_ARM_REG_PC,
    UC_ARM_REG_R0, UC_ARM_REG_R1, UC_ARM_REG_R2, UC_ARM_REG_R3,
)

from probe_image import sections
import release


# Linux 7.3.9-smoke-f4277af8b3ed only. Addresses from the Image's kallsyms.
IMAGE_SHA256 = "40bcad1cb014f7d8e0926385dfe31f18584bdb5dff8a0a06c2a6df4deb1f5442"
SMC = 0xc0126c20 + 12  # SMC instruction in __arm_smccc_smc
ADD_RANGE = 0xc0324c18
ADD_MEMORY = 0xc11043e8  # arm_add_memory, called only by early_mem for each mem= argument
ALLOC_OR_PANIC = 0xc111da20
CMDLINE_CALLERS = (0xc1100a70, 0xc1100a94)  # return addresses in setup_command_line
FREE_PAGES = 0xc111cfa8  # __free_pages_core
STOP = 0xc111e440  # kmem_cache_init, after memblock_free_all
PANIC = 0xc01026f8
PAGE = 4096
CMA = 64 << 20
RAM = 2006 << 20
# Banks that early_mem takes from the command line. The kernel has no LPAE, so
# it ignores the high bank and keeps the low one.
LOW_ONLY = [(0x80000000, RAM)]
BOTH_BANKS = [*LOW_ONLY, (0x100000000, 1024 << 20)]
BOARD_INFO = """
    board_info {
        id = <0x06f4>;
        sku = <0x044c>;
        fab = <3>;
        major_revision = <0x41>;
        minor_revision = <7>;
    };
"""


def regions(cpu, address):
    # 32-bit struct memblock_type and non-NUMA struct memblock_region.
    count, capacity, total, pointer = struct.unpack("<4I", cpu.mem_read(address, 16))
    assert 0 < count <= capacity <= 128
    data = cpu.mem_read(pointer - 0x40000000, 12 * count)
    ranges = list(struct.iter_unpack("<3I", data))
    assert sum(size for _, size, _ in ranges) == total
    return ranges


def pages(start, length):
    return range(start // PAGE, (start + length + PAGE - 1) // PAGE)


def measure(image, initrd, tree, address, arg_size, *, rd_address=release.USB_INITRD, banks=LOW_ONLY):
    cpu = Uc(UC_ARCH_ARM, UC_MODE_ARM)
    cpu.ctl_set_cpu_model(UC_CPU_ARM_CORTEX_A15)
    cpu.mem_map(0x80000000, 0x80000000)
    cpu.mem_map(0x40000000, 0x40000)  # IRAM for the CPU reset handler
    cpu.mem_map(0x6000c000, PAGE)
    cpu.mem_map(0x6000f000, PAGE)
    pc = 0x80008000
    cpu.mem_write(pc, image)
    cpu.mem_write(address, tree)
    cpu.mem_write(rd_address, initrd)
    cpu.reg_write(UC_ARM_REG_CPSR, 0xd3)
    cpu.reg_write(UC_ARM_REG_R1, 0xffffffff)
    cpu.reg_write(UC_ARM_REG_R2, address)

    additions, copies, freed, given = [], [], [], []

    def observe(uc, at, size, data):
        if at == ADD_RANGE:
            additions.append(tuple(uc.reg_read(r) for r in (UC_ARM_REG_R0, UC_ARM_REG_R1, UC_ARM_REG_R2)))
        elif at == ADD_MEMORY:
            low, high, size, size_high = (uc.reg_read(r) for r in (
                UC_ARM_REG_R0, UC_ARM_REG_R1, UC_ARM_REG_R2, UC_ARM_REG_R3))
            given.append((low | high << 32, size | size_high << 32))
        elif at == FREE_PAGES:
            freed.append(1 << uc.reg_read(UC_ARM_REG_R1))
        elif uc.reg_read(UC_ARM_REG_LR) in CMDLINE_CALLERS:
            copies.append(uc.reg_read(UC_ARM_REG_R0))

    for point in (ADD_RANGE, ADD_MEMORY, ALLOC_OR_PANIC, FREE_PAGES):
        cpu.hook_add(UC_HOOK_CODE, observe, begin=point, end=point)
    cpu.ctl_exits_enabled(True)
    cpu.ctl_set_exits([STOP, SMC, PANIC])
    # Emulate PSCI 0.2 and an unsupported MIGRATE_INFO_TYPE query.
    for expected, result in [(0x84000000, 2), (0x84000006, 0xffffffff)]:
        cpu.emu_start(pc, 0, timeout=10_000_000)
        assert cpu.reg_read(UC_ARM_REG_PC) == SMC and cpu.reg_read(UC_ARM_REG_R0) == expected
        cpu.reg_write(UC_ARM_REG_R0, result)
        pc = SMC + 4
    cpu.emu_start(pc, 0, timeout=10_000_000)
    assert cpu.reg_read(UC_ARM_REG_PC) == STOP
    assert copies == [arg_size, arg_size], copies
    assert given == banks, [tuple(map(hex, bank)) for bank in given]
    # Trace the downstream effect on the per-CPU boundary bitmap and
    # the dentry and inode hash tables in the two measured profiles.
    if arg_size in (146, 937, 943):
        allocations = {length: base for _, base, length in additions}
        starts = tuple(allocations[size] for size in (772, 512 << 10, 256 << 10))
        if arg_size == 146:
            bitmap = 0xaf010340 if b"board_info\0" in tree else 0xaf0104c0
            assert starts == (bitmap, 0xaef46000, 0xaef06000)
        else:
            assert starts == (0xaefc5cc0, 0xaef45cc0, 0xaef05cc0)

    # The first addition is the RAM bank. The next memblock_type is reserved.
    memory = additions[0][0] - 0x40000000
    memblock = regions(cpu, memory)
    reserved = regions(cpu, memory + 20)
    assert sum(size for _, size, _ in memblock) == RAM
    # Linux may merge the page-aligned initrd reservation with the adjacent DTB.
    rd_end = (rd_address + len(initrd) + PAGE - 1) & -PAGE
    if rd_end == address:
        assert (rd_address, address + len(tree) - rd_address, 0) in reserved
    else:
        assert (address, len(tree), 0) in reserved
    assert cpu.mem_read(rd_address, len(initrd)) == initrd
    assert (0xf9400000, CMA, 32) in reserved
    used = set()
    for start, length, flags in memblock:
        if flags & 4:  # MEMBLOCK_NOMAP
            used.update(pages(start, length))
    for start, length, _ in reserved:
        used.update(pages(start, length))
    assert len(used) + sum(freed) == RAM // PAGE
    kib = (RAM - CMA - sum(freed) * PAGE) // 1024
    print(f"r2={address:#x} fdt={len(tree)} copies={copies} freed={sum(freed)} reserved={kib} KiB")
    return kib, used


def decompress(zimage, initrd, tree, rd_address, dt_address):
    """Resume the checked payloads at zImage entry on a fresh CPU."""
    cpu = Uc(UC_ARCH_ARM, UC_MODE_ARM)
    cpu.ctl_set_cpu_model(UC_CPU_ARM_CORTEX_A15)
    cpu.mem_map(0x80000000, 128 << 20)
    cpu.mem_write(release.KERNEL, zimage)
    cpu.mem_write(rd_address, initrd)
    cpu.mem_write(dt_address, tree)
    cpu.reg_write(UC_ARM_REG_CPSR, 0xd3)
    cpu.reg_write(UC_ARM_REG_R1, 0x1234)
    cpu.reg_write(UC_ARM_REG_R2, dt_address)
    entry = 0x80008000
    cpu.emu_start(release.KERNEL, entry, timeout=30_000_000)
    assert cpu.reg_read(UC_ARM_REG_PC) == entry
    assert cpu.reg_read(UC_ARM_REG_R2) == dt_address
    assert cpu.mem_read(rd_address, len(initrd)) == initrd
    assert cpu.mem_read(dt_address, len(tree)) == tree
    expected = zlib.decompress(zimage[zimage.index(b"\x1f\x8b\x08"):], 31)
    image = bytes(cpu.mem_read(entry, len(expected)))
    assert image == expected
    print("zImage reached Image with intact initramfs and DTB")
    return image


def replay_kit(zimage, initrd, tree, arg_size, *, banks=LOW_ONLY):
    image = decompress(zimage, initrd, tree, release.RAMDISK, release.TREE)
    assert hashlib.sha256(image).hexdigest() == IMAGE_SHA256
    measure(image, initrd, tree, release.TREE, arg_size, rd_address=release.RAMDISK, banks=banks)


def compare(tmp, pair):
    zimage, initrd, control = sections(pair / "release-control.img")
    image = zlib.decompress(zimage[zimage.index(b"\x1f\x8b\x08"):], 31)
    if hashlib.sha256(image).hexdigest() != IMAGE_SHA256:
        raise ValueError("This memory model requires the original kernel-1 Image")
    kernel, other, tree = sections(pair / "control.img")
    payload, ramdisk, request = sections(pair / "k0.img")
    assert initrd == other == ramdisk and request == tree and payload.endswith(kernel)
    archive = Path(os.environ["K0_TEST_ARCHIVE"]).read_bytes()
    manifest = Path(os.environ["K0_TEST_MANIFEST"]).read_bytes()
    with zipfile.ZipFile(io.BytesIO(archive)) as package:
        boot = package.read("boot.img")
    release.check_control(pair, boot, initrd)

    # Reproduce the measured property length without storing a device serial.
    platform = release.PLATFORM.replace("TEST", "TEST0001")
    short = boot[64:576].split(b"\0", 1)[0] + b" " + platform.encode() + b"\0"
    long = short[:-1].ljust(937, b" ")
    args = argparse.Namespace(directory=pair, handoff=True)
    release.run(tmp, args, kernel, payload, tree, boot, initrd, release.volume(tmp, manifest, archive),
                "ebt-length", long, 1, platform=platform)
    direct = (tmp / "out.dtb").read_bytes()
    assert len(direct) == 84997 and short in direct

    def padded(raw, size, children=""):
        blob = bytearray(release.chosen_overlay(tmp, control, initrd, raw, children=children))
        assert len(blob) <= size
        struct.pack_into(">I", blob, 4, size)
        return bytes(blob).ljust(size, b"\0")

    def check(blob, address, raw, expected):
        kib, used = measure(image, initrd, blob, address, len(raw))
        assert kib == expected, (kib, expected)
        return used - set(pages(address, len(blob)))

    # Remove the DTB pages before comparing all remaining page numbers.
    small = check(direct, release.TREE, short, 39424)
    assert check(direct, release.IN_TREE, short, 39424) == small
    expanded = len(control) + 2048
    assert expanded == 86808
    assert check(padded(short, expanded), release.IN_TREE, short, 39428) == small
    large = check(padded(long, expanded), release.IN_TREE, long, 39432)
    assert large == small | {0xaef05000 // PAGE} and len(large) == len(small) + 1
    assert check(padded(long, 21 * PAGE), release.IN_TREE, long, 39428) == large
    assert check(padded(long, 21 * PAGE + 4), release.IN_TREE, long, 39432) == large
    extra = release.BOOTARGS[release.BOOTARGS.index(b" tegra_fbmem="):-1]
    varied = (short[:-1] + extra).ljust(937, b" ")
    assert check(padded(varied, expanded), release.IN_TREE, varied, 39432) == large
    assert check(padded(long, expanded), release.TREE, long, 39432) == large
    # The release header adds 19 bytes but already specifies console=tty0,
    # so the firmware need not append the 13 bytes of "console=none ".
    control_args = varied.ljust(len(long) + 19 - 13, b" ")
    for raw, expected, layout in [(short, 39428, small), (control_args, 39432, large)]:
        assert check(padded(raw, expanded, BOARD_INFO), release.IN_TREE, raw, expected) == layout
    for length, expected, layout in [(704, 39428, small), (705, 39432, large)]:
        raw = short[:-1].ljust(length - 1, b" ") + b"\0"
        assert check(padded(raw, expanded), release.IN_TREE, raw, expected) == layout


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    with tempfile.TemporaryDirectory() as work:
        compare(Path(work), parser.parse_args().directory)
