"""Run the packed RAM diagnostic on an ARM model and read its screen."""

import argparse
import gzip
import hashlib
import json
from pathlib import Path
import re
import struct
import subprocess
import sys
import tempfile
import zipfile

from unicorn import (
    UC_ARCH_ARM, UC_HOOK_MEM_READ, UC_HOOK_MEM_WRITE, UC_MODE_ARM, UC_PROT_READ, Uc,
)
from unicorn.arm_const import (
    UC_ARM_REG_CP_REG, UC_ARM_REG_PC, UC_ARM_REG_R0, UC_ARM_REG_R1, UC_ARM_REG_R2,
    UC_CPU_ARM_CORTEX_A15,
)

from arm_handoff import TREE_ERROR, check_alignment
from emmc import STACK_FILL
from emmc_tree import cells, node, splice
from logo import A, ACTIVATE, C, CAR, DC, MC, PMC, TIMEOUTS, TIMER, Head
from probe_image import unpack
from release import BASE, IN_TREE, USB_INITRD


ROOT = Path(__file__).resolve().parents[2]
PACKER = ROOT / "tools/mocha/ram_info.py"
SCANOUT_ERROR, DIAGNOSTIC = 6, 11  # boot::Error in the ARM entry ABI.
STUB_BYTES, STACK_BYTES, STACK_LIMIT = 64, 8 * 1024, 6 * 1024
UPDATE, REQUEST = 0x300, 3  # General state and window A.
EMEM_CFG = MC + 0x50
SCTLR = (15, 0, 0, 1, 0, 0, 0)

WIDTH, HEIGHT, SCALE = 1536, 2048, 6
CELL_WIDTH, CELL_HEIGHT = 6 * SCALE, 10 * SCALE
FRAME_BYTES = WIDTH * HEIGHT * 4
STAGING_END = 0x88000000
FIRST, SECOND = STAGING_END - FRAME_BYTES, STAGING_END - 2 * FRAME_BYTES
FULL_SIZE = HEIGHT << 16 | WIDTH

LOW, HIGH = "mem=2006M@2048M", "mem=1024M@4096M"
BOTH = f"{LOW} {HIGH}"
# Arguments of the firmware that must never reach the screen.
PRIVATE = ("tegra_fbmem=25296896@0xad012000 lp0_vec=2896@0xfdfff000 "
           "androidboot.serialno=TEST otf_key=0123456789abcdef")


def lines(banks, status, word=None, size=None, result=None):
    """The complete text of a frame. Without a word the register is not read."""
    text = ["k0 RAM diagnostic", "", "Firmware mem= arguments",
            *(f"  {bank}" for bank in banks), f"  {status}", "",
            "MC window (not installed DRAM)"]
    if word is None:
        return [*text, "  MC_EMEM_CFG reading..."]
    return [*text, f"  MC_EMEM_CFG 0x{word:08x}", f"  {size}", "",
            "Result", f"  {result}", "", "Stopped. Hold Power to switch off."]


