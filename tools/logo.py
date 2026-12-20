"""Convert a trusted local SVG or PNG to the fixed RGBA8 boot logo."""

import argparse
from itertools import groupby
import re
import struct
from pathlib import Path
import subprocess
import xml.etree.ElementTree as ET


WIDTH, HEIGHT = 512, 256
SIZE = f"{WIDTH}x{HEIGHT}"
FOOTER_HEIGHT = 64
BOTTOM_MARGIN = 64
ROOT = Path(__file__).resolve().parents[1]


def version_text(version, revision):
    if version is None:
        import tomllib
        version = tomllib.loads((ROOT / "Cargo.toml").read_text())["package"]["version"]
    if revision is None:
        revision = ""
        if (ROOT / ".git").exists():
            revision = subprocess.check_output(
                ["git", "-C", ROOT, "rev-parse", "--verify", "HEAD"], text=True).strip()
    if not re.fullmatch(r"[0-9A-Za-z.+-]+", version):
        raise ValueError("Invalid package version")
    if revision and not re.fullmatch(r"[0-9a-f]{40}|[0-9a-f]{64}", revision):
        raise ValueError("Invalid revision")
    suffix = f"  /  {revision[:8]}" if revision else ""
    return f"k0 v{version}{suffix}"


def footer(text):
    # Rasterize once on the build host. No font or text engine in the loader.
    pixels = subprocess.check_output([
        "magick", "-background", "black", "-fill", "#b8c5c6",
        "-font", "DejaVu-Sans-Mono", "-pointsize", "30", f"label:{text}",
        "-trim", "+repage", "-resize", "464x40>", "-gravity", "center",
        "-extent", f"{WIDTH}x{FOOTER_HEIGHT}", "-alpha", "opaque",
        "-depth", "8", "rgba:-",
    ])
    if len(pixels) != WIDTH * FOOTER_HEIGHT * 4 or max(pixels[1::4]) == 0:
        raise ValueError("Missing version label")
    return pixels


def compose(logo, label, height):
    top = (height - HEIGHT) // 2
    bottom = height - FOOTER_HEIGHT - BOTTOM_MARGIN
    if bottom < top + HEIGHT or height > 65535:
        raise ValueError("Invalid screen height")
    black = b"\x00\x00\x00\xff" * WIDTH
    return (black * top + logo + black * (bottom - top - HEIGHT)
            + label + black * BOTTOM_MARGIN)


def render(path: Path) -> bytes:
    if not path.is_file():
        raise ValueError("Expected a local logo file")
    data = path.read_bytes()
    suffix = path.suffix.lower()
    if suffix == ".svg" and ET.fromstring(data).tag in ("svg", "{http://www.w3.org/2000/svg}svg"):
        source = ["-density", "384", "svg:-"]
    elif suffix == ".png" and data.startswith(b"\x89PNG\r\n\x1a\n"):
        source = ["png:-"]
    else:
        raise ValueError("Expected an SVG or PNG with its matching extension")

    # Pass bytes on stdin so ImageMagick never interprets the filename.
    # Composite first to keep hidden RGB values out of the resized edges.
    pixels = subprocess.check_output([
        "magick", "-background", "none", *source, "-colorspace", "sRGB",
        "-background", "black", "-alpha", "remove", "-resize", SIZE,
        "-gravity", "center", "-extent", SIZE, "-alpha", "opaque",
        "-depth", "8", "rgba:-",
    ], input=data)
    if len(pixels) != WIDTH * HEIGHT * 4 or pixels[3::4] != b"\xff" * (WIDTH * HEIGHT):
        raise ValueError("Expected a single opaque RGBA8 image")
    return pixels


def encode(pixels):
    # One little-endian count and one RGBA pixel per run.
    output = bytearray()
    for color, group in groupby(struct.iter_unpack("<I", pixels), key=lambda word: word[0]):
        count = sum(1 for _ in group)
        while count:
            length = min(count, 65535)
            output.extend(struct.pack("<HI", length, color))
            count -= length
    return output


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("input", type=Path, metavar="INPUT")
    parser.add_argument("output", type=Path, metavar="OUTPUT")
    parser.add_argument("--rle", action="store_true", help="encode runs for the embedded logo")
    parser.add_argument("--preview", type=Path, metavar="FILE.png",
                        help="also save the converted pixels as PNG")
    parser.add_argument("--footer-out", type=Path, help="write the separate RLE version label")
    parser.add_argument("--screen-height", type=int, help="compose the expected scanout window")
    parser.add_argument("--package-version")
    parser.add_argument("--revision", help="full git commit or empty for a source archive")
    args = parser.parse_args()
    paths = [args.input, args.output]
    if args.footer_out:
        paths.append(args.footer_out)
    if args.preview:
        if args.preview.suffix.lower() != ".png":
            parser.error("Expected a .png preview path")
        paths.append(args.preview)
    if len({path.resolve() for path in paths}) != len(paths):
        parser.error("Use separate paths for input, output and preview")
    try:
        pixels = render(args.input)
        height = HEIGHT
        if args.footer_out or args.screen_height is not None:
            caption = version_text(args.package_version, args.revision)
            label = footer(caption)
            if args.screen_height is not None:
                height = args.screen_height
                pixels = compose(pixels, label, height)
            if args.footer_out:
                args.footer_out.write_bytes(encode(label))
        if args.preview:
            preview = subprocess.check_output(
                ["magick", "-size", f"{WIDTH}x{height}", "-depth", "8", "rgba:-", "png32:-"], input=pixels)
            args.preview.write_bytes(preview)
        args.output.write_bytes(encode(pixels) if args.rle else pixels)
    except (OSError, ValueError, ET.ParseError, subprocess.CalledProcessError) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
