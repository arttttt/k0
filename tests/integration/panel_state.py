"""Replay a read-only --panel-state probe on the Mocha firmware path."""

import argparse
from dataclasses import dataclass
from pathlib import Path
import struct
import tempfile

from unicorn import Uc, UC_ARCH_ARM, UC_MODE_ARM, UC_PROT_READ
from unicorn.arm_const import (
    UC_CPU_ARM_CORTEX_A15, UC_ARM_REG_PC, UC_ARM_REG_R0, UC_ARM_REG_R1, UC_ARM_REG_R2,
)

from emmc_tree import node
from logo import ACCESS, ACTIVATE, CAR, DC, DISP1, HEADER, HOST1X, Head, PMC, TIMER
from probe_image import sections
from release import BASE, BOOTARGS, IN_TREE, USB_INITRD, chosen_overlay


GPIO, APB, MUX = 0x6000d000, 0x70000000, 0x70003000
DSI = (0x54300000, 0x54400000)
WORDS = (0x0b, 0x10, 0x15, 0x53, 0x54, 0x55)

@dataclass(frozen=True)
class Pin:
    port: int
    bit: int
    mux: int


# Independent register expectations for the four Mocha trace slots.
RESET = Pin(port=0x10c, bit=3, mux=0x21c)  # PH3
VSP = Pin(port=0x200, bit=4, mux=0x24c)  # PI4
VSN = Pin(port=0x408, bit=2, mux=0x2e4)  # PS2
BACKLIGHT_IO = Pin(port=0x60c, bit=4, mux=0x29c)  # PBB4
TRACE_PINS = (RESET, VSP, VSN, BACKLIGHT_IO)
TRISTATE = {"reset-tristate": RESET, "vsp-tristate": VSP, "vsn-tristate": VSN,
            "backlight-tristate": BACKLIGHT_IO}

LP_A, LP_B = 1 << 19, 1 << 20
DIS, SOR = 1 << 18, 1 << 17
NO_DC = ("dc-off", "dc-reset", "dis-off", "host-reset", "host-stuck")
NO_DSI = ("dsi-a-off", "dsi-b-off", "dsi-a-reset", "dsi-b-reset", "sor-off",
          "lp-a-off", "lp-b-off", "lp-unknown", "plld-unlocked", "plld-bypass", "plld-off",
          "plld-output-off", "mux-off")
RUNNING = ("live", "host-on", "backlight-low", "backlight-tristate", "inputs-disabled")
CASES = (*RUNNING, "busy", "inactive", "active-stopped", "mode", "shadow-mode", "reset-low",
         "reset-tristate", "vsp-tristate", "vsn-tristate", "vsp-floating", "vsn-muxed", "stream-off", "same-half", "link-error", *NO_DC, *NO_DSI)


