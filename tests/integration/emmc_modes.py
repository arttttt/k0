"""Run signed ARM boots with an SDW16G-like card and observable Tegra clocks."""

import argparse
from pathlib import Path
import struct
import subprocess
import tempfile

from unicorn import Uc, UC_ARCH_ARM, UC_HOOK_MEM_READ, UC_HOOK_MEM_WRITE, UC_MODE_ARM
from unicorn.arm_const import UC_ARM_REG_PC, UC_ARM_REG_R1, UC_ARM_REG_R2

from emmc_tree import board_tree, node
import logo
import normal_boot
import storage_recovery
import power_bus as power
from plan_boot import REQUEST, boot_result, encode
from probe_image import unpack
from ram_pair import kit_pair, overlay, repack
import release
from split_kit import prepare_kits

VENDOR_CLOCK, VENDOR_MISC, PAD_CONTROL, CAL_CONFIG, CAL_STATUS = 0x100, 0x120, 0x1e0, 0x1e4, 0x1ec
PLLP_BASE, PLLP_MISC, SOURCE = 0xa0, 0xac, 0x164
CAL_INTERVAL, CAL_ACTIVE, CAL_START, CAL_ENABLE = 0x1e8, 1 << 31, 1 << 31, 1 << 29
PAD_POWER, VREF, VREF_MASK = 1 << 31, 7, 0xf
CAL_OVERRIDE = 1 << 30
CAL_STEP, OFFSETS, CODES = 1 << 16, 0x0202, 0x12121010
STATIC_PAD, EBT_MISC = 0xa9318007, 0xffff0099
INHERITED = 0x0004d00d
MOCHA_DELAYS = (4, 4, 0)
ALTERNATE_DELAYS = (7, 5, 2)
TAP_SHIFT, TRIM_SHIFT = 16, 24
HS200_X8_SOURCE, FAST_SOURCE, ORIGINAL_SOURCE = 3, 8, 14
MOCHA_HS200_LIMIT_HZ = 200_000_000
HS200_X8_HZ, NORMAL_HZ, DDR_HZ = 163_200_000, 81_600_000, 40_800_000
HS200_X8_REDUCED = 0x207  # /4 for the final switch to HS.
BASE_MHZ = {FAST_SOURCE: 82, HS200_X8_SOURCE: 164}
COMMAND_CRC, SWITCH_FAILED = 0x28000, 0x980
CARD_FAILURE, CONTROLLER_FAILURE = 2, 3
RESTORE_FAULTS = ("restore-car", "restore-clock", "restore-misc", "restore-card", "final-timing")
IDENT, LEGACY, DDR, HS, REDUCED = 0x4007, 0x407, 0x107, 7, 0x107
WIDTH4, WIDTH8 = 2, 32
POWER, TIMING, BUS_WIDTH = 187, 185, 183
SDW16G, DDR_ONLY = 0x57, 0x07
CLASS = 13
CMD21 = 0x152a0010
SAMPLE, EXECUTE, HS200, DDR52 = 0x80, 0x40, 0x0b, 0x0c
CRC_ERROR, BUFFER_READY = 0x208000, 32
EMMC = "/mmc@700b0600"
PAD_RESTORE_FAULTS = {"cal-config-restore": CAL_CONFIG, "cal-control-restore": PAD_CONTROL}
GMA_OFFSET = 0x900
GMA_INHERITED = 0x00108040  # 1413E094 passive probe 25091000
GMA_TARGET = 0x00204044  # R24.1 drive_gma, 50 ohms with HSM


HOST_BASE, PRESENT_STATE, RESET_LINES = 0x600, 0x24, 0x2f
CLOCK_CONTROL, COMMAND = 0x2c, 0x0c
HOST_CONTROL, HOST_CONTROL_2_WORD = 0x28, 0x3c
CARD_CLOCK, INTERNAL_CLOCK = 1 << 2, 1
INTERNAL_STABLE = INTERNAL_CLOCK | (1 << 1)
CLOCK_ENABLES = CARD_CLOCK | INTERNAL_STABLE
INHERITED_CONTROL, INHERITED_CLOCK = 0xf20, 0xe0103
INHERITED_MODE = 4 << 16
DATA_INHIBIT = 1 << 1
UNSAMPLED_TAP, SILENT_TAP = 12, 14
TEGRA_CMD21_TIMEOUT_US = 5_000
HS200_TIMING, REJECT_HOST = 3, 2


