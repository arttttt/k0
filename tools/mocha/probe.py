"""Build two temporary RAM images from a trusted SmokeMainline USB test build."""

import argparse
import gzip
import hashlib
import json
from pathlib import Path
import re
import secrets
import subprocess
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import kit_format as kit
from kit_format import valid_path


def checked(data, expected):
    if hashlib.sha256(data).hexdigest() != expected:
        raise ValueError(f"SHA-256 mismatch, expected {expected}")
    return data


def run(*cmd, **kwargs):
    return subprocess.run(cmd, check=True, stdout=subprocess.PIPE, **kwargs).stdout


def ramdisk(work, obj, archive, inputs, recipe, revision, acm, entry_map, *, test_module=None):
    # Repack only the standalone init, avoiding storage and module dependencies.
    cpio = gzip.decompress(archive)
    for name in ("bin/busybox", "bin/bootloader", "bin/control", "init"):
        data = run("cpio", "-i", "--quiet", "--to-stdout", name, input=cpio)
        if not data:
            raise ValueError(f"Missing {name}")
        short = Path(name).name
        if short in ("control", "init"):
            original = run("git", "-C", recipe, "show", f"{revision}:scripts/{short}")
            if data != original:
                raise ValueError(f"Unexpected {short}")
        if short == "init" and acm:
            anchor = b"    unset args\n"
            if data.count(anchor) != 1:
                raise ValueError("Unsupported USB init")
            helpers = Path(__file__).with_name("acm.sh").read_bytes()
            data = data.replace(anchor, anchor + helpers + b"\n")
        if short == "busybox":
            checked(data, inputs["BUSYBOX"])
        if short == "control":
            anchor = b"field kernel /proc/sys/kernel/osrelease"
            if data.count(anchor) != 1:
                raise ValueError("Unsupported status command")
            if acm:
                status = Path(__file__).with_name("release-status.sh").read_bytes()
                data = data.replace(anchor, anchor + b"\n" + status)
            if entry_map:
                memory = Path(__file__).with_name("entry-map.sh").read_bytes()
                data = data.replace(anchor, anchor + b"\n" + memory)
            data = data.replace(anchor, anchor + b"""
                field boot_id /proc/sys/kernel/random/boot_id
                probe=$("$bb" cat /proc/device-tree/chosen/k0,probe 2>/dev/null)
                reply "data k0=$probe"
                chosen=/proc/device-tree/chosen
                if [ -r "$chosen/k0,verify" ]; then
                    result=$("$bb" hexdump -v -e '1/1 "%02x"' "$chosen/k0,verify")
                    reply "data k0.verify=$result"
                fi
                if [ -r "$chosen/k0,stage" ]; then
                    buf="$chosen/k0,stage"
                    ranges=$("$bb" hexdump -n 24 -v -e '1/1 "%02x"' "$buf")
                    reply "data k0.stage=$ranges"
                    offset=24
                    for part in kernel ramdisk tree; do
                        digest=$("$bb" hexdump -s "$offset" -n 32 -v -e '1/1 "%02x"' "$buf")
                        reply "data k0.$part.sha256=$digest"
                        offset=$((offset + 32))
                    done
                fi
                if [ -r "$chosen/k0,trace" ]; then
                    trace=$("$bb" cat "$chosen/k0,trace")
                    reply "data k0.trace=$trace"
                    for dev in /sys/block/mmcblk[0-9]; do
                        read -r type < "$dev/device/type" || continue
                        [ "$type" = MMC ] || continue
                        field mmc.sectors "$dev/size"
                        field mmc.csd "$dev/device/csd"
                        disk=/dev/${dev##*/}
                        ref=$("$bb" dd if="$disk" bs=512 skip=1 count=1 2>/dev/null | "$bb" sha256sum)
                        reply "data linux.lba1=${ref%% *}"
                        [ -r "$chosen/k0,app" ] || continue
                        field mmc.block_size "$dev/queue/logical_block_size"
                        label=$("$bb" cat "$chosen/k0,partition") || continue
                        reply "data linux.app.name=$label"
                        matches=0
                        for part in "$dev"/mmcblk*p*; do
                            "$bb" grep -Fqx "PARTNAME=$label" "$part/uevent" || continue
                            matches=$((matches + 1))
                            app=$part
                        done
                        reply "data linux.app.count=$matches"
                        [ "$matches" = 1 ] || continue
                        field linux.app.start "$app/start"
                        field linux.app.sectors "$app/size"
                        ref=$("$bb" timeout -t 2 "$bb" dd if="/dev/${app##*/}" bs=512 skip=2 count=1 2>/dev/null |
                            "$bb" sha256sum)
                        reply "data linux.app.block2=${ref%% *}"
                        header=$("$bb" dd if="$disk" bs=512 skip=1 count=1 2>/dev/null |
                            "$bb" timeout -t 2 "$bb" hexdump -v -n 92 -e '1/1 "%02x"')
                        case "$header" in
                            4546492050415254*) reply "data linux.gpt.1=$header" ;;
                            *) reply "data linux.gpt.1=unavailable" ;;
                        esac
                        [ -r "$chosen/k0,file" ] || continue
                        path=$("$bb" cat "$chosen/k0,file")
                        reply "data linux.file.path=$path"
                        "$bb" blockdev --setro "/dev/${app##*/}" || continue
                        [ "$("$bb" blockdev --getro "/dev/${app##*/}")" = 1 ] || continue
                        reply "data linux.file.readonly=1"
                        if "$bb" timeout -t 4 "$bb" mount -t ext4 -o ro,noload,nodev,nosuid,noexec \
                            "/dev/${app##*/}" /reference; then
                            file=/reference$path
                            if [ -f "$file" ] && [ ! -L "$file" ]; then
                                size=$("$bb" stat -c %s "$file")
                                reply "data linux.file.size=$size"
                                limit=4096
                                if [ -r "$chosen/k0,member" ] || [ -r "$chosen/k0,sections" ]; then
                                    limit=33554432
                                fi
                                if [ -r "$chosen/k0,member" ]; then
                                    member=$("$bb" cat "$chosen/k0,member")
                                    reply "data k0.member=$member"
                                fi
                                if [ "$size" -gt 0 ] && [ "$size" -le "$limit" ]; then
                                    digest=$("$bb" timeout -t 3 "$bb" sha256sum "$file")
                                    reply "data linux.file.sha256=${digest%% *}"
                                fi
                            fi
                            "$bb" umount /reference && reply "data linux.file.unmounted=1"
                        else
                            reply "data linux.file.mount=failed"
                        fi
                    done
                fi
                if [ -r "$chosen/k0,sector" ]; then
                    result=$("$bb" sha256sum "$chosen/k0,sector")
                    reply "data k0.lba1=${result%% *}"
                fi
                if [ -r "$chosen/k0,app" ]; then
                    result=$("$bb" sha256sum "$chosen/k0,app")
                    reply "data k0.app.block2=${result%% *}"
                fi
                if [ -r "$chosen/k0,file-data" ]; then
                    buf="$chosen/k0,file-data"
                    size=$("$bb" hexdump -n 4 -e '1/4 "%u"' "$buf")
                    reply "data k0.file.result=$size"
                    if [ "$size" -gt 0 ] && [ "$size" -le 4096 ]; then
                        digest=$("$bb" dd if="$buf" bs=4 skip=1 2>/dev/null |
                            "$bb" head -c "$size" | "$bb" sha256sum)
                        reply "data k0.file.sha256=${digest%% *}"
                        if [ -r "$chosen/k0,stream" ] && [ "$size" = 8 ]; then
                            bytes=$("$bb" hexdump -s 4 -n 4 -e '1/4 "%u"' "$buf")
                            crc=$("$bb" hexdump -s 8 -n 4 -e '1/4 "%08x"' "$buf")
                            reply "data k0.stream.bytes=$bytes"
                            reply "data k0.stream.crc32=$crc"
                        fi
                        if [ -r "$chosen/k0,sections" ] && [ "$size" = 216 ]; then
                            ranges=$("$bb" dd if="$buf" bs=4 skip=1 count=6 2>/dev/null |
                                "$bb" hexdump -v -e '1/1 "%02x"')
                            reply "data k0.sections=$ranges"
                            if [ -r "$chosen/k0,plan" ]; then
                                ranges=$("$bb" hexdump -v -e '1/1 "%02x"' "$chosen/k0,plan")
                                reply "data k0.plan=$ranges"
                            fi
                        fi
                    fi
                fi
                """)
        (work / short).write_bytes(data)
    manifest = b"""dir /dev 0755 0 0
nod /dev/console 0600 0 0 c 5 1
nod /dev/kmsg 0600 0 0 c 1 11
dir /reference 0755 0 0
dir /proc 0555 0 0
dir /sys 0555 0 0
dir /bin 0755 0 0
file /bin/busybox busybox 0755 0 0
file /bin/bootloader bootloader 0755 0 0
file /bin/control control 0644 0 0
file /init init 0755 0 0
"""
    if test_module is not None:
        (work / "tunnel4.ko").write_bytes(test_module)
        manifest += b"file /tunnel4.ko tunnel4.ko 0600 0 0\n"
        init = work / "init"
        anchor = b"usb_control &\n"
        if init.read_bytes().count(anchor) != 1:
            raise ValueError("Unsupported USB service entry")
        init.write_bytes(init.read_bytes().replace(
            anchor, b'/bin/busybox insmod /tunnel4.ko || report "module load failed"\n' + anchor))
    run("sh", "-n", work / "init")
    run("sh", "-n", work / "control")
    return gzip.compress(run(obj / "usr/gen_init_cpio", "-t", "0", "-",
                             cwd=work, input=manifest), mtime=0)


