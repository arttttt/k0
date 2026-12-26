"""One fixed boot image, two signed roles and a local return to working."""
from pathlib import Path
from hashlib import sha256
import sys
import struct
from unittest.mock import patch

from kit_choice import extents, sign
import normal_boot
from probe_image import unpack
from ram_pair import REPORT_BYTES, overlay, repack, signed_request
import release

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools"))
from boot_plan import encode, publish


def boot_result(plan, role, reason, embedded, dev=False, *, label="APP", medium=1):
    """Independent oracle for all 176 bytes, including zero padding."""
    out = bytearray(REPORT_BYTES)
    struct.pack_into(">4s4B", out, 0, b"K0BR", 2, 1 if role else 2, role, reason)
    out[82] = int(dev)
    if plan:
        out[8:16] = plan[8:16][::-1]
        out[48:80] = sha256(plan).digest()
        out[81] = plan[17]
        out[83] = 2 if plan[16] else 1
        out[88:120] = plan[480:512] if plan[16] else plan[288:320]
    out[16:48] = (sha256(embedded).digest() if not role else
                  plan[288:320] if role == 1 else plan[480:512])
    struct.pack_into(">BB36s10x", out, 128, medium, len(label), label.encode("ascii"))
    return bytes(out)


REQUEST = signed_request(REPORT_BYTES)


