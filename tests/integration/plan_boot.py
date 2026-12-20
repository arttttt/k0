"""One fixed boot image, two signed roles and a local return to working."""
from pathlib import Path
import sys
import struct
from unittest.mock import patch

from kit_choice import extents, sign
import normal_boot
from probe_image import unpack
from ram_pair import overlay, repack
import release

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools"))
from boot_plan import encode, publish


def check_plans(tmp, control, key, working, trial):
    base = control.read_bytes()
    kernel, _, tree = unpack(base)
    tree = overlay(tree, 'k0,signed-plan; k0,boot-source = "APP", "/kernels/plan.bin"; k0,handoff = <2>;')
    pair = tmp / "fixed"
    pair.mkdir()
    (pair / "control.img").write_bytes(repack(base, kernel, tree))
    payload = (tmp / "out/mocha/k0.bin").read_bytes()
    (pair / "k0.img").write_bytes(repack(base, payload, tree))
    root = tmp / "root"
    plan = root / "kernels/plan.bin"
    marker = plan.with_suffix(".bin.working")
    first = encode(root, key, 1, "APP", working.path)
    both = encode(root, key, 2, "APP", working.path, trial.path)
    automatic = encode(root, key, 3, "APP", working.path, trial.path, limit=2)
    publish(plan, first)
    for op in ("fsync", "replace"):
        with patch("boot_plan.os." + op, side_effect=OSError):
            try:
                publish(plan, both)
            except OSError:
                pass
            else:
                raise AssertionError("fault ignored")
        assert plan.read_bytes() == first

    def boot(chosen, case="valid", dirty=False):
        disk = release.make_volume(tmp, sectors=131072)
        if dirty:
            # needs_recovery in s_feature_incompat
            pos = 1024 + 96
            disk[pos] |= 4
        reads = normal_boot.exercise(tmp, pair, chosen.image, disk, case, None,
                                     split=True, full=True)
        other = working if chosen is trial else trial
        if other.folder(tmp).exists():
            for item in ("", "/zImage", "/kit.bin", "/initramfs.cpio.gz", "/board.dtb"):
                assert reads.isdisjoint(extents(tmp, other.path + item))

    publish(plan, both)
    boot(trial)
    marker.write_bytes(b"working\n")
    boot(working)
    original = trial.folder(tmp)
    missing = tmp / "absent"
    original.rename(missing)
    boot(working)
    marker.unlink()
    boot(trial, "missing")
    publish(plan, first)
    boot(working)
    missing.rename(original)
    publish(plan, automatic)
    boot(working)
    boot(working, "dirty", dirty=True)
    for bad in (both[:-1], both + b"\0", both[:-1] + bytes([both[-1] ^ 1])):
        publish(plan, bad)
        boot(working, "bad-plan")
    for start, data in ((6, b"\x02"), (8, bytes(8)), (88, b"UDA"), (128, b"/../"),
                        (320, both[128:320]), (448, bytes(32))):
        body = bytearray(both[:512])
        body[start:start + len(data)] = data
        publish(plan, body + sign(key, body))
        boot(working, "bad-fields")
    publish(plan, both)
    desc = original / "kit.bin"
    saved = desc.read_bytes()
    desc.write_bytes((working.folder(tmp) / "kit.bin").read_bytes())
    boot(trial, "substitute")
    marker.write_bytes(b"working\n")
    boot(working)
    desc.write_bytes(saved)
    marker.unlink()
    plan.unlink()
    print("Signed plan, manual override and rejected substitutions verified", flush=True)
