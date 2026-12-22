"""Model a rebuilt k0 against an unchanged signed USB fixture, then export a RAM image."""
import argparse
from hashlib import sha256
from pathlib import Path
import shutil
import tempfile

import normal_boot
from plan_boot import boot_result
from probe_image import unpack
from ram_pair import overlay, repack
import release


def replay(fixture, binary, output):
    app = fixture / "APP"
    kit = app / "kernels/usb-test"
    direct = (fixture / "control.img").read_bytes()
    kernel, initrd, tree = unpack(direct)
    for name, part in zip(("zImage", "initramfs.cpio.gz", "board.dtb"),
                          (kernel, initrd, tree), strict=True):
        if (kit / name).read_bytes() != part:
            raise ValueError(f"Different control and APP {name}")
    plan = (app / "kernels/boot-plan.bin").read_bytes()
    expected = boot_result(plan, 1, 0, kernel, dev=True)
    if expected != (fixture / "expected.k0br").read_bytes():
        raise ValueError("Unexpected working result")
    key = (fixture / "public.raw").read_bytes()
    payload = binary.read_bytes()
    if len(key) != 32 or payload.count(key) != 1 or not payload.endswith(kernel):
        raise ValueError("Check K0_PUBLIC_KEY and ZIMAGE against the fixture")
    template = (fixture / "k0.img").read_bytes()
    _, fallback, incoming = unpack(template)
    if fallback == initrd or b"k0,signed-plan\0" not in incoming:
        raise ValueError("Expected a distinct fallback and a signed plan")
    # Keep both the plan and all its components in a single test directory.
    # No normal plan or sibling override needs to be touched on the device.
    source = '/kernels/usb-test/boot-plan.bin'
    incoming = overlay(incoming, f'k0,boot-source = "APP", "{source}";')
    image = repack(template, payload, incoming)
    with tempfile.TemporaryDirectory() as work:
        tmp = Path(work)
        pair = tmp / "pair"
        pair.mkdir()
        (pair / "control.img").write_bytes(repack(template, kernel, incoming))
        (pair / "k0.img").write_bytes(image)
        staged_plan = tmp / "root" / source.lstrip("/")
        shutil.copytree(kit, staged_plan.parent)
        staged_plan.write_bytes(plan)

        def check(volume, case, result):
            normal_boot.exercise(tmp, pair, direct, volume, case, None,
                                 split=True, full=True, result=result)

        disk = release.make_volume(tmp)
        check(disk, "valid", expected)
        disk[1024 + 96] |= 4  # EXT4_FEATURE_INCOMPAT_RECOVER
        check(disk, "dirty", boot_result(None, 0, 10, kernel, dev=True))
        staged_plan.unlink()
        check(release.make_volume(tmp), "bad-plan", boot_result(None, 0, 2, kernel, dev=True))
    with output.open("xb") as stream:
        stream.write(image)
    print(sha256(image).hexdigest(), output)


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Model assertions must be enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    for argument in ("fixture", "binary", "output"):
        parser.add_argument(argument, type=Path)
    replay(**vars(parser.parse_args()))
