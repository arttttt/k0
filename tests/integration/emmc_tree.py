"""Check Mocha's eMMC selection on a real --acm --verify probe pair."""

import argparse
import os
import struct
import subprocess
import tempfile
from pathlib import Path

from unicorn import Uc, UC_ARCH_ARM, UC_MODE_ARM
from unicorn.arm_const import UC_ARM_REG_PC, UC_ARM_REG_R0, UC_ARM_REG_R1, UC_ARM_REG_R2

from probe_image import sections
from release import BASE, BOOTARGS, IN_TREE, MemoryController, check_firmware, firmware


def cells(*values):
    return struct.pack(f">{len(values)}I", *values)


def node(tree, name):
    """Locate a fixture node and its properties without rebuilding /chosen."""
    header = cells(1) + name + b"\0"
    if name:
        assert tree.count(header) == 1
        start = tree.index(header)
    else:
        start = struct.unpack_from(">I", tree, 8)[0]
        assert tree.startswith(header, start)
    pos = (start + len(header) + 3) & ~3
    strings = struct.unpack_from(">I", tree, 12)[0]
    props = {}
    depth = 1
    while depth:
        token = struct.unpack_from(">I", tree, pos)[0]
        pos += 4
        if token == 1:
            depth += 1
            pos = (tree.index(b"\0", pos) + 4) & ~3
        elif token == 2:
            depth -= 1
        elif token == 3:
            length, key = struct.unpack_from(">II", tree, pos)
            if depth == 1:
                key += strings
                props[tree[key:tree.index(b"\0", key)]] = pos
            pos += 8 + ((length + 3) & ~3)
        else:
            assert token == 4
    return start, pos, props


def splice(tree, start, end, data):
    blob = bytearray(tree)
    blob[start:end] = data
    # dtc layout: reserves, structure, strings. Adjust only affected fields.
    for offset in (4, 12, 36):
        size = struct.unpack_from(">I", tree, offset)[0]
        struct.pack_into(">I", blob, offset, size + len(blob) - len(tree))
    return bytes(blob)