def load_payload(directory, args):
    # Only gate requests that the firmware would reject before marking the
    # handoff. Peripheral diagnostics can still exercise omitted modules.
    try:
        info = json.loads((directory / "k0.json").read_text())
        payload = checked((directory / "k0.bin").read_bytes(), info["sha256"])
        features = set(info["features"])
    except (OSError, KeyError, TypeError, ValueError) as error:
        raise ValueError(f"Rebuild k0 to refresh the image and build record ({error})") from error
    required = {"mocha"}
    if args.display_info or args.panel_state:
        required.add("display")
    if args.logo:
        required.add("logo")
    if args.boot_source:
        required.add("ext4")
        if len(args.boot_source) == 3:
            required.add("zip")
    for mode in ("stage", "verify", "handoff", "split"):
        if getattr(args, mode):
            required.add(mode)
    missing = required - features
    if missing:
        raise ValueError("Rebuild k0 with missing features: " + ", ".join(sorted(missing)))
    return payload


def make_tree(obj, work, output, name, base, kernel, bootimg, nonce, extra=b""):
    marker = b'k0,probe = "0-%s";' % nonce.encode() if nonce else b""
    overlay = b'''/dts-v1/; /plugin/;
    / { fragment@0 { target-path = "/chosen";
        __overlay__ { %s %s }; }; };
    ''' % (marker, extra)
    dtc = obj / "scripts/dtc"
    run(dtc / "dtc", "-I", "dts", "-O", "dtb", "-o", work / "probe.dtbo",
        "-", input=overlay)
    dtb = output / (name + ".dtb")
    run(dtc / "fdtoverlay", "-i", base, "-o", dtb, work / "probe.dtbo")
    bootimg.validate_payloads(kernel, dtb.read_bytes())
    return dtb


