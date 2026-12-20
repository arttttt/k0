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
POWER, CONTROL, STATUS, GANGED, START, SIZE = 0x0b, 0x10, 0x15, 0x53, 0x54, 0x55
WORDS = (POWER, CONTROL, STATUS, GANGED, START, SIZE)
HALF = 768
RGB888_VIDEO = 0x3032


@dataclass
class Link:
    start: int
    power: int = 1
    control: int = RGB888_VIDEO
    status: int = 0
    ganged: int = 1
    size: int = HALF << 16 | HALF

    def words(self):
        return self.power, self.control, self.status, self.ganged, self.start, self.size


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
DSIA, DSIB = 1 << 16, 1 << 18
POWER_STATUS, CLAMP = PMC + 0x438, PMC + 0x42c
RESET_L, RESET_H, RESET_U = CAR + 4, CAR + 8, CAR + 12
GATES_L, GATES_H, GATES_U, GATES_W = CAR + 0x10, CAR + 0x14, CAR + 0x18, CAR + 0x364
PLLD, MISC = CAR + 0xd0, CAR + 0xdc
HOST_SOURCE, PLLP, P_MISC = CAR + 0x180, CAR + 0xa0, CAR + 0xac
HOST_PLLP = 4 << 29
P_OVERRIDE, P_LOCK_DETECT = 1 << 28, 1 << 18
DC_SOURCE = CAR + 0x138
PLLD_OUT0 = 2 << 29
SOURCE_A, SOURCE_B = CAR + 0x620, CAR + 0x624
PAD = APB + 0x820
BYPASS, ENABLE, REF_OFF, LOCK, ALT_SOURCE = 1 << 31, 1 << 30, 1 << 29, 1 << 27, 1 << 25
SLOW, CLOCK, DIV_RESET, LOCK_DETECT = 1 << 31, 1 << 30, 1 << 23, 1 << 22
DSIB_MODE = 1 << 1
MODE = 2048 << 16 | 1536

# Captured 44f2cc2b fields. Neither clamps nor DSI registers were recorded.
ENTRY = {
    GATES_L: 0x88408131, RESET_L: 0, GATES_H: 0x834100c5, GATES_U: 0x01f42a02,
    POWER_STATUS: 0x01fec15f, RESET_H: 0x0c000000, RESET_U: 0, GATES_W: 0x083000fc,
    PLLD: 0x4802840c, MISC: 0x40400910, PAD: DSIB_MODE,
    SOURCE_A: 6 << 29, SOURCE_B: 12,  # reconstructed from packed sources
}
ENTRY_MUX = {RESET: 0x26, VSP: 0x26, VSN: 0x24, BACKLIGHT_IO: 0x24}

NO_DC_BASE = ("dc-off", "dc-reset", "dis-off", "host-reset", "host-stuck", "dis-clamped",
         "power-unreadable", "gates-unreadable")
PLL_FAULTS = {
    "plld-unlocked": (PLLD, LOCK), "plld-bypass": (PLLD, BYPASS),
    "plld-off": (PLLD, ENABLE), "plld-reference": (PLLD, REF_OFF),
    "alternate": (PLLD, ALT_SOURCE), "plld-output-off": (MISC, CLOCK),
    "plld-divider-reset": (MISC, DIV_RESET), "slow-mode": (MISC, SLOW),
    "no-lock-detect": (MISC, LOCK_DETECT),
}
HOST_FAULTS = {
    "pllp-unlocked": (PLLP, LOCK), "pllp-bypass": (PLLP, BYPASS),
    "pllp-off": (PLLP, ENABLE), "pllp-no-reference": (PLLP, REF_OFF),
    "pllp-detect": (P_MISC, P_LOCK_DETECT),
}
HOST_PARENTS = {"host-pllm": 0, "host-pllc": 2, "host-parent-unknown": 7}
AFTER_GATE = {"pllp-after-gate": (PLLP, LOCK), "clamp-after-gate": (CLAMP, DIS), "pll-after-gate": (PLLD, LOCK),
              "power-after-gate": (POWER_STATUS, DIS)}
