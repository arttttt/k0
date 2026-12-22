"""Emit one real RAM probe property, without a kernel build or dtc."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools/mocha"))
import probe


if __name__ == "__main__":
    key, *options = sys.argv[1:]
    _, args, pin, kit_pin = probe.parse_args(["unused", "unused", *options])
    sys.stdout.buffer.write(probe.properties(args, pin, kit_pin)[key])
