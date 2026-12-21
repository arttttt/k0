"""Paired, signed APP fixtures and the final Linux simple-framebuffer ABI."""
from hashlib import sha256
import struct
import subprocess

from probe_image import unpack
from ram_pair import repack
from split_kit import signed_record

DC = "/host1x@50000000/dc@54200000"
HANDLE = 0x1234
REQUEST = "k0,framebuffer-handoff-v1"
NAME = "framebuffer@87400000"
SCANOUT = "/chosen/" + NAME
RESERVE = "/reserved-memory/" + NAME


def mark_controller(path):
    for node, name in ((DC, "phandle"), ("/", REQUEST)):
        subprocess.run(["fdtput", "-t", "x", path, node, name, f"{HANDLE:x}"], check=True)
    return path.read_bytes()


def opt_in(tmp, key, kit, original=None):
    folder = kit.folder(tmp)
    path = folder / "board.dtb"
    descriptor = folder / "kernel-manifest.bin"
    header = bytearray(descriptor.read_bytes()[:448])
    tree = mark_controller(path)
    original = original or kit.image
    image = repack(original, unpack(original)[0], tree)
    header[276:308] = sha256(image).digest()
    header[-36:] = struct.pack("<I32s", len(tree), sha256(tree).digest())
    descriptor.write_bytes(signed_record(tmp, key, header))
    return image


def check_output(path, result):
    blob = path.read_bytes()
    assert blob.count(result) == 1 and blob.count(NAME.encode()+b"\0") == 2

    def get(node, name, kind="x", source=path):
        return subprocess.check_output(["fdtget", "-t", kind, source, node, name], text=True).strip()

    assert get("/", REQUEST) == get(DC, "phandle") == get(SCANOUT, "display") == f"{HANDLE:x}"
    assert get("/chosen", "#address-cells") == get("/chosen", "#size-cells") == "2"
    assert get("/chosen", "ranges") == get(RESERVE, "no-map") == ""
    assert get(RESERVE, "reg") == get(SCANOUT, "reg") == "0 87400000 0 c00000"
    assert get(SCANOUT, "compatible", "s") == "simple-framebuffer"
    assert get(SCANOUT, "format", "s") == "a8b8g8r8"
    assert get(SCANOUT, "status", "s") == "okay"
    for name, value in (("width", 1536), ("height", 2048), ("stride", 6144)):
        assert get(SCANOUT, name) == f"{value:x}"
    print("Confirmed live RGBA and no-map in the Linux DT", flush=True)
