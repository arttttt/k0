"""Exercise two signed split kits and the legacy ZIP on one ARM binary."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import struct
import sys
import tempfile

from kit_choice import Kit, build, extents, sign, trial_archive, write_kits
from pack_split import NAMES, pack, public_key, verify
from probe_image import unpack
import release
import normal_boot
import early_memory

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools/mocha"))
from release_control import check_kernel


FILES = ("kernel-manifest.bin", *NAMES)


def signed_record(tmp, key, header):
    assert len(header) == 448
    signature = sign(key, header)
    verify(tmp, public_key(key), header, signature)
    return bytes(header) + signature


def install_trial(tmp, key, working, trial):
    # trial_archive changes gzip MTIME only. Version, command line and module
    # package stay identical. Rebuild all section descriptors from its boot.img.
    folder = trial.folder(tmp)
    folder.mkdir()
    header = bytearray((working.folder(tmp) / "kernel-manifest.bin").read_bytes()[:448])
    struct.pack_into("<I", header, 8, 2)
    header[276:308] = bytes.fromhex(trial.digest)
    for i, (name, data) in enumerate(zip(NAMES, unpack(trial.image), strict=True)):
        (folder / name).write_bytes(data)
        struct.pack_into("<I32s", header, 340 + 36 * i, len(data), hashlib.sha256(data).digest())
    (folder / "kernel-manifest.bin").write_bytes(signed_record(tmp, key, header))


def prepare_kits(tmp, build_dir, modules="handoff split"):
    archive = Path(os.environ["K0_TEST_ARCHIVE"]).read_bytes()
    manifest = Path(os.environ["K0_TEST_MANIFEST"]).read_bytes()
    key = build(tmp, build_dir / "zImage", modules)
    folder = tmp / "root" / release.KIT.lstrip("/")
    pack(folder, archive, manifest, key)
    original = json.loads(json.loads(manifest)["payload"])
    working = Kit("working", 1, key, original, archive)
    check_kernel(unpack(working.image)[0], working.version)
    assert folder == working.folder(tmp)
    trial = Kit("trial", 2, key, original, trial_archive(archive))
    install_trial(tmp, key, working, trial)
    assert working.digest != trial.digest and working.record_digest(tmp) != trial.record_digest(tmp)
    return key, working, trial


def main(args, tmp):
    key, working, trial = prepare_kits(tmp, args.build)
    folder = working.folder(tmp)
    if args.control:
        from plan_boot import check_plans
        check_plans(tmp, args.control, key, working, trial)
        if args.plans_only:
            return
    kits = working, trial
    for kit in kits:
        # Keep valid ZIPs beside both kits. A split request must never read them.
        (kit.folder(tmp) / "latest.json").write_bytes(kit.manifest)
        (kit.folder(tmp) / "kernel.zip").write_bytes(kit.archive)
    write_kits(tmp, kits, split=True)
    write_kits(tmp, kits)
    direct = {kit: kit.probe(tmp, args, split=True) for kit in kits}
    complete = {kit: kit.probe(tmp, args, split=True, full=True) for kit in kits}
    complete_zip = working.probe(tmp, args, full=True)
    plain = [working.probe(tmp, args, full=True, split=split, no_probe=True)
             for split in (False, True)]
    assert all(pair[2] == direct[working][2] for pair in [*complete.values(), complete_zip, *plain])
    ordinary = working.probe(tmp, args, split=True, no_probe=True)
    assert ordinary[2] == direct[working][2]
    inspect = working.probe(tmp, args, split=True, handoff=False)
    legacy = working.probe(tmp, args)
    assert direct[working][2] == direct[trial][2] == inspect[2] == legacy[2]

    def volume():
        # Two complete sets of both formats exceed the default 32 MiB APP.
        disk = release.make_volume(tmp, sectors=64 * 1024 * 1024 // 512)
        blocks = {}
        for kit in kits:
            files = {p.name: extents(tmp, kit.path + "/" + p.name)
                     for p in kit.folder(tmp).iterdir() if p.stat().st_size}
            files[""] = extents(tmp, kit.path)
            blocks[kit] = files
        return disk, blocks

    def position(kit, name):
        return min(blocks[kit][name]) * 4096

    def exercise(case, chosen=working, *, pair=None, rebind=False, raw=None,
                 ram=release.TWO_GIB, fault_block=None):
        opts, kernel, payload, tree, initrd = pair or direct[chosen]
        other = trial if chosen is working else working
        if case == "wrong-version":
            version = chosen.version.encode() + b"\0"
            assert tree.count(version) == 1
            tree = tree.replace(version, b"0" + version[1:])
        if case == "substitute":
            # Keep the header and its signature intact. Pin a different ZIP.
            digest = bytes.fromhex(chosen.digest)
            assert tree.count(digest) == 1
            tree = tree.replace(digest, bytes.fromhex(other.digest))
        if rebind:
            # Only change the requested record digest, leaving the ZIP pin alone.
            pos = position(chosen, "kernel-manifest.bin")
            current = hashlib.sha256(disk[pos:pos + 512]).digest()
            previous = chosen.record_digest(tmp)
            assert current != previous and tree.count(previous) == 1
            tree = tree.replace(previous, current)
        split = opts.split
        print(f"{chosen.role} {'split' if split else 'ZIP'}, handoff={opts.handoff}, full={opts.full}, "
              f"rebind={rebind}", flush=True)
        reads = release.run(tmp, opts, kernel, payload, tree, chosen.image, initrd, disk,
                            case, ram.bootargs if raw is None else raw, 1,
                            kit=chosen.path, digest=chosen.digest, ram=ram,
                            split=split, fault_block=fault_block)
        if case == "ram-mismatch":
            assert not reads
            return
        accessed = set().union(*reads) if split else reads
        # The two roles share ext4 metadata but no directory or file blocks.
        assert accessed.isdisjoint(set().union(*blocks[other].values())), (case, other.role)
        files = blocks[chosen]
        if not split:
            assert reads.isdisjoint(files["kernel-manifest.bin"])
            if case == "wrong-version":
                assert reads.isdisjoint(files["kernel.zip"])
            else:
                assert files["kernel.zip"] <= reads
            return
        assert accessed.isdisjoint(files["kernel.zip"] | files["latest.json"])
        for name, opened in zip(FILES, reads):
            for sibling in FILES:
                if sibling != name:
                    assert opened.isdisjoint(files.get(sibling, set())), (case, name, sibling)
            if name == "kernel-manifest.bin" and case in ("missing-kit", "empty-kit", "long-kit"):
                assert opened.isdisjoint(files.get(name, set()))
            elif name == "board.dtb" and case in ("missing-tree", "short-tree"):
                assert opened.isdisjoint(files.get(name, set()))
            elif name == "board.dtb" and case == "io":
                assert opened & files[name] and fault_block not in opened
            else:
                assert files[name] <= opened, (case, name)

    # A valid 512-byte prefix cannot authorize a larger file. Only the
    # truncated case reaches the record's data block before rejection.
    record = folder / "kernel-manifest.bin"
    original_record = record.read_bytes()
    record.unlink()
    disk, blocks = volume()
    exercise("missing-kit")
    for case, data in (("empty-kit", b""), ("short-kit", original_record[:-1]),
                       ("long-kit", original_record + b"\0")):
        record.write_bytes(data)
        disk, blocks = volume()
        exercise(case)
    record.write_bytes(original_record)

    disk, blocks = volume()
    # No archive workspace is mapped for the ordinary split handoff.
    normal_boot.exercise(tmp, ordinary[0].directory, working.image, disk, "valid", None, split=True)
    normal_boot.exercise(tmp, ordinary[0].directory, working.image, disk, "io", None, split=True)
    normal_boot.exercise(tmp, ordinary[0].directory, working.image, disk, "bad-firmware", None, split=True,
                         ram=release.MISSING_BANK)
    for pair in plain:
        opts = pair[0]
        for ram in (release.TWO_GIB, release.THREE_GIB):
            normal_boot.exercise(tmp, opts.directory, working.image, disk, "valid", None,
                                 split=opts.split, full=True, ram=ram)
    for pair in (complete_zip, complete[working]):
        exercise("valid", pair=pair)
        # release.check_release compared all three inputs at zImage entry.
        kernel, ramdisk, _ = unpack(working.image)
        command = working.image[64:576].split(b"\0", 1)[0] + b" " + release.PLATFORM.encode()
        early_memory.replay_kit(kernel, ramdisk, (tmp / "out.dtb").read_bytes(), len(command) + 1)
        exercise("three-gib", pair=pair, ram=release.THREE_GIB)
        exercise("wrong-version", pair=pair)
    exercise("valid", trial, pair=complete[trial])
    # Substitute the working ramdisk under trial's valid signed record. Never
    # pair trial's kernel with that file or with the USB control ramdisk.
    name = "initramfs.cpio.gz"
    offset = position(trial, name)
    working_rd, trial_rd = (unpack(kit.image)[1] for kit in kits)
    assert working_rd[:8] != trial_rd[:8] and working_rd[8:] == trial_rd[8:]
    assert disk[offset:offset + 8] == trial_rd[:8]
    disk[offset:offset + 8] = working_rd[:8]
    exercise("corrupt-ramdisk", trial, pair=complete[trial])
    exercise("valid", working, pair=complete[working])
    disk[offset:offset + 8] = trial_rd[:8]
    for kit in kits:
        exercise("valid", kit)
        # Re-sign only the sequence. Both records identify the exact same ZIP.
        pos = position(kit, "kernel-manifest.bin")
        saved = disk[pos:pos + 512]
        assert saved == (kit.folder(tmp) / "kernel-manifest.bin").read_bytes()
        header = saved[:448]
        struct.pack_into("<I", header, 8, 3)
        disk[pos:pos + 512] = signed_record(tmp, key, header)
        exercise("kit-mismatch", kit)
        if kit is trial:
            print("Explicit return to working with the substituted trial still on disk")
            exercise("valid", working)
        exercise("valid", kit, rebind=True)
        disk[pos:pos + 512] = saved

    exercise("valid", pair=inspect)
    exercise("valid", pair=legacy)
    exercise("substitute")
    # Syntactically valid FDT string, rejected by board policy only after hashing.
    exercise("rejected-args", raw=release.BOOTARGS.replace(b"serialno=TEST", b"serialno=---"))
    for ram in (release.EXTRA_BANK, release.UNREADABLE):
        exercise("ram-mismatch", ram=ram)

    # Rebind corrupted headers so the signature and device checks still run.
    pos = position(working, "kernel-manifest.bin")
    saved = disk[pos:pos + 512]
    for offset in (511, 308):  # Signature, signed module hash.
        disk[pos + offset] ^= 1
        exercise("signature", rebind=True)
        disk[pos + offset] ^= 1
    header = saved[:448]
    header[20:25] = b"other"
    disk[pos:pos + 512] = signed_record(tmp, key, header)
    exercise("incompatible", rebind=True)
    disk[pos:pos + 512] = saved

    for name in NAMES:
        offset = position(working, name) + 128
        disk[offset] ^= 1
        exercise("corrupt-" + name)
        disk[offset] ^= 1
    tree_blocks = sorted(blocks[working]["board.dtb"])
    exercise("io", fault_block=tree_blocks[len(tree_blocks) // 2])
    tree = folder / "board.dtb"
    tree.write_bytes(tree.read_bytes()[:-1])
    disk, blocks = volume()
    exercise("short-tree")
    tree.unlink()
    disk, blocks = volume()
    exercise("missing-tree")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("build", type=Path)
    parser.add_argument("mkbootimg", nargs="?", type=Path)
    parser.add_argument("--plans-only", action="store_true")
    parser.add_argument("--control", type=Path, help="plain local RAM control instead of a kernel checkout")
    args = parser.parse_args()
    args.build = args.build.resolve()
    if bool(args.mkbootimg) == bool(args.control):
        parser.error("supply exactly one mkbootimg path or --control")
    if args.mkbootimg:
        args.mkbootimg = args.mkbootimg.resolve()
    with tempfile.TemporaryDirectory() as work:
        main(args, Path(work))
