"""Run the ARM image against a counted SDMMC4 register model."""

import argparse
import hashlib
import struct
import subprocess
import tempfile
import zipfile
import zlib
from pathlib import Path

from unicorn import (Uc, UC_ARCH_ARM, UC_HOOK_MEM_READ, UC_HOOK_MEM_WRITE,
                     UC_MEM_READ, UC_MODE_ARM, UC_PROT_READ)
from unicorn.arm_const import UC_ARM_REG_PC, UC_ARM_REG_R0, UC_ARM_REG_R1, UC_ARM_REG_R2

from arm_handoff import check_alignment, sections


def gpt(count, corrupt, mismatch, label):
    entries = bytearray(count * 128)
    # Put APP last so a reader that only inspects the first block fails.
    struct.pack_into("<16s16sQQQ72s", entries, len(entries) - 128, b"type",
                     b"id", 2048, 6143, 0, label.encode("utf-16le"))
    header = bytearray(512)
    struct.pack_into("<8sIIIIQQQQ16sQIII", header, 0, b"EFI PART", 0x10000,
                     92, 0, 0, 1, 0x0747bfff, 34, 0x0747bfde, b"disk", 2, count,
                     128, zlib.crc32(entries))
    struct.pack_into("<I", header, 16, zlib.crc32(header[:92]))
    if corrupt:
        entries[-1] ^= 1
    backup = bytearray(header)
    struct.pack_into("<I", backup, 16, 0)
    struct.pack_into("<QQ", backup, 24, 0x0747bfff, 1)
    struct.pack_into("<Q", backup, 72, 0x0747bfdf)
    struct.pack_into("<I", backup, 16, zlib.crc32(backup[:92]))
    blocks = {1: header, 0x0747bfff: backup}
    for i in range((count + 3) // 4):
        data = entries[i * 512:(i + 1) * 512]
        # Padding outside the declared array may differ.
        blocks[i + 2] = data.ljust(512, b"\0")
        blocks[i + 0x0747bfdf] = data.ljust(512, b"\xff")
    if mismatch:
        blocks[i + 0x0747bfdf][len(data) - 1] ^= 1
    return blocks


NORMAL_STACK_BYTES = 8 * 1024
STACK_FILL = 0xa5
STACK_SLOT = 33
GPIO_BASE, GPIO_SIZE = 0x6000d000, 4096
INVALID_GPIO_WINDOWS = {
    "gpio-base": (GPIO_BASE + GPIO_SIZE, GPIO_SIZE),
    "gpio-size": (GPIO_BASE, GPIO_SIZE * 2),
}

DATA = bytes(range(251)) * 7
FILE = "kernels/kernel-1/latest.json"
ARCHIVE = "kernels/kernel-1/kernel.zip"
IMAGE = "kernels/kernel-1/boot.img"


def boot_image(kernel_repeats=120):
    image = bytearray(2048)
    kernel = bytearray(DATA * kernel_repeats)
    struct.pack_into("<III", kernel, 36, 0x016f2818, 0, len(kernel))
    ramdisk = b"\x1f\x8b\x08" + DATA * 4
    tree = struct.pack(">II", 0xd00dfeed, 8 + len(DATA)) + DATA
    struct.pack_into("<8s9I", image, 0, b"ANDROID!", len(kernel), 0,
                     len(ramdisk), 0, 0, 0, 0, 2048, len(tree))
    ranges = samples = b""
    for part in (kernel, ramdisk, tree):
        ranges += struct.pack("<II", len(image), len(part))
        samples += part[:64]
        image.extend(part)
        image.extend(bytes(-len(image) % 2048))
    return bytes(image), ranges + samples


MEMBER, REPORT = boot_image()
STAGE_MEMBER, STAGE_REPORT = boot_image(3)
STAGE_NAMES = ("kernel", "ramdisk", "tree")
STAGE_PARTS = tuple(STAGE_MEMBER[pos:pos + size]
                    for pos, size in struct.iter_unpack("<II", STAGE_REPORT[:24]))
# Mark the payload sectors independently of the ext4 allocation and ZIP index.
MIDDLE, LAST = b"k0-stream-middle", b"k0-stream-end"
STREAM = DATA * 38 + MIDDLE + DATA * 38 + LAST


def with_initrd(tree, start, sd=False):
    """Model the firmware's /chosen edits without changing the boot images."""
    with tempfile.TemporaryDirectory() as tmp:
        dtb = Path(tmp) / "incoming.dtb"
        dtb.write_bytes(tree)
        overlay = Path(tmp) / "initrd.dtbo"
        source = f"""/dts-v1/; /plugin/;
        &{{/chosen}} {{
            {'k0,boot-device = "sd";' if sd else ''}
            linux,initrd-start = <{start:#x}>;
            linux,initrd-end = <{start + 0xbb424:#x}>;
        }};
        """
        subprocess.run(["dtc", "-I", "dts", "-O", "dtb", "-o", overlay, "-"],
                       input=source.encode(), check=True)
        result = Path(tmp) / "firmware.dtb"
        subprocess.run(["fdtoverlay", "-i", dtb, "-o", result, overlay], check=True)
        return result.read_bytes()


def expected_plan(report=REPORT, tree_extra=16 * 1024):
    _, kernel, _, ramdisk, _, tree = struct.unpack_from("<6I", report)
    return struct.pack(">6I", *staged_ranges(kernel, ramdisk, tree, tree_extra))


def staged_ranges(kernel, ramdisk, tree, tree_extra=16 * 1024):
    end = 0x84000000
    ranges = []
    zimage_workspace = 128 * 1024
    for size, gap in ((kernel, 0), (ramdisk, zimage_workspace), (tree + tree_extra, 0)):
        end += gap
        start = (end + 4095) & ~4095
        end = start + size
        ranges.extend((start, end))
    return ranges


STAGE_PLAN = expected_plan(STAGE_REPORT, tree_extra=0)
STAGE_RANGES = tuple(struct.iter_unpack(">II", STAGE_PLAN))
STAGE_RECORD = STAGE_PLAN + b"".join(hashlib.sha256(part).digest() for part in STAGE_PARTS)


def output_offset(tree, name, size):
    strings = struct.unpack_from(">I", tree, 12)[0]
    key = tree.index(name + b"\0", strings) - strings
    prop = struct.pack(">III", 3, size, key) + bytes(size)
    assert tree.count(prop) == 1
    return tree.index(prop) + 12


def stage_memory(cpu, initrd):
    # Include the 16 KiB reserved for later DT edits and a guard page at
    # each end. Even temporary writes to alignment gaps are out of bounds.
    low = STAGE_RANGES[0][0] - 4096
    high = ((STAGE_RANGES[-1][1] + 4095) & ~4095) + 16 * 1024 + 4096
    if initrd == 0x82000000:
        cpu.mem_map(initrd, 0xbc000, UC_PROT_READ)
    elif initrd is not None:
        high = max(high, initrd + 0xbc000)
    guard = bytearray(b"\xa5" * (high - low))
    cpu.mem_map(low, len(guard))
    cpu.mem_write(low, bytes(guard))

    def write(cpu, access, addr, size, value, data):
        assert initrd == 0x82000000
        assert any(start <= addr and addr + size <= end for start, end in STAGE_RANGES)

    cpu.hook_add(UC_HOOK_MEM_WRITE, write, begin=low, end=high - 1)
    return low, guard


def volume(path, missing, archived, inspect, broken, stream, stage):
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp) / "root"
        item = root / path
        item.parent.mkdir(parents=True)
        image_bytes = bytearray(STAGE_MEMBER if stage else STREAM if stream else MEMBER)
        if broken and not stream:
            # Damage only the selected header, before the ZIP CRC is computed.
            if stage:
                i = STAGE_NAMES.index(broken)
                pos = struct.unpack_from("<I", STAGE_REPORT, i * 8)[0]
                image_bytes[pos + (36 if i == 0 else 0)] ^= 1
            else:
                image_bytes[struct.unpack_from("<I", REPORT, 16)[0]] ^= 1
        if archived:
            # Exercise lookup beyond the first local record. Reading the
            # whole file would exhaust the per-file sector budget.
            with zipfile.ZipFile(item, "w") as archive:
                archive.writestr("other.bin", DATA * 90)
                if not missing:
                    archive.writestr("boot.img", image_bytes)
            if stream and not missing:
                with zipfile.ZipFile(item) as archive:
                    assert archive.read("boot.img") == STREAM
                    assert archive.getinfo("boot.img").CRC == zlib.crc32(STREAM)
                if broken:
                    # Preserve both ZIP headers so only a full CRC check fails.
                    raw = bytearray(item.read_bytes())
                    raw[raw.index(MIDDLE) - 1] ^= 1
                    item.write_bytes(raw)
        elif not missing:
            item.write_bytes(image_bytes if inspect else DATA)
        image = Path(tmp) / "image"
        with image.open("wb") as disk:
            disk.truncate(4096 * 512)
        # A 1 KiB mkfs can turn Android page padding into sparse holes.
        block_size = "4096" if archived or inspect else "1024"
        subprocess.run(["mkfs.ext4", "-q", "-F", "-b", block_size, "-O",
                        "^has_journal", "-d", root, image], check=True)
        return image.read_bytes()