def draw(text):
    """Draw the text again with the glyph table of k0 and nothing else from it."""
    source = (ROOT / "src/drivers/display/font.rs").read_text()
    source = source[source.index("const GLYPHS"):]
    glyphs = [[int(value, 16) for value in row]
              for row in re.findall(r"\[" + ", ".join([r"0x([0-9a-f]{2})"] * 7) + r"\], //", source)]
    assert len(glyphs) == 95 and len(set(map(tuple, glyphs))) == 95
    black, white = b"\0\0\0\xff", b"\xff" * 4
    pixels = bytearray(black * (WIDTH * HEIGHT))
    for row, line in enumerate(text, 1):
        for y in range(7 * SCALE):
            strip = b"".join((white if glyphs[ord(char) - 32][y // SCALE] & 16 >> x else black) * SCALE
                             for char in line for x in range(6))
            assert len(strip) <= (WIDTH - CELL_WIDTH) * 4
            start = ((row * CELL_HEIGHT + y) * WIDTH + CELL_WIDTH) * 4
            pixels[start:start + len(strip)] = strip
    return bytes(pixels)


class Screen(Head):
    """The display of the logo model with any number of full-screen frames."""

    def __init__(self, case, word, timeouts):
        super().__init__(case, b"")
        self.timeouts = TIMEOUTS.get(case, ()) if timeouts is None else timeouts
        self.reg[EMEM_CFG] = word
        self.config_reads = 0
        self.frames = []

    def window(self, address):
        size = {0x704: 0, 0x705: FULL_SIZE, 0x706: HEIGHT << 16 | WIDTH * 4,
                0x70a: WIDTH * 4, 0x800: address}
        return self.initial | {(A, reg): value for reg, value in size.items()}

    def frame(self, cpu):
        if not self.pending or not self.commits or len(self.commits) in self.timeouts:
            return
        self.active, self.armed, self.pending = self.armed, None, 0
        address = self.active[A, 0x800]
        if self.active != self.initial:
            assert self.active == self.window(address)
            self.frames.append((address, bytes(cpu.mem_read(address, FRAME_BYTES))))

    def read(self, cpu, off, size, base):
        if base + off == EMEM_CFG:
            self.config_reads += 1
            assert self.active == self.window(FIRST), "register read before the first frame"
        return super().read(cpu, off, size, base)

    def write(self, cpu, off, size, value, base):
        if base != DC or off != ACTIVATE * 4:
            super().write(cpu, off, size, value, base)
        elif value == UPDATE:
            self.armed, self.pending = self.shadow.copy(), 0
        else:
            assert value == REQUEST and self.armed == self.shadow and not self.pending
            self.pending = value
            self.commits.append(self.now)


def firmware_tree(tree, bootargs, initrd):
    """Replace the properties in /chosen that the bootloader writes."""
    start, _, props = node(tree, b"chosen")
    values = [(b"bootargs", value) for value in bootargs]
    if initrd is not None:
        values += [(b"linux,initrd-start", cells(initrd.start)), (b"linux,initrd-end", cells(initrd.stop))]
    blob = bytearray(tree)
    for name in (b"bootargs", b"linux,initrd-start", b"linux,initrd-end"):
        if name in props:
            pos = props[name]
            words = 3 + (struct.unpack_from(">I", tree, pos)[0] + 3) // 4
            blob[pos - 4:pos - 4 + 4 * words] = cells(*[4] * words)  # FDT_NOP
    strings, used = (struct.unpack_from(">I", blob, offset)[0] for offset in (12, 32))
    assert strings + used == len(blob)
    data = b""
    for name, value in values:
        data += cells(3, len(value), used) + value + bytes(-len(value) % 4)
        blob += name + b"\0"
        used += len(name) + 1
    struct.pack_into(">I", blob, 4, len(blob))
    struct.pack_into(">I", blob, 32, used)
    first = start + 4 + len(b"chosen\0\0")
    return splice(bytes(blob), first, first, data)


def exercise(image, *, bootargs=(BOTH,), word=0xc00, case="live", status=DIAGNOSTIC,
             frames=(), switches=(), timeouts=None, initrd=True, alignment=False, damage=False, dcache=False):
    program, ramdisk, tree = unpack(image)
    raw = [value if isinstance(value, bytes) else f"{value} {PRIVATE}".encode() for value in bootargs]
    tree = firmware_tree(tree, raw, range(USB_INITRD, USB_INITRD + len(ramdisk)) if initrd else None)
    if damage:
        tree = bytes(4) + tree[4:]
    cpu = Uc(UC_ARCH_ARM, UC_MODE_ARM)
    cpu.ctl_set_cpu_model(UC_CPU_ARM_CORTEX_A15)
    control = cpu.reg_read(UC_ARM_REG_CP_REG, SCTLR) & ~5 | (4 if dcache else 0)
    cpu.reg_write(UC_ARM_REG_CP_REG, (*SCTLR, control))
    control = cpu.reg_read(UC_ARM_REG_CP_REG, SCTLR)
    screen = Screen(case, word, timeouts)
    # Storage and every other device stay unmapped. An access to them faults.
    for base in (DC, CAR, TIMER, PMC, MC):
        cpu.mmio_map(base, 0x4000 if base == DC else 4096, screen.read, base, screen.write, base)
    for address, data in ((BASE, program), (IN_TREE, tree), (USB_INITRD, ramdisk)):
        cpu.mem_map(address, (len(data) + 4095) & ~4095)
        cpu.mem_write(address, data)
    cpu.mem_protect(USB_INITRD, (len(ramdisk) + 4095) & ~4095, UC_PROT_READ)
    cpu.mem_protect(IN_TREE, (len(tree) + 4095) & ~4095, UC_PROT_READ)
    cpu.mem_map(SECOND, STAGING_END - SECOND)
    if alignment:
        cpu.hook_add(UC_HOOK_MEM_READ | UC_HOOK_MEM_WRITE, check_alignment)
    cpu.reg_write(UC_ARM_REG_R1, 0xffffffff)
    cpu.reg_write(UC_ARM_REG_R2, IN_TREE)
    stub = BASE + len(program) - STUB_BYTES
    stop = BASE + program.index(struct.pack("<II", 0xe320f003, 0xeafffffd), 0, 256)
    cpu.ctl_exits_enabled(True)
    cpu.ctl_set_exits([stub, stop])
    cpu.emu_start(BASE, 0, timeout=300_000_000)

    assert cpu.reg_read(UC_ARM_REG_PC) == stop, (case, hex(cpu.reg_read(UC_ARM_REG_PC)))
    assert cpu.reg_read(UC_ARM_REG_CP_REG, SCTLR) == control
    assert cpu.mem_read(IN_TREE, len(tree)) == tree
    assert cpu.mem_read(stub, STUB_BYTES) == program[-STUB_BYTES:]
    if dcache:
        assert not screen.commits and not screen.gates
        return None
    assert (cpu.reg_read(UC_ARM_REG_R0), cpu.reg_read(UC_ARM_REG_R1)) == (status, 0), case
    stack = cpu.mem_read(stub - STACK_BYTES, STACK_BYTES)
    depth = len(stack.lstrip(bytes([STACK_FILL])))
    assert 0 < depth <= STACK_LIMIT, depth
    if status == TREE_ERROR:
        assert not screen.commits and not screen.gates
        return None

    # With another clock parent the check fails before the gate is opened.
    ungated = case in ("host-on", "other-parent")
    assert screen.gates == ([] if ungated else [0x320, 0x324]), case
    assert (screen.access, screen.header) == (0, C)
    expected = dict(zip((FIRST, SECOND), map(draw, frames)))
    assert [address for address, _ in screen.frames] == list(switches), case
    assert all(pixels == expected[address] for address, pixels in screen.frames), case
    assert screen.config_reads == (1 if switches else 0)
    # The controller keeps reading its last frame after the stop. Both frames
    # stay intact, so even a late switch cannot show anything else.
    last = screen.window(switches[-1]) if switches else screen.initial
    assert screen.active == last, case
    if switches:
        assert screen.shadow == last, case
    for address, pixels in expected.items():
        assert cpu.mem_read(address, FRAME_BYTES) == pixels, case
    print(f"{case} {word:#010x}: {len(screen.commits)} commits, status {status}, stack {depth}")
    return expected[switches[-1]] if switches else None


def report(image, banks, state, word, size, result, **options):
    frames = (lines(banks, state), lines(banks, state, word, size, result))
    options = {"switches": (FIRST, SECOND)} | options
    return exercise(image, word=word, frames=frames, **options)


def check_image(image, tree):
    """Check the container without the code that wrote it."""
    header = struct.unpack_from("<8s10I16s512s32s1024s", image)
    magic, kernel, kernel_at, initrd, initrd_at, second, second_at, tags, page, dt, unused = header[:11]
    name, cmdline, identity, extra = header[11:]
    assert (magic, page, second, second_at, unused) == (b"ANDROID!", 2048, 0, 0, 0)
    assert (kernel_at, initrd_at, tags) == (0x10008000, 0x12000000, 0x10000100)
    assert cmdline.rstrip(b"\0") == b"console=tty0" and not any(name) and not any(extra)
    program, ramdisk, packed = unpack(image)
    assert packed == tree and dt == struct.unpack_from(">I", tree, 4)[0]
    assert len(image) == 2048 + sum((size + 2047) // 2048 * 2048 for size in (kernel, initrd, dt))
    digest = hashlib.sha1()
    for part in (program, ramdisk, b"", packed):
        digest.update(part + struct.pack("<I", len(part)))
    assert identity == digest.digest() + bytes(12)
    assert BASE + len(program) < USB_INITRD and len(program) % 8 == 0
    archive = gzip.decompress(ramdisk)
    assert archive.startswith(b"070701") and archive.count(b"070701") == 1 and b"TRAILER!!!" in archive
    # The stub waits and has the header that the entry checks. No Linux follows.
    assert struct.unpack_from("<II", program, len(program) - STUB_BYTES) == (0xe320f003, 0xeafffffd)
    assert struct.unpack_from("<III", program, len(program) - STUB_BYTES + 36) == (0x016f2818, 0, STUB_BYTES)
    # The only CP15 write is the ICIALLU of the release exit, not used here.
    code = struct.unpack(f"<{len(program) // 4}I", program)
    writes = [word for word in code if word & 0xff100f10 == 0xee000f10]
    assert writes == [0xee073f15], [hex(word) for word in writes]


def check_packer(work, package, control, image):
    def run(source, name, archive=package):
        output = work / name
        command = [sys.executable, "-B", PACKER, archive, source, output]
        result = subprocess.run(command, capture_output=True, text=True)
        return result, output

    result, output = run(control, "again.img")
    assert result.returncode == 0, result.stderr
    assert output.read_bytes() == image, "the image does not match the package and control"
    assert result.stdout.split()[0] == hashlib.sha256(image).hexdigest()
    result, _ = run(control, "again.img")
    assert result.returncode and "already exists" in result.stderr

    data = control.read_bytes()
    tree = unpack(data)[2]
    at = data.rindex(tree)
    chosen = at + tree.index(cells(1) + b"chosen\0\0")
    broken = work / "broken.img"
    for offset, value, reason in (
            (0, b"X", "Android v0"), (24, b"\1", "Android v0"), (36, b"\0\x10", "Android v0"),
            (40, bytes(4), "Android v0"), (at, b"\0", "complete device tree"),
            (at + 40, b"\1", "reserve memory"), (chosen + 4, b"x", "/chosen"),
            (at + tree.rindex(b"\0", 0, -1) - 3, b"k0,", "k0 requests")):
        broken.write_bytes(data[:offset] + value + data[offset + len(value):])
        result, output = run(broken, "bad.img")
        assert result.returncode and reason in result.stderr, (reason, result.stderr)
        assert not output.exists()

    # The package itself cannot attach a kernel.
    with zipfile.ZipFile(package) as archive:
        assert set(archive.namelist()) == {"k0.json", "k0.template"}
        info, template = json.loads(archive.read("k0.json")), archive.read("k0.template")
    # An ordinary k0 would enter the stub, so its package must be refused.
    ordinary = work / "ordinary.zip"
    for features in (set(info["features"]) - {"ram-info"}, {*info["features"], "storage"}):
        with zipfile.ZipFile(ordinary, "w") as archive:
            archive.writestr("k0.json", json.dumps(info | {"features": sorted(features)}))
            archive.writestr("k0.template", template)
        result, output = run(control, "bad.img", ordinary)
        assert result.returncode and "MODULES=ram-info" in result.stderr, result.stderr
        assert not output.exists()
    result = subprocess.run([sys.executable, "-I", package, control, work / "kernel.bin"],
                            capture_output=True, text=True)
    assert result.returncode and not (work / "kernel.bin").exists()


def main(args):
    image = args.image.read_bytes()
    check_image(image, unpack(args.control.read_bytes())[2])
    with tempfile.TemporaryDirectory() as work:
        check_packer(Path(work), args.package, args.control, image)

    two, three = "Layout for 2048 MiB", "Layout for 3072 MiB"
    unknown, bad_value = "Unknown layout", "Unsupported value"
    capture = report(image, (LOW, HIGH), three, 0xc00, "Size 3072 MiB", "Match", alignment=True)
    if args.capture:
        args.capture.write_bytes(capture)
    report(image, (LOW,), two, 0x800, "Size 2048 MiB", "Match", bootargs=(LOW,))
    report(image, (LOW,), two, 0xc00, "Size 3072 MiB", "Mismatch", bootargs=(LOW,))
    report(image, (LOW, HIGH), three, 0x800, "Size 2048 MiB", "Mismatch", case="host-on")
    report(image, (LOW, HIGH), three, 0xffffffff, "Not readable", "Cannot compare")
    for word in (0, 0x2000, 0x80000c00, 0x4c00):
        report(image, (LOW, HIGH), three, word, bad_value, "Cannot compare")
    extra = "mem=1M@5120M"
    for bootargs, banks, state in (
            ((f"{HIGH} {LOW}",), (HIGH, LOW), unknown),
            ((f"{LOW} {LOW}",), (LOW, LOW), unknown),
            ((f"{BOTH} {extra}",), (LOW, HIGH, extra), unknown),
            ((f"{BOTH} {extra} {extra} {extra}",), (LOW, HIGH, extra, extra), "Too many mem= arguments"),
            ((f"{LOW} mem=1024M",), (LOW,), "Unknown mem= format"),
            ((f"{LOW} mem=4294967296M@4096M",), (LOW,), "Unknown mem= format"),
            (("quiet",), (), "No mem= argument"),
            ((), (), "No bootargs"),
            ((BOTH, BOTH), (), "Repeated bootargs"),
            ((BOTH.encode() + b"\0x",), (), "Damaged bootargs"),
            ((BOTH.encode() + b" " + b"x" * 1000,), (), "Bootargs can be cut")):
        report(image, banks, state, 0xc00, "Size 3072 MiB", "Cannot compare", bootargs=bootargs)
    # The line can end with or without a NUL.
    for end in (b"", b"\0"):
        report(image, (LOW, HIGH), three, 0xc00, "Size 3072 MiB", "Match", bootargs=(BOTH.encode() + end,))

    for case in ("other-parent", "inactive", "mode", "translated", "pending-window", "second",
                 "address", "format", "stride", "dsi-a-off", "dsi-b-reset", "busy", "show-timeout"):
        exercise(image, case=case, status=SCANOUT_ERROR)
    exercise(image, status=SCANOUT_ERROR, initrd=False)
    # The second switch fails. The return to the first frame works at once,
    # on the second attempt or not at all.
    for timeouts, switches in (((2,), (FIRST, FIRST)), ((2, 3), (FIRST, FIRST)), ((2, 3, 4), (FIRST,))):
        report(image, (LOW, HIGH), three, 0xc00, "Size 3072 MiB", "Match", case="stuck-restore",
               status=SCANOUT_ERROR, timeouts=timeouts, switches=switches)
    exercise(image, status=TREE_ERROR, damage=True)
    exercise(image, dcache=True)
    print("RAM diagnostic verified,", hashlib.sha256(image).hexdigest())


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path)
    parser.add_argument("control", type=Path)
    parser.add_argument("image", type=Path)
    parser.add_argument("--capture", type=Path, help="save the 1536 x 2048 RGBA result for 3 GiB")
    main(parser.parse_args())
