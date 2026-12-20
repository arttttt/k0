"""Run SmokeMainline's local release packer and boot its split kit on the ARM model."""

import argparse
import hashlib
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
from unittest.mock import patch
import zipfile

import early_memory
import kit_choice
import normal_boot
from probe_image import unpack
import release


def prepare(tmp, args, key):
    # Use the publisher's offline entry point. Never invoke publish.sh or
    # consult the user's signing key, channel, credentials or configured state.
    sys.path.insert(0, str(args.publisher / "scripts"))
    import component

    public = tmp / "test.pub"
    subprocess.run(["openssl", "pkey", "-in", key, "-pubout", "-out", public], check=True)
    inputs = argparse.Namespace(component="kernel", key=key, source=args.source, output=tmp / "signed",
                                tag="kernel-2026.01.01.2", sequence=17, peer="*",
                                changes={"en": ["Offline test"], "ru": ["Проверка"]})
    with patch.object(component, "PUBLIC", public):
        directory = component.prepare(inputs)
        doc = component.verify_catalog((directory / "latest.json").read_bytes(), "kernel")
        component.verify_kernel_release(directory, doc)
    assert doc["tag"] == inputs.tag and doc["sequence"] == inputs.sequence
    return directory, doc


def exercise(tmp, args):
    key = kit_choice.build(tmp, args.build / "zImage", "handoff split display fast-emmc")
    directory, doc = prepare(tmp, args, key)
    root = tmp / "root/kernels/working"
    root.mkdir(parents=True)
    shutil.copyfile(directory / "kit.bin", root / "kit.bin")
    with zipfile.ZipFile(directory / "kernel.zip") as archive:
        image = archive.read("boot.img")
        modules = archive.read("smokemainline-kernel.deb")
    assert hashlib.sha256(modules).digest() == (root / "kit.bin").read_bytes()[308:340]
    parts = unpack(image)
    for name, part in zip(("zImage", "initramfs.cpio.gz", "board.dtb"), parts, strict=True):
        (root / name).write_bytes(part)
    # No ZIP or catalog in APP. The selected hashes come from the verified
    # catalog. The deliberately absent trial must never be needed.
    config = tmp / "kits.toml"
    config.write_text(f'''partition = "APP"
[working]
directory = "/kernels/working"
sha256 = "{doc['sha256']}"
kit_sha256 = "{doc['kit']['sha256']}"
[trial]
directory = "/kernels/absent"
sha256 = "{'aa' * 32}"
kit_sha256 = "{'bb' * 32}"
''')
    out = tmp / "pairs"
    subprocess.run([sys.executable, "-B", "tools/mocha/probe.py", args.build, args.mkbootimg,
                    "--kits", config, "--select", "working", "--split", "--no-probe",
                    "--kit-handoff", doc["version"], "--out", out], cwd=tmp, check=True)
    pair, = out.iterdir()
    disk = release.make_volume(tmp)
    normal_boot.exercise(tmp, pair, image, disk, "valid", None, split=True, full=True)
    rd, dt, _ = release.destinations(image)
    linux = early_memory.decompress(parts[0], parts[1], (tmp / "out.dtb").read_bytes(), rd, dt)
    assert b"Linux version " + doc["version"].encode() + b" " in linux
    print(f"{doc['tag']} sequence {doc['sequence']}, Linux {doc['version']} verified")
    # Keep both signatures intact, change only the staged ramdisk.
    ramdisk = root / "initramfs.cpio.gz"
    altered = bytearray(ramdisk.read_bytes())
    altered[-1] ^= 1
    ramdisk.write_bytes(altered)
    normal_boot.exercise(tmp, pair, image, release.make_volume(tmp), "corrupt-ramdisk",
                         None, split=True, full=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("publisher", type=Path, help="SmokeMainline checkout")
    parser.add_argument("source", type=Path, help="local kernel release build directory")
    parser.add_argument("build", type=Path, help="embedded USB control build")
    parser.add_argument("mkbootimg", type=Path)
    args = parser.parse_args()
    args.build, args.mkbootimg = args.build.resolve(), args.mkbootimg.resolve()
    with tempfile.TemporaryDirectory() as work:
        exercise(Path(work), args)