def pack(args, bootimg, work, output, name, program, initrd, dtb, cmdline):
    image = output / (name + ".img")
    (work / "kernel").write_bytes(program)
    run(sys.executable, args.mkbootimg, "--header_version", "0",
        "--base", "0x10000000", "--pagesize", "2048",
        "--kernel_offset", "0x8000", "--ramdisk_offset", "0x02000000",
        "--tags_offset", "0x100", "--kernel", work / "kernel",
        "--ramdisk", work / "init.gz", "--dt", dtb, "--cmdline", cmdline,
        "--output", image)
    data = image.read_bytes()
    bootimg.verify(data, program, initrd, dtb.read_bytes(), cmdline)
    print(hashlib.sha256(data).hexdigest(), image)


def select_kit(path, role, split=False, legacy=False):
    if sys.version_info < (3, 11):
        raise ValueError("--kits requires Python 3.11 or later")
    import tomllib

    with path.open("rb") as stream:
        config = tomllib.load(stream)
    roles = ("working", "trial")
    if set(config) != {"partition", *roles} or not isinstance(config["partition"], str):
        raise ValueError("expected partition and both working and trial tables")
    manifest = "/" + (kit.LEGACY_MANIFEST if legacy else kit.MANIFEST)
    longest = max(manifest, "/" + kit.RAMDISK, key=len) if split else "/latest.json"
    hashes = ("sha256", "kit_sha256") if split else ("sha256",)
    for name in roles:
        entry = config[name]
        if not isinstance(entry, dict) or set(entry) != {"directory", *hashes}:
            raise ValueError(f"{name} requires exactly directory, {', '.join(hashes)}")
        directory = entry["directory"]
        if not isinstance(directory, str) or not directory or not valid_path(directory + longest):
            raise ValueError(f"invalid {name} directory")
        for field in hashes:
            digest = entry[field]
            if not isinstance(digest, str) or not re.fullmatch("[0-9a-f]{64}", digest):
                raise ValueError(f"invalid {name} {field}")
    for field in ("directory", *hashes):
        if config["working"][field] == config["trial"][field]:
            raise ValueError(f"working and trial must differ in {field}")
    selected = config[role]
    base = selected["directory"]
    archive = bytes.fromhex(selected["sha256"])
    if split:
        source = [config["partition"], base + "/" + kit.KERNEL]
        return source, base + manifest, archive, bytes.fromhex(selected["kit_sha256"])
    source = [config["partition"], base + "/kernel.zip", "boot.img"]
    return source, base + "/latest.json", archive, None


