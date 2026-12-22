"""Model a rebuilt k0 against an unchanged signed USB fixture, then export a RAM image."""
import argparse
from hashlib import sha256
from pathlib import Path
import shutil
import tempfile

from entry_cpu import CPU1, EntryCpu, L2_DATA_2_CYCLES, L2_DATA_LATENCY, NS_SMP, R2P4, SMP
from kit_choice import extents
import normal_boot
from plan_boot import boot_result
from probe_image import unpack
from ram_pair import overlay, repack
import release
from usb_plan import KIT

PLAN_PATH = KIT + "/boot-plan.bin"
PLAN_MODE_OFFSET = 16
WORKING_ONLY = 0
ED25519_PUBLIC_BYTES = 32
EMBEDDED, WORKING = 0, 1
OK, UNAVAILABLE, NEEDS_RECOVERY = 0, 2, 10
SUPERBLOCK, FEATURE_INCOMPAT, RECOVER = 1024, 96, 4


def replay(fixture, binary, output, profile=False, ram_bench=False, caches="off"):
    profile = profile or ram_bench

    def entry(**changes):
        """The qualified entry, if this build reads or uses any of it."""
        used = profile or caches != "off"
        return dict(entry_cpu=EntryCpu(**changes) if used else None, caches=caches,
                    admitted=caches != "off")

    if output.exists():
        raise FileExistsError(output)
    app = fixture / "APP"
    kit = app / KIT.lstrip("/")
    direct = (fixture / "control.img").read_bytes()
    kernel, initrd, tree = unpack(direct)
    for name, part in zip(("zImage", "initramfs.cpio.gz", "board.dtb"),
                          (kernel, initrd, tree), strict=True):
        if (kit / name).read_bytes() != part:
            raise ValueError(f"Different control and APP {name}")
    plan = (app / "kernels/boot-plan.bin").read_bytes()
    if plan[PLAN_MODE_OFFSET] != WORKING_ONLY:
        raise ValueError("Expected a working-only fixture")
    expected = boot_result(plan, WORKING, OK, kernel, dev=True)
    if expected != (fixture / "expected.k0br").read_bytes():
        raise ValueError("Unexpected working result")
    key = (fixture / "public.raw").read_bytes()
    payload = binary.read_bytes()
    if len(key) != ED25519_PUBLIC_BYTES or payload.count(key) != 1 or not payload.endswith(kernel):
        raise ValueError("Check K0_PUBLIC_KEY and ZIMAGE against the fixture")
    template = (fixture / "k0.img").read_bytes()
    _, fallback, incoming = unpack(template)
    if fallback == initrd or b"k0,signed-plan\0" not in incoming:
        raise ValueError("Expected a distinct fallback and a signed plan")
    # Keep both the plan and all its components in a single test directory.
    # No normal plan or sibling override needs to be touched on the device.
    incoming = overlay(incoming, f'k0,boot-source = "APP", "{PLAN_PATH}";')
    image = repack(template, payload, incoming)
    with tempfile.TemporaryDirectory() as work:
        tmp = Path(work)
        pair = tmp / "pair"
        pair.mkdir()
        (pair / "control.img").write_bytes(repack(template, kernel, incoming))
        (pair / "k0.img").write_bytes(image)
        staged_plan = tmp / "root" / PLAN_PATH.lstrip("/")
        shutil.copytree(kit, staged_plan.parent)
        staged_plan.write_bytes(plan)

        # A fallback to a conventional pathname would also authenticate.
        siblings = [name + suffix for name in ("/kernels/plan.bin", "/kernels/boot-plan.bin")
                    for suffix in ("", ".working")]
        for name in siblings:
            (tmp / "root" / name.lstrip("/")).write_bytes(plan)

        def check(volume, case, result):
            reads = normal_boot.exercise(tmp, pair, direct, volume, case, None,
                                         split=True, full=True, result=result, profile=profile,
                                         ram_bench=ram_bench, **entry())
            for name in siblings:
                assert reads.isdisjoint(extents(tmp, name)), (case, name)
            if case == "valid":
                assert extents(tmp, PLAN_PATH) <= reads

        disk = release.make_volume(tmp)
        check(disk, "valid", expected)
        if caches != "off":
            # The same signed boot without the caches: another CPU has power,
            # the CPU is an r2, SMP is already set or read-only, L2 runs at
            # 2 cycles or SMP does not read back.
            slow_l2 = EntryCpu.l2ctlr & ~L2_DATA_LATENCY | L2_DATA_2_CYCLES
            refused = [entry(**change) | dict(admitted=False) for change in (
                dict(partitions=EntryCpu.partitions | CPU1), dict(midr=R2P4),
                dict(actlr=SMP), dict(nsacr=EntryCpu.nsacr & ~NS_SMP),
                dict(l2ctlr=slow_l2), dict(fixed_smp=True))]
            # Then an enable without effect and one that cannot be undone.
            for state in (*refused, entry(ignored=True), entry(stuck=True)):
                normal_boot.exercise(tmp, pair, direct, disk, "valid", None, split=True, full=True,
                                     result=expected, profile=profile, ram_bench=ram_bench, **state)
        if profile:
            from emmc_modes import FastCard, HS, WIDTH8, power
            qualified = FastCard(disk, "qualified", (WIDTH8, 2, HS))
            qualified.supply = power.PowerBus(0x47)
            normal_boot.exercise(tmp, pair, direct, disk, "valid", None, split=True,
                                 full=True, result=expected, profile=True, model=qualified,
                                 ram_bench=ram_bench, **entry())
            retry = FastCard(disk, "read-error", (WIDTH8, 2, HS))
            normal_boot.exercise(tmp, pair, direct, disk, "valid", None, split=True,
                                 full=True, result=expected, profile=True, model=retry,
                                 ram_bench=ram_bench, **entry())
        disk[SUPERBLOCK + FEATURE_INCOMPAT] |= RECOVER
        check(disk, "dirty", boot_result(None, EMBEDDED, NEEDS_RECOVERY, kernel, dev=True))
        staged_plan.unlink()
        check(release.make_volume(tmp), "missing-plan", boot_result(None, EMBEDDED, UNAVAILABLE, kernel, dev=True))
    with output.open("xb") as stream:
        stream.write(image)
    print(sha256(plan).hexdigest(), PLAN_PATH)
    print(sha256(image).hexdigest(), output)


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Model assertions must be enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--profile", action="store_true", help="require K0P2 on APP success")
    parser.add_argument("--ram-bench", action="store_true", help="require K0P1 with a RAM sample")
    parser.add_argument("--caches", choices=("off", "icache", "dcache"), default="off",
                        help="cache module of this build")
    for argument in ("fixture", "binary", "output"):
        parser.add_argument(argument, type=Path)
    replay(**vars(parser.parse_args()))