NO_DC = (*NO_DC_BASE, *HOST_FAULTS, *HOST_PARENTS, "pllp-unreadable", "source-off", *AFTER_GATE, *(c for c in PLL_FAULTS if c != "alternate"))
AFTER_DC = {"late-pllp": (PLLP, LOCK), "late-lock-loss": (PLLD, LOCK), "late-dis": (POWER_STATUS, DIS), "late-display-gate": (GATES_L, DISP1),
            "late-host-reset": (RESET_L, HOST1X), "late-source": (DC_SOURCE, PLLD_OUT0)}
CHANGES = {"late-reset": (RESET_U, DSIB), "late-clamp": (CLAMP, SOR),
           "late-gate": (GATES_H, DSIA)}
NO_DSI = ("dsi-a-off", "dsi-b-off", "dsi-a-reset", "dsi-b-reset", "sor-off", "sor-clamped",
          "busy", "inactive", "active-stopped", "mode", "shadow-mode", "selector-active",
          "mux-off", "pad-unreadable", "dsia-unreadable", "alternate", *CHANGES, *AFTER_DC)
RUNNING = ("live", "pllp-override", "host-divider", "host-on", "backlight-low", "backlight-tristate", "inputs-disabled",
           "lp-a-off", "lp-b-off", "lp-both-off", "lp-unknown", "pad-other-fields", "entry-44f2cc2b")
CASES = (*RUNNING, "reset-low", "reset-tristate", "vsp-tristate", "vsn-tristate", "vsp-floating",
         "vsn-muxed", "stream-off", "same-half", "swapped", "link-error", "invalid-power",
         "invalid-ganged", *NO_DC, *NO_DSI)


# Expected skip fields follow the published wire format.
SKIP = {
    1: {"dc-off", "dc-reset", "host-reset", "gates-unreadable"},
    2: {"dis-off", "sor-off", "power-unreadable", "power-after-gate", "late-dis"},
    3: {"dis-clamped", "sor-clamped", "clamp-after-gate", "late-clamp"},
    4: {"source-off", "alternate", "late-source"},
    5: (set(PLL_FAULTS) - {"alternate"}) | {"late-lock-loss", "pll-after-gate"},
    6: {"host-stuck", "late-display-gate", "late-host-reset"},
    8: {"dsi-a-off", "dsi-b-off", "dsi-a-reset", "dsi-b-reset", "dsia-unreadable",
        "late-reset", "late-gate"},
    9: {"mux-off", "pad-unreadable"},
    10: {"inactive", "busy", "selector-active", "mode", "shadow-mode"},
    11: {"active-stopped"},
    16: {"host-pllm"},
    18: {"host-pllc"},
    24: {"pllp-unreadable"},
    25: {"pllp-bypass"},
    26: {"pllp-off"},
    27: {"pllp-no-reference"},
    28: {"pllp-detect"},
    29: {"pllp-unlocked", "pllp-after-gate", "late-pllp"},
    23: {"host-parent-unknown"},
}
assert set.union(*SKIP.values()) == set(NO_DC) | set(NO_DSI)


