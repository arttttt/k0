"""Read the three payloads of a temporary Mocha probe image."""

import struct


def sections(path):
    """Unpadded payloads from the actual Android v0 probe pair."""
    return unpack(path.read_bytes())


def unpack(data):
    k, _, r, _, second, _, _, page, d = struct.unpack_from("<9I", data, 8)
    assert data[:8] == b"ANDROID!" and not second and page == 2048
    ram = page + k + (-k % page)
    tree = ram + r + (-r % page)
    assert k and r and d and tree + d <= len(data)
    return data[page:page + k], data[ram:ram + r], data[tree:tree + d]
