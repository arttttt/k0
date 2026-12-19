"""Check the real packaging CLI against cached and fresh Cargo builds."""

from pathlib import Path
import subprocess
import sys
import tempfile


ROOT = Path(__file__).resolve().parents[2]


def check(directory, source, error=None):
    cmd = [sys.executable, "-B", ROOT / "tools/mocha/probe.py", *INPUTS, *source]
    before = set((directory / "out/probe").glob("*"))
    result = subprocess.run(cmd, cwd=directory, capture_output=True, text=True)
    if error:
        assert before == set((directory / "out/probe").glob("*"))
        assert result.returncode == 2 and error in result.stderr, result.stderr
    else:
        assert result.returncode == 0, result.stderr
        assert "control=0-" in result.stdout and "k0=1-" in result.stdout


def main(zimage):
    plain = ["--boot-source", "APP", "/boot.img"]
    archive = ["--boot-source", "APP", "/kernel.zip", "boot.img"]
    stage = ["--stage", *archive]
    verify = ["--verify", "/latest.json", *archive]
    direct = ["--handoff", *verify]
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)
        output = work / "out/mocha"
        output.mkdir(parents=True)
        check(work, [], "Rebuild k0")
        for modules, request, missing in [
            ("", plain, "ext4"), ("ext4", archive, "zip"),
            ("ext4 zip android", stage, "stage"), ("stage", verify, "verify"),
            ("verify", direct, "handoff"), ("handoff", None, None),
            ("verify", direct, "handoff"),
        ]:
            subprocess.run(["make", "-s", f"MODULES={modules}", f"ZIMAGE={zimage}"], check=True)
            for name in ("k0.bin", "k0.json"):
                (output / name).write_bytes((ROOT / "out/mocha" / name).read_bytes())
            if missing:
                check(work, request, "missing features: " + missing)
            else:
                for args in (plain, archive, stage, verify, direct):
                    check(work, args)
            with (output / "k0.bin").open("ab") as image:
                image.write(b"x")
            check(work, [], "SHA-256 mismatch")
            print(modules or "RAM only", "preflight passed")


if __name__ == "__main__":
    INPUTS = [Path(arg).resolve() for arg in sys.argv[1:]]
    main(INPUTS[0] / "zImage")
