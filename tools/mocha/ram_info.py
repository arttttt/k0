"""Pack the RAM diagnostic of k0 for `fastboot boot`. The image has no Linux."""

import argparse
import gzip
import hashlib
import json
from pathlib import Path
import struct
import sys
import tempfile
import zipfile

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from attach_zimage import HEADER_OFFSET, ZIMAGE_HEADER, ZIMAGE_MAGIC, attach, save


# Android v0 with the size of a legacy --dt section in word 40.
HEADER = struct.Struct("<8s10I16s512s32s1024s")
MAGIC, PAGE = b"ANDROID!", 2048
# The values that mkbootimg writes for the other RAM probes. The bootloader
# has its own load addresses.
KERNEL, RAMDISK, SECOND, TAGS = 0x10008000, 0x12000000, 0, 0x10000100
# The bootloader puts this line before its own arguments. A mem= in it would
# replace the first bank, and ignorefastboot would drop other arguments.
CMDLINE = b"console=tty0"

FDT_HEADER = struct.Struct(">10I")
FDT_MAGIC, FDT_BEGIN_NODE = 0xd00dfeed, 1
FDT_RESERVATION = 16
CHOSEN = struct.pack(">I", FDT_BEGIN_NODE) + b"chosen\0\0"

WAIT, REPEAT = 0xe320f003, 0xeafffffd  # wfi, then branch back to it.
STUB_BYTES = 64


def padded(data):
    return data + bytes(-len(data) % PAGE)


def stub():
    """A zImage header for the entry check. The code after k0 only waits."""
    code = bytearray(STUB_BYTES)
    struct.pack_into("<II", code, 0, WAIT, REPEAT)
    ZIMAGE_HEADER.pack_into(code, HEADER_OFFSET, ZIMAGE_MAGIC, 0, STUB_BYTES)
    return bytes(code)


def ramdisk():
    """An empty archive. k0 takes frame memory only if there is an initrd."""
    name = b"TRAILER!!!\0"
    fields = [0] * 13
    fields[4], fields[11] = 1, len(name)  # Links and name length.
    entry = b"070701" + b"".join(b"%08x" % field for field in fields) + name
    return gzip.compress(entry + bytes(-len(entry) % 4), mtime=0)


def control_tree(data):
    """Take only the device tree from an image that already boots."""
    if len(data) < HEADER.size:
        raise ValueError("truncated control image")
    magic, kernel, _, initrd, _, second, _, _, page, size, *_ = HEADER.unpack_from(data)
    if magic != MAGIC or page != PAGE or second or not size:
        raise ValueError("expected an Android v0 control image with a --dt section")
    start = PAGE + sum(length + -length % PAGE for length in (kernel, initrd))
    tree = data[start:start + size]
    if len(tree) != size or size < FDT_HEADER.size:
        raise ValueError("truncated device tree")
    magic, total, _, _, reserved, *_ = FDT_HEADER.unpack_from(tree)
    if magic != FDT_MAGIC or total != size:
        raise ValueError("expected one complete device tree")
    if reserved != FDT_HEADER.size or any(tree[reserved:reserved + FDT_RESERVATION]):
        raise ValueError("the device tree must not reserve memory")
    if tree.count(CHOSEN) != 1:
        raise ValueError("the device tree must have one /chosen node")
    if b"k0," in tree:
        raise ValueError("the device tree must not have k0 requests")
    return tree


def payload(package):
    with zipfile.ZipFile(package) as archive:
        info = json.loads(archive.read("k0.json"))
        template = archive.read("k0.template")
    if "ram-info" not in info["features"] or "storage" in info["features"]:
        raise ValueError("expected a package built with MODULES=ram-info")
    with tempfile.TemporaryDirectory() as work:
        kernel = Path(work) / "stub"
        kernel.write_bytes(stub())
        return attach(template, info, kernel)


def pack(program, tree):
    initrd = ramdisk()
    identity = hashlib.sha1()
    for part in (program, initrd, b"", tree):
        identity.update(part)
        identity.update(struct.pack("<I", len(part)))
    header = HEADER.pack(MAGIC, len(program), KERNEL, len(initrd), RAMDISK, 0, SECOND, TAGS,
                         PAGE, len(tree), 0, b"", CMDLINE, identity.digest(), b"")
    return b"".join(map(padded, (header, program, initrd, tree)))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path, help="ZIP from make integration MODULES=ram-info")
    parser.add_argument("control", type=Path, help="working Android v0 image without k0 requests")
    parser.add_argument("output", type=Path, help="new image for fastboot boot")
    args = parser.parse_args()
    try:
        image = pack(payload(args.package), control_tree(args.control.read_bytes()))
        save(args.output, image)
    except FileExistsError:
        parser.error(f"output already exists: {args.output}")
    except (OSError, KeyError, TypeError, ValueError, zipfile.BadZipFile) as error:
        parser.error(str(error))
    print(hashlib.sha256(image).hexdigest(), args.output)


if __name__ == "__main__":
    main()
