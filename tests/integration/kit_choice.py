"""Exercise explicit working/trial selection with two signed kits on one APP."""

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
import sys
import tempfile
import zipfile
import zlib

from probe_image import sections, unpack
import release


ROOT = Path(__file__).resolve().parents[2]


def build(tmp, zimage, modules="handoff display"):
    """Keep the one-off signing identity and every build artifact under tmp."""
    key = tmp / "test.pem"
    subprocess.run(["openssl", "genpkey", "-algorithm", "Ed25519", "-out", key], check=True)
    der = subprocess.check_output(["openssl", "pkey", "-in", key, "-pubout", "-outform", "DER"])
    assert len(der) == 44 and der.startswith(bytes.fromhex("302a300506032b6570032100"))
    public = tmp / "test.raw"
    public.write_bytes(der[12:])

    for name in ("src", "tools"):
        shutil.copytree(ROOT / name, tmp / name)
    if "logo" in modules.split():
        shutil.copytree(ROOT / "assets", tmp / "assets")
    (tmp / ".cargo").mkdir()
    for name in ("Makefile", "Cargo.toml", "Cargo.lock", "build.rs", ".cargo/config.toml"):
        shutil.copyfile(ROOT / name, tmp / name)
    env = dict(os.environ, K0_PUBLIC_KEY=str(public))
    cargo = ROOT / "out/cargo-home"
    if (cargo / "bin/rustup").exists():
        env.update(CARGO_HOME=str(cargo), RUSTUP_HOME=str(ROOT / "out/rustup"),
                   PATH=f"{cargo}/bin:{env['PATH']}")
    subprocess.run(["make", "-s", f"MODULES={modules}", f"ZIMAGE={zimage}"],
                   cwd=tmp, env=env, check=True)
    return key


def trial_archive(original):
    # Give the staged zImage a distinct byte without changing the Linux Image.
    result = io.BytesIO()
    with zipfile.ZipFile(io.BytesIO(original)) as src, zipfile.ZipFile(result, "w") as dst:
        image = bytearray(src.read("boot.img"))
        kernel, original_rd, _ = unpack(image)
        gzip = kernel.index(b"\x1f\x8b\x08")
        image[2048 + gzip + 4] ^= 1  # gzip MTIME
        # Give trial its own gzip bytes even though /init behaves identically.
        assert original_rd.startswith(b"\x1f\x8b\x08") and image.count(original_rd) == 1
        image[image.index(original_rd) + 4] ^= 1
        changed, ramdisk, tree = unpack(image)
        assert ramdisk != original_rd and zlib.decompress(ramdisk, 31) == zlib.decompress(original_rd, 31)
        assert changed != kernel and zlib.decompress(changed[gzip:], 31) == zlib.decompress(kernel[gzip:], 31)
        # Android v0 ID includes the zero length of the absent second stage.
        identity = hashlib.sha1()
        for part in (changed, ramdisk, b"", tree):
            identity.update(part)
            identity.update(struct.pack("<I", len(part)))
        image[576:596] = identity.digest()
        for entry in src.infolist():
            dst.writestr(entry, bytes(image) if entry.filename == "boot.img" else src.read(entry))
    return result.getvalue()


def sign(key, message):
    path = key.with_suffix(".payload")
    path.write_bytes(message)
    return subprocess.check_output(["openssl", "pkeyutl", "-sign", "-rawin",
                                    "-inkey", key, "-in", path])


def signed(key, fields):
    text = json.dumps(fields, sort_keys=True, separators=(",", ":"))
    signature = sign(key, text.encode())
    envelope = {"payload": text, "signature": base64.b64encode(signature).decode()}
    return (json.dumps(envelope) + "\n").encode()