def check_plans(tmp, control, key, working, trial):
    base = control.read_bytes()
    kernel, _, tree = unpack(base)
    tree = overlay(tree, REQUEST)
    pair = tmp / "fixed"
    pair.mkdir()
    (pair / "control.img").write_bytes(repack(base, kernel, tree))
    payload = (tmp / "out/mocha/k0.bin").read_bytes()
    (pair / "k0.img").write_bytes(repack(base, payload, tree))
    root = tmp / "root"
    plan = root / "kernels/boot-plan.bin"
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

    def boot(chosen, case="valid", dirty=False, reason=0, fault=None, ram=release.TWO_GIB):
        disk = release.make_volume(tmp, sectors=131072)
        if dirty:
            # needs_recovery in s_feature_incompat
            pos = 1024 + 96
            disk[pos] |= 4
        raw = None if dirty or case.startswith("bad-") else plan.read_bytes()
        role = (2 if chosen is trial else 1) if case == "valid" else 0
        failure = 10 if dirty else 2
        result = boot_result(raw, role, reason if raw else failure, kernel)
        block = min(extents(tmp, trial.path + fault)) if fault else None
        reads = normal_boot.exercise(tmp, pair, chosen.image, disk, case, None,
                                     split=True, full=True, result=result, fault_block=block, ram=ram)
        if reason in (4, 5):
            return
        other = working if chosen is trial else trial
        if other.folder(tmp).exists():
            for item in ("", "/zImage", "/kernel-manifest.bin", "/initramfs.cpio.gz", "/board.dtb"):
                assert reads.isdisjoint(extents(tmp, other.path + item))

    disk = release.make_volume(tmp, sectors=131072)
    for case in normal_boot.INVALID_INITRD:
        normal_boot.exercise(tmp, pair, working.image, disk, case, None, split=True,
                             full=True, result=boot_result(None, 0, 2, kernel))
    print("Invalid firmware initrd ranges rejected before card commands", flush=True)
    publish(plan, both)
    boot(trial)
    boot(trial, ram=release.THREE_GIB)
    disk = release.make_volume(tmp, sectors=131072)
    for ram in release.REJECTED_RAM:
        normal_boot.exercise(tmp, pair, trial.image, disk, "bad-firmware", None, split=True,
                             full=True, result=boot_result(None, 0, 2, kernel), ram=ram)
    print("RAM banks that differ from the window rejected before card commands", flush=True)
    marker.write_bytes(b"working\n")
    boot(working, reason=1)
    original = trial.folder(tmp)
    missing = tmp / "absent"
    original.rename(missing)
    boot(working, reason=1)
    marker.unlink()
    boot(working, reason=4)
    publish(plan, first)
    boot(working)
    missing.rename(original)
    publish(plan, automatic)
    boot(working, reason=6)
    boot(working, "dirty", dirty=True)
    for bad in (both[:-1], both + b"\0", both[:-1] + bytes([both[-1] ^ 1])):
        publish(plan, bad)
        boot(working, "bad-plan")
    for start, data in ((6, b"\x03"), (8, bytes(8)), (88, b"UDA"), (128, b"/../"),
                        (320, both[128:320]), (448, bytes(32))):
        body = bytearray(both[:512])
        body[start:start + len(data)] = data
        publish(plan, body + sign(key, body))
        boot(working, "bad-fields")
    publish(plan, both)
    desc = original / "kernel-manifest.bin"
    saved = desc.read_bytes()
    saved_working = (working.folder(tmp) / "kernel-manifest.bin").read_bytes()
    desc.write_bytes(saved_working)
    boot(working, reason=4)
    marker.write_bytes(b"working\n")
    boot(working, reason=1)
    desc.write_bytes(saved)
    marker.unlink()
    boot(trial, "io", reason=3, fault="/board.dtb")
    tree_file = original / "board.dtb"
    valid = tree_file.read_bytes()
    tree_file.write_bytes(valid[:-1] + bytes([valid[-1] ^ 1]))
    boot(working, reason=4)
    other = working.folder(tmp) / "kernel-manifest.bin"
    other.unlink()
    boot(working, "both-invalid", reason=5)
    other.write_bytes(saved_working)
    tree_file.write_bytes(valid)
    # Both files and signatures are authentic. The trial command violates
    # the board profile, so the complete working kit must replace it.
    body = bytearray(saved[:448])
    body[148:276] = b"console=ttyS0".ljust(128, b"\0")
    desc.write_bytes(body + sign(key, body))
    publish(plan, encode(root, key, 4, "APP", working.path, trial.path))
    boot(working, reason=4)
    desc.write_bytes(saved)
    publish(plan, first)
    legacy = overlay(unpack(base)[2], REQUEST.split("k0,boot-result")[0])
    (pair / "control.img").write_bytes(repack(base, kernel, legacy))
    (pair / "k0.img").write_bytes(repack(base, payload, legacy))
    normal_boot.exercise(tmp, pair, working.image, release.make_volume(tmp, sectors=131072),
                         "valid", None, split=True, full=True)
    plan.unlink()
    # The same k0 must work with a different GPT, path and signed label.
    other = root / "boot/next"
    other.parent.mkdir(exist_ok=True)
    publish(other, encode(root, key, 5, "OS-B", working.path))
    request = 'k0,signed-plan; k0,boot-source = "OS-B", "/boot/next"; k0,handoff = <2>;'
    changed = overlay(unpack(base)[2], request)
    (pair / "control.img").write_bytes(repack(base, kernel, changed))
    (pair / "k0.img").write_bytes(repack(base, payload, changed))
    normal_boot.exercise(tmp, pair, working.image, release.make_volume(tmp, sectors=131072),
                         "valid", None, split=True, full=True, label="OS-B")
    # New requests carry the plan's medium and exact label even on fallback.
    request += ' k0,boot-result = [' + '00 ' * REPORT_BYTES + '];'
    changed = overlay(unpack(base)[2], request)
    (pair / "control.img").write_bytes(repack(base, kernel, changed))
    (pair / "k0.img").write_bytes(repack(base, payload, changed))

    def check_v2(signed, role, reason):
        expected = boot_result(signed, role, reason, kernel, label="OS-B")
        normal_boot.exercise(tmp, pair, working.image, release.make_volume(tmp, sectors=131072),
                             "valid" if role else "bad-manifest", None, split=True, full=True,
                             label="OS-B", result=bytes(expected))
        from k0br import decode, explain
        assert "eMMC OS-B" in explain(decode(expected))

    signed = other.read_bytes()
    check_v2(signed, 1, 0)
    # A missing v2 manifest may not fall through to an authentic v1 filename.
    current = working.folder(tmp) / "kernel-manifest.bin"
    previous = current.with_name("kit.bin")
    current.rename(previous)
    check_v2(signed, 0, 5)
    old_plan = encode(root, key, 6, "OS-B", working.path, legacy=True)
    publish(other, old_plan)
    check_v2(old_plan, 1, 0)
    previous.rename(current)
    check_v2(old_plan, 0, 5)
    other.unlink()

    # Installed APP layout. A stale manifest beside the selected one must be ignored.
    previous.write_bytes(saved_working)
    current.write_bytes(saved)
    installed = encode(root, key, 7, "APP", working.path, legacy=True)
    old_path = plan.with_name("plan.bin")
    publish(old_path, installed)
    old_tree = overlay(unpack(base)[2], REQUEST.replace("boot-plan.bin", "plan.bin"))
    (pair / "control.img").write_bytes(repack(base, kernel, old_tree))
    (pair / "k0.img").write_bytes(repack(base, payload, old_tree))
    normal_boot.exercise(tmp, pair, working.image, release.make_volume(tmp, sectors=131072),
                         "valid", None, split=True, full=True,
                         result=boot_result(installed, 1, 0, kernel))
    legacy_trial = desc.with_name("kit.bin")
    desc.rename(legacy_trial)
    installed = encode(root, key, 8, "APP", working.path, trial.path, legacy=True)
    publish(old_path, installed)
    normal_boot.exercise(tmp, pair, trial.image, release.make_volume(tmp, sectors=131072),
                         "valid", None, split=True, full=True,
                         result=boot_result(installed, 2, 0, kernel))
    legacy_trial.rename(desc)
    current.write_bytes(saved_working)
    previous.write_bytes(saved)
    publish(plan, first)
    (pair / "control.img").write_bytes(repack(base, kernel, tree))
    (pair / "k0.img").write_bytes(repack(base, payload, tree))
    normal_boot.exercise(tmp, pair, working.image, release.make_volume(tmp, sectors=131072),
                         "valid", None, split=True, full=True,
                         result=boot_result(first, 1, 0, kernel))
    old_path.unlink()
    previous.unlink()
    print("K0BR v2, embedded fallback and both signed manifest layouts verified", flush=True)
    print("OS-B /boot/next handoff verified without K0BR", flush=True)
    print("Signed plan, manual override and rejected substitutions verified", flush=True)