class FastCard(release.Card):
    def __init__(self, disk, name, expected, delays=MOCHA_DELAYS):
        super().__init__(disk, False)
        self.name, self.expected = name, expected
        self.taps, self.sources, self.changes = [], [], []
        self.supply = None
        self.pending_sample = None
        self.silent_since = None
        self.inhibited = False
        self.power = CLASS if name == "retained" else 0
        self.tap, self.trim, self.ddr_trim = delays
        self.inherited = self.trim << TRIM_SHIFT if name == "ddr-switch-error" else INHERITED
        self.lost_source = None
        self.exit_fault = False
        self.put(VENDOR_CLOCK, self.inherited)
        self.put(PAD_CONTROL, 7)
        self.put(CAL_STATUS, 0 if name == "no-codes" else CODES)
        self.put(CAL_CONFIG, CAL_OVERRIDE if name == "override" else CAL_ENABLE | OFFSETS)
        self.misc = EBT_MISC if name.startswith("cal-") else 0
        self.calibrations = 0
        self.busy = False
        if name.startswith("cal-"):
            self.put(VENDOR_MISC, self.misc)
            self.put(PAD_CONTROL, STATIC_PAD if name != "cal-other" else STATIC_PAD & ~(PAD_POWER | VREF_MASK))
            self.put(CAL_CONFIG, CAL_STEP)
            self.put(CAL_STATUS, 0)
            if name == "cal-periodic":
                self.put(CAL_INTERVAL, 1)
        self.initial_pad = self.word(PAD_CONTROL)
        self.initial_config = self.word(CAL_CONFIG)
        if name == "four":
            self.put(0x40, 1 << 21)

    def put(self, offset, value):
        struct.pack_into("<I", self.reg, offset, value)

    def setup_car(self, cpu, base):
        # Mocha 1.8 V drive group, SDMMC4 clock, command and eight data pins.
        misc, mux = 0x70000000, 0x70003000
        clock = 0x258
        input_enable, pull_up = 1 << 5, 2 << 2
        self.initial_gma = GMA_INHERITED if self.name.startswith("cal-") or self.name in (
            "passive", "io-reset", "wrong-pull", "drive-live", "drive-lost", "drive-restore", "no-window", "read-error"
        ) else GMA_TARGET
        self.gma = self.initial_gma
        self.drive_writes = []
        if self.name in ("drive-lost", "drive-restore", "io-reset", "wrong-pull", "no-window", "read-error"):
            self.initial_config = CAL_STEP
            self.put(CAL_CONFIG, CAL_STEP)

        def read_drive(cpu, offset, size, data):
            assert offset == GMA_OFFSET and size == 4
            return self.gma

        def write_drive(cpu, offset, size, value, data):
            assert offset == GMA_OFFSET and size == 4 and not self.busy
            assert self.name not in ("passive", "wrong-pull", "io-reset", "drive-live", "cal-periodic")
            assert self.initial_gma != GMA_TARGET and not self.word(CLOCK_CONTROL) & CARD_CLOCK
            assert self.word(CAL_CONFIG) == self.initial_config
            self.drive_writes.append(value)
            if value == GMA_TARGET:
                assert self.word(CLOCK_CONTROL) & CLOCK_ENABLES == INTERNAL_STABLE and self.gma == self.initial_gma
                if self.name == "drive-lost":
                    return
            else:
                assert value == self.initial_gma
                if self.name == "drive-restore":
                    return
            self.gma = value

        cpu.mmio_map(misc, 4096, read_drive, None, write_drive, None)
        cpu.mem_map(mux, 4096)
        inputs = [input_enable | pull_up] * 9
        if self.name == "io-reset":
            inputs[0] |= 1 << 8
        if self.name == "wrong-pull":
            inputs[-1] = input_enable
        cpu.mem_write(mux + clock, struct.pack("<10I", input_enable, *inputs))
        cpu.mem_write(base + PLLP_BASE, struct.pack("<I", 0x48000000))
        cpu.mem_write(base + PLLP_MISC, struct.pack("<I", 1 << 18))
        self.source = lambda: int.from_bytes(cpu.mem_read(base + SOURCE, 4), "little")

        if self.supply:
            self.supply.attach(cpu, base, self)

        def change(cpu, kind, address, size, value, data):
            assert size == 4
            if address != base + SOURCE and self.supply:
                self.supply.clock(cpu, address - base, value)
                return
            assert address == base + SOURCE and value in (*BASE_MHZ, ORIGINAL_SOURCE)
            if value == HS200_X8_SOURCE:
                assert self.supply and self.supply.gated and len(self.supply.samples) == 4
            assert not self.word(CLOCK_CONTROL) & CARD_CLOCK
            self.sources.append(value)
            if ((self.name == "enter-car" and value == FAST_SOURCE and self.high_speed == 2)
                    or (self.name == "restore-car" and value == ORIGINAL_SOURCE)):
                self.lost_source = self.source()

        # Unicorn calls the write hook before committing to RAM. Undo a lost
        # write just before the driver reads the register back.
        def readback(cpu, kind, address, size, value, data):
            if self.lost_source is not None:
                cpu.mem_write(address, struct.pack("<I", self.lost_source))
                self.lost_source = None

        cpu.hook_add(UC_HOOK_MEM_READ, readback, begin=base + SOURCE, end=base + SOURCE)

        cpu.hook_add(UC_HOOK_MEM_WRITE, change, begin=base, end=base + 4095)

    def read(self, cpu, off, size, data):
        if self.inhibited and off == HOST_BASE + PRESENT_STATE:
            return DATA_INHIBIT
        if off == HOST_BASE + CAL_STATUS and self.busy:
            if self.name == "cal-stuck":
                return CAL_ACTIVE
            self.busy = False
            self.put(CAL_STATUS, 0 if self.name == "invalid-codes" else CODES)
            return CAL_ACTIVE
        return super().read(cpu, off, size, data)

    def write(self, cpu, off, size, value, data):
        reg = off - HOST_BASE
        if reg == RESET_LINES:
            self.inhibited = False
            if self.silent_since is not None:
                assert (self.now - self.silent_since) & 0xffffffff >= TEGRA_CMD21_TIMEOUT_US
                self.silent_since = None
        if self.pending_sample is not None and reg in (RESET_LINES, CLOCK_CONTROL, COMMAND):
            # A bad command response can precede the end of the data block.
            assert self.word(CLOCK_CONTROL) & CARD_CLOCK
            assert (self.now - self.pending_sample) & 0xffffffff >= 1000
            self.pending_sample = None
        if self.busy:
            assert reg not in (PAD_CONTROL, CAL_CONFIG, VENDOR_CLOCK, VENDOR_MISC, COMMAND)
            if reg == CLOCK_CONTROL:
                assert value & INTERNAL_CLOCK and not value & CARD_CLOCK
        if reg in (PAD_CONTROL, CAL_CONFIG):
            assert size == 4 and not self.word(CLOCK_CONTROL) & CARD_CLOCK
            if (self.calibrations and reg == PAD_RESTORE_FAULTS.get(self.name)
                    and value == (self.initial_pad if reg == PAD_CONTROL else self.initial_config)):
                return
            if reg == CAL_CONFIG and value & CAL_START:
                assert self.gma == GMA_TARGET
                assert self.word(CLOCK_CONTROL) & CLOCK_ENABLES == INTERNAL_STABLE
                assert value == CAL_ENABLE | CAL_STEP | OFFSETS | CAL_START
                assert self.word(PAD_CONTROL) == (self.initial_pad & ~VREF_MASK) | VREF | PAD_POWER
                self.calibrations += 1
                if self.name == "cal-lost":
                    return
                if self.name != "cal-sticky-start":
                    value &= ~CAL_START
                self.busy = self.name != "cal-empty"
                if self.name == "cal-empty":
                    self.put(CAL_STATUS, CODES)  # codes arrived without an ACTIVE pulse
            self.put(reg, value)
            return
        if reg in (VENDOR_CLOCK, VENDOR_MISC):
            assert not self.word(CLOCK_CONTROL) & CARD_CLOCK and size == 4
            if self.name in ("cleanup-error", "restore-misc") and reg == VENDOR_MISC and not value:
                return
            # Check activation before the sweep writes its first candidate TAP.
            if (reg == VENDOR_CLOCK and self.word(reg) == self.inherited
                    and self.source() in BASE_MHZ and value != self.inherited):
                trim = self.trim if self.high_speed == 2 else self.ddr_trim
                assert value >> TAP_SHIFT == self.tap | (trim << (TRIM_SHIFT - TAP_SHIFT))
            if self.name == "restore-clock" and reg == VENDOR_CLOCK and value == self.inherited:
                return
            self.put(reg, value)
            return
        # Ignore the final HOST_CONTROL2 restore after a clean reselection.
        if self.name == "final-timing" and reg == 0x3e and value == 4:
            assert self.commands[-1] == 8 and self.commands.count(0) == 2
            return
        super().write(cpu, off, size, value, data)

    def check_bus(self, cmd):
        if cmd == 0:
            self.width = self.high_speed = 0
            if self.name not in ("retained", "no-window"):
                self.power = 0
        mode = self.word(HOST_CONTROL_2_WORD) >> 16
        clock = self.word(CLOCK_CONTROL) & 0xffff
        if cmd in (0, 1, 2, 3, 7, 9):
            assert not mode and clock == IDENT and self.source() == ORIGINAL_SOURCE
        if cmd in (8, 17, 18):
            assert self.word(HOST_CONTROL) & (WIDTH4 | WIDTH8) == self.width
            if self.high_speed == 2:
                assert self.power == CLASS and mode == HS200 | SAMPLE and clock == HS
                assert self.source() in BASE_MHZ and self.taps[-1] == 66
            elif self.high_speed and self.name == "ddr-switch-error":
                assert not mode and clock == REDUCED and self.source() == ORIGINAL_SOURCE
            elif self.high_speed:
                assert mode == DDR52 and clock == DDR and self.source() == FAST_SOURCE
                assert self.word(VENDOR_CLOCK) >> 8 == (self.ddr_trim << 16) | (self.tap << 8) | 82
                assert self.word(VENDOR_MISC) & (1 << 9)
            else:
                assert not mode and self.source() == ORIGINAL_SOURCE
        if cmd in (17, 18):
            if self.name.startswith("cal-") and self.high_speed:
                assert self.calibrations and self.word(CAL_STATUS) == CODES
                trigger = CAL_START if self.name == "cal-sticky-start" else 0
                assert self.word(CAL_CONFIG) == trigger | CAL_ENABLE | CAL_STEP | OFFSETS
                assert not self.word(PAD_CONTROL) & PAD_POWER
            self.bus.add((self.width, self.high_speed, clock))

    def command(self, value):
        cmd = value >> 24
        if cmd not in (6, 21):
            super().command(value)
            if cmd == 13 and self.name == "exit-status" and self.taps and self.high_speed == 1:
                assert self.changes[-1] == (TIMING, 1) and not self.exit_fault
                self.exit_fault = True
                self.irq = COMMAND_CRC
            if cmd == 8 and self.name == "restore-card" and self.commands.count(0) == 2:
                self.fifo = ()
                self.irq = CRC_ERROR
            if cmd == 18 and self.name in ("read-error", *RESTORE_FAULTS) and self.commands.count(18) == 1:
                self.irq = CRC_ERROR
            return
        assert not self.irq and not self.fifo
        self.commands.append(cmd)
        arg = self.word(8)
        clock = self.word(CLOCK_CONTROL) & 0xffff
        self.put(0x10, 0x900)
        if cmd == 21:
            assert value == CMD21 and not arg and clock == HS and self.source() in BASE_MHZ
            assert self.word(4) == {WIDTH8: 128, WIDTH4: 64}[self.width]
            assert self.word(HOST_CONTROL_2_WORD) >> 16 == HS200 | EXECUTE
            assert self.word(VENDOR_CLOCK) & 0x0c == 8
            assert self.word(VENDOR_CLOCK) >> TRIM_SHIFT == self.trim
            assert (self.word(VENDOR_CLOCK) >> 8) & 255 == BASE_MHZ[self.source()]
            assert self.word(VENDOR_MISC) & (1 << 3)
            tap = (self.word(VENDOR_CLOCK) >> 16) & 255
            assert self.silent_since is None
            self.taps.append(tap)
            if self.name == "unsampled" and tap == UNSAMPLED_TAP:
                # A failed point can hold DAT until the strategy resets it.
                self.inhibited = True
                self.irq = BUFFER_READY
            elif self.name == "unsampled" and tap == SILENT_TAP:
                # The timer runs but this command never raises an IRQ.
                self.silent_since = self.now
            elif (self.name != "no-window"
                  and not (self.name == "retune" and self.source() == HS200_X8_SOURCE)
                  and (24 <= tap <= 80 or 112 <= tap <= 128)):
                self.put(HOST_CONTROL_2_WORD, (HS200 | SAMPLE) << 16)
                self.irq = BUFFER_READY
            else:
                if tap % 2:
                    self.irq = COMMAND_CRC  # Command CRC, including the final tap.
                    self.pending_sample = self.now
                else:
                    self.irq = CRC_ERROR
            return
        index, byte = (arg >> 16) & 255, (arg >> 8) & 255
        assert arg & 0xff0000ff == 3 << 24
        self.changes.append((index, byte))
        self.irq = 3
        if index == TIMING and self.high_speed == 2:
            assert clock == (HS200_X8_REDUCED if self.source() == HS200_X8_SOURCE else REDUCED) and byte == 1
        else:
            assert clock == IDENT
        if index == POWER:
            assert byte in (0, CLASS)
            self.power = byte
        elif index == BUS_WIDTH:
            if byte in (5, 6):
                assert self.high_speed == 1
                assert self.width == {5: WIDTH4, 6: WIDTH8}[byte]
                if self.name == "ddr-switch-error":
                    self.put(0x10, SWITCH_FAILED)
            else:
                self.width = {1: WIDTH4, 2: WIDTH8}[byte]
        else:
            assert index == TIMING and byte in (1, 2)
            if byte == 2:
                assert self.power == CLASS
                if self.name == "switch-error":
                    self.put(0x10, SWITCH_FAILED)
            self.high_speed = byte

    def next_block(self):
        super().next_block()
        if self.commands[-1] != 8:
            return
        data = bytearray(struct.pack("<128I", *self.fifo))
        data[196] = DDR_ONLY if self.name in ("ddr", "ddr-switch-error") else SDW16G
        if self.name == "bad-lane" and self.width == WIDTH8:
            data[196] ^= 1
        data[POWER] = self.power
        data[200:204] = bytes.fromhex("dd dd 00 00")
        data[236:240] = bytes.fromhex("00 dd dd 00")
        if self.name == "over-budget":
            data[237] = 0xee
        data[248] = 0x19
        self.fifo = struct.unpack("<128I", data)

    def check(self, trace=None):
        if self.name in PAD_RESTORE_FAULTS:
            assert self.gma == GMA_TARGET and self.drive_writes == [GMA_TARGET]
            assert self.commands.count(0) == 1
            assert int(trace[16], 16) == CONTROLLER_FAILURE and int(trace[21], 16) == 2
            return self.reads
        if self.name == "drive-restore":
            assert self.drive_writes[0] == GMA_TARGET and self.drive_writes[-1] == GMA_INHERITED
            assert self.gma == GMA_TARGET and self.commands.count(0) == 1
            assert int(trace[16], 16) == CONTROLLER_FAILURE and int(trace[21], 16) == 2
            return self.reads
        if self.name == "cal-stuck":
            assert self.gma == GMA_TARGET and self.drive_writes == [GMA_TARGET]
        else:
            assert self.gma == self.initial_gma
        if self.name == "drive-lost":
            assert self.drive_writes == [GMA_TARGET, GMA_INHERITED] and not self.calibrations
        if self.name in ("cal-stuck", "invalid-codes"):
            assert self.calibrations == 1 and self.busy == (self.name == "cal-stuck")
            assert not self.bus and not self.sources and self.commands.count(0) == 1
            if self.busy:
                assert self.word(CLOCK_CONTROL) & CLOCK_ENABLES == INTERNAL_STABLE
            assert int(trace[16], 16) == CONTROLLER_FAILURE
            assert int(trace[21], 16) == 2 and self.reads == 0
            return self.reads
        expected = {self.expected}
        if self.name == "read-error":
            assert self.drive_writes == [GMA_TARGET, GMA_INHERITED]
            expected.add((0, 0, LEGACY))
            assert self.commands.count(18) > 1 and self.changes.count((TIMING, 2)) == 1
        assert self.bus == expected, (self.name, self.bus, self.changes, self.sources)
        if self.name in RESTORE_FAULTS:
            assert self.commands.count(18) == 1 and not self.word(CLOCK_CONTROL) & CARD_CLOCK
            assert int(trace[21], 16) == 2 and int(trace[22], 16) == 18
            assert int(trace[23], 16) & CRC_ERROR == CRC_ERROR
            if self.name in ("restore-card", "final-timing"):
                failure = CARD_FAILURE if self.name == "restore-card" else CONTROLLER_FAILURE
                assert [int(t, 16) for t in trace[16:18]] == [failure, 8]
                assert self.commands.count(0) == 2
            else:
                assert int(trace[16], 16) == CONTROLLER_FAILURE
                assert self.commands.count(0) == 1
                assert self.sources == [FAST_SOURCE, ORIGINAL_SOURCE, ORIGINAL_SOURCE]
            assert (self.source() != ORIGINAL_SOURCE) == (self.name == "restore-car")
            assert (self.word(VENDOR_CLOCK) != self.inherited) == (self.name == "restore-clock")
            assert (self.word(VENDOR_MISC) != 0) == (self.name == "restore-misc")
            return self.reads
        if trace is not None:
            assert self.name == "no-window"
            assert [int(t, 16) for t in trace[12:15]] == [8, 2, 40_800_000]
            assert [int(t, 16) for t in trace[18:20]] == [3, 8]
        if self.name == "cleanup-error":
            assert self.sources == [FAST_SOURCE, ORIGINAL_SOURCE, ORIGINAL_SOURCE] and self.word(VENDOR_MISC) != 0
            assert self.commands.count(0) == 1
            return self.reads
        assert not self.power and not self.high_speed and not self.width
        assert self.source() == ORIGINAL_SOURCE and self.word(VENDOR_CLOCK) == self.inherited
        assert self.word(VENDOR_MISC) == self.misc and self.word(HOST_CONTROL_2_WORD) == INHERITED_MODE
        assert self.word(HOST_CONTROL) == INHERITED_CONTROL and self.word(CLOCK_CONTROL) == INHERITED_CLOCK
        assert self.word(PAD_CONTROL) == self.initial_pad and self.word(CAL_CONFIG) == self.initial_config
        if self.name.startswith("cal-"):
            assert self.calibrations == int(self.name != "cal-periodic")
        if self.name == "exit-status":
            assert self.exit_fault and self.commands.count(0) == 2
            assert self.commands[-8:] == [0, 1, 2, 3, 9, 7, 13, 8]
        if self.name == "bad-lane":
            assert self.commands.count(0) == 3
            assert self.changes[:2] == [(BUS_WIDTH, 2), (BUS_WIDTH, 1)]
        if self.name == "enter-car":
            assert not self.taps and self.commands.count(0) == 4
            assert self.sources == [FAST_SOURCE, ORIGINAL_SOURCE] * 3
        if self.name == "ddr-switch-error":
            assert self.commands.count(0) == 4 and not self.sources
            assert (BUS_WIDTH, 6) in self.changes and (BUS_WIDTH, 5) in self.changes
        if self.expected[-1] == HS:
            assert self.taps == list(range(11, 256)) * (2 if self.name == "retune" else 1) + [66]
            assert self.changes[-1] == (TIMING, 1) or self.name == "retained"
        elif self.expected[-1] == DDR:
            assert (BUS_WIDTH, 6) in self.changes
        else:
            assert not self.sources
        if self.name == "retained":
            assert self.changes[0] == self.changes[-1] == (POWER, 0)
        if self.name == "no-window":
            # Failed HS200 attempts on eight and four lanes, then DDR52.
            assert self.drive_writes == [GMA_TARGET, GMA_INHERITED] * 3
            assert len(self.taps) == 490 and self.changes.count((POWER, 0)) == 2
        if self.name in ("ddr", "override", "over-budget", "no-18"):
            assert not self.taps and (POWER, CLASS) not in self.changes
        return self.reads