class Panel(Head):
    def __init__(self, case):
        super().__init__(case, None)
        self.dc = case not in NO_DC
        self.dsi = self.dc and case not in NO_DSI
        self.seen = set()
        self.reg.update({
            PMC + 0x438: (DIS | SOR) & ~{"dis-off": DIS, "sor-off": SOR}.get(case, 0),
            CAR + 0x04: {"dc-reset": DISP1, "host-reset": HOST1X}.get(case, 0),
            CAR + 0x364: (LP_A | LP_B) & ~{"lp-a-off": LP_A, "lp-b-off": LP_B}.get(case, 0),
            CAR + 0x620: 10,
            CAR + 0x624: (7 if case == "lp-unknown" else 6) << 29,
            CAR + 0xd0: 0 if case == "plld-off" else 1 << 30,
            CAR + 0xdc: 0 if case == "plld-output-off" else 1 << 30,
            APB + 0x820: 0 if case == "mux-off" else 2,
        })
        if case == "plld-bypass":
            self.reg[CAR + 0xd0] |= 1 << 31
        if case == "plld-unlocked":
            self.reg[CAR + 0xdc] |= 1 << 22
        if case == "dc-off":
            self.reg[CAR + 0x10] &= ~DISP1
        if case == "active-stopped":
            self.active[0x032] = 0  # Snapshot sees continuous mode in the shadow bank.
        if case == "shadow-mode":
            self.shadow[0x409] = self.original_shadow[0x409] = 0x07000600
        self.original_active = self.active.copy()
        levels = dict.fromkeys(TRACE_PINS, 7 if case == "inputs-disabled" else 0xf)
        if case == "reset-low":
            levels[RESET] &= ~4
        if case == "vsp-floating":
            levels[VSP] &= ~2
        if case == "vsn-muxed":
            levels[VSN] &= ~1
        if case == "backlight-low":
            levels[BACKLIGHT_IO] = 3
        self.pins = []
        for pin in TRACE_PINS:
            for i in range(4):
                # Set unrelated pins high whenever the selected bit is clear.
                mask = 1 << pin.bit
                value = mask if levels[pin] & (1 << i) else 0xff ^ mask
                self.reg[GPIO + pin.port + i * 0x10] = value
            mux = 0x10 if TRISTATE.get(case) == pin else 0x0a
            self.reg[MUX + pin.mux] = mux
            self.pins.append(levels[pin] | mux << 8)
        self.links = [[1, 0x3032, 0, 1, start, 0x03000300] for start in (0, 768)]
        if case == "same-half":
            self.links[1][4] = 0
        if case == "stream-off":
            self.links[0][1] = 0
        if case == "link-error":
            self.links[1][2] = 0x100
        for base, values in zip(DSI, self.links):
            self.reg.update({base + 4 * word: val for word, val in zip(WORDS, values)})
        self.before = self.reg.copy()
        self.selector = self.access, self.header, self.pending

    def attach(self, cpu):
        # Leave storage, framebuffer, memory controller and all other devices unmapped.
        for base in (DC, CAR, TIMER, PMC, GPIO, APB, MUX, *DSI):
            cpu.mmio_map(base, 0x4000 if base == DC else 4096,
                         self.read, base, self.write, base)

    def read(self, cpu, off, size, base):
        if base == DC:
            assert self.dc, (self.case, "unexpected DC read")
        if base in DSI:
            assert self.dsi and self.reg[CAR + 0x10] & HOST1X, (self.case, hex(base + off))
        self.seen.add(base + off)
        return super().read(cpu, off, size, base)

    def write(self, cpu, off, size, value, base):
        # Head handles only HOST1X set/clear on CAR. Do not allow even a
        # transient DC commit, GPIO write or DSI command.
        assert base == CAR or (self.dc and base == DC and off == 4 * ACCESS), (
            self.case, "forbidden MMIO write", hex(base + off))
        super().write(cpu, off, size, value, base)
        if self.case == "host-stuck":
            self.reg[CAR + 0x10] &= ~HOST1X

    def check(self, trace):
        gated = self.case == "host-stuck" or (self.dc and self.case != "host-on")
        assert self.gates == ([0x320, 0x324] if gated else []), self.case
        assert self.before == self.reg and self.selector == (self.access, self.header, self.pending)
        assert self.active == self.original_active and self.shadow == self.original_shadow
        assert not self.commits and self.armed is None
        required = {GPIO + pin.port + i * 0x10 for pin in TRACE_PINS for i in range(4)}
        required.update(MUX + pin.mux for pin in TRACE_PINS)
        if self.dc:
            snapshot = (0x032, 0x036, ACCESS, ACTIVATE, HEADER, 0x402, 0x409, 0x4e4)
            required.update(DC + 4 * word for word in snapshot)
        if self.dsi:
            required.update(base + 4 * word for base in DSI for word in WORDS)
        assert required <= self.seen, (self.case, required - self.seen)

        assert len(trace) == 40
        expected = [b"--------"] * 40

        def words(start, values):
            for i, value in enumerate(values, start):
                expected[i] = f"{value:08x}".encode()

        def registers(start, addresses):
            assert set(addresses) <= self.seen
            words(start, (self.before[addr] for addr in addresses))

        registers(0, [CAR + 0x10, CAR + 4, CAR + 0x14, CAR + 0x18, PMC + 0x438, CAR + 0x164])
        registers(7, [CAR + 8, CAR + 12, CAR + 0x364, CAR + 0xd0, APB + 0x820])
        if self.dc:
            words(12, [self.initial[0x032], self.initial[0x036], self.access, self.pending, self.header,
                       self.initial[0x402], self.shadow[0x409], self.initial[0x4e4]])
        words(21, self.pins)
        if self.dsi:
            words(25, self.links[0] + self.links[1])
        words(37, [int(self.case in RUNNING)])
        registers(38, [CAR + 0xdc])
        words(39, [0x0700000a if self.case == "lp-unknown" else 0x0600000a])
        assert int(trace[6], 16) != int(trace[20], 16)
        expected[6], expected[20] = trace[6], trace[20]
        for i, (actual, wanted) in enumerate(zip(trace, expected)):
            assert actual == wanted, (self.case, i, actual, wanted)


def exercise(case, kernel, payload, initrd, tree, nonce):
    cpu = Uc(UC_ARCH_ARM, UC_MODE_ARM)
    cpu.ctl_set_cpu_model(UC_CPU_ARM_CORTEX_A15)
    head = Panel(case)
    head.attach(cpu)
    for addr, data in ((BASE, payload), (IN_TREE, tree), (USB_INITRD, initrd)):
        cpu.mem_map(addr, (len(data) + 4095) & ~4095)
        cpu.mem_write(addr, data)
    cpu.mem_protect(USB_INITRD, (len(initrd) + 4095) & ~4095, UC_PROT_READ)
    cpu.reg_write(UC_ARM_REG_R1, 0x1234)
    cpu.reg_write(UC_ARM_REG_R2, IN_TREE)
    entry = BASE + len(payload) - len(kernel)
    cpu.emu_start(BASE, entry, count=10_000_000)
    assert cpu.reg_read(UC_ARM_REG_PC) == entry, case
    assert cpu.reg_read(UC_ARM_REG_R0) == 0 and cpu.reg_read(UC_ARM_REG_R1) == 0x1234
    assert cpu.reg_read(UC_ARM_REG_R2) == IN_TREE
    assert cpu.mem_read(entry, len(kernel)) == kernel
    assert cpu.mem_read(USB_INITRD, len(initrd)) == initrd

    incoming = cpu.mem_read(IN_TREE, len(tree))
    expected = bytearray(tree)
    expected[tree.index(b"0-" + nonce.encode() + b"\0")] = ord("1")
    pos = tree.index(b"-------- " * 40 + b"\0")
    trace = incoming[pos:pos + 360]
    expected[pos:pos + 360] = trace
    assert incoming == expected, case
    head.check(trace.split())
    print(f"{case}: panel state checked, embedded Linux entry")


def main(pair):
    kernel, initrd, tree = sections(pair / "control.img")
    payload, other_initrd, other_tree = sections(pair / "k0.img")
    assert tree == other_tree and initrd == other_initrd and payload.endswith(kernel)
    with tempfile.TemporaryDirectory() as work:
        tree = chosen_overlay(Path(work), tree, initrd, BOOTARGS)
    _, _, props = node(tree, b"chosen")
    assert struct.unpack_from(">I", tree, props[b"k0,display"] + 8)[0] == 4
    for case in CASES:
        exercise(case, kernel, payload, initrd, tree, pair.name)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("pair", type=Path)
    main(parser.parse_args().pair)
