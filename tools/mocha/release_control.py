"""Read the signed kernel-1 fixture for a standalone USB control image."""

import base64
import gzip
import hashlib
import io
import json
import struct
import subprocess
import zipfile
import zlib


def read_release(directory, key, work, bootimg):
    envelope = json.loads((directory / "latest.json").read_bytes())
    payload = envelope["payload"].encode()
    message, signature = work / "payload", work / "signature"
    message.write_bytes(payload)
    signature.write_bytes(base64.b64decode(envelope["signature"], validate=True))
    subprocess.run(["openssl", "pkeyutl", "-verify", "-pubin", "-inkey", key,
                    "-rawin", "-in", message, "-sigfile", signature], check=True)

    info = json.loads(payload)
    if (info["device"], info["system"], info["component"], info["sequence"]) != (
            "mocha", "smokemainline-armhf-v1", "kernel", 1):
        raise ValueError("Expected the Mocha kernel-1 release")
    archive = (directory / "kernel.zip").read_bytes()
    if len(archive) != info["size"] or hashlib.sha256(archive).hexdigest() != info["sha256"]:
        raise ValueError("Release archive does not match the signed manifest")
    with zipfile.ZipFile(io.BytesIO(archive)) as package:
        image = package.read("boot.img")

    k, _, r, _, _, _, _, page, d = struct.unpack_from("<9I", image, 8)
    if page != 2048:
        raise ValueError("Unexpected page size")
    ram = page + k + (-k % page)
    dt = ram + r + (-r % page)
    kernel, tree = image[page:page + k], image[dt:dt + d]
    bootimg.verify(image, kernel, image[ram:ram + r], tree, bootimg.PUBLIC_ARGS)
    bootimg.validate_payloads(kernel, tree)
    check_kernel(kernel, info["version"])
    return kernel, tree, info["version"]


def check_kernel(kernel, version):
    # This fixture has a gzip-compressed Image and built-in IKCONFIG.
    image = zlib.decompress(kernel[kernel.index(b"\x1f\x8b\x08"):], 31)
    if b"Linux version " + version.encode() + b" " not in image:
        raise ValueError("Kernel banner differs from the release version")
    start = image.index(b"IKCFG_ST") + 8
    config = gzip.decompress(image[start:image.index(b"IKCFG_ED", start)]).splitlines()
    for name in ("BLK_DEV_INITRD", "RD_GZIP", "DEVTMPFS", "USB_CHIPIDEA_TEGRA",
                 "USB_CHIPIDEA_UDC", "USB_TEGRA_PHY", "USB_GADGET", "CONFIGFS_FS",
                 "USB_CONFIGFS_ACM", "USB_F_ACM"):
        if f"CONFIG_{name}=y".encode() not in config:
            raise ValueError(f"Missing built-in CONFIG_{name}")
    if b"CONFIG_USB_G_SERIAL=y" in config:
        raise ValueError("A built-in serial gadget would mask the ACM test")