# Full 360-byte USB records from 664762fe with the deterministic model timer.
# Preserve spaces and blank fields, including the final delimiter.
# Timer reads advance by 5 us. If only timestamps change, check polling first.
REFERENCE_TRACES = {
    "passive": (
        b"00008000 00000000 00000000 00000000 00000000 0000000e fffffc05 01fb00f0 "
        b"00000f20 000e0103 00000000 0004d00d 00000000 00000007 20000202 00000000 "
        b"12121010 -------- -------- -------- fffffc0a -------- -------- -------- "
        b"-------- -------- -------- -------- -------- 00108040 00000020 00000028 "
        b"00000028 00000028 00000028 00000028 00000028 00000028 00000028 00000028 "
    ),
    "hs200": (
        b"00008000 00000000 00000000 00000000 00000000 0000000e fffffc05 01fb00f0 "
        b"00000f20 000e0103 00000000 0004d00d 00000008 00000003 04dd1e00 00000000 "
        b"-------- -------- -------- -------- fffffc0a 00000001 00000011 00000002 "
        b"00000900 0747c000 01fb00f0 000e0103 0001ee9d 00040000 00000032 00000001 "
        b"00000001 -------- -------- 00000006 00000007 20010202 12121010 0000001e "
    ),
    "drive-restore": (
        b"00008000 00000000 00000000 00000000 00000000 0000000e fffffc05 01fb00f0 "
        b"00000f20 000e0103 00000000 0004d00d 00000008 00000003 04dd1e00 00000000 "
        b"00000003 0000000d -------- -------- fffffc0a 00000002 00000011 00000002 "
        b"00000900 0747c000 01fb00f0 000e0103 0001bdbf 00040000 00000032 00000001 "
        b"00000001 -------- -------- 00000008 00108040 00108040 00204044 00000000 "
    ),
}


