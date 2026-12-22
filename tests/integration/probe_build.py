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
        if "--no-probe" in source:
            assert "without diagnostics" in result.stdout and "k0=1-" not in result.stdout
        else:
            assert "control=0-" in result.stdout and "k0=1-" in result.stdout


def check_kits(work):
    config = work / "kits.toml"
    template = f"""partition = "APP"
[working]
directory = "/stable"
sha256 = "{'aa' * 32}"
[trial]
directory = "/next"
sha256 = "{'bb' * 32}"
"""
    config.write_text(template)
    kits = ["--kits", config]
    request = [*kits, "--select", "working"]
    check(work, ["--split"], "must be used together")
    check(work, kits, "must be used together")
    check(work, ["--select", "trial"], "must be used together")
    check(work, [*kits, "--select", "latest"], "invalid choice")
    for option in (["--verify", "/other.json"], ["--boot-source", "APP", "/kernel.zip"],
                   ["--release-control", "anything"]):
        check(work, [*request, *option], "--kits conflicts")
    for old, new in (("/next", ""), ("/next", "/stable"), ("/next", "/../bad"), ("/next", "relative"),
                     ("/next", "/x/" + "y" * 241), ("bb" * 32, "aa" * 32),
                     ("bb" * 32, "B" * 64), ("bb" * 32, "b" * 63),
                     ("[trial]", "[other]"), ("[working]", "extra = 1\n[working]")):
        config.write_text(template.replace(old, new))
        check(work, request, "invalid kit configuration")
    split = [*request, "--split"]
    first = 'kit_sha256 = "' + "cc" * 32 + '"\n'
    second = 'kit_sha256 = "' + "dd" * 32 + '"\n'
    both = template.replace("[trial]", first + "[trial]") + second
    for invalid in (template, both.replace(first, ""), both.replace(second, ""),
                    both.replace(second, first), both.replace("bb" * 32, "aa" * 32),
                    both.replace("dd" * 32, "D" * 64), both.replace("cc" * 32, "c" * 63),
                    both.replace(second, "kit_sha256 = 42"), both + second,
                    both.replace("/next", "/" + "x" * 239)):
        config.write_text(invalid)
        check(work, split, "invalid kit configuration")
    config.write_text(both)
    check(work, request, "invalid kit configuration")
    check(work, split, "missing features: split")
    config.write_text(template)
    check(work, request)
    check(work, [*kits, "--select", "trial", "--handoff"])
    full = ["--kit-handoff", "7.3.9-smoke"]
    check(work, full, "requires --kits and --select")
    check(work, [*request, "--handoff", *full], "not allowed with argument")
    for bad in ("", "bad version", "a" * 64, ".1", '1";'):
        check(work, [*request, "--kit-handoff", bad], "invalid kernel version")
    check(work, [*request, *full, "--no-probe"])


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
            if not modules:
                check(work, ["--logo"], "missing features: logo")
                check(work, ["--display-info"], "missing features: display")
                check(work, ["--panel-state"], "missing features: display")
                for extra in (["--panel-state"], ["--display-info"], ["--display"], ["--read-emmc"], plain):
                    check(work, ["--logo", *extra], "standalone display probe")
            if missing:
                check(work, request, "missing features: " + missing)
            else:
                check_kits(work)
                check(work, ["--no-probe"])
                check(work, ["--no-probe", *direct])
                check(work, ["--no-probe", *verify], "requires --handoff")
                for flag in ("--trace", "--entry-map", "--stage", "--read-app", "--panel-state"):
                    check(work, ["--no-probe", flag], "excludes diagnostic requests")
                for args in (plain, archive, stage, verify, direct):
                    check(work, args)
            with (output / "k0.bin").open("ab") as image:
                image.write(b"x")
            check(work, [], "SHA-256 mismatch")
            print(modules or "RAM only", "preflight passed")


if __name__ == "__main__":
    INPUTS = [Path(arg).resolve() for arg in sys.argv[1:]]
    main(INPUTS[0] / "zImage")
