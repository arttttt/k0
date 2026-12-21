"""Execute the built ARM image up to the first Linux instruction with Unicorn."""

from pathlib import Path
import struct
import sys

import probe_image
from unicorn import UC_PROT_READ, Uc, UC_ARCH_ARM, UC_MODE_ARM, UC_HOOK_MEM_READ, UC_HOOK_MEM_WRITE
from unicorn.arm_const import UC_ARM_REG_PC, UC_ARM_REG_R0, UC_ARM_REG_R1, UC_ARM_REG_R2


TREE_ERROR = 5  # boot::Error::Tree in the ARM entry ABI


def check_alignment(cpu, access, addr, size, value, data):
    if addr % min(size, 4):
        raise AssertionError(f"Unaligned {size}-byte access at {addr:#x}, "
                             f"PC {cpu.reg_read(UC_ARM_REG_PC):#x}")


def sections(path):
    kernel, _, tree = probe_image.sections(path)
    return kernel, tree


def exercise(payload, prefix, tree, expected, base, dtb, *, accepted=True, peripherals=True):
    cpu = Uc(UC_ARCH_ARM, UC_MODE_ARM)
    cpu.hook_add(UC_HOOK_MEM_READ | UC_HOOK_MEM_WRITE, check_alignment)
    # Clocks and power domains off. Accesses to SDMMC or DC would fault.
    if peripherals:
        for addr in (0x60005000, 0x60006000, 0x7000e000):
            cpu.mem_map(addr, 4096)
        for addr in (0x6000d000, 0x70000000, 0x70003000):  # GPIO, APB_MISC
            cpu.mem_map(addr, 4096, UC_PROT_READ)
    for addr, data in ((base, payload), (dtb, tree)):
        cpu.mem_map(addr, (len(data) + 4095) & ~4095)
        cpu.mem_write(addr, data)
    cpu.reg_write(UC_ARM_REG_R1, 0x1234)
    cpu.reg_write(UC_ARM_REG_R2, dtb)
    entry = base + prefix
    cpu.emu_start(base, entry, count=2000000)
    assert cpu.mem_read(dtb, len(tree)) == expected
    assert cpu.mem_read(entry, len(payload) - prefix) == payload[prefix:]
    status = cpu.reg_read(UC_ARM_REG_R0)
    if not accepted:
        assert cpu.reg_read(UC_ARM_REG_PC) != entry
        assert status != 0
    else:
        assert cpu.reg_read(UC_ARM_REG_PC) == entry
        assert status == 0
        assert cpu.reg_read(UC_ARM_REG_R1) == 0x1234
        assert cpu.reg_read(UC_ARM_REG_R2) == dtb
    return status


def check_embedded(payload, prefix, tree, *, rejected_trees=()):
    """Run with the tree above and below the payload and no peripheral mappings."""
    for base, dtb in ((0x80a00000, 0x82000000), (0x81000000, 0x80100000)):
        exercise(payload, prefix, tree, tree, base, dtb, peripherals=False)
        magic = prefix + 36  # ARM zImage magic.
        bad = payload[:magic] + bytes(4) + payload[magic + 4:]
        exercise(bad, prefix, tree, tree, base, dtb, accepted=False, peripherals=False)
        invalid_tree = bytes(4) + tree[4:]
        for rejected in (invalid_tree, *rejected_trees):
            status = exercise(payload, prefix, rejected, rejected, base, dtb,
                              accepted=False, peripherals=False)
            assert status == TREE_ERROR, status
    print("Embedded boot, invalid kernel and invalid tree checked without MMIO at two addresses")


def main(directory):
    kernel, tree = sections(directory / "control.img")
    payload, candidate_tree = sections(directory / "k0.img")
    assert payload.endswith(kernel) and tree == candidate_tree
    prefix = len(payload) - len(kernel)
    marker = b"0-" + directory.name.encode() + b"\0"
    if b"k0,probe\0" not in tree:
        assert all(key not in tree for key in (b"k0,trace\0", b"k0,verify\0", b"k0,handoff\0"))
        check_embedded(payload, prefix, tree)
        return
    assert tree.count(marker) == 1
    updated = tree.replace(marker, b"1" + marker[1:])
    empty = b"-------- " * 40
    snapshot = b"00000000 " * 7 + b"-------- " * 13 + b"00000000 " + b"-------- " * 19
    if b"k0,display\0" in tree:
        strings = struct.unpack_from(">I", tree, 12)[0]
        key = tree.index(b"k0,display\0", strings) - strings
        if b"k0,handoff\0" not in tree and any(
                struct.pack(">IIII", 3, 4, key, request) in tree for request in (2, 3)):
            # Standalone window and logo probes report a gated head in slot 7.
            snapshot = snapshot[:7 * 9] + b"00000001 " + snapshot[8 * 9:]
        if b"k0,handoff\0" in tree and struct.pack(">IIII", 3, 4, key, 3) in tree:
            snapshot = snapshot[:38 * 9] + b"00000000 " + snapshot[39 * 9:]
        if struct.pack(">IIII", 3, 4, key, 4) in tree:
            # The zeroed CAR leaves DISP1 gated (skip code 1, bits 31:27).
            snapshot = (b"00000000 " * 12 + b"-------- " * 8 + b"00000000 " * 5
                        + b"-------- " * 12 + b"00000000 " * 2 + b"08000000 ")
    updated = updated.replace(empty, snapshot)
    for base, dtb in ((0x80a00000, 0x82000000), (0x81000000, 0x80100000)):
        expected = updated
        if b"k0,entry-map\0" in tree:
            strings = struct.unpack_from(">I", tree, 12)[0]
            key = tree.index(b"k0,entry-map\0", strings) - strings
            prop = struct.pack(">III", 3, 20, key) + bytes(20)
            assert tree.count(prop) == 1
            words = (base, base + prefix, base + len(payload), dtb, struct.unpack_from(">I", tree, 4)[0])
            expected = updated.replace(prop, prop[:12] + struct.pack(">5I", *words))
            dirty = tree.replace(prop, prop[:-1] + b"\x01")
            exercise(payload, prefix, dirty, dirty, base, dtb, accepted=False)
        exercise(payload, prefix, tree, expected, base, dtb)
        exercise(payload, prefix, expected, expected, base, dtb, accepted=False)
        missing = tree.replace(b"k0,probe", b"no,probe")
        exercise(payload, prefix, missing, missing, base, dtb,
                 accepted=b"k0," not in missing)
        if b"k0,file-data\0" in tree:
            for name in (b"k0,file\0", b"k0,file-data\0", b"k0,partition\0"):
                incomplete = tree.replace(name, b"no" + name[2:])
                assert incomplete != tree
                exercise(payload, prefix, incomplete, incomplete, base, dtb, accepted=False)
            # A stale output buffer must never be reported as a successful read.
            slot = struct.pack(">II", 3, 4100)
            assert tree.count(slot) == 1
            offset = tree.index(slot) + 12
            dirty = tree[:offset] + b"\x01" + tree[offset + 1:]
            exercise(payload, prefix, dirty, dirty, base, dtb, accepted=False)
        bad = payload[:prefix + 36] + bytes(4) + payload[prefix + 40:]
        exercise(bad, prefix, tree, tree, base, dtb, accepted=False)
    print(f"ARM handoff verified at two load addresses, prefix {prefix} bytes")


if __name__ == "__main__":
    main(Path(sys.argv[1]))