PLAN_BYTES = 24
VERIFY_BYTES = 40
STAGE_BYTES = 120
ENTRY_MAP_BYTES = 20
SECTOR_BYTES = 512
FILE_DATA_BYTES = 4100
TRACE_SLOTS = 40
EMPTY_SLOT = b"-------- "


def properties(args, pin, kit_pin):
    """Build the exact property bytes consumed by the firmware request parser."""
    fields = {}

    def strings(*values):
        return b"".join(value.encode("ascii") + b"\0" for value in values)

    def cell(value):
        return value.to_bytes(4, "big")

    if args.entry_map:
        fields["k0,entry-map"] = bytes(ENTRY_MAP_BYTES)
    if args.boot_source:
        fields["k0,boot-source"] = strings(*args.boot_source)
    if pin is not None:
        fields["k0,archive-sha256"] = pin
    if kit_pin is not None:
        fields["k0,kit-sha256"] = kit_pin
    if args.kit_handoff is not None:
        fields["k0,handoff"] = cell(2)
        fields["k0,kernel-version"] = strings(args.kit_handoff)
    elif args.handoff:
        fields["k0,handoff"] = cell(1)
    if args.verify:
        if not args.no_probe:
            fields["k0,verify"] = bytes(VERIFY_BYTES)
        fields["k0,manifest"] = strings(args.verify)
    if args.stage:
        fields["k0,stage"] = bytes(STAGE_BYTES)
    if args.trace or args.stage or args.read_emmc or args.display or args.partition:
        fields["k0,trace"] = EMPTY_SLOT * TRACE_SLOTS + b"\0"
    if args.panel_state:
        fields["k0,display"] = cell(4)
    elif args.logo:
        fields["k0,display"] = cell(3)
    elif args.display_info:
        fields["k0,display"] = cell(2)
    elif args.display:
        fields["k0,display"] = cell(1)
    if args.read_emmc:
        fields["k0,sector"] = bytes(SECTOR_BYTES)
    if args.partition:
        fields["k0,partition"] = strings(args.partition)
        fields["k0,app"] = bytes(SECTOR_BYTES)
    if args.file:
        fields["k0,file"] = strings(args.file)
        fields["k0,file-data"] = bytes(FILE_DATA_BYTES)
    if args.stream:
        fields["k0,stream"] = cell(1)
    if args.plan:
        fields["k0,plan"] = bytes(PLAN_BYTES)
    if args.sections:
        fields["k0,sections"] = cell(1)
    if args.member:
        fields["k0,member"] = strings(args.member)
    return fields


