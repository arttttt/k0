"""CP15 and power state of the qualified tablet entry for replays of a boot.

The CPU model translates addresses but has no caches. It has other ID values
than the tablet and ignores L2CTLR. This module supplies the missing registers
and watches every change of SCTLR and ACTLR.
"""
from dataclasses import dataclass, field
import struct

from unicorn import UC_HOOK_CODE
from unicorn.arm_const import UC_ARM_REG_CP_REG, UC_ARM_REG_LR, UC_ARM_REG_PC, UC_ARM_REG_R0

SCTLR = (15, 0, 0, 1, 0, 0, 0)
M_BIT, C_BIT, I_BIT = 1 << 0, 1 << 2, 1 << 12
SMP, NS_SMP = 1 << 6, 1 << 18
PWRGATE_STATUS = 0x438  # Offset in the page of the PMC.
ONLY_CPU0 = 0x01fec15f  # Read on Mocha in all stored k0 records.
CPU1 = 1 << 9
R2P4 = 0x412fc0f4  # MIDR of a Cortex-A15 that needs other workarounds.
L2_DATA_LATENCY, L2_DATA_2_CYCLES = 0b111, 0b001
RT_MASK = 0xf << 12
MIDR_READ, NSACR_READ, L2CTLR_READ = 0xee100f10, 0xee110f51, 0xee390f50
ACTLR_READ, ACTLR_WRITE, SCTLR_WRITE = 0xee110f30, 0xee010f30, 0xee010f10
# Flags of the K0P2 record.
BUILT_ICACHE, BUILT_DCACHE, ADMITTED, USABLE, MMU_ON, DCACHE_ON, ICACHE_ON = (1 << n for n in range(7))


@dataclass
class EntryCpu:
    """The defaults are the values expected on the tablet."""
    midr: int = 0x413fc0f3
    actlr: int = 0
    nsacr: int = NS_SMP | 0xc00
    l2ctlr: int = 0x03801402
    partitions: int = ONLY_CPU0
    # SCTLR.I cannot be cleared again.
    stuck: bool = False
    # ACTLR.SMP does not read back.
    fixed_smp: bool = False
    # Enabling writes have no effect.
    ignored: bool = False
    controls: list = field(default_factory=list)
    coherency: list = field(default_factory=list)
    active: bool = False
    released: bool = False

    def attach(self, cpu, code, base):
        """Observe the CP15 instructions of k0. `code` excludes the kernel."""
        self.entry = (self.midr, self.actlr, self.nsacr, self.l2ctlr, self.partitions)
        self.inherited = cpu.reg_read(UC_ARM_REG_CP_REG, SCTLR)
        assert not self.inherited & (M_BIT | C_BIT | I_BIT)
        known = {MIDR_READ, NSACR_READ, L2CTLR_READ, ACTLR_READ, ACTLR_WRITE, SCTLR_WRITE}
        self.words = {}
        for offset in range(0, len(code) - 3, 4):
            word, = struct.unpack_from("<I", code, offset)
            if word & ~RT_MASK in known:
                self.words[base + offset] = word
        for address in self.words:
            cpu.hook_add(UC_HOOK_CODE, self.instruction, begin=address, end=address)

    def instruction(self, cpu, address, size, _):
        word = self.words[address]
        code, rt = word & ~RT_MASK, (word & RT_MASK) >> 12
        register = UC_ARM_REG_LR if rt == 14 else UC_ARM_REG_R0 + rt
        if code == SCTLR_WRITE:
            value = cpu.reg_read(register)
            assert self.actlr & SMP, "SCTLR written without coherency"
            if self.ignored and value & (M_BIT | C_BIT | I_BIT):
                cpu.reg_write(UC_ARM_REG_PC, address + size)
                return
            if self.stuck and self.controls and self.controls[-1] & I_BIT and not value & I_BIT:
                self.released = True
                cpu.reg_write(UC_ARM_REG_CP_REG, (*SCTLR, value | I_BIT))
                cpu.reg_write(UC_ARM_REG_PC, address + size)
            self.controls.append(value)
            self.active = bool(value & (M_BIT | C_BIT | (0 if self.released else I_BIT)))
            return
        if code == ACTLR_WRITE:
            assert not self.active
            self.coherency.append(cpu.reg_read(register))
            if not self.fixed_smp:
                self.actlr = self.coherency[-1]
        else:
            cpu.reg_write(register, {MIDR_READ: self.midr, NSACR_READ: self.nsacr,
                                     L2CTLR_READ: self.l2ctlr, ACTLR_READ: self.actlr}[code])
        cpu.reg_write(UC_ARM_REG_PC, address + size)

    def outside(self, access):
        """Wrap a device callback that must never run with a cache on."""
        def checked(*arguments):
            assert not self.active, "device access inside a scope"
            return access(*arguments)
        return checked

    def check(self, cpu, caches, admitted, hashed):
        """Compare the state at the exit from k0. `hashed` tells if it verified a kit."""
        if not self.stuck:
            assert cpu.reg_read(UC_ARM_REG_CP_REG, SCTLR) == self.inherited
        if not admitted:
            assert not self.controls
            assert self.coherency == ([self.entry[1] | SMP] if self.fixed_smp else [])
            return
        # Set once, before any scope, and kept for Linux.
        assert self.coherency == [self.entry[1] | SMP]
        if self.ignored or not hashed:
            assert not any(value & (M_BIT | C_BIT | I_BIT) for value in self.controls)
            return
        wanted = I_BIT | (M_BIT | C_BIT if caches == "dcache" else 0)
        assert any(value & (M_BIT | C_BIT | I_BIT) == wanted for value in self.controls)

    def record(self, caches, admitted):
        """The CPU part of K0P2 as plain words, without the scope count."""
        flags = 0
        if caches != "off":
            flags = BUILT_ICACHE | (BUILT_DCACHE if caches == "dcache" else 0)
        if admitted:
            flags |= ADMITTED
            if not self.ignored:
                flags |= USABLE | ICACHE_ON
                flags |= (MMU_ON | DCACHE_ON) if caches == "dcache" else 0
        midr, actlr, nsacr, l2ctlr, partitions = self.entry
        return dict(flags=flags, midr=midr, actlr=actlr, nsacr=nsacr, l2ctlr=l2ctlr,
                    partitions=partitions)
