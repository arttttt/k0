"""Form a temporary ARM model pair from a plain local v0 RAM control."""

import hashlib
from pathlib import Path
import struct
import subprocess
import tempfile

from probe_image import unpack


REPORT_BYTES = 176


def signed_request(report_bytes):
    return ('k0,signed-plan; k0,boot-source = "APP", "/kernels/boot-plan.bin"; k0,handoff = <2>;'
            + 'k0,boot-result = [' + '00 ' * report_bytes + '];')


def overlay(tree, properties):
    source = '/dts-v1/; /plugin/; &{/chosen} {' + properties + '};'
    with tempfile.TemporaryDirectory() as work:
        base, patch, result = (Path(work) / name for name in ("base", "overlay", "tree"))
        base.write_bytes(tree)
        subprocess.run(["dtc", "-I", "dts", "-O", "dtb", "-o", patch, "-"],
                       input=source.encode(), check=True)
        subprocess.run(["fdtoverlay", "-i", base, "-o", result, patch], check=True)
        return result.read_bytes()


def repack(original, payload, tree):
    _, ramdisk, _ = unpack(original)
    page = 2048
    header = bytearray(original[:page])
    struct.pack_into("<I", header, 8, len(payload))
    struct.pack_into("<I", header, 40, len(tree))
    identity = hashlib.sha1()
    for part in (payload, ramdisk, b"", tree):
        identity.update(part)
        identity.update(struct.pack("<I", len(part)))
    header[576:608] = identity.digest().ljust(32, b"\0")
    result = bytes(header) + b"".join(part + bytes(-len(part) % page)
                                      for part in (payload, ramdisk, tree))
    assert unpack(result) == (payload, ramdisk, tree)
    return result


def kit_pair(out, base, binary, kit, record_digest, handoff, no_probe, full):
    original = base.read_bytes()
    kernel, _, tree = unpack(original)
    assert not any(key in tree for key in (b"k0,probe\0", b"k0,manifest\0", b"k0,handoff\0"))
    directory = out / "1234abcd"
    directory.mkdir(parents=True)
    split = record_digest is not None
    target = '"zImage"' if split else '"kernel.zip", "boot.img"'
    props = f'k0,boot-source = "APP", "{kit.path}/' + target[1:] + ';'
    manifest = "kernel-manifest.bin" if split else "latest.json"
    props += f'k0,manifest = "{kit.path}/{manifest}";'
    props += f'k0,archive-sha256 = [{bytes.fromhex(kit.digest).hex(" ")}];'
    if split:
        props += f'k0,kit-sha256 = [{record_digest.hex(" ")}];'
    if full:
        props += f'k0,handoff = <2>; k0,kernel-version = "{kit.version}";'
    elif handoff:
        props += 'k0,handoff = <1>;'
    if not no_probe:
        props += f'k0,probe = "0-{directory.name}";'
        props += 'k0,trace = "' + '-------- ' * 40 + '";'
        props += 'k0,verify = [' + '00 ' * 40 + '];'
    tree = overlay(tree, props)
    (directory / "control.img").write_bytes(repack(original, kernel, tree))
    (directory / "k0.img").write_bytes(repack(original, binary.read_bytes(), tree))
