"""Decode the K0P1 phase record from standalone USB status on stdin."""
import json
import re
import sys

MAGIC = int.from_bytes(b"K0P1", "big")
PHASES = ("display", "setup", "partition", "plan_file", "plan_check", "manifest_file",
          "manifest_check", "reserve", "components", "verify", "tree", "close")
MODES = ("unknown", "legacy", "hs-sdr", "ddr52", "hs200")
REASONS = (None, "card", "host", "wiring", "clock", "calibration", "power",
           "transition", "tuning", "verify", "read")
FIELDS = ("setting", "failure", "hz", "sessions", "failed_hz", "tuning",
          "cmd17", "cmd18", "multi_sectors", "batch8", "batch32", "batch128",
          "cmd13_us", "command_us", "cmd23_us", "wait_us", "fifo_us", "finish_us",
          "sctlr", "stack_bytes")
RAM = ("bytes", "fill_us", "copy_us", "zero_us", "timer_1000_us", "checks")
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
    sample = dict(zip(RAM, values[len(PHASES)+len(FIELDS):], strict=True))
    if sample["bytes"]:
        if sample["checks"] != 7:
            raise ValueError("RAM benchmark failed validation")
        stats["ram_bench"] = sample
    elif any(sample.values()):
        raise ValueError("Unexpected RAM fields")
    if sum(phases.values()) != total:
        raise ValueError("Invalid phase sum")
    mode, lanes, rejected, reason = stats.pop("setting").to_bytes(4, "big")
    failed, cause, reserved, errors = stats.pop("failure").to_bytes(4, "big")
    if (max(mode, rejected, failed) >= len(MODES) or lanes not in (0, 1, 4, 8)
            or max(reason, cause) >= len(REASONS) or reserved or not stats["sessions"]):
        raise ValueError("Invalid bus setting")
    stats.update(mode=MODES[mode], lanes=lanes, failed_commands=errors,
                 rejected_mode=MODES[rejected] if rejected else None,
                 rejection=REASONS[reason], failed_mode=MODES[failed] if failed else None,
                 failure_reason=REASONS[cause])
    stats["valid_for_speed"] = bool(stats["sessions"] == 1 and mode and lanes and stats["hz"]
                                    and not (failed or errors or rejected or sample["bytes"]))
    other = stats["cmd18"] - sum(stats[k] for k in ("batch8", "batch32", "batch128"))
    remaining = stats["multi_sectors"] - sum(n * stats[f"batch{n}"] for n in (8, 32, 128))
    if other < 0 or not 2 * other <= remaining <= 128 * other:
        raise ValueError("Inconsistent CMD18 count")
    stats["other_batches"] = other
    stats["requested_sectors"] = stats["cmd17"] + stats["multi_sectors"]
    nested = {k.removesuffix("_us"): stats.pop(k) for k in FIELDS if k.endswith("_us")}
    residual = total - sum(nested.values())
    if residual < 0:
        raise ValueError("Overlapping PIO intervals")
    stats.update(nested_pio_us=nested, outside_pio_us=residual)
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
