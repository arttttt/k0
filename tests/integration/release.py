"""Exercise the signed kernel-1 release up to the first Linux instruction."""

import argparse
import hashlib
import io
import json
import os
import struct
import subprocess
import tempfile
import zipfile
import zlib
from pathlib import Path
from typing import NamedTuple

from unicorn import Uc, UC_ARCH_ARM, UC_MODE_ARM, UC_PROT_READ
from unicorn.arm_const import UC_ARM_REG_PC, UC_ARM_REG_R0, UC_ARM_REG_R1, UC_ARM_REG_R2

from probe_image import sections, unpack
from ram_pair import REPORT_BYTES
from emmc import ARCHIVE, FILE, STACK_FILL, gpt, output_offset, staged_ranges


BASE, IN_TREE = 0x80a00000, 0x83400000
USB_INITRD = 0x82000000
KERNEL, RAMDISK, TREE = 0x84000000, 0x847b4000, 0x84968000
STAGING_END = TREE + 0x19000  # 84,727 bytes plus 16 KiB edit space, page aligned
SCRATCH = 0x86000000
APP, SECTORS = 2048, 65536
STACK = 32 * 1024
MC, EMEM_CFG = 0x70019000, 0x050


class Ram(NamedTuple):
    """The window in MC_EMEM_CFG and the banks that the firmware reports."""
    window: int
    mem: str

    @property
    def platform(self):
        return self.mem + " lp0_vec=2896@0xfdfff000 androidboot.serialno=TEST"

    @property
    def bootargs(self):
        return (self.platform.encode() + b" root=/ignore tegra_fbmem=25296896@0xad012000"
                b" tsec=32M@4064M tzram=4M@4058M nvdumper_reserved=0xfd700000\0")


LOW_BANK, HIGH_BANK = "mem=2006M@2048M", "mem=1024M@4096M"
TWO_GIB = Ram(0x800, LOW_BANK)
THREE_GIB = Ram(0xc00, f"{LOW_BANK} {HIGH_BANK}")
# Both sides are plausible but describe different tablets.
MISSING_BANK, EXTRA_BANK = Ram(0xc00, LOW_BANK), Ram(0x800, THREE_GIB.mem)
UNREADABLE = Ram(0xffffffff, LOW_BANK)
REJECTED_RAM = (MISSING_BANK, EXTRA_BANK, UNREADABLE, *(
    Ram(THREE_GIB.window, " ".join(banks)) for banks in (
        (HIGH_BANK, LOW_BANK), (LOW_BANK, LOW_BANK), (LOW_BANK, HIGH_BANK, HIGH_BANK))))
PLATFORM, BOOTARGS = TWO_GIB.platform, TWO_GIB.bootargs
SHA256 = "c48fd1adc97a6ad92af7e352379b171f0d79a7cbb89aeab96a01a6eb78c24023"
KIT = "/" + str(Path(FILE).parent)


class MemoryController:
    """Allow reads of MC_EMEM_CFG only and count them."""

    def __init__(self, window=TWO_GIB.window):
        self.window, self.reads = window, 0

    def attach(self, cpu, outside=lambda access: access):
        cpu.mmio_map(MC, 4096, outside(self.read), None, self.write, None)

    def read(self, cpu, off, size, data):
        assert (off, size) == (EMEM_CFG, 4), hex(off)
        self.reads += 1
        return self.window

    def write(self, cpu, off, size, value, data):
        raise AssertionError(f"memory controller write at {off:#x}")


