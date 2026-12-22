"""Execute the CP15 cache and MMU operations and check encodings and order.

The CPU model translates addresses but has no caches. This test cannot detect
stale contents.
"""
from dataclasses import dataclass, field
from pathlib import Path
import struct
import tempfile

from unicorn import (Uc, UC_ARCH_ARM, UC_MODE_ARM, UC_HOOK_CODE, UC_HOOK_MEM_READ,
                     UC_HOOK_MEM_WRITE, UC_PROT_EXEC, UC_PROT_READ)
from unicorn.arm_const import (UC_ARM_REG_CP_REG, UC_ARM_REG_CPSR, UC_ARM_REG_LR, UC_ARM_REG_PC,
                               UC_ARM_REG_R0, UC_ARM_REG_R1, UC_ARM_REG_R2, UC_ARM_REG_R3,
                               UC_ARM_REG_SP, UC_CPU_ARM_CORTEX_A15)

from trial_arm import link_model, BASE, END

DATA = END
DATA_SIZE = 0x2000
MARKER = DATA
STACK = DATA + DATA_SIZE
# One first level and one second level for the partly mapped data section.
TABLES, TABLES_SIZE = 0x300000, 0x4000 + 0x400
TIMEOUT_US = 60_000_000
SCTLR = (15, 0, 0, 1, 0, 0, 0)
TTBR0, TTBCR, DACR = (15, 0, 0, 2, 0, 0, 0), (15, 0, 0, 2, 0, 0, 2), (15, 0, 0, 3, 0, 0, 0)
M_BIT, C_BIT, Z_BIT, I_BIT, TRE_BIT = 1 << 0, 1 << 2, 1 << 11, 1 << 12, 1 << 28
LONG_DESCRIPTORS = 1 << 31
INHERITED = 0x10c5007a  # SCTLR read on one Mocha before k0 changes anything.
SUPERVISOR, USER, SYSTEM = 0xd3, 0xd0, 0xdf  # IRQ and FIQ masked.
(REFUSED, COMPLETED, NOT_ENABLED, NOT_RESTORED, SHARED_GRANULE, BAD_STATE, _,
 BAD_TABLES) = range(8)
OPERATIONS = (ICACHE, CLEAN_INVALIDATE, DEVICE_WRITE, PUBLISH_CODE, CLEAN_INVALIDATE_ALL,
              DATA_CACHE) = range(6)
PARKED = "parked"  # The CPU waits forever inside the transition.
SMP, NS_SMP = 1 << 6, 1 << 18
R2P4, R3P3 = 0x412fc0f4, 0x413fc0f3

# ARM encodings with the transfer register in bits 15:12 cleared.
RT_MASK = 0xf << 12
CP15_MASK, CP15 = 0x0f000f10, 0x0e000f10
DSB_SY, ISB_SY, WFE = 0xf57ff04f, 0xf57ff06f, 0xe320f002
SCTLR_WRITE, CSSELR_WRITE, ACTLR_WRITE = 0xee010f10, 0xee400f10, 0xee010f30
CCSIDR_READ, CSSELR_READ = 0xee300f10, 0xee500f10
IGNORED_OPERAND = {0xee070f15: "iciallu", 0xee070fd5: "bpiall", 0xee080f17: "tlbiall"}
OPERAND = {0xee070f3e: "dccimvac", 0xee070f5e: "dccisw",
           0xee020f10: "ttbr0", 0xee020f50: "ttbcr", 0xee030f10: "dacr"}
SYNCHRONIZE = ["dsb", "iciallu", "bpiall", "dsb", "isb"]
SET_SMP = ["dsb", ("actlr", SMP), "isb", "dsb"]

DATA_OR_UNIFIED = (2, 3, 4)
STALE_SELECTOR = 5  # An inherited CSSELR value: level 3, instruction cache.


@dataclass(frozen=True)
class Level:
    """One cache level. `kind` is the CLIDR type field."""
    kind: int
    sets: int = 1
    ways: int = 1
    line: int = 16

    def ccsidr(self):
        return (self.sets - 1) << 13 | (self.ways - 1) << 3 | (self.line.bit_length() - 5)


