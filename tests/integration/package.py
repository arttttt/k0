"""Consume the k0 ZIP in isolation and compare it with a direct ARM build."""

import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import zipfile

from arm_handoff import check_embedded
from ram_pair import overlay, signed_request


def run(package, kernel, output, error=None):
    command = [sys.executable, "-I", package, kernel, output]
    result = subprocess.run(command, cwd=output.parent, capture_output=True, text=True)
    if error is None:
        assert result.returncode == 0, result.stderr
        data = output.read_bytes()
        assert result.stdout.split()[0] == hashlib.sha256(data).hexdigest()
        return data
    assert result.returncode != 0 and error in result.stderr, result.stderr


def check(directory, package, kernel, tree, linked):
    with zipfile.ZipFile(package) as archive:
        assert set(archive.namelist()) == {"__main__.py", "k0.template", "k0.json", "INTEGRATION.md"}
        files = {name: archive.read(name) for name in archive.namelist()}
    info = json.loads(files["k0.json"])
    assert info["board"] == "mocha" and info["target"] == "armv7a-none-eabi"
    assert info["size"] == len(files["k0.template"])
    if {"handoff", "split"}.issubset(info["features"]):
        assert info["boot_report"] == {"version": 2, "bytes": 176}
    else:
        assert "boot_report" not in info
    assert b"k0,probe\0" not in tree and b"k0,handoff\0" not in tree
    output = directory / "k0-linux.bin"
    payload = run(package, kernel, output)
    data = kernel.read_bytes()
    assert payload == linked.read_bytes(), "direct and packaged builds differ"
    assert payload[info["size"]:] == data
    run(package, kernel, output, "output already exists")
    assert output.read_bytes() == payload
    print("Direct link matches packaged payload byte for byte")
    rejected = []
    if "boot_report" in info:
        # A stale outer DTB must fail before peripheral access or either handoff.
        obsolete_report_bytes = 128
        rejected.append(overlay(tree, signed_request(obsolete_report_bytes)))
    check_embedded(payload, info["size"], tree, rejected_trees=rejected)

    other = directory / "another.bin"
    source = directory / "zImage"
    for bad, reason in ((b"", "truncated"), (bytes(len(data)), "standalone"),
                        (data[:-1], "standalone"), (data + tree, "standalone")):
        source.write_bytes(bad)
        run(package, source, other, reason)
        assert not other.exists()

    limit = info["max_payload"] - info["size"]
    assert limit > len(data)
    with source.open("wb") as stream:
        stream.truncate(limit + 1)
    run(package, source, other, "exceeds")
    assert not other.exists()

    stale = directory / "stale.zip"
    for field, value, reason in (("sha256", "0" * 64, "build record"),
                                 ("size_word", info["size"], "size field")):
        with zipfile.ZipFile(stale, "w") as archive:
            for name, content in files.items():
                if name == "k0.json":
                    content = json.dumps({**info, field: value})
                archive.writestr(name, content)
        run(stale, kernel, other, reason)
        assert not other.exists()
    print("Invalid kernels, stale records and existing output rejected")


if __name__ == "__main__":
    package, kernel, tree, linked = (Path(arg).resolve() for arg in sys.argv[1:])
    with tempfile.TemporaryDirectory() as work:
        check(Path(work), package, kernel, tree.read_bytes(), linked)