def chosen_overlay(tmp, tree, initrd, raw, duplicate=False, *, children=""):
    # A byte array keeps missing terminators and padding visible to the parser.
    prop = f"bootargs = [{raw.hex(' ')}];" if raw else ""
    if duplicate:
        prop += f" twinargs = [{raw.hex(' ')}];"
    source = f"""/dts-v1/; /plugin/;
    &{{/chosen}} {{
        {prop}
        linux,initrd-start = <{USB_INITRD:#x}>;
        linux,initrd-end = <{USB_INITRD + len(initrd):#x}>;
        {children}
    }};
    """
    base, overlay, result = (tmp / name for name in ("base.dtb", "ebt.dtbo", "in.dtb"))
    base.write_bytes(tree)
    subprocess.run(["dtc", "-I", "dts", "-O", "dtb", "-o", overlay, "-"],
                   input=source.encode(), check=True)
    subprocess.run(["fdtoverlay", "-i", base, "-o", result, overlay], check=True)
    tree = result.read_bytes()
    if duplicate:
        # fdtoverlay would merge equal names. Rename the second one afterwards.
        assert tree.count(b"twinargs\0") == 1
        tree = tree.replace(b"twinargs\0", b"bootargs\0")
    return tree


def firmware(tmp, tree, initrd, raw, duplicate, kit=KIT, *, split=False):
    tree = chosen_overlay(tmp, tree, initrd, raw, duplicate)
    assert b"k0,boot-source\0" in tree and b"k0,manifest\0" in tree
    source = b"/zImage\0" if split else b"/kernel.zip\0boot.img\0"
    manifest = b"/kernel-manifest.bin\0" if split else b"/latest.json\0"
    assert b"APP\0" + kit.encode() + source in tree
    assert kit.encode() + manifest in tree
    assert b"k0,trace\0" in tree and b"-------- " * 40 in tree
    return tree


def volume(tmp, manifest, archive):
    root = tmp / "root"
    (root / FILE).parent.mkdir(parents=True)
    if manifest is not None:
        (root / FILE).write_bytes(manifest)
    if archive is not None:
        (root / ARCHIVE).write_bytes(archive)
    return make_volume(tmp)


def make_volume(tmp, *, sectors=SECTORS):
    path = tmp / "volume"
    with path.open("wb") as disk:
        disk.truncate(sectors * 512)
    subprocess.run(["mkfs.ext4", "-q", "-F", "-b", "4096", "-O",
                    "^has_journal", "-d", tmp / "root", path], check=True)
    return bytearray(path.read_bytes())


def tables(sectors=SECTORS, label="APP"):
    # One sector of entries. Resize the partition and refresh both CRCs.
    blocks = gpt(4, False, False, label)
    for lba in (1, 0x0747bfff):
        header = blocks[lba]
        entries = blocks[struct.unpack_from("<Q", header, 72)[0]]
        last = APP + sectors - 1
        assert APP <= last <= struct.unpack_from("<Q", header, 48)[0]
        struct.pack_into("<Q", entries, 3 * 128 + 40, last)
        struct.pack_into("<I", header, 88, zlib.crc32(entries))
        struct.pack_into("<I", header, 16, 0)
        struct.pack_into("<I", header, 16, zlib.crc32(header[:92]))
    return blocks


