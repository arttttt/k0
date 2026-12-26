"""Faults at the ARM PIO boundary. Use the same probe pair as emmc_tree.py."""
from pathlib import Path
import os
import struct
import sys
import tempfile

from unicorn import Uc, UC_ARCH_ARM, UC_MODE_ARM
from unicorn.arm_const import UC_ARM_REG_PC, UC_ARM_REG_R1, UC_ARM_REG_R2

from emmc_tree import variants
from probe_image import sections
from release import BASE, BOOTARGS, IN_TREE, SCRATCH, Card, MemoryController, check_firmware, firmware, volume


CARD_FAILURE, CONTROLLER_FAILURE = 2, 3


class FaultCard(Card):
    def __init__(self, case, disk):
        super().__init__(disk, False)
        self.case = case
        self.progress = 0
        self.sending = False
        self.injected = False
        if case in ("ddr-delays", "short-timeout"):
            if case == "ddr-delays":
                # Inherited DDR52 tap=4 and trim=0 in a recorded Mocha trace.
                struct.pack_into("<I", self.reg, 0x100, 0x0004d00d)
            else:
                struct.pack_into("<I", self.reg, 0x2c, 0x70103)
            self.transfer_clock = 0x0407

    def command(self, value):
        cmd = value >> 24
        super().command(value)
        case = self.case
        if cmd == 23 and self.commands.count(23) == 2:
            # One successful run is enough to observe the negotiated bus.
            self.count = 0
            self.irq = 0x18000
        if cmd == 23 and case == "count":
            self.count = 0
            self.irq = 0x18000
        if cmd == 6 and case == "switch" and not self.injected:
            self.injected = True
            struct.pack_into("<I", self.reg, 0x10, 0x980)
        if cmd == 8 and self.high_speed and case == "wrong-timing" and not self.injected:
            self.injected = True
            data = bytearray(struct.pack("<128I", *self.fifo))
            data[185] = 0
            self.fifo = struct.unpack("<128I", data)
        if cmd == 18 and case == "lost-response":
            self.irq = 0
            self.sending = True
        if cmd == 13 and self.sending:
            struct.pack_into("<I", self.reg, 0x10, 5 << 9)
        if cmd == 12:
            assert self.sending
            if case == "lost-stop":
                self.irq = 0
            else:
                self.sending = False
        if cmd == 0:
            self.sending = False
            if case == "lost-reset" and self.injected:
                self.irq = 0

    def read(self, cpu, off, size, data):
        value = super().read(cpu, off, size, data)
        case = self.case
        if off == 0x624 and self.injected and case in ("cmd-stuck", "dat-stuck"):
            return value | (1 if case == "cmd-stuck" else 2)
        if off == 0x620 and self.commands[-1] == 18 and not self.injected:
            if case == "last" and not self.fifo:
                self.injected = True
                self.irq |= 0x208000
        return value

    def next_block(self):
        super().next_block()
        if self.commands[-1] != 18:
            return
        target = {"first": 0, "middle": 16, "timeout": 1, "lost-stop": 2,
                  "lost-reset": 3, "cmd-stuck": 4, "dat-stuck": 5}.get(self.case)
        self.progress += 1
        if self.progress - 1 == target:
            self.injected = self.sending = True
            self.irq = 0 if self.case == "timeout" else 0x208000

    def validate(self, trace):
        case = self.case
        cmd = self.commands
        assert not self.irq and not self.fifo
        assert self.word(0x28) == 0xf20 and self.word(0x2c) & 0xffff == 0x103
        assert self.word(0x3c) == 4 << 16 and self.word(0x34) == self.word(0x38) == 0
        assert [int(t, 16) for t in trace[12:16]] == [
            {0: 1, 2: 4, 32: 8}[next(iter(self.bus))[0]], next(iter(self.bus))[1],
            6375000 if self.transfer_clock == 0x0407 else 25500000, cmd.count(18)]
        if case in ("switch", "wrong-timing", "four-lines", "one-line", "ddr-delays", "short-timeout"):
            fallback = case in ("ddr-delays", "short-timeout")
            assert self.bus == {(0 if fallback or case == "one-line" else 2,
                                 int(not fallback), self.transfer_clock)}
            assert cmd.count(18) == 1 and cmd.count(12) == 0
            if case in ("switch", "wrong-timing"):
                assert self.injected and cmd.count(0) == 3
            return
        failed = case in ("cmd-stuck", "dat-stuck", "lost-reset")
        assert int(trace[21], 16) == (2 if failed else 0), (case, trace)
        assert int(trace[22], 16) == (23 if case == "count" else 18)
        assert cmd.count(18) == int(case != "count")
        assert cmd.count(12) == int(case not in ("last", "count", "cmd-stuck")), (case, cmd)
        if case not in ("cmd-stuck", "dat-stuck"):
            assert cmd.count(0) == 2, (case, cmd)
        if case == "lost-reset":
            assert [int(t, 16) for t in trace[16:18]] == [CARD_FAILURE, 0]
        if case in ("cmd-stuck", "dat-stuck"):
            # Inhibit never clears, so the host cannot set its identification clock.
            assert int(trace[16], 16) == CONTROLLER_FAILURE
            if case == "cmd-stuck":
                assert trace[17] == b"--------"
            else:
                # CMD12 waits for DAT inhibit to clear before another CMD13.
                assert int(trace[17], 16) == cmd[-1] == 12
        if case == "lost-stop":
            assert cmd.index(0, 1) > cmd.index(12)