def probe_sample(tree, binary, kernel, card, *, passive=False, stop=False):
    """Exercise the actual trace encoder with either no request or one LBA."""
    trace = b"-------- " * 40
    request = 'k0,probe = "0-1234abcd"; k0,trace = "' + trace.decode() + '";'
    if not passive:
        request += "k0,sector = [" + "00 " * 512 + "];"
    incoming = overlay(tree, request)
    cpu = Uc(UC_ARCH_ARM, UC_MODE_ARM)

    def unexpected(*args):
        raise AssertionError("passive trace wrote SDMMC4")

    cpu.mmio_map(0x700b0000, 4096, card.read, None, unexpected if passive else card.write, None)
    cpu.mmio_map(logo.TIMER, 4096, card.timer, None, None, None)
    for address in (logo.CAR, logo.PMC):
        cpu.mem_map(address, 4096)
    card.setup_car(cpu, logo.CAR)
    cpu.mem_write(logo.CAR + 0x10, struct.pack("<I", 1 << 15))
    cpu.mem_write(logo.CAR + SOURCE, struct.pack("<I", ORIGINAL_SOURCE))
    for address, data in ((release.BASE, binary), (release.IN_TREE, incoming)):
        cpu.mem_map(address, (len(data) + 4095) & ~4095)
        cpu.mem_write(address, data)
    cpu.reg_write(UC_ARM_REG_R1, 0x1234)
    cpu.reg_write(UC_ARM_REG_R2, release.IN_TREE)
    embedded = release.BASE + len(binary) - len(kernel)
    cpu.emu_start(release.BASE, embedded, count=10_000_000)
    if stop:
        # board_main returned PowerBus. The entry stub must remain at WFI.
        from unicorn.arm_const import UC_ARM_REG_R0
        assert cpu.reg_read(UC_ARM_REG_PC) < embedded and cpu.reg_read(UC_ARM_REG_R0) == 9
        assert not card.commands and not card.sources
        return None
    assert cpu.reg_read(UC_ARM_REG_PC) == embedded
    raw = bytes(cpu.mem_read(release.IN_TREE + incoming.index(trace), len(trace)))
    if card.name in REFERENCE_TRACES:
        assert raw == REFERENCE_TRACES[card.name], (card.name, raw)
    return raw.split()