class Panel(Head):
    def __init__(self, case):
        super().__init__(case, None)
        self.dc = case not in NO_DC
        self.expect_links = self.dc and case not in NO_DSI
        self.changed = False
        self.host_on_at = None
        self.seen = set()
        self.reg.update({
            POWER_STATUS: (DIS | SOR) & ~{"dis-off": DIS, "sor-off": SOR}.get(case, 0),
            CLAMP: {"dis-clamped": DIS, "sor-clamped": SOR}.get(case, 0),
            RESET_L: {"dc-reset": DISP1, "host-reset": HOST1X}.get(case, 0),
            GATES_W: {"lp-a-off": LP_B, "lp-b-off": LP_A, "lp-both-off": 0}.get(case, LP_A | LP_B),
            SOURCE_A: 10,
            SOURCE_B: (7 if case == "lp-unknown" else 6) << 29,
            PLLD: ENTRY[PLLD], MISC: ENTRY[MISC],
            PAD: 0 if case == "mux-off" else DSIB_MODE,
        })
        if case in (*NO_DC, *NO_DSI):
            self.reg[GATES_W] = 0
        if case == "entry-44f2cc2b":
            self.reg.update(ENTRY)
        if case == "pad-other-fields":
            self.reg[PAD] |= 1  # unrelated pad selection
        if case == "selector-active":
            self.access = 1
        if case == "source-off":
            self.reg[DC_SOURCE] = 0
        if case in HOST_PARENTS:
            self.reg[HOST_SOURCE] = HOST_PARENTS[case] << 29
        if case == "host-divider":
            self.reg[HOST_SOURCE] |= 2
        if case == "pllp-override":
            self.reg[PLLP] |= P_OVERRIDE
        if case == "pllp-unreadable":
            self.reg[P_MISC] = 0xffffffff
        faults = PLL_FAULTS | HOST_FAULTS
        if case in faults:
            reg, bit = faults[case]
            self.reg[reg] ^= bit
        for failure, reg in [("power-unreadable", POWER_STATUS), ("gates-unreadable", GATES_L),
                             ("dsia-unreadable", GATES_H), ("pad-unreadable", PAD)]:
            if case == failure:
                self.reg[reg] = 0xffffffff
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
            if case == "entry-44f2cc2b":
                mux = ENTRY_MUX[pin]
            self.reg[MUX + pin.mux] = mux
            self.pins.append(levels[pin] | mux << 8)
        a, b = Link(start=0), Link(start=HALF)
        if case == "same-half":
            b.start = 0
        if case == "swapped":
            a.start, b.start = b.start, a.start
        if case == "stream-off":
            a.control = 0
        if case == "link-error":
            b.status = 1 << 8
        if case == "invalid-power":
            a.power = 0xffffffff
        if case == "invalid-ganged":
            b.ganged = 0xffffffff
        self.links = a.words(), b.words()
        for base, values in zip(DSI, self.links):
            self.reg.update({base + 4 * word: val for word, val in zip(WORDS, values)})
        self.before = self.reg.copy()
        self.selector = self.access, self.header, self.pending

    def attach(self, cpu):
        # Leave storage, framebuffer, memory controller and all other devices unmapped.
        for base in (DC, CAR, TIMER, PMC, GPIO, APB, MUX, *DSI):
            cpu.mmio_map(base, 0x4000 if base == DC else 4096,
                         self.read, base, self.write, base)

    def powered(self, mask):
        return (self.reg[POWER_STATUS] != 0xffffffff and self.reg[POWER_STATUS] & mask == mask
                and self.reg[CLAMP] & mask == 0)

    def clocked(self, gates, reset, mask):
        return (self.reg[gates] != 0xffffffff and self.reg[gates] & mask == mask
                and self.reg[reset] & mask == 0)

    def can_read_dc(self):
        return (self.powered(DIS) and self.clocked(GATES_L, RESET_L, HOST1X | DISP1)
                and self.reg[HOST_SOURCE] >> 29 == HOST_PLLP >> 29
                and self.reg[PLLP] & (ENABLE | REF_OFF | LOCK | BYPASS) == ENABLE | LOCK
                and self.reg[P_MISC] != 0xffffffff and self.reg[P_MISC] & P_LOCK_DETECT
                and self.reg[DC_SOURCE] == PLLD_OUT0
                and self.reg[PLLD] & (BYPASS | ENABLE | REF_OFF | LOCK) == ENABLE | LOCK
                and self.reg[MISC] & (SLOW | CLOCK | DIV_RESET | LOCK_DETECT) == CLOCK | LOCK_DETECT
                and (self.host_on_at is None or self.now - self.host_on_at >= 10))

    def can_read_links(self):
        # Independent oracle at each access, including injected late changes.
        def streaming(bank):
            return bank[0x032] == 0x20 and bank[0x402] & (1 << 29) and bank[0x409] == MODE

        return (self.can_read_dc() and self.powered(SOR)
                and self.clocked(GATES_H, RESET_H, DSIA) and self.clocked(GATES_U, RESET_U, DSIB)
                and self.reg[PLLD] & (BYPASS | ENABLE | REF_OFF | LOCK | ALT_SOURCE) == ENABLE | LOCK
                and self.reg[MISC] & (SLOW | CLOCK | DIV_RESET | LOCK_DETECT) == CLOCK | LOCK_DETECT
                and self.reg[PAD] != 0xffffffff and self.reg[PAD] & DSIB_MODE
                and not self.access and not self.pending
                and streaming(self.active) and streaming(self.shadow))

    def read(self, cpu, off, size, base):
        if base == DC:
            assert self.can_read_dc(), (self.case, "unexpected DC read")
            if self.case in CHANGES and not self.changed:
                addr, bit = CHANGES[self.case]
                self.reg[addr] ^= bit
                self.changed = True
        if base in DSI:
            assert off in {4 * word for word in WORDS}, (self.case, "unexpected DSI register", off)
            assert self.can_read_links(), (self.case, hex(base + off))
        self.seen.add(base + off)
        return super().read(cpu, off, size, base)

    def write(self, cpu, off, size, value, base):
        # Head handles only HOST1X set/clear on CAR. Do not allow even a
        # transient DC commit, GPIO write or DSI command.
        assert base == CAR or (self.dc and base == DC and off == 4 * ACCESS), (
            self.case, "forbidden MMIO write", hex(base + off))
        if base == DC:
            assert self.can_read_dc(), (self.case, "unexpected DC write")
        other_gates = self.reg[GATES_L] & ~HOST1X
        super().write(cpu, off, size, value, base)
        self.reg[GATES_L] = (self.reg[GATES_L] & HOST1X) | other_gates
        if base == CAR and off == 0x320:
            self.host_on_at = self.now
            if self.case in AFTER_GATE:
                addr, bit = AFTER_GATE[self.case]
                self.reg[addr] ^= bit
        # The third restored read selector completes the active-bank check.
        if base == DC and off == 4 * ACCESS and value == 0 and self.case in AFTER_DC:
            self.restores = getattr(self, "restores", 0) + 1
            if self.restores == 3:
                addr, bit = AFTER_DC[self.case]
                self.reg[addr] ^= bit
        if self.case == "host-stuck":
            self.reg[CAR + 0x10] &= ~HOST1X

    def check(self, trace):
        gated = self.case in ("host-stuck", *AFTER_GATE) or (self.dc and self.case != "host-on")
        assert self.gates == ([0x320, 0x324] if gated else []), self.case
        expected_regs = self.before.copy()
        faults = CHANGES | AFTER_GATE | AFTER_DC
        if self.case in faults:
            addr, bit = faults[self.case]
            expected_regs[addr] ^= bit
        assert expected_regs == self.reg and self.selector == (self.access, self.header, self.pending)
        assert self.active == self.original_active and self.shadow == self.original_shadow
        assert not self.commits and self.armed is None
        required = {GPIO + pin.port + i * 0x10 for pin in TRACE_PINS for i in range(4)}
        required.update(MUX + pin.mux for pin in TRACE_PINS)
        if self.dc:
            snapshot = (0x032, 0x036, ACCESS, ACTIVATE, HEADER, 0x402, 0x409, 0x4e4)
            required.update(DC + 4 * word for word in snapshot)
        if self.expect_links:
            required.update(base + 4 * word for base in DSI for word in WORDS)
        else:
            assert not any(base + 4 * word in self.seen for base in DSI for word in WORDS), self.case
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
        if self.expect_links:
            words(25, self.links[0] + self.links[1])
        words(37, [int(self.case in RUNNING)])
        registers(38, [CAR + 0xdc])
        lp = {"lp-unknown": 0x0700000a, "entry-44f2cc2b": 0x000c0600}.get(self.case, 0x0600000a)
        reason = next((code for code, cases in SKIP.items() if self.case in cases), 0)
        source = self.before[DC_SOURCE] >> 29
        words(39, [lp | source << 11 | reason << 27])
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
