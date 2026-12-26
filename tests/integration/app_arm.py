"""Exercise console profiles and automatic trials with disposable signed kits."""
from argparse import ArgumentParser
from dataclasses import dataclass
from hashlib import sha256
from pathlib import Path
import struct
import tempfile
import zlib

from unicorn import Uc, UC_ARCH_ARM, UC_MODE_ARM, UC_PROT_READ
from unicorn.arm_const import (UC_ARM_REG_R0, UC_ARM_REG_R1, UC_ARM_REG_R2, UC_ARM_REG_R3,
                               UC_ARM_REG_SP, UC_ARM_REG_PC, UC_ARM_REG_LR)

import early_memory
import normal_boot
import watchdog
from pack_split import field, public_key
from plan_boot import REPORT_BYTES, REQUEST, boot_result, encode
from probe_image import unpack
from ram_pair import overlay, repack
from split_kit import prepare_kits, signed_record
from trial_arm import compile_model, BASE, END, DISK
import release
from k0br import decode

MIB = 1024 * 1024
SIZE = 64 * MIB
A, B = SIZE-MIB, SIZE-MIB//2
CONFIG, SCRATCH = 72*MIB, 73*MIB
(BOOT, CONFIRM, NO_WATCHDOG, ARM_FAILED, TORN, FLUSH_FAILED, NO_OPT_IN, LATE,
 READBACK, OTHER_PORT, OTHER_CONFIRM, FRACTIONAL_PERIOD, EXCESSIVE_PERIOD, NO_REPORT,
 OTHER_BOOT, UNCERTAIN, CLOSE_FAILED, LATE_COMMIT, WORKING_IO, WORKING_ONLY_BUDGET) = range(20)
WATCHDOG_REGS = struct.Struct("<III")
OTHER_SECONDS = 12
# Faults of the state medium, combined with an operation by faulty().
WRITE_LOST, WRITE_TORN, WRITE_APPLIED, FLUSH_LOST = range(1, 5)
READ_RECORD = 16  # plus the number of the record read that fails
STORAGE_FAILED = 3
TRIAL_COMMIT_FAILED = 9


@dataclass
class RecordReads:
    """A/B read ordinals measured on a successful run of the ARM model."""

    before_write: int = 0
    total: int = 0

    def ordinals(self, pair, *, admission=False):
        # Admission (debit only), pre-write check and readback each need both records.
        assert self.before_write >= len(pair) * (2 if admission else 1)
        assert self.total - self.before_write >= len(pair)
        return range(self.total)


def record(plan, sequence):
    data = bytearray(512)
    data[:8] = b"K0TRY\x02\0\0"
    data[8:16] = plan[8:16]
    data[16:19] = bytes([1, sequence >= 1, sequence == 2])
    data[24:120] = sha256(plan).digest() + plan[448:512]
    struct.pack_into("<Q", data, 120, sequence)
    struct.pack_into("<I", data, 508, zlib.crc32(data[:508]))
    return bytes(data)


def faulty(operation, fault):
    return operation | fault << 8


def dev_image(tmp, key, kit):
    """Build a UART variant of a temporary kit without changing the source archive."""
    command = "rdinit=/init fbcon=font:TER16x32 console=tty0 console=ttyS0,115200n8 consoleblank=0 panic=10"
    kernel, _, tree = unpack(kit.image)
    tree = overlay(tree, 'stdout-path = "serial0:115200n8";')
    image = bytearray(repack(kit.image, kernel, tree))
    image[64:576] = field(command, 512)
    folder = kit.folder(tmp)
    descriptor = folder / "kernel-manifest.bin"
    header = bytearray(descriptor.read_bytes()[:448])
    header[148:276] = field(command, 128)
    # Bind this synthetic release to the changed image, not the public ZIP.
    header[276:308] = sha256(image).digest()
    header[-36:] = struct.pack("<I32s", len(tree), sha256(tree).digest())
    (folder / "board.dtb").write_bytes(tree)
    descriptor.write_bytes(signed_record(tmp, key, header))
    return bytes(image)