def power_samples(tree, binary, kernel):
    board = board_tree(binary)
    _, _, props = node(board, EMMC[1:].encode())
    limit, = struct.unpack_from(">I", board, props[b"max-frequency"] + 8)
    assert limit == MOCHA_HS200_LIMIT_HZ
    disk = bytes(512 * release.SECTORS)
    low, minimum, nominal, high = 0x44, 0x45, 0x47, 0x48
    for name, voltage, fault, hz in (
        ("qualified", nominal, None, HS200_X8_HZ),
        ("minimum", minimum, None, HS200_X8_HZ),
        ("low", low, None, NORMAL_HZ),
        ("high", high, None, NORMAL_HZ),
        ("retune", nominal, None, NORMAL_HZ),
        ("ddr", nominal, None, DDR_HZ),
        *((f, nominal, f, NORMAL_HZ) for f in ("sku", "no-fuse", "fifo", "nack", "pending-0", "divisor", "dfll")),
        *((f, nominal, f, None) for f in ("gate", "reset", "lost", "load", "timeout",
                                           "pending-1", "pending-2", "pending-3", "pending-4",
                                           "activity", "normal-busy", "changed", "arbitration", "mixed")),
    ):
        card = FastCard(disk, name, (WIDTH8, 1, DDR) if hz == DDR_HZ else (WIDTH8, 2, HS))
        supply = card.supply = power.PowerBus(voltage, fault)
        fields = probe_sample(tree, binary, kernel, card, stop=hz is None)
        if hz is None:
            assert fields is None
            active = name.startswith("pending-") or name in ("activity", "normal-busy", "changed")
            resets = 2 if name in ("timeout", "arbitration", "mixed") else 1
            if name in ("activity", "normal-busy", "changed", "pending-1", "pending-2"):
                resets = 0
            expected = [power.OPEN] + [power.ASSERT, power.RELEASE] * resets
            if not active:
                expected.append(power.CLOSE)
            assert supply.events == expected, (name, supply.events)
            assert supply.gated == (not active and name != "gate")
            print(f"PowerBus stop before Linux: {name}")
            continue
        assert card.check() == 1 and supply.gated
        assert int(fields[14], 16) == hz
        expected = [HS200_X8_SOURCE if hz == HS200_X8_HZ else FAST_SOURCE, ORIGINAL_SOURCE]
        if name == "retune":
            expected = [HS200_X8_SOURCE, ORIGINAL_SOURCE] + expected
            assert card.commands.count(0) == 3
        assert card.sources == expected, (name, card.sources)
        if fault in ("sku", "no-fuse", "pending-0", "dfll"):
            assert not supply.events
        elif fault in ("fifo", "divisor"):
            assert supply.events == [power.OPEN, power.CLOSE]
        else:
            assert supply.events == [power.OPEN] + [power.ASSERT, power.RELEASE] * (
                2 if fault == "nack" else 1) + [power.CLOSE]
        print(f"Power bus {name}, card clock {hz}")