def parse_args(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("build", type=Path, help="SmokeMainline output directory")
    parser.add_argument("mkbootimg", type=Path, help="legacy Python tool with --dt")
    parser.add_argument("--out", type=Path, default=Path("out/probe"))
    parser.add_argument("--no-probe", action="store_true",
                        help="boot without a marker, trace or diagnostic result fields")
    parser.add_argument("--entry-map", action="store_true", help="report inherited RAM ranges")
    parser.add_argument("--trace", action="store_true", help="capture firmware hardware state")
    parser.add_argument("--read-emmc", action="store_true", help="PIO read user LBA 1")
    target = parser.add_mutually_exclusive_group()
    target.add_argument("--read-app", dest="partition", action="store_const", const="APP",
                        help="shorthand for --partition APP")
    target.add_argument("--partition", metavar="NAME", help="compare GPT sector +2 with Linux")
    parser.add_argument("--file", help="compare a small file on the selected partition")
    parser.add_argument("--member", help="read the first 4096 bytes of a stored ZIP member")
    parser.add_argument("--boot-source", nargs="+", metavar="FIELD",
                        help="validate a boot source: PARTITION PATH [MEMBER]")
    parser.add_argument("--kits", type=Path, help="trusted TOML file describing a pair of signed kits")
    parser.add_argument("--select", choices=("working", "trial"), help="select one kit from --kits")
    parser.add_argument("--split", action="store_true", help="use a signed kernel-manifest.bin and three sibling files")
    parser.add_argument("--legacy-manifest", action="store_true", help="use kit.bin with --split")
    entry = parser.add_mutually_exclusive_group()
    entry.add_argument("--handoff", action="store_true", help="enter the verified kernel with the USB test initramfs")
    entry.add_argument("--kit-handoff", metavar="VERSION",
                       help="enter a pinned kit with its own initramfs and this signed kernel version")
    parser.add_argument("--release-control", type=Path, metavar="DIRECTORY",
                        help="also package the signed kernel-1 with the same temporary ACM initramfs")
    parser.add_argument("--acm", action="store_true", help="configure a temporary ACM gadget if g_serial is absent")
    parser.add_argument("--verify", metavar="MANIFEST", help="verify a signed release and prepare its DTB")
    parser.add_argument("--stage", action="store_true", help="copy the selected image to RAM without executing it")
    parser.add_argument("--stream", action="store_true", help="read and checksum a complete ZIP member")
    parser.add_argument("--plan", action="store_true", help="report proposed RAM ranges for --sections")
    parser.add_argument("--sections", action="store_true", help="inspect a legacy boot image")
    parser.add_argument("--panel-state", action="store_true", help="sample accessible DSI hosts, DC and GPIOs")
    parser.add_argument("--logo", action="store_true", help="show the compiled boot logo on active DSI")
    parser.add_argument("--display-info", action="store_true", help="inspect active window A and address translation")
    parser.add_argument("--display", action="store_true", help="show two colors on active DSI")
    args = parser.parse_args(argv)
    if args.kit_handoff is not None:
        if not args.kits or not args.select:
            parser.error("--kit-handoff requires --kits and --select")
        if not re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9._-]{0,62}", args.kit_handoff):
            parser.error("invalid kernel version for --kit-handoff")
        args.handoff = True
    combined = args.logo and args.handoff
    if args.no_probe and (args.trace or args.entry_map or args.release_control or args.read_emmc
                          or args.partition or args.stage or args.display or args.display_info
                          or args.panel_state or (args.logo and not combined)):
        parser.error("--no-probe excludes diagnostic requests")
    standalone = sum((args.display_info, args.logo, args.panel_state))
    if standalone:
        if (args.display or args.read_emmc or args.partition or standalone > 1
                or (not combined and (args.boot_source or args.kits))):
            parser.error("--panel-state, --logo and --display-info each require a standalone display probe")
        args.trace = not args.no_probe
    if args.legacy_manifest and not args.split:
        parser.error("--legacy-manifest requires --split")
    pin = kit_pin = None
    if args.kits is not None or args.select is not None or args.split:
        if not args.kits or not args.select:
            parser.error("--kits and --select must be used together")
        if args.boot_source or args.verify is not None or args.release_control:
            parser.error("--kits conflicts with --boot-source, --verify and --release-control")
        try:
            args.boot_source, args.verify, pin, kit_pin = select_kit(args.kits, args.select, args.split, args.legacy_manifest)
        except (OSError, ValueError) as error:
            parser.error(f"invalid kit configuration: {error}")
    if args.release_control:
        args.acm = True
    if args.handoff:
        if not args.verify:
            parser.error("--handoff requires --verify or --kits with --select")
        args.acm = True
    if args.verify is not None:
        if args.no_probe and not args.handoff:
            parser.error("--no-probe verification requires --handoff")
        if args.display or args.stage or not valid_path(args.verify):
            parser.error("verification needs an absolute manifest path and excludes --display and --stage")
        if not args.split and (not args.boot_source or args.boot_source[2:] != ["boot.img"]):
            parser.error("--verify needs --boot-source with boot.img")
        args.trace = not args.no_probe
    if args.stage and (not args.boot_source or args.display):
        parser.error("--stage requires --boot-source and excludes --display")
    if args.boot_source:
        if len(args.boot_source) not in (2, 3):
            parser.error("--boot-source needs PARTITION PATH [MEMBER]")
        if args.read_emmc or args.partition or args.file or args.member or args.sections:
            parser.error("--boot-source conflicts with storage probes")
        label, path, *members = args.boot_source
        member = members[0] if members else None
    else:
        label, path, member = args.partition, args.file, args.member
    if label is not None and not kit.valid_label(label):
        parser.error("invalid GPT partition name")
    if path is not None:
        if not label or not valid_path(path):
            parser.error("expected a partition and a simple absolute path")
    if args.stream and (not args.member or args.sections or args.display):
        parser.error("--stream requires --member and excludes --sections and --display")
    if args.plan and not args.sections:
        parser.error("--plan requires --sections")
    if args.sections and not args.file:
        parser.error("--sections requires --file")
    if member is not None and (not path or not kit.valid_member(member)):
        parser.error("expected a file and a flat archive name")
    return parser, args, pin, kit_pin


