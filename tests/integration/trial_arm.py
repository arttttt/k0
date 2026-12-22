"""Run the Rust trial-store code on a fresh ARM CPU for every power cut."""
from pathlib import Path
import json
import os
import struct
import subprocess
import tempfile
import zlib

from unicorn import Uc, UC_ARCH_ARM, UC_MODE_ARM
from unicorn.arm_const import (UC_ARM_REG_R0, UC_ARM_REG_R1, UC_ARM_REG_R2, UC_ARM_REG_R3,
                               UC_ARM_REG_SP, UC_ARM_REG_PC, UC_ARM_REG_LR)

BASE, END, DISK, CONFIG, TICKET = 0x100000, 0x200000, 0x300000, 0x310000, 0x311000
FIRST, LAST = 8, 45
TARGET = "armv7a-none-eabi"


def compile_model(tmp, source=Path(__file__).with_suffix(".rs")):
    build = tmp / "target"
    output = subprocess.check_output(["cargo", "build", "--locked", "--release", "--lib",
                                      "--no-default-features", "--features", "trial-model",
                                      "--target", TARGET, "--target-dir", build,
                                      "--message-format=json-render-diagnostics"], text=True,
                                     env=dict(os.environ, CARGO_PROFILE_RELEASE_LTO="off"))
    libs = {item["target"]["name"]: Path(path)
            for item in map(json.loads, output.splitlines()) if item["reason"] == "compiler-artifact"
            for path in item["filenames"] if path.endswith(".rlib") and TARGET in path}
    deps = sorted({f"-Ldependency={path.parent}" for path in libs.values()})
    return link_model(tmp, source, "simulate_trial", *deps, "--extern", f"k0={libs['k0']}")


def link_model(tmp, source, entry, *options):
    """Link one freestanding model whose entry is a public Rust function."""
    # Also emit an rlib to retain the public Rust entry symbol without
    # requiring an unsafe export attribute or a hand-written trampoline.
    obj = tmp / f"lib{source.stem}.a"
    subprocess.run(["rustc", source, "--edition=2024", "-Cpanic=abort",
                    "-Copt-level=s", "--crate-type=rlib", "--target", TARGET, "--crate-type=staticlib",
                    *options, "--out-dir", tmp], check=True)
    names = subprocess.check_output(["llvm-nm", "--defined-only", obj], text=True, stderr=subprocess.PIPE)
    symbol, = [line.split()[-1] for line in names.splitlines() if " T " in line and line.endswith(entry)]
    elf = tmp / "model.elf"
    subprocess.run(["ld.lld", "--gc-sections", "-e", symbol, f"-Ttext={BASE:#x}", obj, "-o", elf], check=True)
    subprocess.run(["llvm-objcopy", "-O", "binary", elf, tmp / "model.bin"], check=True)
    entry = struct.unpack_from("<I", elf.read_bytes(), 24)[0]
    return (tmp / "model.bin").read_bytes(), entry


def blank():
    disk = bytearray(64 * 512)
    table = bytearray(512)
    table[0] = 1
    table[16] = 2
    struct.pack_into("<QQ", table, 32, FIRST, LAST)
    table[56:70] = "K0STATE".encode("utf-16le")
    for here, peer, entries in [(1, 63, 2), (63, 1, 62)]:
        header = bytearray(512)
        struct.pack_into("<8sIIIIQQQQ16sQIII", header, 0, b"EFI PART", 65536, 92, 0, 0, here,
                         peer, 3, 61, bytes(16), entries, 4, 128, zlib.crc32(table))
        struct.pack_into("<I", header, 16, zlib.crc32(header[:92]))
        for pos, part in [(here, header), (entries, table)]:
            disk[pos*512:(pos+1)*512] = part
    return bytes(disk)


def run(tmp):
    # Synthetic identities and a disposable test key. The actual plan
    # signature and on-disk binding are checked again by the ARM code.
    key = tmp / "test.pem"
    subprocess.run(["openssl", "genpkey", "-algorithm", "Ed25519", "-out", key], check=True)
    public = subprocess.check_output(["openssl", "pkey", "-in", key, "-pubout", "-outform", "DER"])[-32:]
    header = struct.pack("<8sQBB6x32s32s40s", b"K0PLAN\x01\0", 7, 2, 2, b"mocha",
                         b"smokemainline-armhf-v1", b"APP")
    for n in (1, 2):
        header += struct.pack("<64s64s32s32s", f"/kit-{n}".encode(), b"test", bytes([n])*32, bytes([10+n])*32)
    (tmp / "body").write_bytes(header)
    sig = subprocess.check_output(["openssl", "pkeyutl", "-sign", "-rawin", "-inkey", key, "-in", tmp / "body"])
    config = public + header + sig
    binary, entry = compile_model(tmp)

    def boot(disk, operation=0, ticket=bytes(41)):
        cpu = Uc(UC_ARCH_ARM, UC_MODE_ARM)
        cpu.mem_map(BASE, END-BASE)
        cpu.mem_map(DISK, 0x20000)
        cpu.mem_write(BASE, binary)
        cpu.mem_write(CONFIG, config)
        cpu.mem_write(DISK, disk)
        cpu.mem_write(TICKET, ticket)
        for reg, value in ((UC_ARM_REG_R0, DISK), (UC_ARM_REG_R1, CONFIG), (UC_ARM_REG_R2, TICKET),
                           (UC_ARM_REG_R3, operation), (UC_ARM_REG_SP, DISK+0x20000), (UC_ARM_REG_LR, END)):
            cpu.reg_write(reg, value)
        cpu.emu_start(entry, END, timeout=8_000_000)
        assert cpu.reg_read(UC_ARM_REG_PC) == END
        after = bytes(cpu.mem_read(DISK, len(disk)))
        for i in range(64):
            if i not in (FIRST, LAST):
                assert after[i*512:(i+1)*512] == disk[i*512:(i+1)*512]
        return cpu.reg_read(UC_ARM_REG_R0), after, bytes(cpu.mem_read(TICKET, 41))

    code, initial, _ = boot(blank(), 0x100)
    assert code == 1
    code, charged, ticket = boot(initial)
    assert code == 4 and ticket[-1] == 1
    code, confirmed, _ = boot(charged, 0x200, ticket)
    assert code == 2 and boot(confirmed)[0] == 5
    for cut in range(1, 9):
        code, disk, _ = boot(charged, cut)
        assert code == 6
        code, next_disk, _ = boot(disk)
        assert code == (4 if cut == 1 else 3)
        assert boot(next_disk)[0] == 3
        code, disk, _ = boot(charged, 0x200 + cut, ticket)
        assert code == 13
        assert boot(disk)[0] == (5 if disk == confirmed else 4 if disk == charged else 3)
    print("ARM trial debit and confirmation, 16 cuts, ticket and GPT isolation passed")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as work:
        run(Path(work))