def probe_samples(tree, binary, kernel):
    power_samples(tree, binary, kernel)
    disk = bytes(512 * release.SECTORS)
    card = FastCard(disk, "passive", None)
    fields = probe_sample(tree, binary, kernel, card, passive=True)
    assert [int(t, 16) for t in fields[11:17]] == [
        INHERITED, 0, 7, (1 << 29) | 0x0202, 0, 0x12121010]
    assert fields[21] == b"--------"
    assert int(fields[29], 16) == GMA_INHERITED and not card.drive_writes
    print("Passive pad trace, no SDMMC or GMA writes")
    card = FastCard(disk, "hs200", (WIDTH8, 2, HS))
    fields = probe_sample(tree, binary, kernel, card)
    assert card.check() == 1 and int(fields[21], 16) == 1
    print("HS200 sector trace matches the full reference record")
    for name, bus, stage, requested, observed in (
        ("drive-lost", (0, 0, LEGACY), 7, GMA_TARGET, GMA_INHERITED),
        ("drive-restore", (WIDTH8, 2, HS), 8, GMA_INHERITED, GMA_TARGET),
    ):
        card = FastCard(disk, name, bus)
        fields = probe_sample(tree, binary, kernel, card)
        assert [int(t, 16) for t in fields[35:]] == [stage, GMA_INHERITED, requested, observed, 0]
        if name == "drive-lost":
            assert [int(t, 16) for t in fields[18:20]] == [HS200_TIMING, REJECT_HOST]
            assert card.check() == 1 and int(fields[21], 16) == 1
        else:
            card.check(fields)
        print(f"Sector probe {name}, GMA stage {stage}")


