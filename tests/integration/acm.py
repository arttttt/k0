"""Exercise the diagnostic ACM helper without a USB controller or privileges."""

import argparse
import gzip
import subprocess
import tempfile
from pathlib import Path

from probe_image import sections


HELPER = Path(__file__).resolve().parents[2] / "tools/mocha/acm.sh"
SERIAL = "Test_01-A"

# Only the shell function below can dispatch applets. configfs supplies a
# functions directory and an empty UDC attribute when a gadget is created.
MOCK = r"""
set -u
base=$PWD
bb=mock
report() { printf '%s\n' "$*"; }
mock() {
    op=$1
    shift
    echo "$op" >&2
    case "$op" in
        mount)
            [ "$*" = "-t configfs none $base/config" ] || return 1
            /bin/mkdir "$base/config/usb_gadget" ;;
        mkdir)
            /bin/mkdir "$@" || return 1
            if [ "$*" = "-p k0" ] && [ ! -e k0/UDC ]; then
                /bin/mkdir k0/functions || return 1
                # A directory reliably rejects redirection, even as root.
                if [ "$scenario" = busy ]; then /bin/mkdir k0/UDC; else : > k0/UDC; fi
            fi ;;
        ln)
            [ "$1" = -s ] && [ -d "$2" ] || return 1
            if [ "$scenario" = retry ] && [ ! -f "$base/slept" ]; then return 1; fi
            # configfs resolves the function relative to the caller's cwd.
            /bin/ln -s "$PWD/$2" "$3" ;;
        cat) [ "$scenario" = busy ] || /bin/cat "$@" ;;
        sleep) [ "$*" = 1 ] && : > "$base/slept" ;;
        *) exit 99 ;;
    esac
}
"""


def simulate(helper):
    script = helper.decode().replace("/sys/class/udc/*", '"$base"/udc/*')
    script = script.replace("/sys/kernel/config", '"$base/config"')
    script = script.replace("-c /dev/ttyGS0", '-f "$base/ttyGS0"')
    if "/sys/" in script or "/dev/" in script:
        raise ValueError("Unmocked system path in ACM helper")

    def run(root, scenario, serial=SERIAL, failed=False):
        env = {"serial": serial, "scenario": scenario, "PATH": str(root)}
        result = subprocess.run(["/bin/sh", "-c", MOCK + script], cwd=root, env=env,
                                capture_output=True, text=True, timeout=5, check=True)
        assert result.stdout == ("ACM setup failed\n" if failed else ""), result
        return result.stderr.splitlines()

    for case in ("fresh", "retry", "tty", "busy", "absent", "ambiguous", "invalid", "empty"):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "config").mkdir()
            (root / "udc").mkdir()
            if case != "absent":
                (root / "udc/controller.0").mkdir()
            if case == "ambiguous":
                (root / "udc/controller.1").mkdir()
            gadget = root / "config/usb_gadget/k0"
            if case == "tty":
                (root / "ttyGS0").touch()
                assert run(root, case) == [] and not gadget.exists()
                continue
            if case == "busy":
                calls = run(root, case, failed=True)
                assert calls.count("cat") == 10 and calls.count("sleep") == 9
                assert calls.count("mount") == calls.count("ln") == 1
                assert (gadget / "UDC").is_dir()
                continue
            if case not in ("fresh", "retry"):
                serial = {"invalid": "bad/serial", "empty": ""}.get(case, SERIAL)
                assert run(root, case, serial, failed=True) == ["sleep"] * 9, case
                assert not gadget.exists()
                continue

            retry = case == "retry"
            calls = run(root, case)
            assert calls.count("mount") == 1 and calls.count("sleep") == int(retry)
            assert calls.count("ln") == 1 + int(retry)
            for name, value in {
                "idVendor": "0x0525",
                "idProduct": "0xa4a7",
                "bDeviceClass": "0x02",
                "strings/0x409/serialnumber": SERIAL,
                "strings/0x409/manufacturer": "k0",
                "strings/0x409/product": "k0 diagnostic serial",
                "configs/c.1/strings/0x409/configuration": "CDC ACM",
                "UDC": "controller.0",
            }.items():
                assert (gadget / name).read_text() == value + "\n", (case, name)
            link = gadget / "configs/c.1/acm.usb0"
            assert link.is_symlink() and link.samefile(gadget / "functions/acm.usb0")

            # A second invocation must not rewrite a bound gadget.
            (gadget / "UDC").write_text("already-bound\n")
            assert run(root, "bound", "different") == ["mkdir", "cat"]
            assert (gadget / "UDC").read_text() == "already-bound\n"
            assert (gadget / "strings/0x409/serialnumber").read_text() == SERIAL + "\n"
    print("Mock ACM setup, retry, existing gadgets and rejected inputs verified")


