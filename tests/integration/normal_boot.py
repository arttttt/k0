"""Exercise ordinary handoff and compare a combined display and release probe."""

import argparse
import io
import os
from pathlib import Path
import struct
import tempfile
import zipfile

from unicorn import Uc, UC_ARCH_ARM, UC_MODE_ARM, UC_PROT_READ
from unicorn.arm_const import (
    UC_ARM_REG_CP_REG, UC_ARM_REG_PC, UC_ARM_REG_R0, UC_ARM_REG_R1, UC_ARM_REG_R2,
    UC_CPU_ARM_CORTEX_A15,
)

from entry_cpu import PWRGATE_STATUS
import logo
from probe_image import sections
import recovery
import release
from release import BASE, IN_TREE, KERNEL, SCRATCH, USB_INITRD


WATCHDOG_STOP = 8  # boot::Error::Watchdog in the ARM return ABI
PROCESSOR_STOP = 10  # boot::Error::Processor
# Two regions need one first level and up to four second levels.
TABLE_BYTES, TABLE_ALIGNMENT = 0x4000 + 4 * 0x400, 0x4000


def check_entry(payload):
    """Run the firmware entry with no writable RAM and no mapped peripherals."""
    for name, mask in (("MMU", 1), ("D-cache", 4)):
        cpu = Uc(UC_ARCH_ARM, UC_MODE_ARM)
        cpu.ctl_set_cpu_model(UC_CPU_ARM_CORTEX_A15)
        # Model SCTLR reads directly. Enabling translation in Unicorn itself
        # would fault on the very first instruction before testing the guard.
        from unicorn import UC_HOOK_CODE
        from unicorn.arm_const import UC_ARM_REG_R3
        cpu.mem_map(BASE, 4096)
        cpu.mem_write(BASE, payload[:4096])
        from unicorn import UC_PROT_EXEC
        cpu.mem_protect(BASE, 4096, UC_PROT_READ | UC_PROT_EXEC)
        mrc = BASE + payload.index(struct.pack("<I", 0xee113f10), 0, 64)
        stop = BASE + payload.index(struct.pack("<II", 0xe320f003, 0xeafffffd), 0, 256)
        def control(machine, address, size, data):
            machine.reg_write(UC_ARM_REG_R3, mask)
            machine.reg_write(UC_ARM_REG_PC, address + size)
        cpu.hook_add(UC_HOOK_CODE, control, begin=mrc, end=mrc)
        cpu.emu_start(BASE, stop, count=24)
        assert cpu.reg_read(UC_ARM_REG_PC) == stop, name

    # Resume at the board_main return site with the same status produced
    # by the trial ARM model on uncertain START or an unsuccessful close.
    cpu = Uc(UC_ARCH_ARM, UC_MODE_ARM)
    cpu.mem_map(BASE, 4096)
    cpu.mem_write(BASE, payload[:4096])
    after = payload.index(struct.pack("<I", 0xe3510000), 0, 128)
    cpu.reg_write(UC_ARM_REG_R0, WATCHDOG_STOP)
    cpu.reg_write(UC_ARM_REG_R1, 0)
    cpu.emu_start(BASE + after, stop, count=8)
    assert cpu.reg_read(UC_ARM_REG_PC) == stop


PANEL_WIDTH, PANEL_HEIGHT = 1536, 2048
WINDOW_OPTIONS, COLOR_DEPTH, LINE_STRIDE, START_ADDR = 0x700, 0x703, 0x70a, 0x800
PANEL_STRIDE = PANEL_WIDTH * 4
PANEL_BASE = logo.STAGING_END - PANEL_STRIDE * PANEL_HEIGHT


def full_screen(frame):
    assert len(frame) == logo.LENGTH
    black = b"\0\0\0\xff"
    screen = bytearray(black * (PANEL_WIDTH * PANEL_HEIGHT))
    for row in range(1088):
        at = (896 + row) * PANEL_STRIDE + 512 * 4
        screen[at:at+2048] = frame[row*2048:(row+1)*2048]
    return bytes(screen)