def variants(tree):
    _, _, root = node(tree, b"")
    start, end, mmc = node(tree, b"mmc@700b0600")
    _, _, other = node(tree, b"mmc@700b0000")
    _, _, aliases = node(tree, b"aliases")
    _, _, car = node(tree, b"clock@60006000")
    handle = struct.unpack_from(">I", tree, car[b"phandle"] + 8)[0]

    def replace(pos, value):
        old = struct.unpack_from(">I", tree, pos)[0]
        data = cells(len(value)) + tree[pos + 4:pos + 8] + value + bytes(-len(value) % 4)
        return splice(tree, pos, pos + 8 + ((old + 3) & ~3), data)

    yield "original", tree
    yield "one-line", replace(mmc[b"bus-width"],cells(1))
    yield "four-lines", replace(mmc[b"bus-width"],cells(4))
    swapped = bytearray(tree)
    a, b = aliases[b"mmc0"] + 4, aliases[b"mmc2"] + 4
    assert tree.startswith(b"/mmc@700b0600\0", a + 4)
    assert tree.startswith(b"/mmc@700b0000\0", b + 4)
    swapped[a:a + 4], swapped[b:b + 4] = tree[b:b + 4], tree[a:a + 4]
    yield "swapped", bytes(swapped)
    moved = bytearray(tree)
    for offset in (car[b"phandle"], mmc[b"clocks"], mmc[b"resets"]):
        struct.pack_into(">I", moved, offset + 8, 0x1234)
    yield "renumbered", bytes(moved)
    yield "address-cells", replace(root[b"#address-cells"], cells(1))
    yield "size-cells", replace(root[b"#size-cells"], cells(1))
    yield "bad-reset-cells", replace(car[b"#reset-cells"], cells(2))
    yield "bad-car-compatible", replace(car[b"compatible"], b"test,unsupported\0")
    for group, key in ((root, b"#address-cells"), (car, b"#clock-cells"), (car, b"phandle")):
        pos = group[key] - 4
        yield "duplicate-" + key.decode(), splice(tree, pos, pos, tree[pos:pos + 16])
    yield "wrong-car", replace(car[b"phandle"], cells(0x1234))
    yield "bad-clock-cells", replace(car[b"#clock-cells"], cells(2))
    yield "bad-car-reg", replace(car[b"reg"], cells(0, 0x60006000, 0, 0x200))
    yield "wrong-window", replace(mmc[b"reg"], cells(0, 0x700b0600, 0, 0x400))
    yield "high-address", replace(mmc[b"reg"], cells(1, 0x700b0600, 0, 0x200))
    prop = mmc[b"non-removable"] - 4
    yield "removable", splice(tree, prop, prop + 12, b"")
    # Give the existing speed flag a new, unambiguous property name.
    strings = struct.unpack_from(">I", tree, 12)[0]
    key = b"mmc-hs200-1_8v\0"
    assert tree.count(key, strings) == 1
    yield "no-mmc", tree.replace(key, b"no-mmc\0".ljust(len(key), b"\0"))
    yield "bad-boolean", replace(mmc[b"non-removable"], cells(1))
    prop = mmc[b"bus-width"] - 4
    yield "duplicate-width", splice(tree, prop, prop, tree[prop:prop + 16])
    prop = car[b"phandle"] - 4
    yield "duplicate-handle", splice(tree, end - 4, end - 4, tree[prop:prop + 16])
    yield "wrong-clock-name", replace(mmc[b"clock-names"], b"invalid\0")
    yield "wrong-reset-name", replace(mmc[b"reset-names"], b"invalid\0")
    yield "disabled", replace(mmc[b"status"], b"disabled\0")
    yield "compatible", replace(mmc[b"compatible"], b"test,unsupported\0")
    yield "reg", replace(mmc[b"reg"], cells(0, 0x700b0000, 0, 0x200))
    yield "missing", splice(tree, start, end, b"")
    yield "duplicate-reg", replace(other[b"reg"], cells(0, 0x700b0600, 0, 0x200))
    yield "duplicate-node", splice(tree, end, end, tree[start:end])
    yield "bus-width", replace(mmc[b"bus-width"], cells(3))
    yield "clocks", replace(mmc[b"clocks"], cells(handle, 14))
    yield "resets", replace(mmc[b"resets"], cells(handle, 14))
    yield "gated", tree
    yield "in-reset", tree


def exercise(case, tree, kernel, payload, nonce):
    cpu = Uc(UC_ARCH_ARM, UC_MODE_ARM)
    reads = []

    def read(cpu, offset, size, data):
        reads.append((offset, size))
        return 0  # Powered down: with_host returns before issuing commands.

    def write(cpu, offset, size, value, data):
        raise AssertionError((case, "unexpected SDMMC write", hex(offset)))

    cpu.mmio_map(0x700b0000, 4096, read, None, write, None)
    memory = MemoryController()
    memory.attach(cpu)
    for addr in (0x60005000, 0x60006000, 0x7000e000):
        cpu.mem_map(addr, 4096)
    for addr, data in ((BASE, payload), (IN_TREE, tree)):
        cpu.mem_map(addr, (len(data) + 4095) & ~4095)
        cpu.mem_write(addr, data)
    bit = 1 << 15
    cpu.mem_write(0x60006010, struct.pack("<I", 0 if case == "gated" else bit))
    cpu.mem_write(0x60006004, struct.pack("<I", bit if case == "in-reset" else 0))
    cpu.mem_write(0x60006164, struct.pack("<I", 14))
    cpu.reg_write(UC_ARM_REG_R1, 0x1234)
    cpu.reg_write(UC_ARM_REG_R2, IN_TREE)
    embedded = BASE + len(payload) - len(kernel)
    cpu.emu_start(BASE, embedded, count=10_000_000)
    assert cpu.reg_read(UC_ARM_REG_PC) == embedded, case
    assert memory.reads == 1, case
    assert cpu.reg_read(UC_ARM_REG_R0) == 0 and cpu.reg_read(UC_ARM_REG_R1) == 0x1234
    assert cpu.reg_read(UC_ARM_REG_R2) == IN_TREE
    incoming = cpu.mem_read(IN_TREE, len(tree))
    _, report = check_firmware(tree, incoming, nonce, embedded, len(payload))
    assert report == bytes(40), case
    assert bool(reads) == (case in ("original", "swapped", "renumbered", "one-line", "four-lines")), (case, reads)
    assert all(0x600 <= off and off + size <= 0x800 for off, size in reads), (case, reads)
    print(f"{case}: {len(reads)} SDMMC4 reads, embedded fallback")


