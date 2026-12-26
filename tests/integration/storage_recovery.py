"""Run a handoff split image through first-read loss and unconfirmed cleanup."""
from pathlib import Path
import struct
import sys
import tempfile

from unicorn import Uc, UC_ARCH_ARM, UC_MODE_ARM
from unicorn.arm_const import UC_ARM_REG_PC, UC_ARM_REG_R0, UC_ARM_REG_R2

from plan_boot import REPORT_BYTES, REQUEST, boot_result
from probe_image import unpack
from ram_pair import overlay
from recovery import BOOTLOADER, PMC
from release import (BASE, IN_TREE, MISSING_BANK, TWO_GIB, Card, MemoryController, chosen_overlay,
                     output_offset, make_volume)

# K0BR reasons, see docs/boot-plan.md.
REJECTED_INPUT, STORAGE_FAILED = 2, 3


class NarrowCard(Card):
    def __init__(self, fail_command, stuck):
        super().__init__(bytes(4096 * 512), False)
        self.fail_command, self.stuck = fail_command, stuck
        struct.pack_into("<I", self.reg, 0x100, 0x0004d00d)
        self.transfer_clock = 0x0407

    def command(self, value):
        super().command(value)
        cmd = value >> 24
        if cmd == self.fail_command and self.commands.count(cmd) == 1:
            self.irq = 0
            self.fifo = ()
        if self.stuck and cmd == 0 and self.commands.count(cmd) == 2:
            self.irq = 0


def exercise(tmp, control, payload, bootloader, card, plan=None, *, power_failure=False,
             ram=TWO_GIB, rejected=False):
    kernel, initrd, tree = unpack(control)
    assert payload.endswith(kernel)
    request = REQUEST
    if bootloader:
        request = REQUEST.split("k0,boot-result")[0] + 'k0,on-failure = "bootloader";'
    tree = chosen_overlay(tmp, overlay(tree, request), initrd, ram.bootargs)
    cpu = Uc(UC_ARCH_ARM, UC_MODE_ARM)
    cpu.mmio_map(0x700b0000, 4096, card.read, None, card.write, None)
    cpu.mmio_map(0x60005000, 4096, card.timer, None, None, None)
    memory = MemoryController(ram.window)
    memory.attach(cpu)
    if plan:
        cpu.mem_map(0x84000000, 32 * 1024 * 1024)
    cpu.mem_map(0x60006000, 4096)
    cpu.mem_map(0x7000e000, 4096)
    cpu.mem_write(0x60006010, struct.pack("<I", 1 << 15))
    cpu.mem_write(0x60006164, struct.pack("<I", 14))
    if power_failure:
        assert bootloader
        card.setup_car(cpu, 0x60006000)
    for base, data in ((BASE, payload), (IN_TREE, tree)):
        cpu.mem_map(base, (len(data) + 4095) & ~4095)
        cpu.mem_write(base, data)
    cpu.reg_write(UC_ARM_REG_R2, IN_TREE)
    embedded = BASE + len(payload) - len(kernel)
    stop = BASE + payload.index(struct.pack("<II", 0xe320f003, 0xeafffffd), 0, 256)
    cpu.ctl_exits_enabled(True)
    cpu.ctl_set_exits([embedded, stop])
    cpu.emu_start(BASE, 0, timeout=240_000_000)
    assert memory.reads == 1
    if rejected:
        assert not card.commands
    elif power_failure:
        assert not card.commands and card.supply.samples
    else:
        assert card.commands.count(0) == 2
        assert not card.irq and card.word(0x2c) & 0xffff == 0x103
    assert cpu.reg_read(UC_ARM_REG_PC) == (stop if bootloader else embedded)
    assert cpu.reg_read(UC_ARM_REG_R0) == (7 if bootloader else 0)
    if bootloader:
        assert cpu.mem_read(PMC + 0x50, 4) == struct.pack("<I", BOOTLOADER)
        assert cpu.mem_read(PMC, 4) == struct.pack("<I", 16)
    else:
        pos = output_offset(tree, b"k0,boot-result", REPORT_BYTES)
        reason = REJECTED_INPUT if rejected else STORAGE_FAILED
        assert cpu.mem_read(IN_TREE + pos, REPORT_BYTES) == boot_result(plan, 0, reason, kernel)


def check(tmp, control, payload, bootloader, fail_command, stuck):
    card = NarrowCard(fail_command, stuck)
    exercise(tmp, control, payload, bootloader, card)
    assert card.commands.count(17) == int(fail_command == 17)
    assert not set(card.commands).intersection({6, 12, 18, 23})
    assert card.commands[-1] == (0 if stuck else 8)
    print(f"CMD{fail_command} timeout, stuck={stuck}, bootloader={bootloader}", flush=True)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as work:
        tmp = Path(work)
        (tmp / "root").mkdir()
        volume = make_volume(tmp)
        volume[1024 + 96] |= 4  # ext4 needs_recovery
        card = Card(volume, False)
        exercise(tmp, Path(sys.argv[1]).read_bytes(), Path(sys.argv[2]).read_bytes(), True, card)
        # Four GPT sectors, then APP sector 2 inside the first 4 KiB block.
        assert card.reads == 5 and card.reads_by_open == [{0}]
        print("Dirty plan filesystem returned to bootloader after the superblock")
        for mode in (False, True):
            exercise(tmp, Path(sys.argv[1]).read_bytes(), Path(sys.argv[2]).read_bytes(), mode,
                     NarrowCard(8, False), ram=MISSING_BANK, rejected=True)
            print(f"RAM mismatch before any card command, bootloader={mode}", flush=True)
            for cmd in (8, 17):
                for lost in (False, True):
                    check(Path(work), Path(sys.argv[1]).read_bytes(), Path(sys.argv[2]).read_bytes(),
                          mode, cmd, lost)