def check_memory(memory):
    """Model the common Linux view without any k0 diagnostic properties."""
    with tempfile.TemporaryDirectory() as work:
        root = Path(work)
        chosen = root / "proc/device-tree/chosen"
        chosen.mkdir(parents=True)
        (chosen / "linux,initrd-start").write_bytes(bytes.fromhex("82000000"))
        (chosen / "linux,initrd-end").write_bytes(bytes.fromhex("820bb87f"))
        (root / "proc/cmdline").write_text("mem=2006M@2048M unrelated=ignored\n")
        (root / "proc/iomem").write_text("80000000-fd5fffff : System RAM\n")
        (root / "sys/firmware").mkdir(parents=True)
        (root / "sys/firmware/fdt").write_bytes(bytes.fromhex("d00dfeed00014b18"))
        script = memory.decode().replace("/proc/", "./proc/").replace("/sys/", "./sys/")
        mock = 'bb=mock\nmock() { "$@"; }\nreply() { echo "$*"; }\n'
        expected = [
            "data dt.chosen/linux,initrd-start=82000000",
            "data dt.chosen/linux,initrd-end=820bb87f",
            "data dt.header=d00dfeed00014b18",
            "data linux.mem=2006M@2048M",
            "data iomem.80000000-fd5fffff=System RAM",
        ]
        for raw in (None, b"x" * 145 + b"\0", b"y" * 943):
            extra = []
            if raw is not None:
                (chosen / "bootargs").write_bytes(raw)
                extra = [f"data dt.bootargs.bytes={len(raw)}"]
            result = subprocess.run(["sh", "-c", mock + script], cwd=root,
                                    capture_output=True, text=True, check=True)
            assert sorted(result.stdout.splitlines()) == sorted(expected + extra), result
    print("Release memory report verified without a probe map in the Linux tree")


def check_pair(directory, helper):
    _, ram, tree = sections(directory / "control.img")
    assert (ram, tree) == sections(directory / "k0.img")[1:]
    cpio = gzip.decompress(ram)
    names = subprocess.check_output(["cpio", "--quiet", "-t"], input=cpio).splitlines()
    assert sorted(names) == sorted(b"""dev dev/console dev/kmsg reference proc sys bin
        bin/busybox bin/bootloader bin/control init""".split())
    init = subprocess.check_output(["cpio", "-i", "--quiet", "--to-stdout", "init"],
                                   input=cpio)
    assert init.count(helper) == 1 and b"    unset args\n" + helper + b"\n" in init
    subprocess.run(["/bin/sh", "-n"], input=init, check=True)
    control = subprocess.check_output(["cpio", "-i", "--quiet", "--to-stdout", "bin/control"],
                                      input=cpio)
    assert control.count(HELPER.with_name("release-status.sh").read_bytes()) == 1
    memory = HELPER.with_name("entry-map.sh").read_bytes()
    enabled = b"k0,entry-map\0" in tree
    assert control.count(memory) == int(enabled)
    release = directory / "release-control.img"
    if release.exists():
        _, release_ram, release_tree = sections(release)
        assert release_ram == ram and b"k0,entry-map\0" not in release_tree
    if enabled:
        check_memory(memory)
    subprocess.run(["/bin/sh", "-n"], input=control, check=True)
    print("Identical initramfs and embedded ACM helper verified in both images")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", nargs="?", type=Path, help="optional ACM probe pair")
    args = parser.parse_args()
    helper = HELPER.read_bytes()
    simulate(helper)
    if args.directory:
        check_pair(args.directory, helper)
