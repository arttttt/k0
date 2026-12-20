"""Verify boot-source transport on a single ARM binary without device mappings."""

from pathlib import Path
import sys

from arm_handoff import exercise, sections


def check(directory, source):
    kernel, tree = sections(directory / "control.img")
    payload, candidate_tree = sections(directory / "k0.img")
    assert payload.endswith(kernel) and tree == candidate_tree
    prefix = len(payload) - len(kernel)
    marker = b"0-" + directory.name.encode() + b"\0"
    assert tree.count(marker) == tree.count(source) == 1
    assert b"k0,boot-source\0" in tree and b"k0,file-data\0" not in tree
    updated = tree.replace(marker, b"1" + marker[1:])
    invalid = tree.replace(source, source.replace(b"/", b".", 1))
    assert invalid != tree
    for base, dtb in ((0x80a00000, 0x82000000), (0x81000000, 0x80100000)):
        exercise(payload, prefix, tree, updated, base, dtb, peripherals=False)
        exercise(payload, prefix, invalid, invalid, base, dtb, accepted=False, peripherals=False)
    return payload


if __name__ == "__main__":
    archive = check(Path(sys.argv[1]), b"APP\0/kernels/kernel-1/kernel.zip\0boot.img\0")
    plain = check(Path(sys.argv[2]), b"SYSTEM\0/standalone/boot.img\0")
    assert archive == plain
    print("Both locations use one binary. Invalid sources stop before MMIO or DTB updates.")