def check_profiles(tmp, control, payload, image, plan, disk, dev_kit):
    kernel, _, tree = unpack(control)
    for dev in (False, True):
        props = REQUEST
        if dev:
            props += 'k0,profile = "dev"; k0,trial-state = "app-tail-v1";'
        chosen = overlay(tree, props)
        (tmp / "control.img").write_bytes(repack(control, kernel, chosen))
        (tmp / "k0.img").write_bytes(repack(control, payload, chosen))
        if dev and dev_kit:
            for args in (b"", b"mem=bad\0"):
                normal_boot.exercise(tmp, tmp, image, disk, "bad-firmware", None, split=True,
                                     full=True, result=boot_result(None, 0, 2, kernel, dev), raw=args)
        valid = dev == dev_kit
        for ram in release.REJECTED_RAM if valid else ():
            normal_boot.exercise(tmp, tmp, image, disk, "bad-firmware", None, split=True, full=True,
                                 result=boot_result(None, 0, 2, kernel, dev), ram=ram)
        # The physical port always uses the read-only policy.
        reason = (6 if dev else 0) if valid else 5
        for ram, banks in ((release.TWO_GIB, early_memory.LOW_ONLY),
                           (release.THREE_GIB, early_memory.BOTH_BANKS)):
            normal_boot.exercise(tmp, tmp, image, disk, "valid" if valid else "mismatch",
                                 None, split=True, full=True, ram=ram,
                                 result=boot_result(plan, int(valid), reason, kernel, dev))
            if valid and not dev:
                # Continue in Linux with the tree that k0 passed in r2.
                zimage, ramdisk, _ = unpack(image)
                command = image[64:576].split(b"\0", 1)[0] + b" " + ram.platform.encode()
                early_memory.replay_kit(zimage, ramdisk, (tmp / "out.dtb").read_bytes(),
                                        len(command) + 1, banks=banks)


