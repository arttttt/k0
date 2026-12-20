"""Combine the packaged k0 template with a standalone ARM Linux zImage."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import struct
import sys
import tempfile
import zipfile


ZIMAGE_HEADER = struct.Struct("<III")  # Magic, start, end.
ZIMAGE_MAGIC = 0x016F2818
HEADER_OFFSET = 36


def attach(template, info, source):
    if len(template) != info["size"] or hashlib.sha256(template).hexdigest() != info["sha256"]:
        raise ValueError("k0 template does not match the build record")
    word = info["size_word"]
    if (word < 0 or word % 4 or word + 4 > len(template)
            or struct.unpack_from("<I", template, word)[0] != len(template)):
        raise ValueError("invalid k0 image size field")
    limit = info["max_payload"] - len(template)
    if not 0 < limit <= 0xFFFFFFFF - len(template):
        raise ValueError("invalid payload window")
    with source.open("rb") as stream:
        kernel = stream.read(limit + 1)
    if len(kernel) > limit:
        raise ValueError(f"zImage exceeds the {limit}-byte limit for {info['board']}")
    if len(kernel) < HEADER_OFFSET + ZIMAGE_HEADER.size:
        raise ValueError("truncated ARM zImage header")
    magic, start, end = ZIMAGE_HEADER.unpack_from(kernel, HEADER_OFFSET)
    if magic != ZIMAGE_MAGIC or end - start != len(kernel):
        raise ValueError("expected a standalone ARM zImage of the declared length")
    size = len(template) + len(kernel)
    # Keep the linked kernel offset and the private stack intact.
    return template[:word] + struct.pack("<I", size) + template[word + 4:] + kernel


def save(output, data):
    # Publish only a complete file. link() fails if another writer won the race.
    with tempfile.TemporaryDirectory(dir=output.parent) as directory:
        staged = Path(directory) / "payload"
        staged.write_bytes(data)
        os.link(staged, output)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("zimage", type=Path)
    parser.add_argument("output", type=Path, help="new raw payload for the firmware image builder")
    args = parser.parse_args()
    try:
        with zipfile.ZipFile(sys.argv[0]) as package:
            info = json.loads(package.read("k0.json"))
            payload = attach(package.read("k0.template"), info, args.zimage)
        save(args.output, payload)
    except FileExistsError:
        parser.error(f"output already exists: {args.output}")
    except (OSError, KeyError, TypeError, ValueError, zipfile.BadZipFile) as error:
        parser.error(str(error))
    print(hashlib.sha256(payload).hexdigest(), args.output)


if __name__ == "__main__":
    main()
