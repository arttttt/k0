"""Export a reproducible Python zip application from a kernel-free ARM build."""

import hashlib
import json
from pathlib import Path
import subprocess
import sys
import zipfile

import k0br


def layout(elf, nm, size):
    symbols = subprocess.check_output([nm, "--defined-only", elf], text=True)
    offsets = {}
    for line in symbols.splitlines():
        fields = line.split()
        if len(fields) == 3 and fields[2] in ("__image_size_word", "__kernel_offset", "__image_size"):
            offsets[fields[2]] = int(fields[0], 16)
    if offsets["__kernel_offset"] != size or offsets["__image_size"] != size or size % 8:
        raise ValueError("expected an aligned k0 template without an embedded kernel")
    return offsets["__image_size_word"]


def export(directory, board, target, nm, base, initrd, workspace):
    info = json.loads((directory / "k0.json").read_bytes())
    template = (directory / "k0.bin").read_bytes()
    if board not in info["features"] or hashlib.sha256(template).hexdigest() != info["sha256"]:
        raise ValueError("stale k0 build record")
    capacity = int(initrd, 0) - int(base, 0) - int(workspace, 0)
    if not len(template) < capacity <= 0xFFFFFFFF:
        raise ValueError("no room for zImage in the board's payload window")
    info.update(board=board, target=target, size=len(template), max_payload=capacity,
                size_word=layout(directory / "k0.elf", nm, len(template)))
    # The diagnostic must not carry a kernel. Without the packer the archive
    # is only an input for tools/mocha/ram_info.py.
    diagnostic = "ram-info" in info["features"]
    if {"handoff", "split"}.issubset(info["features"]):
        info["boot_report"] = {"version": k0br.VERSION, "bytes": k0br.WIRE.size}
    packer = {} if diagnostic else {
        "__main__.py": Path("tools/attach_zimage.py").read_bytes(),
        "INTEGRATION.md": Path("docs/integration.md").read_bytes(),
    }
    files = packer | {
        "k0.json": (json.dumps(info, indent=2, sort_keys=True) + "\n").encode(),
        "k0.template": template,
    }
    modules = sorted(set(info["features"]) - {board, "firmware"})
    profile = "".join("-" + module for module in modules)
    output = directory / f"k0-{board}{profile}-{info['version']}.zip"
    with zipfile.ZipFile(output.with_suffix(".tmp"), "w") as archive:
        for name, data in files.items():
            entry = zipfile.ZipInfo(name)  # Fixed timestamps, no host paths.
            entry.create_system = 3
            archive.writestr(entry, data)
    output.with_suffix(".tmp").replace(output)
    print(hashlib.sha256(output.read_bytes()).hexdigest(), output)


if __name__ == "__main__":
    export(Path(sys.argv[1]), *sys.argv[2:])
