"""Model an inherited display from first frame to Linux on both storage paths."""

import argparse
from pathlib import Path
import subprocess
import sys
import tempfile
from types import SimpleNamespace

from entry_cpu import EntryCpu
import framebuffer
import logo
import normal_boot
from kit_choice import ROOT
from late_release import LateFailure
from plan_boot import REQUEST, boot_result, encode
from probe_image import unpack
from ram_pair import kit_pair, overlay, repack
import release
from split_kit import prepare_kits


def run(tmp, control, trees=None, profile_app=False):
    base = control.read_bytes()
    kernel, _, tree = unpack(base)
    (tmp / "zImage").write_bytes(kernel)
    modules = "handoff split logo" + (" app-profile" if profile_app else "")
    key, working, trial = prepare_kits(tmp, tmp, modules=modules)
    binary = tmp / "out/mocha/k0.bin"
    raw = tmp / "reference.rgba"
    subprocess.run([sys.executable, "-B", ROOT / "tools/logo.py", ROOT / "assets/k0.svg",
                    raw, "--screen-height", "2048"], check=True)
    frame = raw.read_bytes()[896 * 2048:1984 * 2048]

    def pair_at(name, source):
        pair = tmp / name / "1234abcd"
        pair.mkdir(parents=True, exist_ok=True)
        chosen = overlay(source, "k0,display = <3>;")
        for filename, image in (("control.img", kernel), ("k0.img", binary.read_bytes())):
            (pair / filename).write_bytes(repack(base, image, chosen))
        return pair

    probe = 'k0,probe = "0-1234abcd"; k0,trace = "' + '-------- ' * 40 + '";'
    pair = pair_at("probe", overlay(tree, probe))
    logo.main(SimpleNamespace(pair=pair, raw_rgba=raw, capture=None))

    # A marker in the firmware tree cannot authorize the embedded fallback.
    # exercise checks the entire input tree except for the expected report.
    empty = tmp / "empty"
    (empty / "root").mkdir(parents=True)
    disk = release.make_volume(empty, sectors=131072)
    incoming = empty / "embedded.dtb"
    incoming.write_bytes(tree)
    marked_tree = framebuffer.mark_controller(incoming)
    for profile in ("public", "dev"):
        dev = profile == "dev"
        request = REQUEST + ('k0,profile = "dev";' if dev else "")
        fallback = pair_at("embedded-" + profile, overlay(marked_tree, request))
        normal_boot.exercise(tmp, fallback, base, disk, "bad-plan", frame, split=True,
                             full=True, result=boot_result(None, 0, 2, kernel, dev=dev))

    without_report = overlay(marked_tree, REQUEST.split("k0,boot-result")[0])
    fallback = pair_at("embedded-no-report", without_report)
    normal_boot.exercise(tmp, fallback, base, disk, "bad-plan", frame, split=True, full=True)

    pair = pair_at("split", overlay(tree, REQUEST))
    root = tmp / "root"
    plan = encode(root, key, 1, "APP", working.path)
    path = root / "kernels/boot-plan.bin"
    path.write_bytes(plan)
    disk = release.make_volume(tmp, sectors=131072)
    normal_boot.exercise(tmp, pair, working.image, disk, "failed-close", frame,
                         split=True, full=True, result=boot_result(plan, 0, 3, kernel),
                         model=LateFailure(disk, working.image, True, 0))
    for case, signed, role, reason in (("valid", plan, 1, 0), ("bad-plan", None, 0, 2)):
        if signed is None:
            path.unlink()
        disk = release.make_volume(tmp, sectors=131072)
        normal_boot.exercise(tmp, pair, working.image, disk, case, frame, split=True,
                             full=True, result=boot_result(signed, role, reason, kernel))

    # Re-sign only the trial DT. A failed trial must never enable scanout
    # for the unmarked working kit chosen below.
    candidate = framebuffer.opt_in(tmp, key, trial)
    selected = encode(root, key, 2, "APP", working.path, trial.path)
    path.write_bytes(selected)
    disk = release.make_volume(tmp, sectors=131072)
    normal_boot.exercise(tmp, pair, candidate, disk, "failed-close", frame,
                         split=True, full=True, result=boot_result(selected, 0, 3, kernel),
                         model=LateFailure(disk, candidate, True, 0))
    result = boot_result(selected, 2, 0, kernel)
    for display in ("live", "inactive", "unconfirmed"):
        normal_boot.exercise(tmp, pair, candidate, disk, "valid", frame, split=True,
                             full=True, result=result, display_case=display,
                             keep_frame=display == "live")
    normal_boot.exercise(tmp, pair, candidate, disk, "valid", frame, split=True, full=True,
                         result=result, keep_frame=True, ram=release.THREE_GIB)
    normal_boot.exercise(tmp, pair, candidate, disk, "bad-firmware", frame, split=True, full=True,
                         result=boot_result(None, 0, 2, kernel), ram=release.MISSING_BANK)
    path.unlink()
    disk = release.make_volume(tmp, sectors=131072)

    # No plan. Losing DC access must stop Linux but never suppress a requested reset.
    normal_boot.exercise(tmp, pair, working.image, disk, "bad-plan", frame, split=True,
                         full=True, display_case="lost-clock")
    request = REQUEST.split("k0,boot-result")[0] + 'k0,on-failure = "bootloader";'
    recovery_pair = pair_at("reset", overlay(tree, request))
    for display in ("live", "lost-clock"):
        normal_boot.exercise(tmp, recovery_pair, working.image, disk, "recovery", frame,
                             split=True, full=True, display_case=display)

    both = encode(root, key, 2, "APP", working.path, trial.path)
    path.write_bytes(both)
    (trial.folder(tmp) / "board.dtb").unlink()
    normal_boot.exercise(tmp, pair, working.image, release.make_volume(tmp, sectors=131072),
                         "valid", frame, split=True, full=True,
                         result=boot_result(both, 1, 4, kernel))

    # K0PLAN v1 filenames are independent of the report format.
    pair = pair_at("installed", overlay(tree, REQUEST.replace("boot-plan.bin", "plan.bin")))
    old = working.folder(tmp) / "kit.bin"
    old.write_bytes(old.with_name("kernel-manifest.bin").read_bytes())
    installed = encode(root, key, 3, "APP", working.path, legacy=True)
    path.with_name("plan.bin").write_bytes(installed)
    disk = release.make_volume(tmp, sectors=131072)
    for display in ("live", "inactive"):
        normal_boot.exercise(tmp, pair, working.image, disk, "valid", frame, split=True,
                             full=True, result=boot_result(installed, 1, 0, kernel),
                             display_case=display)

    # Reproduce the dev profile with K0BR v2 on the same display path.
    from app_arm import dev_image
    dev = dev_image(tmp, key, working)
    dev_request = REQUEST + 'k0,profile = "dev";'
    dev_pair = pair_at("dev", overlay(tree, dev_request))
    for keep in (False, True):
        if keep:
            dev = framebuffer.opt_in(tmp, key, working, dev)
        dev_plan = encode(root, key, 4, "APP", working.path)
        path.write_bytes(dev_plan)
        # The saved trees below come from the last run, on 2 GiB.
        for ram in (release.THREE_GIB, release.TWO_GIB) if keep else (release.TWO_GIB,):
            normal_boot.exercise(tmp, dev_pair, dev, release.make_volume(tmp, sectors=131072),
                                 "valid", frame, split=True, full=True, keep_frame=keep,
                                 profile=profile_app, entry_cpu=EntryCpu() if profile_app else None,
                                 result=boot_result(dev_plan, 1, 0, kernel, dev=True), ram=ram)
        if trees is not None:
            output = trees / ("handoff" if keep else "control")
            output.mkdir(parents=True, exist_ok=True)
            (output / "input.dtb").write_bytes(unpack(dev)[2])
            (output / "linux.dtb").write_bytes((tmp / "out.dtb").read_bytes())

    (working.folder(tmp) / "latest.json").write_bytes(working.manifest)
    (working.folder(tmp) / "kernel.zip").write_bytes(working.archive)
    disk = release.make_volume(tmp, sectors=131072)
    for marked in (False, True):
        name = "marked" if marked else "archive"
        kit_pair(tmp / name, control, binary, working, None, True, not marked, True)
        source = unpack((tmp / name / "1234abcd/control.img").read_bytes())[2]
        pair = pair_at(name, source)
        cases = ("valid",) if marked else ("valid", "io", "retry-restore", "stuck-restore")
        for case in cases:
            normal_boot.exercise(tmp, pair, working.image, disk, case, frame, marked=marked, full=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("control", type=Path)
    parser.add_argument("--trees", type=Path, help="save dev input and final Linux DTBs for comparison")
    parser.add_argument("--profile", action="store_true")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as work:
        run(Path(work), args.control, args.trees, args.profile)
