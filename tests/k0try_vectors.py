"""Reference K0TRY version 2 records, encoded from docs/trials.md alone.

Without arguments, compare the committed files with a new encoding.
`--write` replaces them. Requires OpenSSL 3.0 or newer with Ed25519
support. No product code is imported.
"""
import argparse
from hashlib import sha256
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import zlib

VECTORS = Path(__file__).resolve().parent / "vectors/k0try-v2"
# A published seed for a test-only key. It signs nothing but this fixture.
SEED = sha256(b"k0 K0TRY v2 reference records").digest()
PKCS8_ED25519 = bytes.fromhex("302e020100300506032b657004220420")
GENERATION = 0x0807060504030201
# Spent attempts, confirmed flag, sequence.
PHASES = {"fresh": (0, 0, 0), "spent": (1, 0, 1), "confirmed": (1, 1, 2)}


def text(value, width):
    return value.encode("ascii").ljust(width, b"\0")


def role(number, first):
    """A plan role with a distinct value in every digest byte."""
    digests = bytes(range(first, first + 64))
    return text(f"/kernels/kernel-{number}", 64) + text(f"kernel-{number}", 64) + digests


def plan_body():
    head = struct.pack("<8sQBB6x", b"K0PLAN\x02\0", GENERATION, 2, 1)
    body = (head + text("mocha", 32) + text("smokemainline-armhf-v1", 32) + text("APP", 40)
            + role(1, 0x10) + role(2, 0x50))
    assert len(body) == 512
    return body


def sign(body):
    with tempfile.TemporaryDirectory() as folder:
        work = Path(folder)
        (work / "key.der").write_bytes(PKCS8_ED25519 + SEED)
        key = work / "key.pem"
        subprocess.run(["openssl", "pkey", "-inform", "DER", "-in", work / "key.der",
                        "-out", key], check=True)
        public = subprocess.check_output(["openssl", "pkey", "-in", key, "-pubout",
                                          "-outform", "DER"])
        (work / "body").write_bytes(body)
        signature = subprocess.check_output(["openssl", "pkeyutl", "-sign", "-rawin",
                                             "-inkey", key, "-in", work / "body"])
    assert len(public) == 44 and len(signature) == 64
    return public[-32:], signature


def record(plan, phase):
    spent, confirmed, sequence = PHASES[phase]
    data = bytearray(512)
    data[0:8] = b"K0TRY\x02\0\0"
    data[8:16] = plan[8:16]
    data[16], data[17], data[18] = 1, spent, confirmed
    data[24:56] = sha256(plan).digest()
    data[56:88] = plan[448:480]
    data[88:120] = plan[480:512]
    data[120:128] = sequence.to_bytes(8, "little")
    data[508:512] = zlib.crc32(data[:508]).to_bytes(4, "little")
    return bytes(data)


def vectors():
    body = plan_body()
    public, signature = sign(body)
    plan = body + signature
    files = {"public.raw": public, "plan.bin": plan}
    files.update((f"{phase}.bin", record(plan, phase)) for phase in PHASES)
    return files


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--write", action="store_true", help="replace the committed files")
    write = parser.parse_args().write
    if write:
        VECTORS.mkdir(parents=True, exist_ok=True)
    differ = []
    for name, data in vectors().items():
        path = VECTORS / name
        if write:
            path.write_bytes(data)
        elif not path.is_file() or path.read_bytes() != data:
            differ.append(name)
    if differ:
        sys.exit(f"Differs from the reference encoding: {', '.join(differ)}")
    print(f"{'Wrote' if write else 'Verified'} {VECTORS}")


if __name__ == "__main__":
    main()