def rail_cases(tree, dtb):
    """Replace one supply at a time without touching the actual regulator nodes."""
    def put(*args):
        subprocess.run(["fdtput", *args], check=True)

    def number(node, key, value):
        put("-p", "-t", "u", dtb, node, key, str(value))

    handle = 65432
    for supply, uv in (("vmmc-supply", 3_300_000), ("vqmmc-supply", 1_800_000)):
        for fault in ("before", "after", "no-ref", "no-owner", "duplicate",
                      "wrong", "variable", "off", "switchable"):
            dtb.write_bytes(tree)
            node = EMMC + "/test-rail" if fault == "after" else "/test-rail"
            if fault == "no-ref":
                put("-d", dtb, EMMC, supply)
            else:
                number(EMMC, supply, handle)
            if fault != "no-owner":
                number(node, "phandle", handle)
                number(node, "regulator-min-microvolt", uv + int(fault == "wrong"))
                number(node, "regulator-max-microvolt", uv + int(fault in ("variable", "wrong")))
                if fault != "switchable":
                    put(dtb, node, "regulator-always-on")
                if fault == "off":
                    put("-t", "s", dtb, node, "status", "disabled")
                if fault == "duplicate":
                    number("/other-rail", "phandle", handle)
            if fault in ("before", "after"):
                raw = dtb.read_bytes()
                assert (raw.index(b"test-rail\0") < raw.index(EMMC[1:].encode() + b"\0")) == (fault == "before")
            yield supply + "-" + fault, fault in ("before", "after")