@dataclass
class State:
    """Registers read by the firmware. Defaults describe a Cortex-A15."""
    sctlr: int = INHERITED
    cpsr: int = SUPERVISOR
    midr: int = R3P3
    actlr: int = SMP
    nsacr: int = 0
    smp_sticks: bool = True
    levels: tuple = (Level(3, 256, 2, 64), Level(4, 2048, 16, 64))
    coherency: int = 2
    # Written SCTLR values that take effect as another value.
    effective: dict = field(default_factory=dict)
    # Arbitrary inherited values, without effect while the MMU is off.
    ttbr0: int = 0x12340000
    ttbcr: int = 7
    dacr: int = 0xe4e4e4e4

    def clidr(self):
        return self.coherency << 24 | sum(level.kind << 3*i for i, level in enumerate(self.levels))


def transfer_register(rt):
    # R0 to R12 have consecutive register numbers.
    return UC_ARM_REG_LR if rt == 14 else UC_ARM_REG_R0 + rt


def transitions(steps):
    """Bounds of each block that turns the data cache on or off.

    Turning on starts with the DSB before the walk and ends with C set. Turning
    off starts with C clear and M set and ends with the last SCTLR write.
    """
    first = None
    for at, step in enumerate(steps):
        if step[0] == "dccisw" and first is None:
            first = max(i for i in range(at) if steps[i] == "dsb")
        elif step[0] == "sctlr":
            active = step[1] & (M_BIT | C_BIT)
            if active == M_BIT:
                first = at
            elif first is not None and (active or steps[at - 1] == "dsb"):
                yield first, at
                first = None


def run(model, operation, state, start=0, size=1):
    binary, entry = model
    cpu = Uc(UC_ARCH_ARM, UC_MODE_ARM)
    cpu.ctl_set_cpu_model(UC_CPU_ARM_CORTEX_A15)
    cpu.mem_map(BASE, END - BASE, UC_PROT_READ | UC_PROT_EXEC)
    cpu.mem_map(DATA, DATA_SIZE)
    cpu.mem_map(TABLES, 0x5000)
    cpu.mem_write(TABLES, b"\xff" * TABLES_SIZE)
    cpu.mem_write(BASE, binary)
    translation = {TTBCR: state.ttbcr, TTBR0: state.ttbr0, DACR: state.dacr}
    for register, value in {SCTLR: state.sctlr, **translation}.items():
        cpu.reg_write(UC_ARM_REG_CP_REG, (*register, value))
    cpu.reg_write(UC_ARM_REG_CPSR, state.cpsr)
    for reg, value in ((UC_ARM_REG_R0, operation), (UC_ARM_REG_R1, MARKER), (UC_ARM_REG_R2, start),
                       (UC_ARM_REG_R3, size), (UC_ARM_REG_SP, STACK), (UC_ARM_REG_LR, END)):
        cpu.reg_write(reg, value)
    steps, words, accesses, parked = [], {}, [], False
    selector, actlr = STALE_SELECTOR, state.actlr

    def ccsidr():
        assert steps[-1] == "isb", "CSSELR change was not synchronized"
        level, instruction = selector >> 1, selector & 1
        assert not instruction and state.levels[level].kind in DATA_OR_UNIFIED
        return state.levels[level].ccsidr()

    # The CPU model has fixed values. Supply the tested ones.
    supplied = {0xee100f10: lambda: state.midr, 0xee110f30: lambda: actlr,
                0xee110f51: lambda: state.nsacr, 0xee390f50: lambda: 0x03801402,
                0xee300f30: state.clidr,
                CCSIDR_READ: ccsidr, CSSELR_READ: lambda: selector}
    # CTR, SCTLR, TTBR0, TTBCR, DACR
    passed = {0xee100f30, 0xee110f10, 0xee120f10, 0xee120f50, 0xee130f10}

    def instruction(machine, address, length, _):
        nonlocal selector, actlr, parked
        word = words.get(address)
        if word is None:
            word, = struct.unpack("<I", machine.mem_read(address, 4))
            words[address] = word
        if word in (DSB_SY, ISB_SY):
            steps.append("dsb" if word == DSB_SY else "isb")
            return
        if word == WFE:
            parked = True
            machine.emu_stop()
            return
        if word & CP15_MASK != CP15:
            return
        code, register = word & ~RT_MASK, transfer_register((word & RT_MASK) >> 12)
        skip = False
        if code in supplied:
            machine.reg_write(register, supplied[code]())
            skip = True
        elif code in IGNORED_OPERAND:
            steps.append(IGNORED_OPERAND[code])
        elif code in OPERAND:
            steps.append((OPERAND[code], machine.reg_read(register)))
        elif code == SCTLR_WRITE:
            value = machine.reg_read(register)
            steps.append(("sctlr", value))
            if value in state.effective:
                machine.reg_write(UC_ARM_REG_CP_REG, (*SCTLR, state.effective[value]))
                skip = True
        elif code == ACTLR_WRITE:
            steps.append(("actlr", machine.reg_read(register)))
            if state.smp_sticks:
                actlr = machine.reg_read(register)
            skip = True
        elif code == CSSELR_WRITE:
            selector = machine.reg_read(register)
            skip = True
        else:
            assert code in passed, hex(word)
        if skip:
            machine.reg_write(UC_ARM_REG_PC, address + length)

    def store(machine, access, address, length, value, _):
        steps.append("run")

    def access(*_):
        accesses.append(len(steps))

    cpu.hook_add(UC_HOOK_CODE, instruction)
    cpu.hook_add(UC_HOOK_MEM_WRITE, store, begin=MARKER, end=MARKER + 3)
    cpu.hook_add(UC_HOOK_MEM_READ | UC_HOOK_MEM_WRITE, access)
    cpu.emu_start(entry, END, timeout=TIMEOUT_US)
    # No load or store may split the steps that empty the caches in a
    # transition from those that change the translation.
    for first, last in transitions(steps):
        assert not any(first < at <= last for at in accesses), "memory access in a transition"
    sctlr = cpu.reg_read(UC_ARM_REG_CP_REG, SCTLR)
    if parked:
        return PARKED, steps, sctlr
    assert cpu.reg_read(UC_ARM_REG_PC) == END
    assert selector == STALE_SELECTOR
    for register, value in translation.items():
        assert cpu.reg_read(UC_ARM_REG_CP_REG, register) == value
    return cpu.reg_read(UC_ARM_REG_R0), steps, sctlr


