"""Bind the features Cargo actually selected to the exported raw image."""

import hashlib
import json
from pathlib import Path
import sys

from version import build_version


def main(directory):
    with (directory / "cargo.jsonl").open() as stream:
        artifact, = (event for event in map(json.loads, stream)
                     if event["reason"] == "compiler-artifact"
                     and event["target"]["name"] == "k0"
                     and "bin" in event["target"]["kind"])
    info = {
        "version": build_version(),
        "features": sorted(artifact["features"]),
        "sha256": hashlib.sha256((directory / "k0.bin").read_bytes()).hexdigest(),
    }
    (directory / "k0.json").write_text(json.dumps(info, indent=2) + "\n")


if __name__ == "__main__":
    main(Path(sys.argv[1]))
