"""Decode the K0P1 or K0P2 phase record from standalone USB status on stdin."""
import json
import re
import sys

K0P1, K0P2 = (int.from_bytes(name, "big") for name in (b"K0P1", b"K0P2"))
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
# Version 2 has the state of the CPU at entry in place of the RAM sample.
PROCESSOR = ("usage", "midr", "actlr", "nsacr", "l2ctlr", "partitions")
(BUILT_ICACHE, BUILT_DCACHE, ADMITTED, USABLE, MMU_ON, DCACHE_ON,
 ICACHE_ON) = (1 << bit for bit in range(7))
# The enables that each build must show in every scope.
EXPECTED = {BUILT_ICACHE: ("icache", ICACHE_ON),
            BUILT_ICACHE | BUILT_DCACHE: ("icache+dcache", ICACHE_ON | DCACHE_ON | MMU_ON)}
WORDS = 40
FILL_OK, COPY_OK, ZERO_OK = 1, 2, 4
SCTLR_BITS = {"mmu": 0, "dcache": 2, "icache": 12}
BATCHES = (8, 32, 128)


def decode_processor(values):
    """Name what really happened, which can differ from the build."""
    state = dict(zip(PROCESSOR, values, strict=True))
    usage = state.pop("usage")
    reserved, flags, scopes = usage >> 23, usage >> 16 & 0x7f, usage & 0xffff
    built, active = flags & (BUILT_ICACHE | BUILT_DCACHE), flags & (MMU_ON | DCACHE_ON | ICACHE_ON)
    if reserved or built == BUILT_DCACHE or (not built and flags | scopes):
        raise ValueError("Invalid cache flags")
    if (not flags & ADMITTED and (flags & USABLE or scopes)) or (active and not scopes):
        raise ValueError("Cache use without admission")
    if not built:
        use = "off"
    elif not flags & ADMITTED:
        use = "refused"
    else:
        name, wanted = EXPECTED[built]
        use = name if flags & USABLE and scopes and active == wanted else "failed"
    return dict(flags=flags, scopes=scopes, use=use, **state)


def decode(raw):
    words = raw.split()
    if len(words) != WORDS or any(not re.fullmatch(r"[a-fA-F0-9]{8}", w) for w in words):
        raise ValueError("Expected 40 hexadecimal profile words")
    magic, total, *values = (int(w, 16) for w in words)
    if magic not in (K0P1, K0P2):
        raise ValueError("Not a K0P1 or K0P2 record")
    phases = dict(zip(PHASES, values[:len(PHASES)], strict=True))
    stats = dict(zip(FIELDS, values[len(PHASES):len(PHASES)+len(FIELDS)], strict=True))
    last = values[len(PHASES)+len(FIELDS):]
    if magic == K0P2:
        stats["processor"] = decode_processor(last)
        last = [0] * len(RAM)
    sample = dict(zip(RAM, last, strict=True))
    if sample["bytes"]:
        reserved, src, dst, checks = sample["checks"].to_bytes(4, "big")
        sample.update(source_offset=src, target_offset=dst, checks=checks)
        if reserved or max(src, dst) >= 64 or checks != (FILL_OK | COPY_OK | ZERO_OK):
            raise ValueError("RAM benchmark failed validation")
        stats["ram_bench"] = sample
    elif any(sample.values()):
        raise ValueError("Unexpected RAM fields")
    if sum(phases.values()) != total:
        raise ValueError("Invalid phase sum")
    mode, lanes, rejected, reason = stats.pop("setting").to_bytes(4, "big")
    failed, cause, reserved, errors = stats.pop("failure").to_bytes(4, "big")
    if (max(mode, rejected, failed) >= len(MODES) or not mode or lanes not in (1, 4, 8)
            or not stats["hz"] or bool(failed) != bool(cause) or bool(rejected) != bool(reason)
            or bool(failed) != bool(stats["failed_hz"]) or bool(failed) != (stats["sessions"] == 2)
            or (failed and cause != REASONS.index("read")) or stats["sessions"] > 2
            or max(reason, cause) >= len(REASONS) or reserved or not stats["sessions"]):
        raise ValueError("Invalid bus setting")
    stats.update(mode=MODES[mode], lanes=lanes, failed_commands=errors,
                 rejected_mode=MODES[rejected] if rejected else None,
                 rejection=REASONS[reason], failed_mode=MODES[failed] if failed else None,
                 failure_reason=REASONS[cause])
    stats["valid_for_speed"] = bool(stats["sessions"] == 1 and mode and lanes and stats["hz"]
                                    and not (failed or errors or rejected or sample["bytes"]))
    # A fallback is not a measurement of the caches, nor of the baseline.
    if stats.get("processor", {}).get("use") in ("refused", "failed"):
        stats["valid_for_speed"] = False
    other = stats["cmd18"] - sum(stats[k] for k in ("batch8", "batch32", "batch128"))
    remaining = stats["multi_sectors"] - sum(n * stats[f"batch{n}"] for n in BATCHES)
    if other < 0 or not 2 * other <= remaining <= max(BATCHES) * other:
        raise ValueError("Inconsistent CMD18 count")
    stats["other_batches"] = other
    stats["requested_sectors"] = stats["cmd17"] + stats["multi_sectors"]
    nested = {k.removesuffix("_us"): stats.pop(k) for k in FIELDS if k.endswith("_us")}
    residual = total - sum(nested.values())
    if residual < 0:
        raise ValueError("Overlapping PIO intervals")
    stats.update(nested_pio_us=nested, outside_pio_us=residual)
    for name, bit in SCTLR_BITS.items():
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
