"""Replay a Mocha --logo probe through scanout, restore and Linux entry."""

import argparse
from pathlib import Path
import struct
import tempfile

from unicorn import Uc, UC_ARCH_ARM, UC_MODE_ARM, UC_PROT_READ
from unicorn.arm_const import (
    UC_ARM_REG_CP_REG, UC_ARM_REG_PC, UC_ARM_REG_R0, UC_ARM_REG_R1, UC_ARM_REG_R2,
    UC_CPU_ARM_CORTEX_A15,
)

from emmc_tree import node
from probe_image import sections
from release import BASE, BOOTARGS, IN_TREE, USB_INITRD, chosen_overlay


DC, CAR, MC, PMC, TIMER = 0x54200000, 0x60006000, 0x70019000, 0x7000e000, 0x60005000
DISP1, HOST1X = 1 << 27, 1 << 28
ACCESS, ACTIVATE, HEADER = 0x040, 0x041, 0x042
A, B, C = 0x10, 0x20, 0x40
LENGTH = 512 * 1088 * 4
STAGING_END = 0x88000000
ADDRESS = STAGING_END - LENGTH
POSITION, SIZE = (896 << 16) | 512, (1088 << 16) | 512
DISPLAY_INFO = 2
SMMU_CONFIG, CLIENT_GATES, DC_ASID = 0x010, 0x228, 0x240
ASID_ENABLE = 1 << 31
LINE_STRIDE, STRIDE_ALIGNMENT = 0x70a, 64
REGS = (0x700, 0x701, 0x703, 0x704, 0x705, 0x706, 0x707, 0x708,
        0x709, LINE_STRIDE, 0x716, 0x800, 0x806, 0x808, 0x80b, 0x80d)
EBT = (0x40000000, 0, 13, 0, 0x08000600, 0x08001800, 0x800, 0x800,
       0x10001000, 0x0c001800, 0x01000000, 0xad012000, 0, 0, 0x10, 0)
# Commit numbers that time out. All other updates take effect on a frame edge.
TIMEOUTS = {"show-timeout": (1,), "retry-restore": (2,), "stuck-restore": (2, 3)}