def run(directory, tmp):
    kernel, initrd, raw = sections(directory / "control.img")
    payload = sections(directory / "k0.img")[0]
    disk = volume(tmp,Path(os.environ["K0_TEST_MANIFEST"]).read_bytes(),
                  Path(os.environ["K0_TEST_ARCHIVE"]).read_bytes())
    trees = dict(variants(firmware(tmp, raw, initrd, BOOTARGS, False)))
    for case in ("first", "middle", "last", "timeout", "lost-stop", "lost-response",
                 "count", "lost-reset", "cmd-stuck", "dat-stuck", "switch", "wrong-timing",
                 "one-line", "four-lines", "ddr-delays", "short-timeout"):
        tree = trees.get(case, trees["original"])
        card = FaultCard(case,disk)
        cpu = Uc(UC_ARCH_ARM, UC_MODE_ARM)
        cpu.mem_map(SCRATCH, 0x88000000 - SCRATCH)
        cpu.mmio_map(0x700b0000, 4096, card.read, None, card.write, None)
        cpu.mmio_map(0x60005000, 4096, card.timer, None, None, None)
        memory = MemoryController()
        memory.attach(cpu)
        cpu.mem_map(0x60006000, 4096)
        cpu.mem_map(0x7000e000, 4096)
        cpu.mem_write(0x60006010, struct.pack("<I", 1 << 15))
        cpu.mem_write(0x60006164, struct.pack("<I", 14))
        for base, data in ((BASE, payload), (IN_TREE, tree)):
            cpu.mem_map(base, (len(data) + 4095) & ~4095)
            cpu.mem_write(base, data)
        cpu.reg_write(UC_ARM_REG_R1, 0x1234)
        cpu.reg_write(UC_ARM_REG_R2, IN_TREE)
        embedded = BASE + len(payload) - len(kernel)
        cpu.emu_start(BASE, embedded, timeout=20_000_000)
        assert cpu.reg_read(UC_ARM_REG_PC) == embedded, case
        assert memory.reads == 1, case
        trace, report = check_firmware(tree, cpu.mem_read(IN_TREE, len(tree)),
                                       directory.name, embedded, len(payload))
        assert report == bytes(40)
        card.validate(trace)
        print(case, "embedded, host restored")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as work:
        run(Path(sys.argv[1]), Path(work))
