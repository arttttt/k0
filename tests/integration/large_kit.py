"""Model a final-byte trial rejection and two maximum-size signed split kits."""
from hashlib import sha256
from pathlib import Path
import struct
import sys
import tempfile

import normal_boot
from plan_boot import boot_result, encode, REQUEST
from probe_image import unpack
from ram_pair import overlay, repack
from release import Card, make_volume
import storage_recovery
from split_kit import prepare_kits, signed_record

LIMIT = 20 * 1024 * 1024
PAGE = 2048


def expand(tmp, key, kit):
    kernel, ramdisk, tree = unpack(kit.image)
    # Use nonzero padding so mkfs.ext4 allocates every extent.
    large = ramdisk.ljust(LIMIT - len(kernel) - len(tree), b"X")
    header = bytearray(kit.image[:PAGE])
    struct.pack_into("<I", header, 16, len(large))
    image = bytes(header) + b"".join(p + bytes(-len(p) % PAGE) for p in (kernel, large, tree))
    assert unpack(image) == (kernel, large, tree)
    folder = kit.folder(tmp)
    (folder / "initramfs.cpio.gz").write_bytes(large)
    record = folder / "kernel-manifest.bin"
    descriptor = bytearray(record.read_bytes()[:448])
    descriptor[276:308] = sha256(image).digest()
    struct.pack_into("<I32s", descriptor, 376, len(large), sha256(large).digest())
    record.write_bytes(signed_record(tmp, key, descriptor))
    return image


class Narrow(Card):
    """Single-line legacy path at /8 or /128, including session teardown."""

    def __init__(self, disk, slow=False):
        super().__init__(disk, False)
        struct.pack_into("<I", self.reg, 0x100, 0x0004d00d)
        self.transfer_clock = 0x4007 if slow else 0x0407

    @property
    def name(self):
        return "legacy /128" if self.transfer_clock == 0x4007 else "legacy /8"

    def setup_car(self, cpu, base):
        # Both tests must retain the 51 MHz input configured by normal_boot.
        assert struct.unpack("<I", cpu.mem_read(base + 0x164, 4))[0] == 14

    def command(self, value):
        super().command(value)
        if value >> 24 == 9 and self.transfer_clock == 0x4007:
            # CSD TRAN_SPEED = 4 x 100 kbit/s.
            self.reg[0x1b] = 0x48

    def check(self, trace=None):
        assert self.bus == {(0, 0, self.transfer_clock)}
        # A counted transfer (CMD23) dirties card state. A refusal after
        # only single-block reads restores the host without resetting the card.
        if 23 in self.commands:
            assert self.commands.count(0) == 2 and self.commands[-1] == 8
        else:
            assert self.commands.count(0) == 1 and self.commands[-1] == 17
        assert not self.irq and not self.fifo
        assert self.word(0x2c) & 0xffff == 0x103
        return self.reads


class ExpiringCard(Narrow):
    """Advance the clock during hashing, after all section data is in RAM."""

    def __init__(self, disk, candidate):
        super().__init__(disk)
        self.minimum = candidate * LIMIT // 512
        self.ticks = self.at_expiry = 0

    def command(self, value):
        self.ticks = 0
        super().command(value)

    def timer(self, cpu, off, size, data):
        if self.reads >= self.minimum and not self.at_expiry and not self.fifo:
            self.ticks += 1
            # Hashing polls once per 4 KiB without touching the controller.
            if self.ticks == 64:
                self.at_expiry = self.reads
                self.now = 58_100_000
        return super().timer(cpu, off, size, data)


def run(tmp, control, expire):
    kernel, _, tree = unpack(control)
    (tmp / "zImage").write_bytes(kernel)
    signer, working, trial = prepare_kits(tmp, tmp)
    image = expand(tmp, signer, working)
    expand(tmp, signer, trial)
    root = tmp / "root"
    plan = encode(root, signer, 1, "APP", working.path, trial.path)
    (root / "kernels/boot-plan.bin").write_bytes(plan)
    damaged = trial.folder(tmp) / "board.dtb"
    data = damaged.read_bytes()
    damaged.write_bytes(data[:-1] + bytes([data[-1] ^ 1]))
    tree = overlay(tree, REQUEST)
    payload = (tmp / "out/mocha/k0.bin").read_bytes()
    (tmp / "control.img").write_bytes(repack(control, kernel, tree))
    (tmp / "k0.img").write_bytes(repack(control, payload, tree))
    disk = make_volume(tmp, sectors=131072)
    if expire:
        candidate, recovery = expire
        card = ExpiringCard(disk, int(candidate))
        storage_recovery.exercise(tmp, control, payload, recovery == "bootloader", card, plan)
        assert card.at_expiry == card.reads and card.minimum <= card.reads < card.minimum + 512
        assert card.bus == {(0, 0, 0x0407)} and card.commands[-1] == 8
        print(f"Expired hashing candidate {candidate}, {card.reads} sectors, {recovery}")
        return
    # A slow link cannot accommodate even one maximum kit. Exercise the
    # actual session clock and make sure no kit is opened in either mode.
    single = encode(root, signer, 2, "APP", working.path)
    for signed in (plan, single):
        (root / "kernels/boot-plan.bin").write_bytes(signed)
        slow = Narrow(make_volume(tmp, sectors=131072), slow=True)
        normal_boot.exercise(tmp, tmp, image, slow.disk, "insufficient-time", None, split=True,
                             full=True, result=boot_result(signed, 0, 3, kernel), model=slow)
        assert slow.reads < 128 and slow.bus == {(0, 0, 0x4007)}
        print(f"/128 mode {signed[16]} stopped before kit reads", flush=True)
    read = normal_boot.exercise(tmp, tmp, image, disk, "valid", None, split=True,
                                full=True, result=boot_result(plan, 1, 4, kernel), model=Narrow(disk))
    assert len(read) >= 2 * LIMIT // 4096
    print("Both 20 MiB kits read, trial rejected and working selected")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as folder:
        run(Path(folder), Path(sys.argv[1]).read_bytes(), sys.argv[2:])