class Head:
    def __init__(self, case, raw):
        self.case, self.raw = case, raw
        self.gates, self.commits, self.now = [], [], 0
        self.shown = self.capture = self.armed = None
        self.access, self.header, self.pending = 0, C, 3 if case == "busy" else 0
        self.reg = {
            CAR + 0x04: 0, CAR + 0x08: 1 << 16 if case == "dsi-a-reset" else 0,
            CAR + 0x0c: 1 << 18 if case == "dsi-b-reset" else 0,
            CAR + 0x10: DISP1 | (HOST1X if case == "host-on" else 0),
            CAR + 0x14: 0 if case == "dsi-a-off" else 1 << 16,
            CAR + 0x18: 0 if case == "dsi-b-off" else 1 << 18,
            CAR + 0x164: 14, PMC + 0x438: 1 << 18,
            PMC + 0x42c: 0,  # CLAMP_STATUS
            CAR + 0x180: 4 << 29,  # HOST1X from PLLP_OUT0
            CAR + 0xa0: 0x48000000, CAR + 0xac: 1 << 18,  # fixed PLLP
            CAR + 0x138: 0 if case == "other-parent" else 2 << 29,  # DISP1 from PLLD_OUT0
            CAR + 0xd0: 0x4802840c, CAR + 0xdc: 0x40400910,  # locked PLLD
            MC + SMMU_CONFIG: 0xffffffff, MC + CLIENT_GATES: 0xffffffff,
            MC + DC_ASID: ASID_ENABLE if case == "translated" else 0,
        }
        self.initial = {
            0x032: 0 if case == "inactive" else 0x20, 0x036: 0x50155,
            0x402: 1 << 29, 0x409: 0x08000500 if case == "mode" else 0x08000600,
            0x4e4: 0, (B, 0x700): 1 << 30 if case == "second" else 0, (C, 0x700): 0,
        }
        self.initial.update({(A, reg): value for reg, value in zip(REGS, EBT)})
        if case == "display-info":
            # Use distinct samples so any trace slot permutation is observable.
            for offset in (SMMU_CONFIG, CLIENT_GATES, DC_ASID):
                self.reg[MC + offset] = offset
            for reg in REGS:
                self.initial[A, reg] = reg
        if case == "address":
            self.initial[A, 0x800] += 4096
        if case == "format":
            self.initial[A, 0x703] = 12
        if case == "stride":
            self.initial[A, LINE_STRIDE] += STRIDE_ALIGNMENT
        self.active = self.initial.copy()
        self.shadow = self.initial.copy()
        if case == "pending-window":
            self.shadow[A, 0x800] += 4096
        self.original_shadow = self.shadow.copy()
        self.final = self.initial
        self.logo = self.initial | {(A, 0x704): POSITION, (A, 0x705): SIZE,
                                    (A, 0x706): (1088 << 16) | 2048,
                                    (A, 0x70a): 2048, (A, 0x800): ADDRESS}

    def frame(self, cpu):
        if not self.pending or not self.commits or len(self.commits) in TIMEOUTS.get(self.case, ()):
            return
        self.active, self.armed, self.pending = self.armed, None, 0
        if self.active == self.logo:
            self.shown = self.now
            self.capture = bytes(cpu.mem_read(self.active[A, 0x800], len(self.raw)))
            assert self.capture == self.raw
        else:
            assert self.active == self.final
            if self.shown is not None:
                if self.final == self.initial:
                    assert self.now - self.shown >= 3_000_000
                assert cpu.mem_read(self.logo[A, 0x800], len(self.raw)) == self.capture

    def key(self, reg):
        return (self.header, reg) if reg >= 0x700 else reg

    def read(self, cpu, off, size, base):
        assert size == 4 and off % 4 == 0
        if base == TIMER:
            assert off == 0x10
            self.now += 10_000
            if self.now // 16667 != (self.now - 10_000) // 16667:
                self.frame(cpu)
            return (0xffff0000 + self.now) & 0xffffffff
        if base != DC:
            return self.reg[base + off]
        assert self.reg[CAR + 0x10] & HOST1X
        reg = off // 4
        if reg in (ACCESS, ACTIVATE, HEADER):
            return (self.access, self.pending, self.header)[reg - ACCESS]
        return (self.active if self.access else self.shadow)[self.key(reg)]

    def write(self, cpu, off, size, value, base):
        assert size == 4 and off % 4 == 0
        if base == CAR:
            assert off in (0x320, 0x324) and value == HOST1X
            self.gates.append(off)
            if off == 0x320:
                self.reg[CAR + 0x10] |= HOST1X
            else:
                self.reg[CAR + 0x10] &= ~HOST1X
            return
        assert base == DC and self.reg[CAR + 0x10] & HOST1X
        reg = off // 4
        if reg == ACCESS:
            assert value in (0, 1)
            self.access = value
        elif reg == HEADER:
            assert value in (A, B, C)
            self.header = value
        elif reg == ACTIVATE:
            if value == 0x300:
                self.armed = self.shadow.copy()
                self.pending = 0
                return
            assert value == 3 and self.armed == self.shadow
            assert self.armed == (self.final if self.commits else self.logo), self.case
            if self.pending:
                raise AssertionError("ACT_REQ without a fresh update")
            self.pending = value
            self.commits.append(self.now)
        else:
            assert self.case in ("live", "host-on", *TIMEOUTS), (self.case, hex(reg))
            assert self.access == 0 and (reg == 0x4e4 or (self.header == A and reg in REGS))
            self.shadow[self.key(reg)] = value

    def check(self, trace):
        if self.case == "other-parent":
            assert not self.gates and not self.commits and self.capture is None
            assert trace[7] == b"00000004" and trace[12:20] == [b"--------"] * 8
            return
        assert self.gates == ([] if self.case == "host-on" else [0x320, 0x324]), self.case
        assert (self.access, self.header) == (0, C) and self.shadow == self.original_shadow
        assert self.active == (self.logo if self.case == "stuck-restore" else self.initial)
        if self.case == "display-info":
            assert not self.commits and self.capture is None
            assert [int(x, 16) for x in trace[21:]] == [SMMU_CONFIG, CLIENT_GATES, DC_ASID, *REGS]
            return
        if self.case == "translated":
            assert [int(x, 16) for x in trace[21:24]] == [0xffffffff, 0xffffffff, ASID_ENABLE]
        if self.case in ("live", "host-on", *TIMEOUTS):
            assert [int(x, 16) for x in trace[12:20]] == [
                0x20, 0x50155, 0, 0, C, 0x20000000, 0x08000600, 0]
            assert [int(x, 16) for x in trace[21:24]] == [0xffffffff, 0xffffffff, 0]
            assert len(self.commits) == (3 if self.case in ("retry-restore", "stuck-restore") else 2)
            for n in TIMEOUTS.get(self.case, ()):
                assert (self.commits + [self.now])[n] - self.commits[n - 1] >= 100_000
            assert (self.capture is None) == (self.case == "show-timeout")
            if self.shown is not None:
                assert self.commits[1] - self.shown >= 3_000_000
            report = [int(x, 16) for x in trace[30:35]]
            assert int(trace[35], 16) == 10_000  # One modeled timer tick.
            assert report[:3] == [ADDRESS, POSITION, SIZE]
            assert report[3] == int(self.case != "stuck-restore")
            assert report[4] == (3 if self.shown is not None else 1)
        else:
            assert not self.commits and self.capture is None
            assert all(slot in (b"--------", b"00000000") for slot in trace[30:36])


