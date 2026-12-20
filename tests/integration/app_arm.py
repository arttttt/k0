"""Model app-tail-v1 using the dev fixture and independent wire encoders."""
from argparse import ArgumentParser
from hashlib import sha256
from pathlib import Path
import shutil
import struct
import tempfile
import zlib

from unicorn import Uc, UC_ARCH_ARM, UC_MODE_ARM, UC_PROT_READ
from unicorn.arm_const import (UC_ARM_REG_R0, UC_ARM_REG_R1, UC_ARM_REG_R2, UC_ARM_REG_R3,
                               UC_ARM_REG_SP, UC_ARM_REG_PC, UC_ARM_REG_LR)

from plan_boot import boot_result
from trial_arm import compile_model, BASE, END, DISK
import release

MIB = 1024 * 1024
SIZE = 64 * MIB
A, B = SIZE-MIB, SIZE-MIB//2
CONFIG, SCRATCH = 72*MIB, 73*MIB
BOOT, CONFIRM, NO_WATCHDOG, ARM_FAILED, TORN, FLUSH_FAILED, NO_OPT_IN, LATE, READBACK = range(9)


def record(plan, sequence):
    data = bytearray(512)
    data[:8] = b"K0TRY\x02\0\0"
    data[8:16] = plan[8:16]
    data[16:19] = bytes([1, sequence >= 1, sequence == 2])
    data[24:120] = sha256(plan).digest() + plan[448:512]
    struct.pack_into("<Q", data, 120, sequence)
    struct.pack_into("<I", data, 508, zlib.crc32(data[:508]))
    return bytes(data)


def run(tmp, args):
    src = args.fixtures / "dev"
    key = (src / "k0-public.raw").read_bytes()
    plan = (src / "APP/kernels/plan.bin").read_bytes()
    assert len(key) == 32 and plan[16:18] == bytes([2, 1])
    fresh, spent, confirmed = [record(plan, i) for i in range(3)]
    if args.image:
        disk = args.image.read_bytes()
        assert len(disk) == SIZE and disk[A:A+512] == disk[B:B+512] == fresh
    else:
        shutil.copytree(src / "APP", tmp / "root")
        disk = release.make_volume(tmp, sectors=A//512) + bytes(MIB)
        disk[A:A+512] = disk[B:B+512] = fresh
        disk = bytes(disk)
    tables = release.tables(SIZE//512)
    headers = b"".join(bytes(tables[i]) for i in (1, 2, 0x0747bfff, 0x0747bfdf))
    binary, entry = compile_model(tmp, Path(__file__).with_suffix(".rs"))

    def start(pair, operation=BOOT, payload=b"", patch=None):
        cpu = Uc(UC_ARCH_ARM, UC_MODE_ARM)
        cpu.mem_map(BASE, END-BASE)
        cpu.mem_map(DISK, SIZE+4096)
        cpu.mem_map(CONFIG, MIB)
        cpu.mem_map(SCRATCH, 16*MIB)
        cpu.mem_write(BASE, binary)
        cpu.mem_write(DISK, disk)
        cpu.mem_write(DISK+SIZE, headers)
        for offset, data in zip((A, B), pair, strict=True):
            cpu.mem_write(DISK+offset, data)
        if patch:
            cpu.mem_write(DISK+patch[0], patch[1])
        cpu.mem_protect(DISK, A, UC_PROT_READ)
        cpu.mem_protect(DISK+SIZE, 4096, UC_PROT_READ)
        cpu.mem_write(CONFIG, key+payload)
        for reg, value in ((UC_ARM_REG_R0, DISK), (UC_ARM_REG_R1, CONFIG), (UC_ARM_REG_R2, SCRATCH),
                           (UC_ARM_REG_R3, operation), (UC_ARM_REG_SP, SCRATCH), (UC_ARM_REG_LR, END)):
            cpu.reg_write(reg, value)
        cpu.emu_start(entry, END, timeout=120_000_000)
        assert cpu.reg_read(UC_ARM_REG_PC) == END
        after = tuple(bytes(cpu.mem_read(DISK+offset, 512)) for offset in (A, B))
        result = bytes(cpu.mem_read(CONFIG+32, 128))
        flag = cpu.reg_read(UC_ARM_REG_R0)
        if operation in (CONFIRM, LATE):
            print(f"confirmation accepted={flag}", flush=True)
        else:
            assert result[:5] == b"K0BR\x01"
            print(f"operation={operation} armed={flag} role={result[6]} reason={result[7]}", flush=True)
        return flag, after, result

    initial = fresh, fresh
    attempt = fresh, spent
    accepted = confirmed, spent

    def boot(before, role, reason=0, operation=BOOT, after=None, pending=False, patch=None):
        flag, stored, result = start(before, operation, patch=patch)
        expected = bytearray(boot_result(plan, role, reason, b"model", True))
        if pending:
            expected[80] = 1
            struct.pack_into(">I", expected, 84, 30000)
        assert result == expected, (result.hex(), expected.hex())
        assert flag == int(pending) and stored == (after or before)
        return result, stored

    result, charged = boot(initial, 2, after=attempt, pending=True)
    identity = result[48:80]+result[8:16]+result[80:81]+plan[448:480]+result[16:48]
    ok, promoted, _ = start(charged, CONFIRM, identity)
    assert ok == 1 and promoted == accepted
    if args.output:
        args.output.mkdir(parents=True, exist_ok=False)
        for name, data in (("boot-result", result), ("spent-B", charged[1]), ("confirmed-A", promoted[0])):
            (args.output / name).write_bytes(data)
    for i in (0, 32, 40, 41, 73):
        wrong = bytearray(identity)
        wrong[i] ^= 1
        assert start(charged, CONFIRM, bytes(wrong))[:2] == (0, charged)
    assert start(charged, LATE, identity)[:2] == (0, charged)
    assert start(promoted, CONFIRM, identity)[:2] == (0, promoted)
    boot(charged, 1, 7)
    boot(promoted, 2)
    if args.short:
        return
    boot(initial, 1, 8, NO_WATCHDOG)
    boot(initial, 1, 6, NO_OPT_IN)
    boot(initial, 1, 8, ARM_FAILED, after=attempt)
    boot(initial, 0, 9, FLUSH_FAILED, after=attempt)
    boot(initial, 0, 9, READBACK, after=attempt)
    torn = fresh, spent[:256] + fresh[256:]
    boot(initial, 1, 9, TORN, after=torn)
    boot(torn, 1, 6)
    boot((confirmed, fresh), 1, 6)
    boot(initial, 1, 6, patch=(1024+4, struct.pack("<I", SIZE//4096)))
    candidate = plan[320:384].rstrip(b"\0").decode()
    desc = (src / "APP" / candidate.lstrip("/") / "kit.bin").read_bytes()
    assert disk.count(desc) == 1
    boot(initial, 1, 4, patch=(disk.index(desc), b"X"))
    print("APP tail, watchdog, fallback and confirmation passed", flush=True)


if __name__ == "__main__":
    parser = ArgumentParser(description=__doc__)
    parser.add_argument("fixtures", type=Path)
    parser.add_argument("--image", type=Path)
    parser.add_argument("--output", type=Path)
    parser.add_argument("--short", action="store_true")
    with tempfile.TemporaryDirectory() as work:
        run(Path(work), parser.parse_args())
