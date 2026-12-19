"""Generate offline I/O fixtures only. None of the derived records is signed."""

import hashlib
import io
import json
import os
from pathlib import Path
import subprocess
import zipfile

from probe_image import unpack


def make_fit(directory, parts):
    # Inline FIT with a single configuration. A separate test record covers
    # the complete file, so this fixture needs no per-node signatures.
    nodes = []
    # Use the model's placement for this specific fixture only.
    addresses = (0x84000000, 0x84794000, 0x84948000)
    for name, kind, address in zip(parts, ("kernel", "ramdisk", "flat_dt"), addresses):
        os_prop = 'os = "linux";' if kind != "flat_dt" else ""
        nodes.append(f"""
        {kind} {{
            description = "{name}";
            data = /incbin/("{name}");
            type = "{kind}";
            arch = "arm";
            load = <{address:#x}>;
            {os_prop}
            compression = "none";
        }};
        """)
    source = """/dts-v1/;
    / {
        description = "kernel-1 I/O fixture";
        timestamp = <0>;
        #address-cells = <1>;
        images { %s };
        configurations {
            default = "mocha";
            mocha {
                description = "Mocha";
                kernel = "kernel";
                ramdisk = "ramdisk";
                fdt = "flat_dt";
            };
        };
    };
    """ % "".join(nodes)
    fit = subprocess.check_output(["dtc", "-I", "dts", "-O", "dtb", "-"],
                                  cwd=directory, input=source.encode())
    for data in parts.values():
        assert fit.count(data) == 1
    return fit


def main():
    directory = Path(os.environ["K0_TEST_LAYOUT"])
    archive = Path(os.environ["K0_TEST_ARCHIVE"]).read_bytes()
    info = json.loads(json.loads(Path(os.environ["K0_TEST_MANIFEST"]).read_bytes())["payload"])
    assert hashlib.sha256(archive).hexdigest() == info["sha256"]
    assert info["sha256"] == "c48fd1adc97a6ad92af7e352379b171f0d79a7cbb89aeab96a01a6eb78c24023"
    with zipfile.ZipFile(io.BytesIO(archive)) as package:
        boot = package.read("boot.img")
    directory.mkdir(parents=True)
    names = ("zImage", "initramfs.cpio.gz", "board.dtb")
    parts = dict(zip(names, unpack(boot)))
    for name, data in parts.items():
        (directory / name).write_bytes(data)
    # Check that separation can preserve every byte including Android padding.
    assert boot[:2048] + b"".join(p + bytes(-len(p) % 2048) for p in parts.values()) == boot
    fit = make_fit(directory, parts)
    (directory / "boot.itb").write_bytes(fit)
    (directory / "boot.img").write_bytes(boot)
    common = {key: info[key] for key in ("component", "device", "system", "version", "sequence", "peer")}
    common["cmdline"] = boot[64:576].split(b"\0", 1)[0].decode()
    for layout, files in [("legacy", {"boot.img": boot}), ("fit", {"boot.itb": fit}),
                          ("split", parts)]:
        records = {name: {"size": len(data), "sha256": hashlib.sha256(data).hexdigest()}
                   for name, data in files.items()}
        record = json.dumps(dict(common, files=records), separators=(",", ":")).encode()
        (directory / f"{layout}.json").write_bytes(record)
        print(layout, "payload", sum(map(len, files.values())), "unsigned record", len(record))


if __name__ == "__main__":
    main()