def exercise(case, kernel, payload, tree, initrd, nonce, raw):
    _, _, props = node(tree, b"chosen")
    if case == "display-info":
        tree = bytearray(tree)
        struct.pack_into(">I", tree, props[b"k0,display"] + 8, DISPLAY_INFO)
        tree = bytes(tree)
    if case == "no-initrd":
        tree = bytearray(tree)
        for name in (b"linux,initrd-start", b"linux,initrd-end"):
            pos = props[name] - 4
            tree[pos:pos + 16] = struct.pack(">4I", 4, 4, 4, 4)  # FDT_NOP
        tree = bytes(tree)
    cpu = Uc(UC_ARCH_ARM, UC_MODE_ARM)
    cpu.ctl_set_cpu_model(UC_CPU_ARM_CORTEX_A15)
    sctlr = (15, 0, 0, 1, 0, 0, 0)
    control = cpu.reg_read(UC_ARM_REG_CP_REG, sctlr) & ~5
    cpu.reg_write(UC_ARM_REG_CP_REG, (*sctlr, control | (4 if case == "dcache" else 0)))
    head = Head(case, raw)
    for base in (DC, CAR, TIMER, PMC, MC):
        cpu.mmio_map(base, 0x4000 if base == DC else 4096, head.read, base, head.write, base)
    for addr, data in ((BASE, payload), (IN_TREE, tree), (USB_INITRD, initrd)):
        cpu.mem_map(addr, (len(data) + 4095) & ~4095)
        cpu.mem_write(addr, data)
    cpu.mem_protect(USB_INITRD, (len(initrd) + 4095) & ~4095, UC_PROT_READ)
    if case not in ("no-initrd", "dcache", "translated"):
        cpu.mem_map(ADDRESS, LENGTH)
    cpu.reg_write(UC_ARM_REG_R1, 0x1234)
    cpu.reg_write(UC_ARM_REG_R2, IN_TREE)
    embedded = BASE + len(payload) - len(kernel)
    stop = BASE + payload.index(struct.pack("<II", 0xe320f003, 0xeafffffd), 0, 256)
    cpu.ctl_exits_enabled(True)
    cpu.ctl_set_exits([embedded, stop])
    cpu.emu_start(BASE, 0, timeout=10_000_000)
    if case == "dcache":
        assert cpu.reg_read(UC_ARM_REG_PC) == stop
        assert cpu.mem_read(IN_TREE, len(tree)) == tree and not head.commits
        return None
    halted = case == "stuck-restore"
    pc = cpu.reg_read(UC_ARM_REG_PC)
    assert pc == (stop if halted else embedded), (case, hex(pc))
    if not halted:
        assert cpu.reg_read(UC_ARM_REG_R0) == 0 and cpu.reg_read(UC_ARM_REG_R1) == 0x1234
        assert cpu.reg_read(UC_ARM_REG_R2) == IN_TREE
    assert cpu.mem_read(embedded, len(kernel)) == kernel
    assert cpu.mem_read(USB_INITRD, len(initrd)) == initrd
    incoming = cpu.mem_read(IN_TREE, len(tree))
    expected = bytearray(tree)
    marker = tree.index(b"0-" + nonce.encode() + b"\0")
    expected[marker] = ord("1")
    pos = props[b"k0,trace"] + 8
    assert tree[pos:pos + 361] == b"-------- " * 40 + b"\0"
    expected[pos:pos + 360] = incoming[pos:pos + 360]
    assert expected == incoming, case
    trace = incoming[pos:pos + 360].split()
    assert len(trace) == 40
    head.check(trace)
    print(f"{case}: {len(head.commits)} commits, {'stopped' if halted else 'embedded kernel'}")
    return head.capture


def main(args):
    kernel, initrd, tree = sections(args.pair / "control.img")
    payload, other_initrd, other_tree = sections(args.pair / "k0.img")
    assert tree == other_tree and initrd == other_initrd and payload.endswith(kernel)
    raw = args.raw_rgba.read_bytes()
    assert len(raw) == 512 * 2048 * 4
    row = 512 * 4
    raw = raw[896 * row:1984 * row]
    with tempfile.TemporaryDirectory() as work:
        tree = chosen_overlay(Path(work), tree, initrd, BOOTARGS)
    _, _, props = node(tree, b"chosen")
    assert struct.unpack_from(">I", tree, props[b"k0,display"] + 8)[0] == 3
    for case in ("display-info", "live", "host-on", "other-parent", "inactive", "mode", "translated", "pending-window",
                 "second", "address", "format", "stride", "no-initrd", "dcache",
                 "dsi-a-off", "dsi-b-off", "dsi-a-reset",
                 "dsi-b-reset", "busy", *TIMEOUTS):
        capture = exercise(case, kernel, payload, tree, initrd, args.pair.name, raw)
        if case == "live" and args.capture:
            black = b"\0\0\0\xff" * 512
            args.capture.write_bytes(black * 896 + capture + black * 64)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("pair", type=Path)
    parser.add_argument("raw_rgba", type=Path)
    parser.add_argument("--capture", type=Path)
    main(parser.parse_args())
