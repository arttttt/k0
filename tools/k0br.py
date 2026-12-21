#!/usr/bin/env python3
"""Explain a binary k0 boot report without accessing the boot storage."""
import argparse
from pathlib import Path
import re
import struct
import sys
from typing import NamedTuple


PROPERTY = Path("/sys/firmware/devicetree/base/chosen/k0,boot-result")
# Header, generation, actual and plan hashes, trial fields, requested hash, reserved.
V1 = struct.Struct(">4s4BQ32s32s4BI32s8s")
LOCATION = struct.Struct(">BB36s10s")
V2_SIZE = V1.size + LOCATION.size
DISK, EMBEDDED_IMAGE = 1, 2
MEDIA = {1: "eMMC", 2: "SD"}
EMBEDDED, WORKING, TRIAL = range(3)
ROLES = ("embedded", "working", "trial")
PROFILES = ("public", "dev")
REASONS = {
    0: "Selected the requested kit.",
    1: "Local override selected working.",
    2: "Plan unavailable or invalid, or firmware input or filesystem rejected.",
    3: "Storage or controller session failed or has insufficient time.",
    4: "Trial kit missing, corrupt, incompatible or over budget.",
    5: "Working kit missing, corrupt or incompatible.",
    6: "Automatic trial accounting unavailable, invalid or over budget.",
    7: "Attempt spent without confirmation. Reset cause unknown.",
    8: "Watchdog unavailable or failed to start.",
    9: "Trial state commit or readback failed.",
    10: "Plan filesystem needs journal recovery.",
}


class Report(NamedTuple):
    source: int
    role: int
    reason: int
    generation: int
    actual_hash: bytes
    plan_hash: bytes
    attempt: int
    limit: int
    profile: int
    requested: int
    watchdog_ms: int
    requested_hash: bytes
    version: int
    medium: str
    partition: str


def decode(data):
    if len(data) not in (V1.size, V2_SIZE):
        raise ValueError(f"expected {V1.size} or {V2_SIZE} bytes")
    if not any(data):
        raise ValueError("no report (empty k0,boot-result)")
    magic, version, *fields, reserved = V1.unpack_from(data)
    if magic != b"K0BR":
        raise ValueError("invalid K0BR magic")
    if version == 1 and len(data) == V1.size:
        medium, partition = "eMMC", "APP"
    elif version == 2 and len(data) == V2_SIZE:
        device, length, label, padding = LOCATION.unpack_from(data, V1.size)
        if (device not in MEDIA or not 1 <= length <= len(label)
                or any(label[length:] + padding)
                or not re.fullmatch(rb"[A-Za-z0-9._-]+", label[:length])):
            raise ValueError("invalid requested medium or partition")
        medium, partition = MEDIA[device], label[:length].decode("ascii")
    else:
        raise ValueError(f"unsupported K0BR version {version} or length")
    if any(reserved):
        raise ValueError("nonzero reserved bytes")
    r = Report(*fields, version, medium, partition)
    if r.source not in (DISK, EMBEDDED_IMAGE) or r.role >= len(ROLES) or r.requested >= len(ROLES):
        raise ValueError("unknown source or role")
    if r.profile >= len(PROFILES) or r.reason not in REASONS:
        raise ValueError("unknown profile or reason")
    if (r.source == EMBEDDED_IMAGE) != (r.role == EMBEDDED):
        raise ValueError("source and role disagree")
    if r.reason == 10 and r.version != 2:
        raise ValueError("journal recovery reason requires K0BR v2")
    if (r.reason in (2, 10) and r.requested) or (r.reason == 5 and not r.requested):
        raise ValueError("reason disagrees with plan availability")
    if r.reason in (6, 7, 8, 9) and not r.limit:
        raise ValueError("automatic trial reason without a limit")
    if r.limit and r.requested != TRIAL:
        raise ValueError("attempt limit without a requested trial")
    # A transport failure ends the session. A state commit failure can
    # select either working or embedded, depending on media availability.
    if r.reason in (1, 4, 6, 7, 8, 9):
        allowed_roles = (WORKING, EMBEDDED) if r.reason == 9 else (WORKING,)
        if r.requested != TRIAL or r.role not in allowed_roles:
            raise ValueError("inconsistent trial fallback")
    elif r.reason and r.role != EMBEDDED:
        raise ValueError("failure requires embedded Linux")
    if r.requested == 0:
        if r.source != EMBEDDED_IMAGE or r.generation or r.limit or any(r.plan_hash + r.requested_hash):
            raise ValueError("inconsistent empty plan")
    elif not r.generation or not any(r.plan_hash) or not any(r.requested_hash):
        raise ValueError("missing plan generation or requested kit identity")
    if r.reason == 0 and (r.source != DISK or r.role != r.requested or r.actual_hash != r.requested_hash):
        raise ValueError("selected kit does not match the request")
    if r.role == WORKING and r.requested == TRIAL and r.actual_hash == r.requested_hash:
        raise ValueError("working and trial identities must differ")
    if r.attempt:
        if r.reason or r.role != TRIAL or r.attempt > r.limit or not r.watchdog_ms:
            raise ValueError("inconsistent pending trial")
    elif r.watchdog_ms:
        raise ValueError("watchdog period without a pending attempt")
    return r


def explain(r):
    if r.version == 1:
        source = "APP" if r.source == DISK else "LNX"
    else:
        source = f"{r.medium} {r.partition}" if r.source == DISK else "RAM"
    requested = ROLES[r.requested] if r.requested else "unknown"
    lines = [
        f"K0BR v{r.version}    Handoff to {source} / {ROLES[r.role]}",
        f"Reason [{r.reason}]  {REASONS[r.reason]}",
        f"Requested   {requested}",
        f"Profile     {PROFILES[r.profile]}",
    ]
    if r.version == 2:
        lines.append(f"Plan source {r.medium} {r.partition}")
    if r.generation:
        lines.append(f"Generation  {r.generation}")
    if r.attempt:
        lines.append(f"Attempt     {r.attempt}/{r.limit} (confirmation pending at handoff)")
        lines.append(f"Watchdog    {r.watchdog_ms} ms")
    else:
        if r.limit:
            lines.append(f"Trial limit {r.limit}")
        lines.append("No pending ticket or watchdog at handoff.")
    actual = "zImage" if r.source == EMBEDDED_IMAGE else "Kernel manifest"
    lines.extend(["", "SHA-256", f"  {actual:<18} {r.actual_hash.hex()}"])
    if r.generation:
        lines.append(f"  Boot plan          {r.plan_hash.hex()}")
        if r.source == EMBEDDED_IMAGE or r.actual_hash != r.requested_hash:
            lines.append(f"  Requested manifest {r.requested_hash.hex()}")
    return "\n".join(lines)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("report", nargs="?", default=str(PROPERTY),
                        help=f"binary file, or - for stdin (default: {PROPERTY})")
    args = parser.parse_args()
    try:
        # Read one extra byte to catch oversized inputs without loading a whole image.
        if args.report == "-":
            data = sys.stdin.buffer.read(V2_SIZE + 1)
        else:
            with Path(args.report).open("rb") as stream:
                data = stream.read(V2_SIZE + 1)
        print(explain(decode(data)))
    except (OSError, ValueError) as error:
        parser.exit(1, f"k0br: {error}\n")


if __name__ == "__main__":
    main()
