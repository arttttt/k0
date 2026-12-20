"""Check UTC release numbering, explicit versions and development identifiers."""

from datetime import date
import os
from pathlib import Path
import subprocess
import sys
from unittest.mock import patch


ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools"))

from version import build_version, next_release


def check():
    day = date(2026, 1, 9)
    base = "2026.01.09"
    tags = ["v" + base, "0.1.0", "2026.01.08.8", base + "-dev.cafebabe"]
    assert next_release(day, tags) == base
    tags.append(base)
    assert next_release(day, tags) == base + ".1"
    tags.extend([base + ".10", base + ".2"])
    assert next_release(day, reversed(tags)) == base + ".11"
    with patch.dict(os.environ, {"SOURCE_DATE_EPOCH": "0"}, clear=True):
        assert build_version() == "1970.01.01"
        tool = [sys.executable, "-B", ROOT / "tools/version.py", "--next"]
        assert subprocess.check_output(tool, input=b"1970.01.01\n") == b"1970.01.01.1\n"
        os.environ["K0_VERSION"] = base + ".2"
        assert build_version() == base + ".2"
        os.environ["K0_DEV_REVISION"] = "0123456789" * 4
        assert build_version() == base + ".2-dev.01234567"
        for value in ("2026.02.29", "2026.2.9", "2026.01.09.0", "v2026.01.09"):
            os.environ["K0_VERSION"] = value
            try:
                build_version()
            except ValueError:
                continue
            raise AssertionError(value)


if __name__ == "__main__":
    check()
    print("CalVer checks passed")
