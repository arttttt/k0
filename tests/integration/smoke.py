"""Cross-check SmokeMainline's signed public and dev fixtures on the ARM model."""
import argparse
from pathlib import Path
import shutil
import tempfile

import normal_boot
from plan_boot import REQUEST, boot_result
from probe_image import unpack
from ram_pair import overlay, repack
import release


def run(tmp, args):
    base = args.control.read_bytes()
    kernel, _, tree = unpack(base)
    payload = args.payload.read_bytes()
    assert payload.endswith(kernel)
    for profile in ("public", "dev"):
        src = args.fixtures / profile
        image = (src / "control.img").read_bytes()
        plan = (src / "APP/kernels/plan.bin").read_bytes()
        root = tmp / "root"
        shutil.copytree(src / "APP", root)
        disk = release.make_volume(tmp, sectors=131072)
        for dev in (False, True):
            props = REQUEST + ('k0,profile = "dev";' if dev else "")
            if dev:
                props += 'k0,trial-state = "app-tail-v1";'
            chosen = overlay(tree, props)
            (tmp / "control.img").write_bytes(repack(base, kernel, chosen))
            (tmp / "k0.img").write_bytes(repack(base, payload, chosen))
            valid = dev == (profile == "dev")
            reason = (6 if dev else 0) if valid else 5
            print(f"{profile} kit, dev={dev}, reason={reason}", flush=True)
            normal_boot.exercise(tmp, tmp, image, disk, "valid" if valid else "mismatch",
                                 None, split=True, full=True,
                                 result=boot_result(plan, int(valid), reason, kernel, dev))
        shutil.rmtree(root)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("fixtures", type=Path)
    parser.add_argument("control", type=Path)
    parser.add_argument("payload", type=Path)
    with tempfile.TemporaryDirectory() as work:
        run(Path(work), parser.parse_args())
