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
from release import make_volume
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
    record = folder / "kit.bin"
    descriptor = bytearray(record.read_bytes()[:448])
    descriptor[276:308] = sha256(image).digest()
    struct.pack_into("<I32s", descriptor, 376, len(large), sha256(large).digest())
    record.write_bytes(signed_record(tmp, key, descriptor))
    return image


def run(tmp, control):
    kernel, _, tree = unpack(control)
    (tmp / "zImage").write_bytes(kernel)
    signer, working, trial = prepare_kits(tmp, tmp)
    image = expand(tmp, signer, working)
    expand(tmp, signer, trial)
    root = tmp / "root"
    plan = encode(root, signer, 1, "APP", working.path, trial.path)
    (root / "kernels/plan.bin").write_bytes(plan)
    damaged = trial.folder(tmp) / "board.dtb"
    data = damaged.read_bytes()
    damaged.write_bytes(data[:-1] + bytes([data[-1] ^ 1]))
    tree = overlay(tree, REQUEST)
    payload = (tmp / "out/mocha/k0.bin").read_bytes()
    (tmp / "control.img").write_bytes(repack(control, kernel, tree))
    (tmp / "k0.img").write_bytes(repack(control, payload, tree))
    disk = make_volume(tmp, sectors=131072)
    read = normal_boot.exercise(tmp, tmp, image, disk, "valid", None, split=True,
                                full=True, result=boot_result(plan, 1, 4, kernel))
    assert len(read) >= 2 * LIMIT // 4096
    print("Both 20 MiB kits read, trial rejected and working selected")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as folder:
        run(Path(folder), Path(sys.argv[1]).read_bytes())