def check_icache(model):
    off, on = INHERITED, INHERITED | I_BIT
    enable, disable = [("sctlr", on), "isb"], [("sctlr", off), "isb"]
    for inherited, before, after in ((off, enable, disable), (on, [], [])):
        expected = SYNCHRONIZE + before + ["run"] + after + SYNCHRONIZE
        assert run(model, ICACHE, State(sctlr=inherited)) == (COMPLETED, expected, inherited)
    # A write without effect is reported, separately for each transition.
    for ignored, result, tail, left in (
        (on, NOT_ENABLED, [], off),
        (off, NOT_RESTORED, ["run"] + disable + SYNCHRONIZE, on),
    ):
        expected = SYNCHRONIZE + enable + tail
        assert run(model, ICACHE, State(effective={ignored: left})) == (result, expected, left)


def check_refusals(model):
    """An unsupported CPU state must not see any maintenance or write."""
    for operation in OPERATIONS:
        for state in (State(cpsr=USER), State(cpsr=SYSTEM), State(sctlr=INHERITED | Z_BIT),
                      State(actlr=0), State(actlr=0, nsacr=NS_SMP, midr=R2P4),
                      State(actlr=0, nsacr=NS_SMP, sctlr=INHERITED | I_BIT)):
            assert run(model, operation, state) == (REFUSED, [], state.sctlr)


def check_coherency(model):
    """SMP is set before any maintenance and is not cleared afterwards."""
    for operation in OPERATIONS:
        start, size = (TABLES, TABLES_SIZE) if operation == DATA_CACHE else (0x80000000, 64)
        ready = run(model, operation, State(), start, size)
        assert ready[0] == COMPLETED
        missing = State(actlr=0, nsacr=NS_SMP)
        assert run(model, operation, missing, start, size) == (ready[0], SET_SMP + ready[1], ready[2])
        # A write that does not read back ends in a refusal.
        missing.smp_sticks = False
        assert run(model, operation, missing, start, size) == (REFUSED, SET_SMP, INHERITED)


def check_addresses(model):
    line, start = 64, 0x80000030
    lines = [0x80000000, 0x80000040]
    for operation, tail in ((CLEAN_INVALIDATE, []), (PUBLISH_CODE, SYNCHRONIZE)):
        expected = ["dsb"] + [("dccimvac", at) for at in lines] + ["dsb"] + tail
        assert run(model, operation, State(), start, 0x20) == (COMPLETED, expected, INHERITED)
    # The last line of the address space ends the loop without wrapping.
    top = 2**32 - line
    # Both sides of a transfer drop the line.
    expected = ["dsb", ("dccimvac", top), "dsb"] * 2
    assert run(model, DEVICE_WRITE, State(), top, line) == (COMPLETED, expected, INHERITED)
    assert run(model, DEVICE_WRITE, State(), top, line - 1) == (SHARED_GRANULE, [], INHERITED)