def main():
    parser, args, pin, kit_pin = parse_args()
    try:
        payload = load_payload(Path("out/mocha"), args)
    except ValueError as error:
        parser.error(str(error))
    build = args.build.resolve()
    recipe = build.parent.parent
    obj = recipe / ".smoke/obj"
    sys.path.insert(0, str(recipe / "scripts"))
    import bootimg

    info = json.loads((build / "build-info.json").read_text())
    if not info["usb_console"] or any(info.get(k) for k in
            ("boot_watchdog", "boot_gpu", "boot_debian", "boot_mesa", "public")):
        raise ValueError("Expected a standalone USB console build")
    inputs = info["boot_image"]["input_sha256"]
    checked(args.mkbootimg.read_bytes(), inputs["MKBOOTIMG"])

    def read(name):
        return checked((build / name).read_bytes(), info["sha256"][name])

    kernel = read("zImage")
    if len(payload) <= len(kernel) or not payload.endswith(kernel):
        raise ValueError("Rebuild k0 with the matching ZIMAGE")
    tree = "tegra124-xiaomi-mocha.dtb"
    archive = read("initramfs.cpio.gz")
    cmdline = info["boot_image"]["cmdline"]
    bootimg.validate_payloads(kernel, read(tree))
    bootimg.verify(read("boot-test.img"), kernel, archive, read(tree), cmdline)

    nonce = secrets.token_hex(4)
    output = args.out / nonce
    output.mkdir(parents=True)
    with tempfile.TemporaryDirectory(dir=output) as tmp:
        work = Path(tmp).resolve()
        initrd = ramdisk(work, obj, archive, inputs, recipe, info["patches_commit"],
                         args.acm, args.entry_map)
        (work / "init.gz").write_bytes(initrd)
        fields = properties(args, pin, kit_pin)
        extra = b"".join(f"{key} = [{value.hex(' ')}];".encode("ascii")
                         for key, value in fields.items())
        if pin is not None:
            label, path = args.boot_source[:2]
            print(f"{args.select} {label}:{path} sha256={pin.hex()}")
        if kit_pin is not None:
            print(f"kit_sha256={kit_pin.hex()}")
        dtb = build / tree
        if extra or not args.no_probe:
            dtb = make_tree(obj, work, output, "probe", dtb, kernel, bootimg,
                            None if args.no_probe else nonce, extra)
        if args.release_control:
            from release_control import read_release

            key = recipe / "rootfs/apps/mipad-manager/release.pub"
            program, base, version = read_release(args.release_control, key, work, bootimg)
            (work / "release.dtb").write_bytes(base)
            release_tree = make_tree(obj, work, output, "release-control", work / "release.dtb",
                                     program, bootimg, nonce)
            pack(args, bootimg, work, output, "release-control", program, initrd,
                 release_tree, bootimg.PUBLIC_ARGS)
            print(version, "release-control=0-" + nonce)
        for name, program in (("control", kernel), ("k0", payload)):
            pack(args, bootimg, work, output, name, program, initrd, dtb, cmdline)
    if args.no_probe:
        print(info["kernel_release"], "without diagnostics", output)
    else:
        print(info["kernel_release"], "control=0-" + nonce, "k0=1-" + nonce)


if __name__ == "__main__":
    main()
