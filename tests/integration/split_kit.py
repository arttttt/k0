"""Exercise a signed four-file kit and the legacy ZIP on one ARM binary."""

import argparse
import json
import os
from pathlib import Path
import tempfile

from kit_choice import Kit, build, extents, sign
from pack_split import NAMES, pack, public_key, verify
import release


FILES = ("kit.bin", *NAMES)


def main(args, tmp):
    archive = Path(os.environ["K0_TEST_ARCHIVE"]).read_bytes()
    manifest = Path(os.environ["K0_TEST_MANIFEST"]).read_bytes()
    key = build(tmp, args.build / "zImage", "handoff split display fast-emmc")
    folder = tmp / "root" / release.KIT.lstrip("/")
    pack(folder, archive, manifest, key)
    kit = Kit("working", 1, key, json.loads(json.loads(manifest)["payload"]), archive)
    # Keep a valid ZIP beside the split files. Failures must not consult it.
    (folder / "latest.json").write_bytes(kit.manifest)
    (folder / "kernel.zip").write_bytes(archive)
    (tmp / "kits.toml").write_text(
        f'partition = "APP"\n[working]\ndirectory = "{kit.path}"\nsha256 = "{kit.digest}"\n'
        f'[trial]\ndirectory = "/kernels/kernel-2"\nsha256 = "{kit.digest[::-1]}"\n')
    direct = kit.probe(tmp, args, split=True)
    inspect = kit.probe(tmp, args, split=True, handoff=False)
    legacy = kit.probe(tmp, args)
    assert direct[2] == inspect[2] == legacy[2]

    def exercise(case, pair=direct, *, raw=release.BOOTARGS, fault_block=None):
        opts, kernel, payload, tree, initrd = pair
        if case == "substitute":
            # Keep the header and its signature intact. Pin a different ZIP.
            digest = bytes.fromhex(kit.digest)
            assert tree.count(digest) == 1
            tree = tree.replace(digest, bytes.fromhex(kit.digest[::-1]))
        split = pair is not legacy
        print(f"{'split' if split else 'ZIP'}, handoff={opts.handoff}", flush=True)
        reads = release.run(tmp, opts, kernel, payload, tree, kit.image, initrd, disk,
                            case, raw, 1, split=split, fault_block=fault_block)
        if not split:
            assert blocks["kernel.zip"] <= reads and reads.isdisjoint(blocks["kit.bin"])
            return
        for name, accessed in zip(FILES, reads):
            assert accessed.isdisjoint(blocks["kernel.zip"] | blocks["latest.json"])
            if name == "board.dtb" and case in ("missing-tree", "short-tree"):
                assert accessed.isdisjoint(blocks.get(name, set()))
            elif name == "board.dtb" and case == "io":
                assert accessed & blocks[name] and fault_block not in accessed
            else:
                assert blocks[name] <= accessed, (case, name)

    def volume():
        disk = release.make_volume(tmp)
        blocks = {p.name: extents(tmp, kit.path + "/" + p.name) for p in folder.iterdir()}
        return disk, blocks

    disk, blocks = volume()
    exercise("valid")
    exercise("valid", inspect)
    exercise("valid", legacy)
    exercise("substitute")
    # Syntactically valid FDT string, rejected by board policy only after hashing.
    exercise("rejected-args", raw=release.BOOTARGS.replace(b"serialno=TEST", b"serialno=---"))

    # Each mutation is in the temporary ext4 image only. Use physical blocks
    # from debugfs so the test is independent of mkfs allocation order.
    def flip(name, offset, case):
        pos = min(blocks[name]) * 4096 + offset
        disk[pos] ^= 1
        exercise(case)
        disk[pos] ^= 1

    flip("kit.bin", 511, "signature")
    flip("kit.bin", 308, "signature")  # changed signed module hash
    pos = min(blocks["kit.bin"]) * 4096
    saved = disk[pos:pos + 512]
    assert saved == (folder / "kit.bin").read_bytes() and saved[20:25] == b"mocha"
    header = saved[:448]
    header[20:25] = b"other"
    signature = sign(key, header)
    verify(tmp, public_key(key), header, signature)
    disk[pos:pos + 512] = header + signature
    exercise("incompatible")
    disk[pos:pos + 512] = saved

    for name in NAMES:
        flip(name, 128, "corrupt-" + name)
    tree_blocks = sorted(blocks["board.dtb"])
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
    parser.add_argument("mkbootimg", type=Path)
    args = parser.parse_args()
    args.build, args.mkbootimg = args.build.resolve(), args.mkbootimg.resolve()
    with tempfile.TemporaryDirectory() as work:
        main(args, Path(work))