class Kit:
    def __init__(self, role, number, key, original, archive):
        self.role = role
        self.version = original["version"]
        self.path = f"/kernels/kernel-{number}"
        self.archive = archive
        self.digest = hashlib.sha256(archive).hexdigest()
        url = original["url"].replace("/kernel-1/", f"/kernel-{number}/")
        fields = dict(original, sequence=number, url=url, sha256=self.digest, size=len(archive))
        self.manifest = signed(key, fields)
        self.incompatible = signed(key, dict(fields, device="other"))
        with zipfile.ZipFile(io.BytesIO(archive)) as package:
            self.image = package.read("boot.img")

    def folder(self, tmp):
        return tmp / "root" / self.path.lstrip("/")

    def record_digest(self, tmp):
        record = (self.folder(tmp) / "kernel-manifest.bin").read_bytes()
        assert len(record) == 512
        return hashlib.sha256(record).digest()

    def install(self, tmp, case, other):
        if case == "missing-manifest":
            return
        folder = self.folder(tmp)
        folder.mkdir(parents=True)
        source = other if case == "substitute" else self
        manifest = self.incompatible if case == "incompatible" else source.manifest
        archive = source.archive
        if case == "archive":
            archive = bytearray(archive)
            archive[-2048] ^= 1
        (folder / "latest.json").write_bytes(manifest)
        (folder / "kernel.zip").write_bytes(archive)

    def probe(self, tmp, args, pinned=True, *, split=False, handoff=True, no_probe=False, full=False):
        out = tmp / (self.role if pinned else "unpinned")
        config = tmp / ("split.toml" if split else "kits.toml")
        choice = (["--kits", config, "--select", self.role] if pinned else
                  ["--verify", self.path + "/latest.json", "--boot-source", "APP",
                   self.path + "/kernel.zip", "boot.img"])
        if full:
            assert pinned and handoff
            out /= "full"
            choice.extend(["--kit-handoff", self.version])
        else:
            choice.append("--handoff" if handoff else "--acm")
        if no_probe:
            out /= "ordinary"
            choice.append("--no-probe")
        if split:
            out /= "direct" if handoff else "inspect"
            choice.append("--split")
        else:
            out /= "zip"
        if getattr(args, "control", None):
            from ram_pair import kit_pair
            kit_pair(out, args.control, tmp / "out/mocha/k0.bin", self,
                     self.record_digest(tmp) if split else None, handoff, no_probe, full)
        else:
            subprocess.run([sys.executable, "-B", "tools/mocha/probe.py", args.build, args.mkbootimg,
                            *choice, "--out", out], cwd=tmp, check=True)
        directory, = out.iterdir()
        kernel, initrd, tree = sections(directory / "control.img")
        payload, other_initrd, other_tree = sections(directory / "k0.img")
        assert tree == other_tree and initrd == other_initrd and payload.endswith(kernel)
        assert (b"k0,handoff\0" in tree) == handoff and (b"k0,archive-sha256\0" in tree) == pinned
        assert (b"k0,kernel-version\0" in tree) == full
        if full:
            assert self.version.encode() + b"\0" in tree
        if pinned:
            assert bytes.fromhex(self.digest) in tree
        assert (b"k0,kit-sha256\0" in tree) == split
        if split:
            assert tree.count(self.record_digest(tmp)) == 1
        return argparse.Namespace(directory=directory, handoff=handoff, full=full, split=split), kernel, payload, tree, initrd


def write_kits(tmp, kits, *, split=False):
    lines = ['partition = "APP"']
    for kit in kits:
        lines += [f'[{kit.role}]', f'directory = "{kit.path}"', f'sha256 = "{kit.digest}"']
        if split:
            lines.append(f'kit_sha256 = "{kit.record_digest(tmp).hex()}"')
    (tmp / ("split.toml" if split else "kits.toml")).write_text("\n".join(lines) + "\n")


def extents(tmp, path):
    # Only directory/file data is private to each kit; inode tables are shared.
    data = subprocess.check_output(["debugfs", "-R", f"blocks {path}", tmp / "volume"],
                                   stderr=subprocess.PIPE)
    blocks = set(map(int, data.split()))
    assert blocks, path
    return blocks


def exercise(tmp, disk, pair, chosen, other, case):
    args, kernel, payload, tree, initrd = pair
    print(f"{chosen.role} ({chosen.path})", flush=True)
    reads = release.run(tmp, args, kernel, payload, tree, chosen.image, initrd, disk,
                        case, release.BOOTARGS, 1, kit=chosen.path, digest=chosen.digest)
    for suffix in ("", "/latest.json", "/kernel.zip"):
        assert reads.isdisjoint(extents(tmp, other.path + suffix)), (case, other.path, suffix)
    if case != "missing-manifest":
        assert extents(tmp, chosen.path + "/latest.json") <= reads
        blocks = extents(tmp, chosen.path + "/kernel.zip")
        if case in ("valid", "archive"):
            assert blocks <= reads
        else:
            assert reads.isdisjoint(blocks), case


def main(args, tmp):
    original = json.loads(json.loads(Path(os.environ["K0_TEST_MANIFEST"]).read_bytes())["payload"])
    archive = Path(os.environ["K0_TEST_ARCHIVE"]).read_bytes()
    assert original["sequence"] == 1 and original["size"] == len(archive)
    assert original["sha256"] == hashlib.sha256(archive).hexdigest() == release.SHA256
    key = build(tmp, args.build / "zImage")
    working = Kit("working", 1, key, original, archive)
    trial = Kit("trial", 2, key, original, trial_archive(archive))
    assert working.digest != trial.digest
    kits = (working, trial)
    write_kits(tmp, kits)
    pairs = {kit: kit.probe(tmp, args) for kit in kits}
    unpinned = trial.probe(tmp, args, pinned=False)
    for chosen, other in (kits, kits[::-1]):
        for case in ("valid", "missing-manifest", "incompatible", "substitute", "archive"):
            with tempfile.TemporaryDirectory(dir=tmp) as work:
                root = Path(work)
                other.install(root, "valid", chosen)
                chosen.install(root, case, other)
                disk = release.make_volume(root)
                exercise(root, disk, pairs[chosen], chosen, other, case)
                if chosen is trial and case == "valid":
                    exercise(root, disk, unpinned, trial, working, "unpinned")
                if chosen is trial and case == "archive":
                    # Explicitly switch requests, preserving the failed trial on disk.
                    exercise(root, disk, pairs[working], working, trial, "valid")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("build", type=Path)
    parser.add_argument("mkbootimg", type=Path)
    args = parser.parse_args()
    args.build, args.mkbootimg = args.build.resolve(), args.mkbootimg.resolve()
    with tempfile.TemporaryDirectory() as work:
        main(args, Path(work))