class Card:
    """Counted eMMC PIO and single-block SD. Only MMIO accesses cross into Python."""

    def __init__(self, disk, fault, fault_block=None, *, sd=False, label="APP"):
        self.sd = sd
        self.transfer_clock = 0x0407 if sd else 0x0107
        self.disk, self.fault = disk, fault
        self.fault_block = fault_block
        self.sectors, remainder = divmod(len(disk), 512)
        assert not remainder
        self.blocks = tables(self.sectors, label)
        self.commands, self.clocks, self.resets = [], [], []
        self.reads_by_open = []
        self.remaining = self.count = self.reads = self.lba = 0
        self.width = self.high_speed = self.wire_ticks = 0
        self.bus = set()
        self.fifo = ()
        self.irq = 0
        self.now = 0xfffffc00
        self.reg = bytearray(512)
        struct.pack_into("<II", self.reg, 0x28, 0xf20, 0xe0103)
        struct.pack_into("<I", self.reg, 0x3c, 4 << 16)
        struct.pack_into("<I", self.reg, 0x100, 4 << 24)
        struct.pack_into("<I", self.reg, 0x40, (1 << 21) | (1 << 18))

    @property
    def opens(self):
        return len(self.reads_by_open)

    @property
    def app_blocks(self):
        return set().union(*self.reads_by_open)

    def timer(self, cpu, off, size, data):
        assert off == 0x10 and size == 4
        self.now = (self.now + 5) & 0xffffffff
        return self.now

    def word(self, off):
        return struct.unpack_from("<I", self.reg, off)[0]

    def read(self, cpu, off, size, data):
        off -= 0x400 if self.sd else 0x600
        assert 0 <= off < 512
        assert 0 <= off < 512 and size == 4
        if off == 0x20:
            value = self.fifo[self.index]
            self.index += 1
            if self.index == 128:
                self.fifo = ()
                if self.remaining:
                    self.next_block()
                else:
                    self.irq |= 2
            return value
        if off == 0x24:
            return 0x01fb00f0 | (0x800 if self.fifo else 0)
        if off == 0x30:
            return self.irq
        return self.word(off)

    def write(self, cpu, off, size, value, data):
        off -= 0x400 if self.sd else 0x600
        assert 0 <= off < 512
        if off == 0x30:
            self.irq &= ~value
            return
        if off == 0x2f:
            self.resets.append(value)
            self.fifo = ()
            self.remaining = 0
            return
        if off == 0x2c:
            assert size == 2
            self.clocks.append(value)
            value |= (value & 1) << 1
        elif off == 0x0c:
            self.command(value)
            return
        else:
            assert off in (4, 8, 0x28, 0x34, 0x38, 0x3e)
        self.reg[off:off + size] = value.to_bytes(size, "little")

    def check_bus(self, cmd):
        assert self.word(0x3c) >> 16 == 0 and self.word(0x28) & 4 == 0
        clock = self.word(0x2c) & 0xffff
        if cmd == 0:
            self.width = self.high_speed = 0
        if cmd in (0, 1, 2, 3, 6, 7, 9):
            assert clock == 0x4007
        if cmd in (8, 17, 18):
            assert self.word(0x28) & 0x22 == self.width
        if cmd in (17, 18):
            self.bus.add((self.width, self.high_speed, clock))
            assert clock == self.transfer_clock

    def command(self, value):
        cmd = value >> 24
        self.commands.append(cmd)
        assert not self.irq and not self.fifo
        arg = self.word(8)
        self.check_bus(cmd)
        if self.count:
            assert cmd == 18
        struct.pack_into("<I", self.reg, 0x10, 0xc0ff8080 if cmd == 1 else 0x900)
        if cmd == 9:
            struct.pack_into("<II", self.reg, 0x18, 0x32123400, 0x00901200)
        self.irq = 1
        if self.sd:
            response = {8: 0x1aa, 55: 32, 41: 0xc0300000, 3: 0x12340000}
            struct.pack_into("<I", self.reg, 0x10, response.get(cmd, 0x900))
            if cmd == 9:
                struct.pack_into("<III", self.reg, 0x14, ((0x0747c000 // 1024) - 1) << 8, 0x32123400, 0x00401200)
            if cmd != 17:
                return
        if cmd == 6:
            assert arg in (0x03b70100, 0x03b70200, 0x03b90100)
            if arg == 0x03b90100:
                self.high_speed = 1
            else:
                self.width = {0x03b70100: 2, 0x03b70200: 32}[arg]
            self.irq |= 2
            return
        if cmd == 23:
            assert not self.sd and 2 <= arg <= 128 and value & 0xffff == 0
            self.count = arg
            return
        if cmd == 12:
            assert value & 0xc00000 == 0xc00000 and not self.sd
            self.irq |= 2
            return
        assert cmd in (0, 1, 2, 3, 7, 8, 9, 13, 17, 18)
        if cmd not in (8, 17, 18):
            return
        multi = cmd == 18
        assert multi == bool(self.count)
        assert value & 0xffff == (0x32 if multi else 0x10)
        self.remaining, self.count = self.count or 1, 0
        assert self.word(4) == (self.remaining << 16) | 512
        self.lba = arg
        if cmd != 8:
            self.reads += self.remaining
        self.next_block()

    def next_block(self):
        lba = self.lba
        self.remaining -= 1
        self.lba += 1
        # Payload clocks only. CPU and PHY latencies are not modelled.
        divider = 2 * (self.word(0x2c) >> 8 & 255)
        lanes = {0: 1, 2: 4, 32: 8}[self.width]
        ticks = 4096 * divider // lanes
        self.wire_ticks += ticks
        self.now = (self.now + ticks // 51) & 0xffffffff
        if self.commands[-1] == 8:
            assert lba == 0
            block = bytearray(512)
            block[192], block[196], block[185] = 7, 3, self.high_speed
            struct.pack_into("<I", block, 212, 0x0747c000)
        elif lba in self.blocks:
            block = self.blocks[lba]
        else:
            assert APP <= lba < APP + self.sectors
            block_no = (lba - APP) // 8  # 4 KiB ext4 blocks
            if self.fault and self.fault_block in (None, block_no):
                self.irq = 0x00608021
                return
            # Each ext4 open starts by reading the superblock at byte 1024.
            if lba == APP + 2:
                self.reads_by_open.append(set())
            self.reads_by_open[-1].add(block_no)
            start = (lba - APP) * 512
            block = self.disk[start:start + 512]
        self.fifo = struct.unpack("<128I", block)
        self.index = 0
        self.irq |= 32

    def check(self, trace=None, *, timed_out=False):
        reads = self.reads
        if trace is not None:
            assert int(trace[32], 16) == reads
        init = [0, 1, 2, 3, 9, 7, 13, 8]
        if self.sd:
            assert self.commands == [0, 8, 55, 41, 2, 3, 9, 7, 13] + [17] * reads
            assert self.clocks == [0, 0x4001, 0x4005, 0, 0x0401, 0x0405, 0, 0x0101]
        else:
            assert self.commands[:14] == init + [6, 13, 8, 6, 13, 8]
            assert self.commands[-8:] == init and not self.width and not self.high_speed
            assert self.bus == {(32, 1, 0x0107)}
            assert self.commands.count(23) == self.commands.count(18)
            for i, cmd in enumerate(self.commands):
                if cmd == 18:
                    assert self.commands[i-1] == 23 and self.commands[i+1] in (12, 13)
            assert self.commands.count(12) == int(self.fault and self.commands[-10] == 12)
            identify = [0, 0x4001, 0x4005]
            assert self.clocks == identify + [0, 0x0101, 0x0105] + identify + [0, 0x0101]
        assert self.resets == ([6] if self.fault or timed_out else [])
        assert not self.irq and not self.fifo
        assert self.word(0x28) == 0xf20 and self.word(0x3c) == 4 << 16
        assert self.word(0x2c) & 0xffff == 0x103
        assert self.word(0x34) == self.word(0x38) == 0
        if trace is None:
            return reads
        assert int(trace[21], 16) == int(not self.fault)
        assert [int(t, 16) for t in trace[30:32]] == [0x32, 1]
        if self.fault:
            assert int(trace[22], 16) in (17, 18) and trace[23] == b"00608021"
        return reads


def check_control(directory, image, initrd):
    """Compare the optional standalone USB control with the signed fixture."""
    path = directory / "release-control.img"
    original, public_ramdisk, tree = unpack(image)
    data = path.read_bytes()
    kernel, ramdisk, edited = unpack(data)
    assert kernel == original and ramdisk == initrd and ramdisk != public_ramdisk
    assert data[64:576] == image[64:576]

    def dts(blob):
        return subprocess.check_output(["dtc", "-qqq", "-s", "-I", "dtb", "-O", "dts"],
                                       input=blob).decode()

    marker = f'\t\tk0,probe = "0-{directory.name}";\n'
    result = dts(edited)
    assert result.count(marker) == 1 and result.replace(marker, "") == dts(tree)
    print("Release control matches the signed kernel, command and DTB plus the nonce")


def destinations(image):
    kernel, ramdisk, tree = unpack(image)
    _, _, rd, _, dt, end = staged_ranges(len(kernel), len(ramdisk), len(tree))
    return rd, dt, (end + 4095) & ~4095


def check_release(cpu, tmp, image, report, nonce, handoff, initrd, expected_digest, platform, *, full=False, result=None, scanout=False, profile=False, scenario=None, sample_source=None, processor=None):
    k, _, r, _, second, _, _, page, d = struct.unpack_from("<9I", image, 8)
    assert image[:8] == b"ANDROID!" and not second and page == 2048
    rd, dt, _ = destinations(image)
    ram = page + k + (-k % page)
    tree = ram + r + (-r % page)
    assert cpu.mem_read(KERNEL, k) == image[page:page + k]
    assert cpu.mem_read(rd, r) == image[ram:ram + r]
    assert cpu.mem_read(USB_INITRD, len(initrd)) == initrd != image[ram:ram + r]
    if report is None:
        address = dt
        length = struct.unpack(">I", cpu.mem_read(address + 4, 4))[0]
    else:
        digest, address, length = struct.unpack(">32sII", report)
        assert digest.hex() == expected_digest and address == dt
    assert d < length <= d + 16384
    blob = cpu.mem_read(address, length)
    assert struct.unpack_from(">II", blob) == (0xd00dfeed, length)
    assert blob[40:56] == image[tree + 40:tree + 56]
    path = tmp / "out.dtb"
    path.write_bytes(blob)

    dts = subprocess.check_output(["dtc", "-qqq", "-I", "dtb", "-O", "dts", path],
                                  text=True)
    chosen = dts.split("\n\tchosen {", 1)[1].split("\n\t};", 1)[0].strip().splitlines()
    args = image[64:576].split(b"\0", 1)[0].decode() + " " + platform
    start, end = rd, rd + r
    if handoff and not full:
        start, end = USB_INITRD, USB_INITRD + len(initrd)
    expected = [
        f'bootargs = "{args}";',
        f'linux,initrd-start = <{start:#x}>;',
        f'linux,initrd-end = <{end:#x}>;',
    ]
    if nonce is not None:
        expected.append(f'k0,probe = "1-{nonce}";')
    if profile:
        import sys
        sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools"))
        from app_profile import decode
        prop = chosen[len(expected)].strip()
        prefix = 'k0,trace = "'
        assert prop.startswith(prefix) and prop.endswith('";')
        stats = decode(prop[len(prefix):-2])
        assert stats["cmd17"] and stats["cmd18"]
        if sample_source is not None:
            sample = stats["ram_bench"]
            assert sample["bytes"] == min(sample_source, k)
            assert not stats["valid_for_speed"]
        else:
            assert "ram_bench" not in stats
            assert processor is not None
            state = dict(stats["processor"])
            scopes, use = state.pop("scopes"), state.pop("use")
            assert state == processor
            assert bool(scopes) == (use in ("icache", "icache+dcache"))
        retry = scenario == "read-error"
        assert stats["sessions"] == (2 if retry else 1)
        if scenario == "qualified":
            from emmc_modes import HS200_X8_HZ
            assert stats["mode"] == "hs200" and stats["hz"] == HS200_X8_HZ
            assert stats["valid_for_speed"] == (
                sample_source is None and stats["processor"]["use"] not in ("refused", "failed"))
        if retry:
            assert stats["failed_mode"] == "hs200" and stats["mode"] == "legacy" and stats["lanes"] == 1
            assert stats["failure_reason"] == "read" and not stats["valid_for_speed"]
        assert stats["phases_us"]["verify"] and stats["nested_pio_us"]["fifo"]
        expected.append(prop)
    if result is not None:
        assert len(result) == REPORT_BYTES and blob.count(result) == 1
        prop = chosen[len(expected)].strip()
        assert prop.startswith("k0,boot-result = <") and prop.endswith(">;")
        words = prop.split("<")[1][:-2].split()
        assert struct.pack(f">{len(result)//4}I", *(int(n, 0) for n in words)) == result
        expected.append(prop)
        if result[82] == 1:
            expected.append('stdout-path = "serial0:115200n8";')
    if scanout:
        assert chosen[len(expected)].strip().startswith("#address-cells =")
        chosen = chosen[:len(expected)]
    assert [line.strip() for line in chosen] == expected, (chosen, expected)


class IdleCard(Card):
    """Allow only the two reads that select the bus limits before a session."""
    EXPECTED = [0x100, 0x2c]  # Vendor clock, then clock and timeout control.

    def __init__(self, *args, **kwargs):
        super().__init__(*args, **kwargs)
        self.idle_reads = []

    def read(self, cpu, off, size, data):
        reg = off - 0x600
        self.idle_reads.append(reg)
        assert size == 4 and self.idle_reads == self.EXPECTED[:len(self.idle_reads)], hex(off)
        return self.word(reg)

    def write(self, cpu, off, size, value, data):
        raise AssertionError(f"SDMMC write at {off:#x} for a refused request")


def check_firmware(tree, incoming, nonce, embedded, payload_size):
    """Only the marker and diagnostic outputs may change in the EBT tree."""
    expected = bytearray(tree)
    expected[tree.index(b"0-" + nonce.encode() + b"\0")] = ord("1")
    if b"k0,entry-map\0" in tree:
        pos = output_offset(tree, b"k0,entry-map", 20)
        struct.pack_into(">5I", expected, pos, BASE, embedded, BASE + payload_size,
                         IN_TREE, len(tree))
    pos = tree.index(b"-------- " * 40)
    trace = incoming[pos:pos + 360]
    expected[pos:pos + 360] = trace
    pos = output_offset(tree, b"k0,verify", 40)
    report = incoming[pos:pos + 40]
    expected[pos:pos + 40] = report
    assert incoming == expected
    return trace.split(), report


def run(tmp, args, kernel, payload, tree, image, initrd, disk, case, raw, status,
        *, kit=KIT, digest=SHA256, ram=TWO_GIB, platform=None, split=False, fault_block=None):
    tree = firmware(tmp, tree, initrd, raw, status == 2, kit, split=split)
    cpu = Uc(UC_ARCH_ARM, UC_MODE_ARM)
    sd = getattr(args, "sd", False)
    refused = status != 1 or case == "ram-mismatch"
    card = (IdleCard if refused else Card)(disk, case == "io", fault_block, sd=sd)
    cpu.mmio_map(0x700b0000, 4096, card.read, None, card.write, None)
    memory = MemoryController(ram.window)
    if status == 1:
        # Leave it unmapped for malformed bootargs.
        memory.attach(cpu)
    cpu.mmio_map(0x60005000, 4096, card.timer, None, None, None)
    for addr, length in ((BASE, len(payload)), (IN_TREE, len(tree)), (0x60006000, 4096),
                         (0x7000e000, 4096), (KERNEL, STAGING_END - KERNEL)):
        cpu.mem_map(addr, (length + 4095) & ~4095)
    if split:
        # Distinguish an early refusal (untouched) from cleanup after a partial load.
        cpu.mem_write(KERNEL, b"\xa5" * (STAGING_END - KERNEL))
    else:
        cpu.mem_map(SCRATCH, 0x88000000 - SCRATCH)
    size = (len(initrd) + 4095) & ~4095
    cpu.mem_map(USB_INITRD, size)
    cpu.mem_write(USB_INITRD, initrd)
    cpu.mem_protect(USB_INITRD, size, UC_PROT_READ)
    cpu.mem_write(0x60006010, struct.pack("<I", 1 << 15))
    cpu.mem_write(0x60006164, struct.pack("<I", 14))
    if sd:
        cpu.mem_map(0x6000d000, 4096)
        cpu.mem_map(0x70003000, 4096)
        for addr, value in ((0x60006018, 32), (0x600061bc, 14), (0x6000d504, 4),
                            (0x700033e8, 32), (0x6000d404, 1), (0x6000d414, 1), (0x6000d424, 1)):
            cpu.mem_write(addr, struct.pack("<I", value))
    cpu.mem_write(BASE, payload)
    cpu.mem_write(IN_TREE, tree)
    cpu.reg_write(UC_ARM_REG_R1, 0x1234)
    cpu.reg_write(UC_ARM_REG_R2, IN_TREE)
    prefix = len(payload) - len(kernel)
    embedded = BASE + prefix
    assert prefix > STACK and payload[prefix - STACK:prefix] == bytes([STACK_FILL]) * STACK
    # Use native exits at both Linux entry points. Even an unexpected
    # fallback must stop before executing the first kernel instruction.
    cpu.ctl_exits_enabled(True)
    cpu.ctl_set_exits([embedded, KERNEL])
    cpu.emu_start(BASE, 0, timeout=180_000_000)
    incoming = cpu.mem_read(IN_TREE, len(tree))
    trace, report = check_firmware(tree, incoming, args.directory.name, embedded, len(payload))
    assert memory.reads == int(status == 1), (case, memory.reads)
    success = case in ("valid", "zero-padding", "ebt-length", "three-gib")
    direct = success and args.handoff
    pc = cpu.reg_read(UC_ARM_REG_PC)
    assert pc == (KERNEL if direct else embedded), (case, hex(pc), trace, report.hex())
    assert cpu.reg_read(UC_ARM_REG_R0) == 0 and cpu.reg_read(UC_ARM_REG_R1) == 0x1234
    assert cpu.reg_read(UC_ARM_REG_R2) == (TREE if direct else IN_TREE)
    assert cpu.mem_read(embedded, len(kernel)) == kernel
    assert cpu.mem_read(BASE, prefix - STACK + 64) == payload[:prefix - STACK + 64]
    assert cpu.mem_read(USB_INITRD, len(initrd)) == initrd
    info = [status, len(raw), len(raw.split(b"\0", 1)[0])]
    assert [int(t, 16) for t in trace[35:38]] == info, (case, trace)
    phase = 4 if success else 1
    if case == "archive" or case.startswith("corrupt-"):
        phase = 2
    if case == "rejected-args":
        phase = 3
    assert int(trace[39], 16) == phase, (case, trace)
    if success:
        check_release(cpu, tmp, image, report, args.directory.name, direct, initrd, digest,
                      platform or ram.platform,
                      full=getattr(args, "full", False))
    else:
        assert report == bytes(40)
    if refused:
        assert card.idle_reads == IdleCard.EXPECTED, (case, card.idle_reads)
        assert trace[21:35] == [b"--------"] * 14
        print(f"{case}: PC {pc:#x}, bootargs status {status}, no card session", flush=True)
        return set()
    reads = card.check(trace)
    early = case in ("wrong-version", "missing-manifest", "signature", "incompatible", "substitute",
                     "kit-mismatch", "unpinned", "missing-kit", "empty-kit", "short-kit", "long-kit")
    opens = 4 if split else 2
    if early:
        opens = 1
    if case == "io" and fault_block is None:
        opens = 0
    assert card.opens == opens, (case, card.opens)
    if split and not success:
        k, _, r, _, _, _, _, _, d = struct.unpack_from("<9I", image, 8)
        fill = b"\xa5" if early else b"\0"
        for address, length in ((KERNEL, k), (RAMDISK, r), (TREE, d + 16384)):
            assert cpu.mem_read(address, length) == fill * length, (case, hex(address))
    depth = int(trace[33], 16)
    assert 0 < depth <= STACK - 64
    print(f"{case}: PC {pc:#x}, {reads} sectors, {card.commands.count(17)} CMD17, {card.commands.count(18)} CMD18, {card.wire_ticks/51e6:.4f}s data, stack watermark {depth}/{STACK}", flush=True)
    return card.reads_by_open if split else card.app_blocks


def main(args):
    kernel, initrd, tree = sections(args.directory / "control.img")
    payload, other_initrd, other_tree = sections(args.directory / "k0.img")
    assert USB_INITRD + len(initrd) <= IN_TREE
    assert tree == other_tree and initrd == other_initrd and payload.endswith(kernel)
    manifest = Path(os.environ["K0_TEST_MANIFEST"]).read_bytes()
    archive = Path(os.environ["K0_TEST_ARCHIVE"]).read_bytes()
    assert len(archive) == 10_743_146 and hashlib.sha256(archive).hexdigest() == SHA256
    assert json.loads(json.loads(manifest)["payload"])["sha256"] == SHA256
    with zipfile.ZipFile(io.BytesIO(archive)) as package:
        image = package.read("boot.img")
    if args.control_only or (args.directory / "release-control.img").exists():
        check_control(args.directory, image, initrd)
    assert destinations(image) == (RAMDISK, TREE, STAGING_END)
    if args.control_only:
        return
    assert (b"k0,handoff\0" in tree) == args.handoff
    with tempfile.TemporaryDirectory() as work:
        tmp = Path(work)

        def exercise(case, disk, raw=BOOTARGS, status=1, ram=TWO_GIB):
            run(tmp, args, kernel, payload, tree, image, initrd, disk, case, raw, status, ram=ram)

        if args.sd:
            from ram_pair import overlay
            tree = overlay(tree, 'k0,boot-device = "sd";')
            disk = volume(tmp, manifest, archive)
            exercise("valid", disk)
            exercise("io", disk)
            return
        exercise("missing-manifest", volume(tmp / "no-manifest", None, archive))
        exercise("missing-archive", volume(tmp / "no-archive", manifest, None))
        disk = volume(tmp, manifest, archive)
        for case, raw, status in (
            ("no-bootargs", b"", 0),
            ("duplicate", BOOTARGS, 2),
            # Match EBT's observed length with no NUL or trailing space.
            ("ebt-length", BOOTARGS[:-1].rjust(937, b" "), 1),
            ("nonzero-tail", BOOTARGS + b"extra\0", 4),
            ("empty", b"\0", 5),
            ("bad-utf8", b"\xff\0", 5),
            ("zero-padding", BOOTARGS.ljust(1024, b"\0"), 1),
        ):
            exercise(case, disk, raw, status)
        for case, ram in (("three-gib", THREE_GIB), ("ram-mismatch", MISSING_BANK),
                          ("ram-mismatch", EXTRA_BANK), ("ram-mismatch", UNREADABLE)):
            exercise(case, disk, ram.bootargs, ram=ram)
        for case in ("io", "valid", "archive", "signature"):
            if case == "archive":
                # Keep the header and first image intact, change the package.
                sample = archive[-2048:-2032]
                assert disk.count(sample) == 1
                pos = disk.index(sample)
                disk[pos] ^= 1
            if case == "signature":
                # Alter one Base64 character, preserving syntax and file size.
                assert disk.count(manifest) == 1
                key = b'"signature": "'
                i = disk.index(manifest) + manifest.index(key) + len(key)
                disk[i] = ord("B") if disk[i] == ord("A") else ord("A")
            exercise(case, disk)
            if case == "archive":
                disk[pos] ^= 1


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--sd", action="store_true")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--handoff", action="store_true")
    mode.add_argument("--control-only", action="store_true",
                      help="require the standalone release control and skip ARM emulation")
    main(parser.parse_args())
