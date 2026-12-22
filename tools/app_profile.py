"""Decode the K0P1 phase record from standalone USB status on stdin."""
import json
import re
import sys

MAGIC = int.from_bytes(b"K0P1", "big")
PHASES = ("display", "setup", "partition", "plan_file", "plan_check", "manifest_file",
          "manifest_check", "reserve", "components", "verify", "tree", "close")
MODES = ("unknown", "legacy", "hs-sdr", "ddr52", "hs200")
FIELDS = ("mode", "lanes", "hz", "sessions", "rejections", "tuning",
          "cmd17", "cmd18", "multi_sectors", "batch8", "batch32", "batch128",
          "other_batches", "command_us", "cmd23_us", "wait_us", "fifo_us", "finish_us",
          "sctlr", "stack_bytes")
WORDS = 40


def decode(raw):
    words = raw.split()
    if len(words) != WORDS or any(not re.fullmatch(r"[a-fA-F0-9]{8}", w) for w in words):
        raise ValueError("Expected 40 hexadecimal profile words")
    magic, total, *values = (int(w, 16) for w in words)
    if magic != MAGIC:
        raise ValueError("Not a K0P1 record")
    phases = dict(zip(PHASES, values[:len(PHASES)], strict=True))
    stats = dict(zip(FIELDS, values[len(PHASES):len(PHASES)+len(FIELDS)], strict=True))
    if sum(phases.values()) != total or any(values[len(PHASES)+len(FIELDS):]):
        raise ValueError("Invalid phase sum or reserved field")
    if stats["mode"] >= len(MODES) or stats["lanes"] not in (0, 1, 4, 8):
        raise ValueError("Invalid bus setting")
    if stats["cmd18"] != sum(stats[k] for k in ("batch8", "batch32", "batch128", "other_batches")):
        raise ValueError("Inconsistent CMD18 count")
    stats["mode"] = MODES[stats["mode"]]
    stats["sectors"] = stats["cmd17"] + stats["multi_sectors"]
    for bit, name in ((0, "mmu"), (2, "dcache"), (12, "icache")):
        stats[name] = bool(stats["sctlr"] & (1 << bit))
    return dict(total_us=total, phases_us=phases, **stats)


if __name__ == "__main__":
    lines = [line.partition("k0.trace=")[2] for line in sys.stdin if "k0.trace=" in line]
    if len(lines) != 1:
        sys.exit("Expected one k0.trace line in the USB status")
    try:
        print(json.dumps(decode(lines[0]), indent=2))
    except ValueError as error:
        sys.exit(str(error))
