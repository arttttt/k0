"""Sign one boot plan on the release host. Requires OpenSSL with Ed25519."""
import argparse
from hashlib import sha256
import os
from pathlib import Path
import re
import struct
import subprocess
import tempfile

import kit_format as kit


# K0KIT v1, docs/kit-layouts.md. The signature covers the complete body.
MAGIC = b"K0KIT\0\x01\0"
SEQUENCE = 8
RESERVED = slice(12, 20)
DEVICE = slice(20, 52)
SYSTEM = slice(52, 84)
VERSION = slice(84, 148)
COMMAND = slice(148, 276)
ARCHIVE = slice(276, 308)
MODULES = slice(308, 340)
SECTIONS = 340
SECTION = struct.Struct("<I32s")
BODY_SIZE = 448
SIGNATURE_SIZE = 64
MAX_SEQUENCE = (1 << 31) - 1

# K0PLAN slot layout.
SLOT_WIDTH = 64
SLOT_ARCHIVE = slice(128, 160)
SLOT_RECORD = slice(160, 192)
PARTITION_WIDTH = 40


def text(field):
    value, nul, padding = field.partition(b"\0")
    if not value or not nul or any(padding) or not all(32 <= c <= 126 for c in value):
        raise ValueError("invalid kit string or padding")
    return value.decode("ascii")


def validate(raw, folder):
    sequence, = struct.unpack_from("<I", raw, SEQUENCE)
    if not 1 <= sequence <= MAX_SEQUENCE or any(raw[RESERVED]):
        raise ValueError("invalid kit sequence or reserved bytes")
    text(raw[DEVICE])
    text(raw[SYSTEM])
    text(raw[COMMAND])
    version = fixed(text(raw[VERSION]), SLOT_WIDTH)
    if not any(raw[ARCHIVE]) or not any(raw[MODULES]):
        raise ValueError("missing archive or module digest")

    remaining = kit.MAX_PAYLOAD
    for i, name in enumerate((kit.KERNEL, kit.RAMDISK, kit.TREE)):
        size, digest = SECTION.unpack_from(raw, SECTIONS + i * SECTION.size)
        path = folder / name
        if not 0 < size <= remaining or (name == kit.TREE and size > kit.MAX_INPUT_TREE):
            raise ValueError(f"{name} exceeds kit limits or is empty")
        remaining -= size
        if path.stat().st_size != size or sha256(path.read_bytes()).digest() != digest:
            raise ValueError(f"bad kit section size or digest for {name}")
    return version


def fixed(text, width):
    if not re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9._-]*", text) or len(text) >= width:
        raise ValueError("invalid identifier")
    return text.encode("ascii").ljust(width, b"\0")


def slot(root, name, key, work, manifest):
    if not name or len(name) >= SLOT_WIDTH or not kit.valid_path(name + "/" + manifest):
        raise ValueError("invalid kit path")
    folder = (root / name[1:]).resolve()
    if not folder.is_relative_to(root.resolve()):
        raise ValueError("kit outside the input root")
    raw = (folder / manifest).read_bytes()
    if len(raw) != BODY_SIZE + SIGNATURE_SIZE or not raw.startswith(MAGIC):
        raise ValueError("invalid kit")
    (work / "record").write_bytes(raw[:BODY_SIZE])
    (work / "signature").write_bytes(raw[BODY_SIZE:])
    subprocess.run(["openssl", "pkeyutl", "-verify", "-rawin", "-inkey", key,
                    "-in", work / "record", "-sigfile", work / "signature"],
                   check=True, stdout=subprocess.DEVNULL)
    version = validate(raw, folder)
    entry = (name.encode("ascii").ljust(SLOT_WIDTH, b"\0") + version
             + raw[ARCHIVE] + sha256(raw).digest())
    return raw[DEVICE.start:SYSTEM.stop], entry


def encode(root, key, generation, partition, working, trial=None, limit=0, *, legacy=False):
    version, manifest = (1, kit.LEGACY_MANIFEST) if legacy else (2, kit.MANIFEST)
    if not 0 < generation < 1 << 64 or not 0 <= limit < 256 or (limit and not trial):
        raise ValueError("invalid generation or trial limit")
    if not kit.valid_label(partition):
        raise ValueError("invalid partition name")
    with tempfile.TemporaryDirectory() as folder:
        work = Path(folder)
        profile, stable = slot(root, working, key, work, manifest)
        candidate = bytes(SLOT_RECORD.stop)
        if trial is not None:
            target, candidate = slot(root, trial, key, work, manifest)
            if (profile != target or trial == working
                    or stable[SLOT_ARCHIVE] == candidate[SLOT_ARCHIVE]
                    or stable[SLOT_RECORD] == candidate[SLOT_RECORD]):
                raise ValueError("incompatible or duplicate kits")
        mode = 2 if limit else int(trial is not None)
        body = (struct.pack("<8sQBB6x", b"K0PLAN" + bytes((version, 0)), generation, mode, limit)
                + profile + partition.encode("ascii").ljust(PARTITION_WIDTH, b"\0") + stable + candidate)
        (work / "body").write_bytes(body)
        sig = subprocess.check_output(["openssl", "pkeyutl", "-sign", "-rawin", "-inkey", key,
                                       "-in", work / "body"])
        if len(sig) != SIGNATURE_SIZE:
            raise ValueError("expected an Ed25519 signature")
        return body + sig


def publish(dest, data):
    with tempfile.NamedTemporaryFile(dir=dest.parent, delete=False) as out:
        tmp = Path(out.name)
        try:
            out.write(data)
            out.flush()
            os.fsync(out.fileno())
            out.close()
            if tmp.read_bytes() != data:
                raise OSError("plan verification failed")
            os.replace(tmp, dest)
            parent = os.open(dest.parent, os.O_RDONLY)
            try:
                os.fsync(parent)
            finally:
                os.close(parent)
        finally:
            tmp.unlink(missing_ok=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--key", required=True, type=Path)
    parser.add_argument("--generation", required=True, type=int)
    parser.add_argument("--partition", required=True)
    parser.add_argument("--working", required=True)
    parser.add_argument("--legacy", action="store_true", help="sign a v1 plan for kit.bin directories")
    parser.add_argument("--trial")
    parser.add_argument("--limit", type=int, default=0)
    args = vars(parser.parse_args())
    output = args.pop("output")
    publish(output, encode(**args))