class BootDisplay(logo.Head):
    """Keep the logo across storage and check the final ownership decision."""

    def __init__(self, case, frame, memory):
        super().__init__(case, frame)
        self.memory = memory
        if len(frame) == PANEL_STRIDE * PANEL_HEIGHT:
            self.logo = self.initial | {(logo.A, LINE_STRIDE): PANEL_STRIDE,
                                        (logo.A, START_ADDR): PANEL_BASE}
        self.final = self.initial | {(logo.A, WINDOW_OPTIONS): 0}

        self.unconfirmed = False
        self.reset = []
        self.reg.update({recovery.PMC: 0, recovery.PMC + 0x50: 0})

    def write(self, cpu, off, size, value, base):
        if base == logo.PMC:
            assert size == 4 and base + off in (recovery.PMC, recovery.PMC + 0x50)
            self.reset.append((base + off, value))
            self.reg[base + off] = value
            return
        super().write(cpu, off, size, value, base)

    # Use the card's finer timer tick outside a DC commit.
    def read(self, cpu, off, size, base):
        if base == logo.MC and off == release.EMEM_CFG:
            return self.memory.read(cpu, off, size, None)
        if self.unconfirmed and self.shown and base == logo.DC and off == 4 * COLOR_DEPTH:
            # One unreadable format register when qualifying the full frame.
            self.unconfirmed = False
            return 0xffffffff
        if base == logo.TIMER and (self.shown or self.case == "inactive") and not self.pending:
            self.now += 5
            return (0xffff0000 + self.now) & 0xffffffff
        return super().read(cpu, off, size, base)


INVALID_INITRD = ("missing-initrd", "only-start", "only-end", "duplicate-boundary",
                  "empty-initrd", "reversed-initrd", "staging-overlap", "tree-overlap", "outside-ram")


def invalid_initrd(tree, case):
    start, end = b"linux,initrd-start\0", b"linux,initrd-end\0"
    assert tree.count(start) == tree.count(end) == 1
    if case == "duplicate-boundary":
        return tree.replace(start, end.ljust(len(start), b"\0"))
    for name, keep in ((start, "only-end"), (end, "only-start")):
        if case in ("missing-initrd", keep):
            tree = tree.replace(name, b"other" + name[len("linux"):])
    bounds = {
        "empty-initrd": (USB_INITRD, USB_INITRD),
        "reversed-initrd": (USB_INITRD + 1, USB_INITRD),
        "staging-overlap": (KERNEL, KERNEL + 1),
        "tree-overlap": (IN_TREE, IN_TREE + 1),
        "outside-ram": (1, 2),
    }
    if case in bounds:
        strings = struct.unpack_from(">I", tree, 12)[0]
        for name, value in zip((start, end), bounds[case]):
            offset = tree.index(name, strings) - strings
            header = struct.pack(">III", 3, 4, offset)
            assert tree.count(header) == 1
            pos = tree.index(header) + len(header)
            tree = tree[:pos] + struct.pack(">I", value) + tree[pos+4:]
    return tree


