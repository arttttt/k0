"""Build and model a standalone RAM control and a signed APP boot with USB recovery."""
import argparse
from hashlib import sha256
import io
import json
from pathlib import Path
import shutil
import struct
import sys
import tempfile
import zipfile

from kit_choice import build, sign
import normal_boot
from pack_split import NAMES, field
from plan_boot import REQUEST, boot_result, encode, publish, v2_result
from ram_pair import overlay, repack
import release

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools/mocha"))
import probe

DEV = "rdinit=/init fbcon=font:TER16x32 console=tty0 console=ttyS0,115200n8 consoleblank=0 panic=10"
KIT = "/kernels/usb-test"


def prepare(args, tmp):
    build_dir = args.build.resolve()
    recipe = build_dir.parent.parent
    sys.path.insert(0, str(recipe / "scripts"))
    import bootimg
    info = json.loads((build_dir / "build-info.json").read_text())
    if not info["usb_console"] or any(info.get(k) for k in
            ("boot_watchdog", "boot_gpu", "boot_debian", "boot_mesa", "public")):
        raise ValueError("Expected a standalone USB build")
    inputs = info["boot_image"]["input_sha256"]
    probe.checked(args.mkbootimg.read_bytes(), inputs["MKBOOTIMG"])

    def read(name):
        return probe.checked((build_dir / name).read_bytes(), info["sha256"][name])

    kernel = read("zImage")
    tree = read("tegra124-xiaomi-mocha.dtb")
    original = read("initramfs.cpio.gz")
    bootimg.verify(read("boot-test.img"), kernel, original, tree, info["boot_image"]["cmdline"])
    version = info["kernel_release"]
    module = read(f"lib/modules/{version}/kernel/net/ipv4/tunnel4.ko")
    key = build(tmp, build_dir / "zImage", "handoff split fast-emmc")
    out = args.output.resolve()
    out.mkdir()
    pair = tmp / "pair"
    pair.mkdir()
    common = tmp, recipe / ".smoke/obj", original, inputs, recipe, info["patches_commit"]
    fallback = probe.ramdisk(*common, True, True)
    init = probe.ramdisk(*common, True, True, test_module=module)

    def pack(directory, name, rd, command=DEV):
        (tmp / "init.gz").write_bytes(rd)
        dtb = build_dir / "tegra124-xiaomi-mocha.dtb"
        probe.pack(args, bootimg, tmp, directory, name, kernel, rd, dtb, command)
        return (directory / (name + ".img")).read_bytes()

    base = pack(tmp, "fallback", fallback)
    direct = pack(out, "control", init)
    if args.memory_controls:
        # Keep the sections and the length of the first command line fixed.
        explicit = DEV.replace("consoleblank=0", "log_buf_len=1M")
        shorter = DEV.replace(" fbcon=font:TER16x32", "")
        assert explicit != DEV and len(explicit) == len(DEV) > len(shorter)
        for name, line in (("log1m", explicit), ("short", shorter)):
            variant = pack(out, name, init, line)
            assert variant[2048:] == direct[2048:]
    archive = io.BytesIO()
    with zipfile.ZipFile(archive, "w") as package:
        package.writestr("boot.img", direct)
        package.writestr("tunnel4.ko", module)
    header = struct.pack("<8sI8x", b"K0KIT\0\x01\0", 1)
    header += field("mocha", 32) + field("smokemainline-armhf-v1", 32)
    header += field(version, 64) + field(DEV, 128)
    header += sha256(archive.getvalue()).digest() + sha256(module).digest()
    root = tmp / "root"
    folder = root / KIT[1:]
    folder.mkdir(parents=True)
    for name, part in zip(NAMES, (kernel, init, tree), strict=True):
        (folder / name).write_bytes(part)
        header += struct.pack("<I32s", len(part), sha256(part).digest())
    (folder / "kernel-manifest.bin").write_bytes(header + sign(key, header))
    plan = encode(root, key, 1, "APP", KIT)
    publish(root / "kernels/boot-plan.bin", plan)
    request = REQUEST.replace("00 " * 128, "00 " * 176) + 'k0,profile = "dev";'
    incoming = overlay(tree, request)
    binary = (tmp / "out/mocha/k0.bin").read_bytes()
    (pair / "control.img").write_bytes(repack(base, kernel, incoming))
    (pair / "k0.img").write_bytes(repack(base, binary, incoming))
    result = v2_result(boot_result(plan, 1, 0, kernel, dev=True))
    disk = release.make_volume(tmp)
    normal_boot.exercise(tmp, pair, direct, disk, "valid", None,
                         split=True, full=True, result=result)
    disk[1024 + 96] |= 4
    normal_boot.exercise(tmp, pair, direct, disk, "dirty", None, split=True, full=True,
                         result=v2_result(boot_result(None, 0, 10, kernel, dev=True)))
    shutil.copyfile(tmp / "test.raw", out / "public.raw")
    shutil.copytree(root, out / "APP")
    (out / "k0.img").write_bytes((pair / "k0.img").read_bytes())
    (out / "expected.k0br").write_bytes(result)
    print(version, "staged initrd, DTB, end", *map(hex, release.destinations(direct)))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--memory-controls", action="store_true",
                        help="also export two direct RAM controls for kernel log allocation")
    for name in ("build", "mkbootimg", "output"):
        parser.add_argument(name, type=Path)
    with tempfile.TemporaryDirectory() as work:
        prepare(parser.parse_args(), Path(work))