def release_tree(tmp, directory):
    # Reuse the standalone control DTB as a second firmware fixture. Add
    # only the diagnostic request. Leave the bus and provider nodes intact.
    _, _, dtb = sections(directory / "release-control.img")
    source = b"""/dts-v1/; /plugin/;
    &{/chosen} {
        k0,trace = "%s";
        k0,verify = [%s];
        k0,manifest = "/kernels/kernel-1/latest.json";
        k0,boot-source = "APP", "/kernels/kernel-1/kernel.zip", "boot.img";
    };
    """ % (b"-------- " * 40, b"00 " * 40)
    base, overlay = tmp / "release.dtb", tmp / "request.dtbo"
    base.write_bytes(dtb)
    subprocess.run(["dtc", "-I", "dts", "-O", "dtb", "-o", overlay, "-"],
                   input=source, check=True)
    return subprocess.check_output(["fdtoverlay", "-i", base, "-o", "-", overlay])


def board_tree(payload):
    """Match the exact DTB embedded by src/board/link.rs."""
    source = Path(__file__).resolve().parents[2] / "src/board/mocha/mocha.dts"
    board = subprocess.check_output([os.getenv("DTC", "dtc"), "-I", "dts", "-O", "dtb", "-o", "-", source])
    assert payload.count(board) == 1
    return board


def invalid_profiles(payload):
    board = board_tree(payload)
    _, _, props = node(board, b"mmc@700b0600")
    # Free space in the embedded blob by omitting the optional DDR flag.
    # All required properties stay valid while HSM gets a nonempty value.
    ddr = props[b"mmc-ddr-1_8v"] - 4
    smaller = splice(board, ddr, ddr + 12, b"")
    _, _, fields = node(smaller, b"mmc@700b0600")
    hsm = fields[b"k0,high-speed-mode"]
    malformed = splice(smaller, hsm, hsm + 8, cells(4) + smaller[hsm + 4:hsm + 8] + cells(1))
    yield "nonempty-hsm", payload.replace(board, malformed.ljust(len(board), b"\x00"))
    for prop, invalid in ((b"k0,tap-delay", 256), (b"k0,trim-delay", 32),
                          (b"k0,ddr-trim-delay", 32), (b"k0,calibration-offsets", 128),
                          (b"k0,drive-ohms", 0)):
        changed = bytearray(board)
        struct.pack_into(">I", changed, props[prop] + 8, invalid)
        yield "invalid-" + prop.decode(), payload.replace(board, changed)
        # Keep the embedded DTB size and all offsets unchanged.
        missing = board.replace(prop + b"\0", b"x" + prop[1:] + b"\0")
        yield "missing-" + prop.decode(), payload.replace(board, missing)


def main(directory):
    kernel, initrd, tree = sections(directory / "control.img")
    payload, other_initrd, other_tree = sections(directory / "k0.img")
    assert payload.endswith(kernel) and tree == other_tree and initrd == other_initrd
    with tempfile.TemporaryDirectory() as work:
        fixtures = [tree]
        if (directory / "release-control.img").is_file():
            fixtures.append(release_tree(Path(work), directory))
        for fixture in fixtures:
            print(f"Firmware DTB, {len(fixture)} bytes")
            incoming = firmware(Path(work), fixture, initrd, BOOTARGS, False)
            for case, blob in variants(incoming):
                exercise(case, blob, kernel, payload, directory.name)
            for case, profile in invalid_profiles(payload):
                exercise(case, incoming, kernel, profile, directory.name)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    main(parser.parse_args().directory)