def run(tmp, control, rails_only):
    base = control.read_bytes()
    kernel, _, tree = unpack(base)
    (tmp / "zImage").write_bytes(kernel)
    key, working, _ = prepare_kits(tmp, tmp, modules="handoff split logo")
    binary = (tmp / "out/mocha/k0.bin").read_bytes()
    probe_samples(tree, binary, kernel)
    card = FastCard(bytes(512 * release.SECTORS), "power-timeout", None)
    card.supply = power.PowerBus(0x47, "timeout")
    storage_recovery.exercise(tmp, base, binary, True, card, power_failure=True)
    print("Power bus timeout requests bootloader without Linux handoff")
    pair = tmp / "1234abcd"
    pair.mkdir()

    dtb = tmp / "incoming.dtb"

    def configure(*properties):
        dtb.write_bytes(tree)
        for prop in properties:
            subprocess.run(["fdtput", dtb, EMMC, prop], check=True)
        select_tree()

    def select_tree(payload=binary):
        chosen = overlay(dtb.read_bytes(), REQUEST)
        for filename, image in (("control.img", kernel), ("k0.img", payload)):
            (pair / filename).write_bytes(repack(base, image, chosen))

    def boot(name, expected, signed=None, delays=MOCHA_DELAYS):
        print(f"Testing {name}", flush=True)
        role, reason, case = (1, 0, "valid") if signed else (0, 2, "bad-plan")
        if name == "cleanup-error":
            reason = 3
        result = boot_result(signed, role, reason, kernel)
        card = FastCard(disk, name, expected, delays)
        if name == "qualified":
            card.supply = power.PowerBus(0x47)
        normal_boot.exercise(tmp, pair, working.image, disk, case, None, split=True,
                             full=True, result=result, model=card)
        if name == "qualified":
            assert card.sources == [HS200_X8_SOURCE, ORIGINAL_SOURCE]

    root = tmp / "root"
    plan = encode(root, key, 1, "APP", working.path)
    path = root / "kernels/boot-plan.bin"
    def rails():
        for case, valid in rail_cases(tree, dtb):
            select_tree()
            boot(case, (WIDTH8, 2, HS) if valid else (0, 0, LEGACY))

    if rails_only:
        disk = release.make_volume(tmp, sectors=131072)
        rails()
        return
    path.write_bytes(plan)
    disk = release.make_volume(tmp, sectors=131072)
    configure()
    marked = tmp / "marked"
    kit_pair(marked, control, tmp / "out/mocha/k0.bin", working,
             working.record_digest(tmp), True, False, True)
    boot("qualified", (WIDTH8, 2, HS), plan)
    boot("cal-hs200", (WIDTH8, 2, HS), plan)
    for fault in ("cal-stuck", "invalid-codes"):
        print(f"Testing {fault}")
        normal_boot.exercise(tmp, marked / pair.name, working.image, disk, "cleanup-error", None,
                             split=True, full=True, marked=True,
                             model=FastCard(disk, fault, None))
    for fault in ("drive-restore", *PAD_RESTORE_FAULTS):
        print(f"Testing {fault}")
        normal_boot.exercise(tmp, marked / pair.name, working.image, disk, "cleanup-error", None,
                             split=True, full=True, marked=True,
                             model=FastCard(disk, fault, (WIDTH8, 2, HS)))
    for fault in RESTORE_FAULTS:
        print(f"Testing {fault}")
        normal_boot.exercise(tmp, marked / pair.name, working.image, disk, "cleanup-error", None,
                             split=True, full=True, marked=True,
                             model=FastCard(disk, fault, (WIDTH8, 2, HS)))
    boot("hs200", (WIDTH8, 2, HS), plan)
    boot("unsampled", (WIDTH8, 2, HS), plan)
    boot("ddr", (WIDTH8, 1, DDR), plan)
    boot("read-error", (WIDTH8, 2, HS), plan)
    normal_boot.exercise(tmp, marked / pair.name, working.image, disk, "valid", None,
                         split=True, full=True, marked=True,
                         model=FastCard(disk, "no-window", (WIDTH8, 1, DDR)))
    path.unlink()
    disk = release.make_volume(tmp, sectors=131072)
    boot("drive-live", (0, 0, LEGACY))
    boot("drive-lost", (0, 0, LEGACY))
    boot("io-reset", (0, 0, LEGACY))
    boot("wrong-pull", (0, 0, LEGACY))
    boot("cal-sticky-start", (WIDTH8, 2, HS))
    boot("cal-other", (WIDTH8, 2, HS))
    for fault in ("cal-lost", "cal-empty", "cal-periodic"):
        boot(fault, (0, 0, LEGACY))
    boot("exit-status", (WIDTH8, 2, HS))
    boot("enter-car", (WIDTH8, 1, DDR))
    boot("ddr-switch-error", (WIDTH8, 1, REDUCED))
    boot("bad-lane", (WIDTH4, 2, HS))
    boot("four", (WIDTH4, 2, HS))
    boot("retained", (WIDTH8, 2, HS))
    boot("cleanup-error", (WIDTH8, 2, HS))
    for name in ("over-budget", "no-window", "switch-error"):
        boot(name, (WIDTH8, 1, DDR))
    boot("override", (0, 0, LEGACY))
    boot("no-codes", (WIDTH8, 2, HS))
    # Even a complete set of private properties on the incoming host
    # cannot replace the built-in board's delays or calibration offsets.
    for prop in ("tap-delay", "trim-delay", "ddr-trim-delay", "calibration-offsets",
                 "sdr-max-hz", "ddr-max-hz", "max-power-class"):
        subprocess.run(["fdtput", "-t", "i", dtb, EMMC, "k0," + prop, "1"], check=True)
    subprocess.run(["fdtput", "-t", "i", dtb, EMMC, "k0,drive-ohms", "33"], check=True)
    subprocess.run(["fdtput", "-t", "i", dtb, EMMC, "k0,high-speed-mode", "0"], check=True)
    board = board_tree(binary)
    _, _, props = node(board, EMMC[1:].encode())
    alternate = bytearray(board)
    for prop, value in zip((b"k0,tap-delay", b"k0,trim-delay", b"k0,ddr-trim-delay"),
                           ALTERNATE_DELAYS, strict=True):
        struct.pack_into(">I", alternate, props[prop] + 8, value)
    for profile, delays in ((board, MOCHA_DELAYS), (alternate, ALTERNATE_DELAYS)):
        select_tree(binary.replace(board, profile))
        boot("cal-incoming-profile", (WIDTH8, 2, HS), delays=delays)
        boot("ddr", (WIDTH8, 1, DDR), delays=delays)
        boot("ddr-switch-error", (WIDTH8, 1, REDUCED), delays=delays)
    configure("mmc-ddr-1_8v")
    boot("ddr", (WIDTH8, 1, DDR))
    subprocess.run(["fdtput", "-d", dtb, EMMC, "mmc-hs200-1_8v"], check=True)
    select_tree()
    boot("cal-ddr-by-tree", (WIDTH8, 1, DDR))
    configure("no-1-8-v")
    boot("no-18", (0, 0, LEGACY))
    rails()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("control", type=Path)
    parser.add_argument("--rails-only", action="store_true")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as work:
        run(Path(work), args.control, args.rails_only)
