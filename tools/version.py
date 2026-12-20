"""CalVer for k0 firmware, independent of Cargo's private package ID."""

import argparse
from datetime import date, datetime, timezone
import os
import re
import sys


def build_day():
    epoch = os.environ.get("SOURCE_DATE_EPOCH")
    if epoch is None:
        return datetime.now(timezone.utc).date()
    return datetime.fromtimestamp(int(epoch), timezone.utc).date()


def next_release(day, tags):
    base = day.strftime("%Y.%m.%d")
    taken = re.compile(re.escape(base) + r"(?:\.([1-9][0-9]*))?")
    numbers = (int(match[1] or 0) for tag in tags if (match := taken.fullmatch(tag.strip())))
    highest = max(numbers, default=-1)
    return base if highest < 0 else f"{base}.{highest + 1}"


def build_version():
    version = os.environ.get("K0_VERSION")
    if version is None:
        version = build_day().strftime("%Y.%m.%d")
    if not re.fullmatch(r"[0-9]{4}\.[0-9]{2}\.[0-9]{2}(?:\.[1-9][0-9]*)?", version):
        raise ValueError("Expected K0_VERSION=YYYY.MM.DD or YYYY.MM.DD.N")
    date.fromisoformat(version[:10].replace(".", "-"))
    revision = os.environ.get("K0_DEV_REVISION", "")
    if not revision:
        return version
    if not re.fullmatch(r"[0-9a-f]{40}|[0-9a-f]{64}", revision):
        raise ValueError("Expected a full Git commit in K0_DEV_REVISION")
    return f"{version}-dev.{revision[:8]}"


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--next", action="store_true", help="read existing tags on stdin")
    args = parser.parse_args()
    print(next_release(build_day(), sys.stdin if args.next else ()))