def exercise(tmp, pair, image, disk, case, frame, *, marked=False, split=False, full=False,
             result=None, fault_block=None, label="APP", display_case="live", model=None, keep_frame=False, profile=False,
             ram_bench=False, entry_cpu=None, caches="off", admitted=False, ram=release.TWO_GIB, raw=None):
    kernel, initrd, tree = sections(pair / "control.img")
    payload, other_initrd, other_tree = sections(pair / "k0.img")
    if marked or case == "valid":
        check_entry(payload)
    assert payload.endswith(kernel) and tree == other_tree and initrd == other_initrd
    on_disk = b"k0,signed-plan\0" in tree
    assert b"k0,handoff\0" in tree and (b"k0,manifest\0" in tree) != on_disk
    assert (b"k0,kernel-version\0" in tree) == (full and not on_disk)
    assert (b"k0,display\0" in tree) == (frame is not None)
    for name in (b"k0,probe", b"k0,trace", b"k0,verify"):
        assert (name + b"\0" in tree) == marked
    raw = ram.bootargs if raw is None else raw
    memory = release.MemoryController(ram.window)
    tree = release.chosen_overlay(tmp, tree, initrd, raw)
    if case in INVALID_INITRD:
        tree = invalid_initrd(tree, case)
    cpu = Uc(UC_ARCH_ARM, UC_MODE_ARM)
    cpu.ctl_set_cpu_model(UC_CPU_ARM_CORTEX_A15)
    card = model if model is not None else release.Card(disk, case == "io", fault_block, label=label)
    halted = case == "stuck-restore"
    fullscreen = frame is not None and on_disk
    if fullscreen:
        frame = full_screen(frame)
    address = PANEL_BASE if fullscreen else logo.ADDRESS

    outside = entry_cpu.outside if entry_cpu is not None else lambda access: access

    def write(cpu, off, size, value, data):
        if frame is not None and display_case != "inactive" and off == 0x60c:
            assert head.active == head.logo
            if not card.commands:
                assert head.now - head.shown < 100_000
                if display_case == "lost-clock":
                    head.reg[logo.CAR + 0x10] &= ~logo.DISP1
        card.write(cpu, off, size, value, data)

    cpu.mmio_map(0x700b0000, 4096, outside(card.read), None, outside(write), None)
    if frame is not None:
        sctlr = (15, 0, 0, 1, 0, 0, 0)
        cpu.reg_write(UC_ARM_REG_CP_REG, (*sctlr, cpu.reg_read(UC_ARM_REG_CP_REG, sctlr) & ~5))
        initial = "live" if display_case in ("lost-clock", "unconfirmed") else display_case
        head = BootDisplay(case if case in logo.TIMEOUTS else initial, frame, memory)
        head.unconfirmed = display_case == "unconfirmed"
        head.reg[logo.CAR + 0x10] |= 1 << 15
        # The display model supplies a locked PLLP. SDMMC4 now samples
        # its drive group and pinmux. Unrouted inputs forbid fast timings.
        apb_misc, pinmux = 0x70000000, 0x70003000
        for base in (apb_misc, pinmux):
            cpu.mem_map(base, 4096, UC_PROT_READ)
        for base in (logo.DC, logo.CAR, logo.TIMER, logo.PMC, logo.MC):
            cpu.mmio_map(base, 0x4000 if base == logo.DC else 4096,
                         outside(head.read), base, outside(head.write), base)
        if entry_cpu is not None:
            head.reg[logo.PMC + PWRGATE_STATUS] = entry_cpu.partitions
    else:
        memory.attach(cpu, outside)
        cpu.mmio_map(logo.TIMER, 4096, outside(card.timer), None, None, None)
        cpu.mem_map(logo.CAR, 4096)
        if marked or entry_cpu is not None:
            cpu.mem_map(logo.PMC, 4096)
        if entry_cpu is not None:
            cpu.mem_write(logo.PMC + PWRGATE_STATUS, struct.pack("<I", entry_cpu.partitions))
        cpu.mem_write(logo.CAR + 0x10, struct.pack("<I", 1 << 15))
        cpu.mem_write(logo.CAR + 0x164, struct.pack("<I", 14))
        if model is not None:
            model.setup_car(cpu, logo.CAR)
    for base, data in ((BASE, payload), (IN_TREE, tree), (USB_INITRD, initrd)):
        size = (len(data) + 4095) & ~4095
        cpu.mem_map(base, size)
        cpu.mem_write(base, data)
        if base == USB_INITRD or (base == IN_TREE and not marked and (result is None or case == 'valid')):
            cpu.mem_protect(base, size, UC_PROT_READ)
    _, dt, end = release.destinations(image)
    cpu.mem_map(KERNEL, end - KERNEL)
    rejected = case in ("late-timeout", "failed-close")
    if rejected:
        assert split
        cpu.mem_write(KERNEL, b"\xa5" * (end - KERNEL))
    if not split:
        cpu.mem_map(SCRATCH, logo.STAGING_END - SCRATCH)
    elif frame is not None:
        cpu.mem_map(address, len(frame))
    if split and caches == "dcache" and admitted:
        # The translation tables take the end of staging below a frame. After
        # a refusal this memory stays unmapped, so taking it would fault.
        top = address if frame is not None else logo.STAGING_END
        tables = (top - TABLE_BYTES) & ~(TABLE_ALIGNMENT - 1)
        cpu.mem_map(tables, top - tables)
    cpu.reg_write(UC_ARM_REG_R1, 0x1234)
    cpu.reg_write(UC_ARM_REG_R2, IN_TREE)
    embedded = BASE + len(payload) - len(kernel)
    stop = BASE + payload.index(struct.pack("<II", 0xe320f003, 0xeafffffd), 0, 256)
    if entry_cpu is not None:
        entry_cpu.attach(cpu, payload[:embedded - BASE], BASE)
    cpu.ctl_exits_enabled(True)
    cpu.ctl_set_exits([embedded, KERNEL, stop])
    # Watch only the first destination sector. A global hook would also
    # instrument every memory access made by the signature and hash code.
    watch_fifo = profile and case == "valid" and model is None and frame is None
    if watch_fifo:
        from collections import deque
        from arm_handoff import check_alignment
        from unicorn import UC_HOOK_MEM_WRITE
        sector_bytes, word_bytes = 512, 4
        stores = deque(maxlen=sector_bytes // word_bytes)

        def observe_store(cpu, access, addr, size, value, data):
            check_alignment(cpu, access, addr, size, value, data)
            stores.append((addr - KERNEL, size, value))

        cpu.hook_add(UC_HOOK_MEM_WRITE, observe_store, begin=KERNEL, end=KERNEL+sector_bytes-1)
    cpu.emu_start(BASE, 0, timeout=180_000_000)
    # One read for every release request with usable arguments.
    assert memory.reads == int(bool(raw)), (case, memory.reads)
    if watch_fifo:
        # Initialization precedes the FIFO transfer. Only the final writes
        # can supply the signed image bytes.
        first = release.unpack(image)[0][:sector_bytes]
        assert list(stores) == [(off, word_bytes, struct.unpack_from("<I", first, off)[0])
                                for off in range(0, sector_bytes, word_bytes)]
    if entry_cpu is not None:
        entry_cpu.check(cpu, caches, admitted, case == "valid")
        if entry_cpu.stuck:
            # The release is verified, but SCTLR still differs at the exit.
            assert cpu.reg_read(UC_ARM_REG_PC) == stop
            assert cpu.reg_read(UC_ARM_REG_R0) == PROCESSOR_STOP and card.commands
            print(f"{case}: SCTLR not restored, no Linux entry")
            return set()
    incoming = cpu.mem_read(IN_TREE, len(tree))
    stack = cpu.mem_read(embedded - release.STACK, release.STACK)
    depth = len(stack.lstrip(bytes([release.STACK_FILL])))
    assert 0 < depth <= release.STACK - 64
    trace = report = nonce = None
    if marked:
        nonce = pair.name
        trace, report = release.check_firmware(tree, incoming, nonce, embedded, len(payload))
        if frame is not None:
            assert int(trace[38], 16) == 2
        if case == "cleanup-error":
            assert int(trace[39], 16) == 1 and report == bytes(40)
        else:
            assert int(trace[39], 16) == 4
        assert 0 < int(trace[33], 16) <= depth
    elif result is not None and case != "valid":
        offset = release.output_offset(tree, b"k0,boot-result", len(result))
        assert incoming == tree[:offset] + result + tree[offset+len(result):], (
            incoming[offset:offset+len(result)].hex(), result.hex())
    else:
        assert incoming == tree
    assert cpu.mem_read(embedded, len(kernel)) == kernel
    pc = cpu.reg_read(UC_ARM_REG_PC)
    if frame is not None and (display_case == "lost-clock" or case == "recovery"):
        assert head.capture == frame and cpu.mem_read(address, len(frame)) == frame
        assert head.active == head.shadow == head.logo and len(head.commits) == 1
        assert pc == stop and card.commands
        if case == "recovery":
            assert cpu.reg_read(UC_ARM_REG_R0) == 7
            assert head.reset == [(recovery.PMC + 0x50, recovery.BOOTLOADER), (recovery.PMC, 16)]
        else:
            assert cpu.reg_read(UC_ARM_REG_R0) == 6 and not head.reset
        print(f"{case}: {display_case}, no Linux entry, recovery={bool(head.reset)}")
        return
    if frame is not None:
        assert not head.reset and not head.unconfirmed
    if frame is not None and display_case == "inactive":
        assert not head.commits and head.capture is None and head.active == head.initial
        assert head.shadow == head.initial and card.commands
    elif keep_frame:
        assert fullscreen and pc == KERNEL
        assert head.capture == frame and cpu.mem_read(address, len(frame)) == frame
        assert head.active == head.shadow == head.logo and len(head.commits) == 1
        assert (head.access, head.header) == (0, logo.C) and not head.pending
        assert head.gates == [0x320, 0x324]
    elif frame is not None:
        assert head.capture == frame and head.gates == [0x320, 0x324] * 2
        assert head.shadow == head.final and (head.access, head.header) == (0, logo.C)
        assert cpu.mem_read(address, len(frame)) == frame
        assert len(head.commits) == (3 if case in logo.TIMEOUTS else 2)
        if halted:
            assert pc == stop and head.active == head.logo and card.commands
            print("Unconfirmed disable stops after staging and before Linux")
            return
        assert head.active == head.final
    direct = case in ("valid", "retry-restore")
    assert pc == (KERNEL if direct else embedded), (case, hex(pc))
    assert cpu.reg_read(UC_ARM_REG_R0) == 0 and cpu.reg_read(UC_ARM_REG_R1) == 0x1234
    final_tree = cpu.reg_read(UC_ARM_REG_R2)
    assert final_tree == (dt if direct else IN_TREE), hex(final_tree)
    if rejected:
        ranges = release.staged_ranges(*map(len, release.unpack(image)))
        for start, limit in zip(ranges[::2], ranges[1::2]):
            assert cpu.mem_read(start, limit - start) == bytes(limit - start), (case, hex(start))
    if case == "bad-firmware" or case in INVALID_INITRD:
        assert not card.commands and not card.reads
        return set()
    reads = card.check(trace)
    if direct:
        release.check_release(cpu, tmp, image, report, nonce, True, initrd, release.SHA256,
                              ram.platform, full=full, result=result, scanout=keep_frame, profile=profile,
                              scenario=model.name if profile and model else None,
                              sample_source=len(kernel) if ram_bench else None,
                              processor=entry_cpu.record(caches, admitted) if entry_cpu else None)
        if fullscreen:
            output = tmp / "out.dtb"
            if keep_frame:
                from framebuffer import check_output
                check_output(output, result)
            else:
                blob = output.read_bytes()
                assert b"framebuffer@" not in blob and b"simple-framebuffer" not in blob
    mode = "marked" if marked else "read-only DTB"
    if result is not None and not direct:
        mode = "embedded with K0BR"
    timing = f"{card.wire_ticks/51e6:.4f}s data" if model is None else model.name
    print(f"{case}: PC {pc:#x}, {reads} sectors, {card.commands.count(17)} CMD17, {card.commands.count(18)} CMD18, {timing}, {mode}, stack watermark {depth}/{release.STACK}", flush=True)
    return card.app_blocks


def main(args):
    archive = Path(os.environ["K0_TEST_ARCHIVE"]).read_bytes()
    manifest = Path(os.environ["K0_TEST_MANIFEST"]).read_bytes()
    with zipfile.ZipFile(io.BytesIO(archive)) as package:
        image = package.read("boot.img")
    with tempfile.TemporaryDirectory() as work:
        tmp = Path(work)
        disk = release.volume(tmp, manifest, archive)
        if args.logo:
            raw = args.logo.read_bytes()
            assert len(raw) == 512 * 2048 * 4
            frame = raw[896 * 2048:1984 * 2048]
            for case in ("valid", "io", "retry-restore", "stuck-restore"):
                exercise(tmp, args.pair, image, disk, case, frame, full=args.kit_handoff)
            if args.marked_pair:
                exercise(tmp, args.marked_pair, image, disk, "valid", frame, marked=True, full=args.kit_handoff)
        else:
            for case in ("valid", "io"):
                exercise(tmp, args.pair, image, disk, case, None, full=args.kit_handoff)
            assert disk.count(manifest) == 1
            index = disk.index(manifest) + manifest.index(b'"signature": "') + len(b'"signature": "')
            disk[index] = ord("A") if disk[index] != ord("A") else ord("B")
            exercise(tmp, args.pair, image, disk, "signature", None, full=args.kit_handoff)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("pair", type=Path)
    parser.add_argument("--kit-handoff", action="store_true", help="expect the signed kit's initramfs")
    parser.add_argument("--logo", type=Path, help="full reference RGBA from tools/logo.py")
    parser.add_argument("--marked-pair", type=Path, help="also check --logo --handoff with tracing")
    main(parser.parse_args())
