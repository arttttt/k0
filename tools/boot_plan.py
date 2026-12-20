"""Sign one boot plan on the release host. Requires OpenSSL with Ed25519."""
import argparse
from hashlib import sha256
import os
from pathlib import Path
import re
import struct
import subprocess
import tempfile


def fixed(text, width):
    if not re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9._-]*", text) or len(text) >= width:
        raise ValueError("invalid identifier")
    return text.encode("ascii").ljust(width, b"\0")


def slot(root, name, key, work, manifest):
    parts = name.split("/")
    if not name.startswith("/") or len(name) >= 64 or len(parts) > 8:
        raise ValueError("invalid kit path")
    for item in parts[1:]:
        fixed(item, 64)
    folder = (root / name[1:]).resolve()
    if not folder.is_relative_to(root.resolve()):
        raise ValueError("kit outside the input root")
    raw = (folder / manifest).read_bytes()
    if len(raw) != 512 or raw[:8] != b"K0KIT\0\x01\0":
        raise ValueError("invalid kit")
    (work / "record").write_bytes(raw[:448])
    (work / "signature").write_bytes(raw[448:])
    subprocess.run(["openssl", "pkeyutl", "-verify", "-rawin", "-inkey", key,
                    "-in", work / "record", "-sigfile", work / "signature"],
                   check=True, stdout=subprocess.DEVNULL)
    for i, part in enumerate(("zImage", "initramfs.cpio.gz", "board.dtb")):
        size, digest = struct.unpack_from("<I32s", raw, 340 + i * 36)
        path = folder / part
        if not 0 < size <= 32 * 1024 * 1024 or path.stat().st_size != size:
            raise ValueError("bad kit section size")
        if sha256(path.read_bytes()).digest() != digest:
            raise ValueError("bad kit section digest")
    version = raw[84:148].rstrip(b"\0").decode("ascii")
    entry = (name.encode("ascii").ljust(64, b"\0") + fixed(version, 64)
             + raw[276:308] + sha256(raw).digest())
    return raw[20:84], entry


def encode(root, key, generation, partition, working, trial=None, limit=0, *, legacy=False):
    version, manifest = (1, "kit.bin") if legacy else (2, "kernel-manifest.bin")
    if not 0 < generation < 1 << 64 or not 0 <= limit < 256 or (limit and not trial):
        raise ValueError("invalid generation or trial limit")
    if len(partition) > 36:
        raise ValueError("partition name too long")
    with tempfile.TemporaryDirectory() as folder:
        work = Path(folder)
        profile, stable = slot(root, working, key, work, manifest)
        candidate = bytes(192)
        if trial:
            target, candidate = slot(root, trial, key, work, manifest)
            if (profile != target or trial == working or stable[128:160] == candidate[128:160]
                    or stable[160:] == candidate[160:]):
                raise ValueError("incompatible or duplicate kits")
        mode = 2 if limit else int(trial is not None)
        body = (struct.pack("<8sQBB6x", b"K0PLAN" + bytes((version, 0)), generation, mode, limit)
                + profile + fixed(partition, 40) + stable + candidate)
        (work / "body").write_bytes(body)
        sig = subprocess.check_output(["openssl", "pkeyutl", "-sign", "-rawin", "-inkey", key,
                                       "-in", work / "body"])
        if len(sig) != 64:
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
