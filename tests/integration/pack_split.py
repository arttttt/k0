"""Repackage the authenticated kernel-1 fixture with an ephemeral test signature."""

import argparse
import base64
import hashlib
import io
import json
import os
from pathlib import Path
import shutil
import struct
import subprocess
import tempfile
import zipfile

from probe_image import unpack


ZIP_SHA256 = "c48fd1adc97a6ad92af7e352379b171f0d79a7cbb89aeab96a01a6eb78c24023"
SPKI = bytes.fromhex("302a300506032b6570032100")  # Ed25519 SubjectPublicKeyInfo prefix
NAMES = ("zImage", "initramfs.cpio.gz", "board.dtb")
CMDLINE = "rdinit=/init fbcon=font:TER16x32 consoleblank=0 panic=10 console=tty0 quiet"


def public_key(key):
    der = subprocess.check_output(["openssl", "pkey", "-in", key, "-pubout", "-outform", "DER"],
                                  stdin=subprocess.DEVNULL)
    if not der.startswith(SPKI) or len(der) != len(SPKI) + 32:
        raise ValueError("Expected an Ed25519 test key")
    return der[len(SPKI):]


def verify(tmp, public, message, signature):
    if len(public) != 32 or len(signature) != 64:
        raise ValueError("Invalid Ed25519 public key or signature length")
    (tmp / "public.der").write_bytes(SPKI + public)
    (tmp / "message").write_bytes(message)
    (tmp / "signature").write_bytes(signature)
    subprocess.run(["openssl", "pkeyutl", "-verify", "-rawin", "-pubin", "-keyform", "DER",
                    "-inkey", tmp / "public.der", "-in", tmp / "message",
                    "-sigfile", tmp / "signature"], stdout=subprocess.DEVNULL, check=True)


def release(tmp, archive, manifest, trusted):
    if len(archive) != 10_743_146 or hashlib.sha256(archive).hexdigest() != ZIP_SHA256:
        raise ValueError("Expected the pinned kernel-1 ZIP")
    fields = {
        "component": "kernel", "device": "mocha", "peer": "*", "sequence": 1,
        "sha256": ZIP_SHA256, "size": len(archive), "system": "smokemainline-armhf-v1",
        "url": "https://github.com/arttttt/SmokeMainline/releases/download/kernel-1/kernel.zip",
        "version": "7.3.9-smoke-f4277af8b3ed",
    }
    # Match the original serialization, including the outer newline. This
    # rejects duplicate keys, alternate schemas and unrelated signed releases.
    payload = json.dumps(fields, sort_keys=True, separators=(",", ":"))
    signature = base64.b64decode(json.loads(manifest)["signature"], validate=True)
    expected = {"payload": payload, "signature": base64.b64encode(signature).decode()}
    if manifest != (json.dumps(expected) + "\n").encode():
        raise ValueError("Expected the original kernel-1 envelope")
    verify(tmp, trusted, payload.encode("ascii"), signature)
    with zipfile.ZipFile(io.BytesIO(archive)) as package:
        boot = package.read("boot.img")
        modules = package.read("smokemainline-kernel.deb")
    if boot[64:576] != CMDLINE.encode("ascii").ljust(512, b"\0"):
        raise ValueError("Unexpected kernel-1 command line")
    return fields, unpack(boot), hashlib.sha256(modules).digest()


def field(value, width):
    data = value.encode("ascii")
    if not data or not value.isprintable() or len(data) >= width:
        raise ValueError("Invalid fixed-width kit string")
    return data.ljust(width, b"\0")


def pack(directory: Path, archive: bytes, manifest: bytes, key: Path) -> None:
    """Create a new kit directory. The caller supplies a throwaway Ed25519 PEM."""
    trusted = Path(os.environ["K0_TEST_KEY"]).read_bytes()
    with tempfile.TemporaryDirectory() as work:
        tmp = Path(work)
        info, parts, modules = release(tmp, archive, manifest, trusted)
        public = public_key(key)
        if public == trusted:
            raise ValueError("The test signing identity must differ from the release identity")
        header = struct.pack("<8sI8x", b"K0KIT\x00\x01\x00", info["sequence"])
        header += field(info["device"], 32) + field(info["system"], 32)
        header += field(info["version"], 64) + field(CMDLINE, 128)
        header += bytes.fromhex(info["sha256"]) + modules
        for data in parts:
            header += struct.pack("<I32s", len(data), hashlib.sha256(data).digest())
        if len(header) != 448:
            raise ValueError("Invalid kit header length")
        (tmp / "header").write_bytes(header)
        signature = subprocess.check_output(["openssl", "pkeyutl", "-sign", "-rawin",
                                             "-inkey", key, "-in", tmp / "header"],
                                            stdin=subprocess.DEVNULL)
        verify(tmp, public, header, signature)

    directory.mkdir(parents=True)
    for name, data in zip(NAMES, parts):
        (directory / name).write_bytes(data)
    (directory / "kernel-manifest.bin").write_bytes(header + signature)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path, metavar="OUTDIR")
    out = parser.parse_args().directory
    if out.exists():
        parser.error(f"{out} already exists")
    archive = Path(os.environ["K0_TEST_ARCHIVE"]).read_bytes()
    manifest = Path(os.environ["K0_TEST_MANIFEST"]).read_bytes()
    with tempfile.TemporaryDirectory() as work:
        tmp = Path(work)
        key = tmp / "test.pem"
        subprocess.run(["openssl", "genpkey", "-algorithm", "Ed25519", "-out", key], check=True)
        pack(tmp / "kit", archive, manifest, key)
        out.mkdir(parents=True)
        (out / "test-public.raw").write_bytes(public_key(key))
        shutil.copytree(tmp / "kit", out / "kit")
    record = (out / "kit" / "kernel-manifest.bin").read_bytes()
    print(f"Verified test kit in {out / 'kit'} with public key {out / 'test-public.raw'}")
    print(f'sha256 = "{ZIP_SHA256}"')
    print(f'kit_sha256 = "{hashlib.sha256(record).hexdigest()}"')


if __name__ == "__main__":
    main()
