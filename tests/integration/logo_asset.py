"""Check the host logo converter with ImageMagick 7 and temporary files."""

import os
from pathlib import Path
import subprocess
import sys
import tempfile


ROOT = Path(__file__).resolve().parents[2]
TOOL = [sys.executable, "-B", ROOT / "tools/logo.py"]
BLACK = b"\x00\x00\x00\xff"


def pixel(data, x, y):
    offset = 4 * (y * 512 + x)
    return data[offset:offset + 4]


def convert(source, work):
    raw, preview = work / "logo.rgba", work / "preview.png"
    subprocess.run([*TOOL, source, raw, "--preview", preview], check=True)
    data = raw.read_bytes()
    assert len(data) == 524288 and data[3::4] == b"\xff" * (512 * 256)
    assert subprocess.check_output(
        ["magick", "identify", "-format", "%wx%h", preview]) == b"512x256"
    assert subprocess.check_output(["magick", preview, "-depth", "8", "rgba:-"]) == data
    return data


def check_logo(work):
    data = convert(ROOT / "assets/k0.svg", work)
    # Sample the stem and both arms of the k, then the split zero.
    white = b"\xff" * 4
    mint = b"\x74\xf4\xd4\xff"
    for point in [(115, 100), (219, 84), (218, 205)]:
        assert pixel(data, *point) == white, point
    for point in [(337, 45), (278, 150), (396, 106)]:
        assert pixel(data, *point) == mint, point
    diagonal_gaps = [(278, 185), (396, 71)]
    for point in [(0, 0), (511, 255), (337, 128), *diagonal_gaps]:
        assert pixel(data, *point) == BLACK, point
    # Ignore faint antialiasing when measuring the visible bounds.
    visible = [i for i, green in enumerate(data[1::4]) if green > 127]
    left = min(i % 512 for i in visible)
    right = max(i % 512 for i in visible)
    top, bottom = visible[0] // 512, visible[-1] // 512
    # The artwork spans 310 × 190 pixels on the 512 × 256 canvas.
    assert abs(right - left + 1 - 310) <= 2 and abs(bottom - top + 1 - 190) <= 2
    assert abs(left + right - 511) <= 2 and abs(top + bottom - 255) <= 2


def check_png(work):
    source = work / "custom logo.png"

    def png(size, pixels):
        source.write_bytes(subprocess.check_output(
            ["magick", "-size", size, "-depth", "8", "rgba:-", "png32:-"], input=pixels))
        return convert(source, work)

    red = b"\xff\x00\x00\xff"
    # A 4:1 source must fill the width with equal black bands above and below.
    data = png("64x16", red * (64 * 16))
    assert data == BLACK * (64 * 512) + red * (128 * 512) + BLACK * (64 * 512)

    # A square leaves 128 pixels on either side. Discard transparent red
    # and blend half-opaque blue over black before making the canvas opaque.
    row = b"\xff\x00\x00\x00" * 16 + b"\x00\x00\xff\x80" * 16
    data = png("32x32", row * 32)
    for x in (0, 127, 180, 384, 511):
        assert pixel(data, x, 128) == BLACK
    for y in (0, 128, 255):
        assert pixel(data, 350, y) == b"\x00\x00\x80\xff"


def check_version(work):
    source = ROOT / "assets/k0.svg"
    logo = convert(source, work)
    output = work / "boot.rgba"
    common = [*TOOL, source, output, "--screen-height", "2048"]

    def screen(version, commit=None):
        env = os.environ.copy()
        env.pop("K0_DEV_REVISION", None)
        if commit is not None:
            env["K0_DEV_REVISION"] = commit
        env["K0_VERSION"] = version
        subprocess.run(common, check=True, env=env)
        return output.read_bytes()

    base = screen("2026.01.09")
    row = 512 * 4
    assert len(base) == 2048 * row
    assert base[:896*row] == BLACK * (896 * 512)
    assert base[896*row:1152*row] == logo
    assert base[1152*row:1920*row] == BLACK * (768 * 512)
    assert base[1984*row:] == BLACK * (64 * 512)
    visible = [i for i, green in enumerate(base[1920*row+1:1984*row:4]) if green > 80]
    xs = [i % 512 for i in visible]
    assert 205 < max(xs) - min(xs) < 245 and abs(min(xs) + max(xs) - 511) <= 4
    assert 12 <= min(visible) // 512 < max(visible) // 512 < 52
    dev = screen("2026.01.09", "a" * 40)
    for other in (screen("2026.01.09.1"), dev):
        assert other != base and other[:1920*row] == base[:1920*row]
    assert screen("2026.01.09", "") == base
    assert screen("2026.01.09", "b" * 40) != dev
    assert screen("2026.01.09", "a" * 8 + "b" * 32) == dev
    assert screen("2026.01.09.1", "c" * 64) != dev


def check_rejections(work):
    target = work / "rejected.rgba"
    for name, payload in [
        ("bad.png", b"\x89PNG\r\n\x1a\ntruncated"),
        ("bad.svg", b"<svg>"),
        ("other.svg", b"<html/>"),
        ("wrong.png", b"<svg/>"),
        ("image.gif", b"GIF89a"),
    ]:
        source = work / name
        source.write_bytes(payload)
        result = subprocess.run([*TOOL, source, target], capture_output=True)
        assert result.returncode != 0 and not target.exists(), name


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)
        check_logo(work)
        check_png(work)
        check_version(work)
        check_rejections(work)
    print("Boot logo bounds, colors, RGBA preview, PNG scaling and invalid inputs verified")