def run(tmp, control):
    kernel, _, _ = unpack(control)
    (tmp / "zImage").write_bytes(kernel)
    signer, working, trial = prepare_kits(tmp, tmp)
    key = public_key(signer)
    payload = (tmp / "out/mocha/k0.bin").read_bytes()
    root = tmp / "root"
    path = root / "kernels/boot-plan.bin"
    plan = encode(root, signer, 1, "APP", working.path)
    path.write_bytes(plan)
    check_profiles(tmp, control, payload, working.image, plan,
                   release.make_volume(tmp, sectors=SIZE//512), False)

    image = dev_image(tmp, signer, working)
    dev_image(tmp, signer, trial)
    plan = encode(root, signer, 2, "APP", working.path, trial.path, limit=1)
    path.write_bytes(plan)
    fresh, spent, confirmed = [record(plan, i) for i in range(3)]
    alternate = encode(root, signer, 3, "OS-B", working.path, trial.path, limit=1)
    (root / "boot").mkdir(exist_ok=True)
    (root / "boot/next").write_bytes(alternate)
    # A tail of nonzero neighbours exposes any stray write.
    disk = release.make_volume(tmp, sectors=A//512) + b"\xa5"*MIB
    disk[A:A+512] = disk[B:B+512] = fresh
    disk = bytes(disk)
    check_profiles(tmp, control, payload, image, plan, disk, True)

    def headers(label):
        tables = release.tables(SIZE//512, label)
        return b"".join(bytes(tables[i]) for i in (1, 2, 0x0747bfff, 0x0747bfdf))

    binary, entry = compile_model(tmp, Path(__file__).with_suffix(".rs"))

    def start(pair, operation=BOOT, payload=b"", patch=None, *, reads=None):
        cpu = Uc(UC_ARCH_ARM, UC_MODE_ARM)
        cpu.mem_map(BASE, END-BASE)
        cpu.mem_map(DISK, SIZE+4096)
        cpu.mem_map(CONFIG, MIB)
        cpu.mem_map(SCRATCH, 16*MIB)
        cpu.mem_write(BASE, binary)
        cpu.mem_write(DISK, disk)
        cpu.mem_write(DISK+SIZE, headers("OS-B" if operation in (OTHER_PORT, OTHER_CONFIRM, NO_REPORT, OTHER_BOOT) else "APP"))
        for offset, data in zip((A, B), pair, strict=True):
            cpu.mem_write(DISK+offset, data)
        if patch:
            cpu.mem_write(DISK+patch[0], patch[1])
        cpu.mem_protect(DISK, A, UC_PROT_READ)
        cpu.mem_protect(DISK+SIZE, 4096, UC_PROT_READ)
        if operation == OTHER_PORT:
            cpu.mem_write(CONFIG, key + bytes(REPORT_BYTES + WATCHDOG_REGS.size) + payload)
        else:
            cpu.mem_write(CONFIG, key+payload)
        for reg, value in ((UC_ARM_REG_R0, DISK), (UC_ARM_REG_R1, CONFIG), (UC_ARM_REG_R2, SCRATCH),
                           (UC_ARM_REG_R3, operation), (UC_ARM_REG_SP, SCRATCH), (UC_ARM_REG_LR, END)):
            cpu.reg_write(reg, value)
        cpu.emu_start(entry, END, timeout=120_000_000)
        assert cpu.reg_read(UC_ARM_REG_PC) == END
        after = tuple(bytes(cpu.mem_read(DISK+offset, 512)) for offset in (A, B))
        tail = bytearray(disk[A:])
        tail[:512], tail[B-A:B-A+512] = after
        assert bytes(cpu.mem_read(DISK+A, MIB)) == tail
        result = bytes(cpu.mem_read(CONFIG+32, REPORT_BYTES))
        flag = cpu.reg_read(UC_ARM_REG_R0)
        registers = WATCHDOG_REGS.unpack(cpu.mem_read(CONFIG+len(key)+REPORT_BYTES, WATCHDOG_REGS.size))
        if reads is not None:
            # Exchange.record_reads follows the fixed-size signed plan.
            offset = CONFIG + len(key) + REPORT_BYTES + WATCHDOG_REGS.size + len(plan)
            counters = struct.Struct("<II")
            reads.before_write, reads.total = counters.unpack(cpu.mem_read(offset, counters.size))
        if operation in (UNCERTAIN, CLOSE_FAILED):
            assert flag == normal_boot.WATCHDOG_STOP and result == bytes(REPORT_BYTES)
            assert registers[0] and registers[1] and registers[2] == int(operation == CLOSE_FAILED)
            return after
        if operation in (OTHER_PORT, OTHER_BOOT):
            if flag:
                assert registers == (watchdog.ENABLE | watchdog.PERIODIC | watchdog.RELOAD,
                                     watchdog.PMC_TO_CAR | (OTHER_SECONDS << 4) | watchdog.TIMER5,
                                     watchdog.ENABLED)
            else:
                assert registers == (0, 0, 0)
            if operation == OTHER_BOOT:
                return flag, after, result
            assert result == bytes(REPORT_BYTES)
            return flag, after
        if operation == NO_REPORT:
            assert flag == 0 and after == pair and registers == (0, 0, 0)
            return result[:32]
        if operation & 0xff in (CONFIRM, LATE, OTHER_CONFIRM):
            print(f"confirmation accepted={flag}", flush=True)
        else:
            if flag:
                watchdog.check_handoff(registers, struct.unpack_from(">I", result, 84)[0])
            else:
                assert registers == ((watchdog.ENABLE if operation == NO_WATCHDOG else 0), 0, 0)
            assert result[:5] == b"K0BR\x02"
            decode(result)
            print(f"operation={operation} armed={flag} role={result[6]} reason={result[7]}", flush=True)
        return flag, after, result

    for label, limit in (("APP", 1), ("OS-B", 2)):
        signed = encode(root, signer, 3, label, working.path, trial.path, limit=limit)
        before = (record(signed, 0),) * 2
        assert start(before, OTHER_PORT, signed) == (0, before)
    ready, used, done = [record(alternate, i) for i in range(3)]
    working_archive = alternate[256:288]
    assert start((ready, ready), NO_REPORT) == working_archive
    print("OS-B without a ticket channel selected working and preserved both records", flush=True)
    assert start((ready, ready), OTHER_PORT, alternate) == (OTHER_SECONDS * 1000, (ready, used))
    expected = bytearray(boot_result(alternate, 2, 0, b"model", True, label="OS-B"))
    expected[80] = 1
    struct.pack_into(">I", expected, 84, OTHER_SECONDS * 1000)
    assert start((ready, ready), OTHER_BOOT) == (1, (ready, used), expected)
    identity = sha256(alternate).digest() + alternate[8:16][::-1] + bytes([1]) + alternate[448:512]
    assert start((ready, used), OTHER_CONFIRM, identity)[:2] == (1, (done, used))
    print("OS-B model verified debit, 12 s watchdog and confirmation", flush=True)

    initial = fresh, fresh
    attempt = fresh, spent
    accepted = confirmed, spent

    def boot(before, role, reason=0, operation=BOOT, after=None, pending=False, patch=None, *, reads=None):
        flag, stored, result = start(before, operation, patch=patch, reads=reads)
        expected = bytearray(boot_result(plan, role, reason, b"model", True))
        if pending:
            expected[80] = 1
            struct.pack_into(">I", expected, 84, 30000)
        assert result == expected, (result.hex(), expected.hex())
        assert flag == int(pending) and stored == (after or before)
        return result, stored

    boot(initial, 1, 6, operation=WORKING_ONLY_BUDGET)
    boot(accepted, 1, 4, operation=WORKING_ONLY_BUDGET)
    manual = encode(root, signer, 4, "APP", working.path, trial.path)
    assert disk.count(plan) == 1
    assert start(initial, WORKING_ONLY_BUDGET, patch=(disk.index(plan), manual)) == (
        0, initial, boot_result(manual, 1, 4, b"model", True))
    boot(initial, 1, 6, operation=LATE_COMMIT)
    for op in (UNCERTAIN, CLOSE_FAILED):
        assert start(initial, op) == attempt
    debit, confirmation = RecordReads(), RecordReads()
    result, charged = boot(initial, 2, after=attempt, pending=True, reads=debit)
    identity = result[48:80]+result[8:16]+result[80:81]+plan[448:480]+result[16:48]
    ok, promoted, _ = start(charged, CONFIRM, identity, reads=confirmation)
    assert ok == 1 and promoted == accepted
    for i in (0, 32, 40, 41, 73):
        wrong = bytearray(identity)
        wrong[i] ^= 1
        assert start(charged, CONFIRM, bytes(wrong))[:2] == (0, charged)
    assert start(charged, LATE, identity)[:2] == (0, charged)
    assert start(promoted, CONFIRM, identity)[:2] == (0, promoted)
    boot(charged, 1, 7)
    boot(promoted, 2)
    boot(initial, 1, 8, NO_WATCHDOG)
    boot(initial, 1, 8, FRACTIONAL_PERIOD)
    boot(initial, 1, 8, EXCESSIVE_PERIOD)
    boot(initial, 1, 6, NO_OPT_IN)
    boot(initial, 1, 8, ARM_FAILED, after=attempt)
    boot(initial, 0, TRIAL_COMMIT_FAILED, FLUSH_FAILED, after=attempt)
    boot(initial, 0, TRIAL_COMMIT_FAILED, READBACK, after=attempt)
    torn = fresh, spent[:256] + fresh[256:]
    boot(initial, 1, TRIAL_COMMIT_FAILED, TORN, after=torn)
    boot(initial, 0, STORAGE_FAILED, WORKING_IO, after=torn)
    boot(torn, 1, 6)
    boot((confirmed, fresh), 1, 6)
    boot(initial, 1, 6, patch=(1024+4, struct.pack("<I", SIZE//4096)))
    desc = (trial.folder(tmp) / "kernel-manifest.bin").read_bytes()
    assert disk.count(desc) == 1
    boot(initial, 1, 4, patch=(disk.index(desc), b"X"))

    # An APP left mounted for writing cannot be read at all. No state
    # grants a trial or a working kit from it.
    flags, = struct.unpack_from("<I", disk, 1024+96)
    dirty = 1024+96, struct.pack("<I", flags | 4)
    recovery = boot_result(None, 0, 10, b"model", True)
    for pair in (initial, attempt, accepted):
        assert start(pair, patch=dirty) == (0, pair, recovery)
    assert start(attempt, CONFIRM, identity, patch=dirty)[:2] == (0, attempt)

    # A failed debit write ends the session. The next boot of each pair
    # is checked above: initial, attempt and torn.
    for fault, stored in ((WRITE_LOST, initial), (WRITE_TORN, torn),
                          (WRITE_APPLIED, attempt), (FLUSH_LOST, initial)):
        boot(initial, 0, TRIAL_COMMIT_FAILED, faulty(BOOT, fault), after=stored)
    for number in debit.ordinals(initial, admission=True):
        reason = STORAGE_FAILED if number < len(initial) else TRIAL_COMMIT_FAILED
        stored = initial if number < debit.before_write else attempt
        boot(initial, 0, reason, faulty(BOOT, READ_RECORD + number), after=stored)

    half = confirmed[:256] + fresh[256:], spent
    for fault, stored in ((WRITE_LOST, attempt), (WRITE_TORN, half),
                          (WRITE_APPLIED, accepted), (FLUSH_LOST, attempt)):
        assert start(attempt, faulty(CONFIRM, fault), identity)[:2] == (2, stored)
    for number in confirmation.ordinals(attempt):
        stored = attempt if number < confirmation.before_write else accepted
        operation = faulty(CONFIRM, READ_RECORD + number)
        assert start(attempt, operation, identity)[:2] == (2, stored)
    print(f"Injected A/B read errors on debit={debit.total}, confirmation={confirmation.total}", flush=True)
    # A torn confirmation is never completed and selects working.
    assert start(half, CONFIRM, identity)[:2] == (0, half)
    boot(half, 1, 6)
    print("APP tail, watchdog, fallback and confirmation passed", flush=True)


if __name__ == "__main__":
    parser = ArgumentParser(description=__doc__)
    parser.add_argument("control", type=Path, help="plain Android v0 RAM control image")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as work:
        run(Path(work), args.control.read_bytes())