def check(args, fault=None, count=128, corrupt=False, mismatch=False, missing=False,
          broken=False, speed=0x32, *, stuck_reset=False, sd=None, base=0x80a00000, initrd=0x82000000):
    directory = args.directory
    # Test fixtures use 0x32 (25 MHz), 0x69 (6 MHz) and reserved codes.
    # Unqualified inherited delays select one-lane SDR. No HS or width switches.
    switch = speed != 0xff and fault not in ("ext", "area")
    divider = 0x0800 if speed == 0x69 else 0x0400
    kernel, tree = sections(directory / "control.img")
    payload, _ = sections(directory / "k0.img")
    plan = b"k0,plan\0" in tree
    stage = b"k0,stage\0" in tree
    dt = 0x83400000 if plan or stage else 0x82000000
    if plan:
        assert b"k0,sections\0" in tree and b"k0,file-data\0" in tree
    if stage:
        assert b"k0,boot-source\0" in tree
        assert args.label.encode() + b"\0/" + ARCHIVE.encode() + b"\0boot.img\0" in tree
        for key in ("partition", "app", "sector", "file", "file-data", "sections",
                    "plan", "member", "stream"):
            assert f"k0,{key}\0".encode() not in tree
    if plan or stage:
        assert b"linux,initrd-start\0" not in tree and b"linux,initrd-end\0" not in tree
        if initrd is not None:
            tree = with_initrd(tree, initrd, sd)
            if sd in INVALID_GPIO_WINDOWS:
                window = struct.pack(">QQ", GPIO_BASE, GPIO_SIZE)
                assert tree.count(window) == 1
                tree = tree.replace(window, struct.pack(">QQ", *INVALID_GPIO_WINDOWS[sd]))
            if sd == "wrong-dt":
                pin = struct.pack(">II", 170, 0)
                assert pin in tree
                tree = tree.replace(pin, struct.pack(">II", 170, 1))
    entry = base + len(payload) - len(kernel)
    assert payload[entry - base - NORMAL_STACK_BYTES:entry - base] == bytes([STACK_FILL]) * NORMAL_STACK_BYTES
    mmc, timer = (0x700b0400 if sd else 0x700b0600), 0x60005010
    cpu = Uc(UC_ARCH_ARM, UC_MODE_ARM)
    cpu.hook_add(UC_HOOK_MEM_READ | UC_HOOK_MEM_WRITE, check_alignment)
    for addr, size in ((base, len(payload)), (dt, len(tree)), (0x60005000, 8192),
                       (0x7000e000, 4096), (0x700b0000, 4096)):
        cpu.mem_map(addr, (size + 4095) & ~4095)
    cpu.mem_write(base, payload)
    cpu.mem_write(dt, tree)
    cpu.reg_write(UC_ARM_REG_R2, dt)
    if stage:
        cpu.reg_write(UC_ARM_REG_R1, 0x1234)
        low, guard = stage_memory(cpu, initrd)

    def put(addr, value):
        cpu.mem_write(addr, struct.pack("<I", value))

    def reg(offset):
        return struct.unpack("<I", cpu.mem_read(mmc + offset, 4))[0]

    put(0x60006010, 1 << 15)
    put(0x60006164, 14)
    put(mmc + 0x24, 0x01fb00f0)
    if sd:
        assert stage and not args.fast
        # Both sockets appear live. Fail on any access to Wi-Fi or eMMC.
        def other_host(*_):
            raise AssertionError("accessed an unselected slot")
        for host in (0x700b0000, 0x700b0600):
            cpu.hook_add(UC_HOOK_MEM_READ | UC_HOOK_MEM_WRITE, other_host,
                         begin=host, end=host + 511)
        cpu.mem_map(GPIO_BASE, GPIO_SIZE)
        cpu.mem_map(0x70003000, 4096)
        put(0x60006018, 0 if sd == "gated" else 1 << 5)
        put(0x600061bc, 14)
        # PV2 input and PR0 output in GPIO banks 5 and 4.
        put(0x6000d504, 4)
        put(0x6000d534, 4 if sd == "absent" else 0)
        put(0x700033e8, 1 << 5)
        for offset in (0x404, 0x414, 0x424):
            put(GPIO_BASE + offset, int(sd != "unpowered"))
    put(mmc + 0x28, 0xf20)
    put(mmc + 0x2c, 0x0103 if sd == "timeout" else 0xe0103)
    put(mmc + 0x3c, 4 << 16)
    ext = bytearray(512)
    ext[192] = 7
    if fault == "area":
        ext[179] = 1  # Selected partition is not the user area.
    struct.pack_into("<I", ext, 212, 0x0747c000)
    app = b"k0,app\0" in tree
    sector = bytearray(bytes(range(256)) * 2)
    struct.pack_into("<H", sector, 56, 0xef53)
    blocks = gpt(count, corrupt, mismatch, args.label) if app or stage else {1: sector}
    expected = list(blocks)
    if app and b"k0,sector\0" in tree:
        expected.insert(0, 1)
    file = b"k0,file-data\0" in tree
    archived = stage or b"k0,member\0" in tree
    inspect = b"k0,sections\0" in tree
    stream = b"k0,stream\0" in tree
    late = fault in ("middle", "last", "timeout")
    stage_fault = fault in STAGE_NAMES
    assert not stream or (file and archived and not inspect)
    assert not late or stream
    assert not stage_fault or stage
    check_file = switch and (file or stage) and (not fault or late or stage_fault) and not (corrupt or mismatch)
    if check_file:
        path = ARCHIVE if archived else (IMAGE if inspect else FILE)
        assert (app or stage) and b"/" + path.encode() + b"\0" in tree
        if archived:
            assert b"boot.img\0" in tree
        image = volume(path, missing, archived, inspect, broken, stream, stage)
        blocks.update({2048 + i: image[i * 512:(i + 1) * 512] for i in range(4096)})
        sector = blocks[2050]
        if stream and not missing:
            middle = 2048 + image.index(MIDDLE) // 512
            last = 2048 + image.index(LAST) // 512
        if stage_fault:
            i = STAGE_NAMES.index(fault)
            part = STAGE_PARTS[i]
            stage_target = 2048 + (image.index(part) + len(part) - 1) // 512
            destination = STAGE_RANGES[i][0]
    if app and not corrupt and not mismatch:
        blocks[2050] = sector
        expected.append(2050)
    reads = []
    commands = []
    clocks = []
    fifo = b""
    irq = now = depth = 0
    injected = None
    resets = []
    pending = []
    declared = 0
    requested = 0

    def stack(cpu, access, addr, size, value, data):
        nonlocal depth
        assert entry - NORMAL_STACK_BYTES <= addr and addr + size <= entry
        depth = max(depth, entry - addr)

    def io(cpu, access, addr, size, value, data):
        nonlocal now, irq, fifo, injected, declared, requested
        offset = addr - mmc
        if access == UC_MEM_READ:
            if addr == timer:
                now += 1000
                put(addr, now)
            elif offset == 0x2c:
                clock = reg(offset) & 0x00fffffd
                if stuck_reset and resets:
                    clock |= resets[-1] << 24
                if clock & 1 and not (fault == "clock" and clock & 0xff00 == 0x0400):
                    clock |= 2
                put(addr, clock)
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
                    if stage_fault and commands[-1] in (17, 18) and reads[-1] == stage_target:
                        # The ZIP directory can share this sector. Require a
                        # partly written destination before failing the read.
                        if injected is None and cpu.mem_read(destination, 64) == part[:64]:
                            injected = len(reads)
                            irq |= 0x00208000
                    if late and commands[-1] in (17, 18) and injected is None:
                        # The directory may share the last payload sector.
                        # Wait for the stream to reach its midpoint first.
                        if fault == "timeout" and reads[-1] == middle and reads.count(middle) == 1:
                            # Neither delay alone exhausts the session deadline.
                            now += 30_000_000
                        target = middle if fault == "middle" else last
                        if reads[-1] == target and middle in reads:
                            injected = len(reads)
                            if fault == "timeout":
                                now += 30_000_000
                            else:
                                irq |= 0x00208000  # Data CRC at transfer complete.
                    if pending and not irq & 0x8000:
                        irq = 32
                        reads.append(pending.pop(0))
                        fifo = blocks[reads[-1]]
            return
        if offset == 0x30:
            irq &= ~value
        elif offset == 0x2c:
            assert size == 2
            clocks.append(value)
            if value == 0x0401:
                assert commands[-1] == (13 if sd else 8) and not fifo and not irq
            if value == 0x0405:
                assert reg(0x2c) & 0xffff == 0x0403
        elif offset == 0x2f:
            resets.append(value)
            pending.clear()
            fifo = b""
        elif offset == 0x0c:
            cmd = value >> 24
            commands.append(cmd)
            assert reg(0x3c) >> 16 == 0
            clock = reg(0x2c) & 0xfffd
            if cmd in (17, 18, 23):
                assert clock == divider | 5
            elif cmd not in (8, 13):
                assert clock == 0x4005
            assert reg(0x28) & 0x3e == 0
            assert not fifo and not irq
            put(mmc + 0x10, 0xc0ff8080 if cmd == 1 else 0x900)
            if sd:
                if cmd in (9, 7, 13):
                    assert reg(0x08) == 0x12340000
                if cmd == 8:
                    assert reg(0x08) == 0x1aa and not value & (1 << 21)
                put(mmc + 0x10, {8: 0x1aa, 55: 32, 41: 0xc0300000,
                                  3: 0x12340000}.get(cmd, 0x900))
                if cmd == 9:
                    put(mmc + 0x14, ((0x0747c000 // 1024) - 1) << 8)
            if cmd == 9:
                # R2 with CRC stripped. Only RESPONSE2[31:24] has TRAN_SPEED.
                put(mmc + 0x18, (speed << 24) | 0x123400)
                put(mmc + 0x1c, 0x00401200 if sd else 0x00901200)
            irq = 1
            if cmd == 23:
                declared = reg(8)
                assert not sd and 2 <= declared <= 128
            if cmd in (17, 18) or (cmd == 8 and not sd):
                assert (cmd == 18) == bool(declared)
                assert value & 0xffff == (0x32 if declared else 0x10)
                assert reg(4) == ((declared or 1) << 16) | 512
                lba = reg(0x08)
                if cmd in (17, 18):
                    requested += declared or 1
                    pending.extend(range(lba + 1, lba + declared))
                    declared = 0
                    reads.append(lba)
                    assert lba in blocks
                else:
                    assert lba == 0
                if (fault == "ext" and cmd == 8 and commands.count(0) == 1) or (fault == "read" and cmd == 17):
                    irq = 0x00608021
                else:
                    fifo = ext if cmd == 8 else blocks[lba]
                    irq |= 32
        else:
            assert offset in (4, 8, 0x28, 0x34, 0x38, 0x3e)

    cpu.hook_add(UC_HOOK_MEM_WRITE, stack, begin=base, end=base + len(payload) - 1)
    for start, end in ((mmc, mmc + 511), (timer, timer + 3)):
        cpu.hook_add(UC_HOOK_MEM_READ | UC_HOOK_MEM_WRITE, io, begin=start, end=end)
    cpu.emu_start(base, entry, count=32_000_000 if stream or stage else 6_000_000)
    assert cpu.reg_read(UC_ARM_REG_PC) == entry
    if sd in ("absent", "gated", "unpowered", "timeout", "wrong-dt", *INVALID_GPIO_WINDOWS):
        assert not commands and not reads and not clocks
        assert cpu.mem_read(entry, len(kernel)) == kernel
        return depth
    if fault == "read":
        assert reads == expected[:1]
    elif check_file:
        assert reads[:len(expected)] == expected
        extra = reads[len(expected):]
        assert extra and all(2048 <= lba <= 6143 for lba in extra)
        if stage:
            assert extra[0] == 2050 and extra.count(2050) == 1
            if not missing:
                # The last byte of the Android header is beyond the local
                # ZIP header, even when both headers start in one sector.
                assert 2048 + (image.index(b"ANDROID!") + 47) // 512 in extra
            if stage_fault:
                assert injected == len(reads)
        elif stream and not missing:
            if late:
                assert injected == len(reads)
            if fault != "middle":
                assert len(STREAM) > 256 * 512 and len(extra) > 256
                assert last in extra[extra.index(middle) + 1:]
        else:
            assert len(extra) <= 256
    else:
        assert reads == ([] if fault or not switch else expected), reads
    identify = [0, 8, 55, 41, 2, 3, 9, 7, 13] if sd else [0, 1, 2, 3, 9, 7, 13, 8]
    if not sd and fault in ("ext", "read") and not stuck_reset:
        assert commands[-len(identify):] == identify and commands.count(0) == 2
    assert commands[:len(identify)] == identify
    assert commands.count(23) == commands.count(18)
    for i, cmd in enumerate(commands):
        if cmd == 18:
            assert commands[i-1] == 23 and commands[i+1] == 13
    change = []
    if switch:
        change = [0, divider | 1]
        if fault != "clock":
            change.append(divider | 5)
    start_clock = [0, 0x4001, 0x4005]
    assert clocks == start_clock + change + start_clock * (commands.count(0)-1) + [0, 0x0101], clocks
    assert not fifo and not irq and not pending
    assert resets == [6] * (2 if fault == "clock" else int(bool(fault or not switch))), resets
    assert reg(0x28) == 0xf20 and reg(0x3c) == 4 << 16
    assert reg(0x2c) & 0xffff == 0x103
    assert reg(0x34) == reg(0x38) == 0
    result = cpu.mem_read(dt, len(tree))
    if stream or stage:
        start = tree.index(b"-------- " * 40)
        trace = result[start:start + 360].split()
        assert int(trace[32], 16) == requested
        # The scan runs before the final return to the embedded kernel.
        assert 0 < int(trace[STACK_SLOT], 16) <= depth < NORMAL_STACK_BYTES, (trace[STACK_SLOT], depth)
    if stage:
        assert cpu.reg_read(UC_ARM_REG_R0) == 0
        assert cpu.reg_read(UC_ARM_REG_R1) == 0x1234
        assert cpu.reg_read(UC_ARM_REG_R2) == dt
        assert cpu.mem_read(entry, len(kernel)) == kernel
        assert int(trace[21], 16) == (2 if stuck_reset else int(not fault))
        assert int(trace[30], 16) == speed
        assert int(trace[31], 16) == int(switch and fault != "clock")
        assert trace[35:40] == [b"--------"] * 5
        valid = check_file and not (fault or missing or broken) and initrd == 0x82000000
        start = output_offset(tree, b"k0,stage", 120)
        expected = STAGE_RECORD if valid else bytes(120)
        actual = result[start:start + 120]
        assert actual == expected, (fault, broken, initrd, actual.hex(), expected.hex())
        if valid or stage_fault or broken:
            for (start, end), part in zip(STAGE_RANGES, STAGE_PARTS):
                guard[start - low:end - low] = part if valid else bytes(len(part))
        assert cpu.mem_read(low, len(guard)) == guard, (fault, broken, initrd)
    if fault in ("area", "clock") or speed == 0xff:
        assert sector not in result and b"00000000 00000008 00000002" in result
    elif fault == "read":
        status = b"00000002" if stuck_reset else b"00000000"
        assert sector not in result and status + b" 00000011 00608021" in result
    elif fault == "ext":
        assert sector not in result and b"00000000 00000008 00608021" in result
    elif stage_fault:
        assert int(trace[22], 16) in (17, 18) and trace[23] == b"00208002"
    elif late:
        assert sector in result and trace[21] == b"00000000" and int(trace[22], 16) in (17, 18)
        assert trace[23] == (b"00000002" if fault == "timeout" else b"00208002")
    elif (corrupt or mismatch) and not stage:
        assert sector not in result
        code = 9 if mismatch else 4
        assert f"00000000 -------- -------- {code:08x} --------".encode() in result
    else:
        assert stage or sector in result
        assert any(b"00000001 %08x %08x 00000900 0747c000" % (cmd, event) in result for cmd, event in [(17, 2), (13, 1)])
        if app:
            assert b"00000001 00000800 00001000 00000000 0000ef53" in result
    if file:
        sample = REPORT if inspect else (MEMBER[:4096] if archived else DATA)
        if stream:
            sample = struct.pack("<II", len(STREAM), zlib.crc32(STREAM))
        if not check_file or late:
            code, data = 0, b""
        elif missing:
            code, data = 0x10005, b""
        elif broken:
            code, data = (0x10004 if stream else 0x10002), b""
        else:
            code, data = len(sample), sample
        slot = struct.pack(">II", 3, 4100)
        assert tree.count(slot) == 1
        start = tree.index(slot) + 12
        expected_file = struct.pack("<I", code) + data.ljust(4096, b"\0")
        assert result[start:start + 4100] == expected_file, (result[start:start+32].hex(), expected_file[:32].hex())
    if plan:
        start = output_offset(tree, b"k0,plan", 24)
        valid = check_file and not (missing or broken) and initrd == 0x82000000
        expected = expected_plan() if valid else bytes(24)
        actual = result[start:start + 24]
        assert actual == expected, (hex(base), initrd, actual.hex(), expected.hex())
    return depth


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("label", nargs="?", default="APP")
    parser.add_argument("--sd", action="store_true", help="exercise removable SD on a stage pair")
    parser.add_argument("--fast", action="store_true", help="also test slow and unsupported transfer clocks")
    args = parser.parse_args()
    tree = sections(args.directory / "control.img")[1]
    depth = max(check(args, fault) for fault in (None, "ext", "read"))
    depth = max(depth, check(args, "read", stuck_reset=True))
    if args.sd:
        for case in ("absent", "unpowered", "gated", "present"):
            depth = max(depth, check(args, sd=case))
        for case in INVALID_GPIO_WINDOWS:
            depth = max(depth, check(args, sd=case))
        depth = max(depth, check(args, "read", sd="present"), check(args, sd="wrong-dt"), check(args, sd="timeout"))
        print("SDHC selection, removal, power, clock, read failure and host isolation verified")
    if args.fast:
        depth = max(depth, check(args, "clock"), check(args, "area"))
        for speed in (0x69, 0xff):
            depth = max(depth, check(args, speed=speed))
        print("Read divider, stabilization timeout and slow/unknown CSD handling verified")
    if b"k0,app\0" in tree:
        depth = max(depth, check(args, corrupt=True))
        depth = max(depth, check(args, count=29))
        depth = max(depth, check(args, count=29, mismatch=True))
        print("Partition sector 2, partial tables, CRC and copy disagreement verified")
    if b"k0,file-data\0" in tree:
        depth = max(depth, check(args, missing=True))
        print("ext4 payload, missing target and skipped reads verified")
    if b"k0,sections\0" in tree:
        depth = max(depth, check(args, broken=True))
        print("Section bounds, prefixes and failure cleanup verified")
    if b"k0,plan\0" in tree:
        depth = max(depth, check(args, base=0x81000000))
        depth = max(depth, check(args, initrd=0x84000000), check(args, initrd=None))
        print("Placement at two load addresses, overlapping and missing initrd verified")
    if b"k0,stage\0" in tree:
        depth = max(depth, check(args, base=0x81000000), check(args, missing=True))
        depth = max(depth, check(args, initrd=0x84000000), check(args, initrd=None))
        depth = max(depth, check(args, corrupt=True), check(args, count=29, mismatch=True))
        for name in STAGE_NAMES:
            depth = max(depth, check(args, fault=name), check(args, broken=name))
        print("Staged ranges, SHA-256, guards, initrd conflicts and failure cleanup verified")
    if b"k0,stream\0" in tree:
        depth = max(depth, check(args, broken=True))
        for fault in ("middle", "last", "timeout"):
            depth = max(depth, check(args, fault))
        print("Full member CRC, sector count, late failures and session deadline verified")
    print(f"eMMC read and error cleanup verified, deepest stack write {depth} bytes")
