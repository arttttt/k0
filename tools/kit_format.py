"""Host-side file names and bounds shared by the plan signer and RAM probe."""
import re

MAX_LABEL = 36
MAX_PATH = 255
MAX_DEPTH = 8
MAX_MEMBER = 64
MAX_PAYLOAD = 20 * 1024 * 1024
MAX_EDITED_TREE = 2 * 1024 * 1024
TREE_EDIT_BYTES = 16 * 1024
MAX_INPUT_TREE = MAX_EDITED_TREE - TREE_EDIT_BYTES
KERNEL = "zImage"
RAMDISK = "initramfs.cpio.gz"
TREE = "board.dtb"
MANIFEST = "kernel-manifest.bin"
LEGACY_MANIFEST = "kit.bin"


def valid_label(label):
    return len(label) <= MAX_LABEL and bool(re.fullmatch(r"[a-zA-Z0-9._-]+", label))


def component(name):
    return name not in (".", "..") and bool(re.fullmatch(r"[a-zA-Z0-9._-]+", name))


def valid_member(name):
    return len(name) <= MAX_MEMBER and component(name)


def valid_path(path):
    parts = path.split("/")
    return (len(path) <= MAX_PATH and 1 <= len(parts) - 1 <= MAX_DEPTH and not parts[0]
            and all(component(part) for part in parts[1:]))