def targets(levels, coherency):
    """Set/way operands of each level from ARM DDI 0406C.d, B4.2.1."""
    for index, level in enumerate(levels[:coherency]):
        if level.kind in DATA_OR_UNIFIED:
            way_bits = (level.ways - 1).bit_length()
            yield [(way << 32 - way_bits if way_bits else 0) | set_ * level.line | index << 1
                   for way in reversed(range(level.ways)) for set_ in reversed(range(level.sets))]


def check_hierarchy(model):
    a15 = State()
    for levels, coherency in (
        (a15.levels, a15.coherency),
        # One way has no way field. One set and one way is a single line.
        ((Level(2, 8, 1, 32), Level(4, 1, 1, 64)), 2),
        # Neither count has to be a power of two.
        ((Level(3, 6, 3, 16), Level(4, 5, 12, 128)), 2),
        # Skip an instruction cache and stop at the level of coherency.
        ((Level(1), Level(4, 4, 4, 64), Level(4, 4, 4, 64)), 2),
        ((Level(3, 4, 4, 64),), 0),
    ):
        result, steps, after = run(model, CLEAN_INVALIDATE_ALL, State(levels=levels, coherency=coherency))
        assert (result, after) == (COMPLETED, INHERITED)
        assert steps[0] == "dsb" and steps[-1] == "isb"
        # Split at barriers. Selecting a level issues only an ISB.
        groups, group = [], []
        for step in steps:
            if step == "dsb":
                groups.append(group)
                group = []
            elif step != "isb":
                group.append(step)
        assert not group, "maintenance without a final DSB"
        groups = [group for group in groups if group]
        for group, operands in zip(groups, targets(levels, coherency), strict=True):
            assert len(group) == len(operands)
            assert set(group) == {("dccisw", operand) for operand in operands}


def check_data_cache(model):
    levels = Level(3, 4, 2, 64), Level(4, 4, 4, 64)
    walk = ["dsb"]
    for operands in targets(levels, 2):
        walk += ["isb"] + [("dccisw", operand) for operand in operands] + ["dsb"]
    invalidate = ["tlbiall", "iciallu", "bpiall", "dsb", "isb"]
    off, prepared = INHERITED, INHERITED & ~TRE_BIT
    on, bypassed = prepared | M_BIT | C_BIT, prepared | M_BIT
    enable = (walk + [("ttbcr", 0), ("ttbr0", TABLES), ("dacr", 1), ("sctlr", prepared), "isb"]
              + invalidate + [("sctlr", on), "isb", "isb"])

    def disable(value):
        return ["dsb", ("sctlr", value), "isb"] + walk + [("sctlr", off), "isb"]

    def attempt(**changes):
        return run(model, DATA_CACHE, State(levels=levels, **changes), TABLES, TABLES_SIZE)

    state = State()
    restore = invalidate + [("ttbcr", state.ttbcr), ("ttbr0", state.ttbr0),
                            ("dacr", state.dacr), "isb", "isb"]
    complete = enable + ["run"] + disable(bypassed)
    assert attempt() == (COMPLETED, complete + restore, off)
    # TEX remap stays clear at the end.
    assert attempt(effective={off: prepared}) == (NOT_RESTORED, complete + restore, prepared)
    # Neither enable takes effect, or only one. The closure must not run. With
    # M alone, the code between the transitions already uses the map.
    for taken in (prepared, prepared | C_BIT, bypassed):
        failed = enable + disable(taken & ~C_BIT) + restore
        assert attempt(effective={on: taken}) == (NOT_ENABLED, failed, off)
    # The MMU stays on. The table registers must keep the live map.
    assert attempt(effective={off: bypassed}) == (PARKED, complete, bypassed)
    # Nothing is written for a refusal.
    assert attempt(ttbcr=LONG_DESCRIPTORS) == (BAD_STATE, [], off)
    for start, size, result in ((TABLES, TABLES_SIZE - 4, BAD_TABLES),
                                (TABLES + 0x400, TABLES_SIZE, BAD_TABLES)):
        assert run(model, DATA_CACHE, State(levels=levels), start, size) == (result, [], off)


def check(tmp):
    model = link_model(tmp, Path(__file__).with_suffix(".rs"), "exercise_cache")
    check_icache(model)
    check_refusals(model)
    check_coherency(model)
    check_addresses(model)
    check_hierarchy(model)
    check_data_cache(model)
    print("ARM cache and MMU encodings, order, geometry, restoration and refusals passed")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as work:
        check(Path(work))
