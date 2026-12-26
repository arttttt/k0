# Temporary RAM boot on Xiaomi Mi Pad

See the [build options](../../README.md#build) and
[architecture](../../docs/architecture.md). Use the default build for basic checks.
[Logo](#boot-logo) and [file verification](#file-verification) require
additional modules. Peripheral diagnostics can request checks that a
minimal build skips. A boot source, staging, verification or direct entry
requires the corresponding modules in the binary.

Use an ARM32 Linux test build with a standalone initramfs and USB CDC ACM
control. The probe expects a trusted firmware entry in privileged ARM state
with the MMU and data cache off. The payload must be 8-byte aligned and
within the first 128 MiB of DRAM. The stack occupies 8 KiB (32 KiB with `verify`) below the
embedded kernel. k0 forwards the machine ID and DTB from r1 and r2.

## Prepare a matched pair

Run from the root of k0 on a Linux build host. The helper uses a trusted
[SmokeMainline](https://github.com/arttttt/SmokeMainline) checkout with
the matching build manifest, Git history, `scripts/bootimg.py` and kernel
host tools under `.smoke/obj` (dtc, fdtoverlay and gen_init_cpio).
It also needs Python 3, GNU cpio and the original Python mkbootimg with
legacy `--dt` support. Use a standalone USB console build without GPU,
Debian or watchdog options.

```sh
BUILD=/path/to/SmokeMainline/output/your-build
MKBOOTIMG=/path/to/mkbootimg
make host-test
make ZIMAGE="$BUILD/zImage"
python3 tools/mocha/probe.py "$BUILD" "$MKBOOTIMG"
```

The helper checks the image against `out/mocha/k0.json` before packaging.
Cargo reports the features including dependencies, so `handoff` also
allows `--verify` and `--stage`. Rebuild if the record is missing or stale.
This catches mismatched local outputs. It provides no authentication.
The helper checks the input hashes and validates the original boot image.
It adds a probe property under `/chosen` and extends the test initramfs
status reply. Both images in `out/probe/<nonce>/` share the same DTB,
initramfs, command line and kernel. Only the candidate prefixes the kernel
with k0. The script prints the expected markers and SHA-256 digests.

To check the actual ARM binary before using the device, install Unicorn
in a Python environment (tested with 2.1.4) and run the integration test.

```sh
python3 tests/integration/arm_handoff.py "out/probe/$NONCE"
```

Set `NONCE` to the generated directory name before running the test. The emulator
stops before Linux executes and checks register values, the marker and
the intact kernel at two load addresses. It also checks rejection of
incorrect markers, a missing property and a damaged kernel header.

## Boot without diagnostics

The default packaging command still builds a matched diagnostic pair.
Add `--no-probe` for a normal boot. With no source it uses the original
firmware DTB byte for byte. The USB test initramfs is still packaged.
The output directory identifies the pair, but its name is never added
to either device tree.

```sh
make MODULES= ZIMAGE="$BUILD/zImage"
python3 -B tools/mocha/probe.py "$BUILD" "$MKBOOTIMG" --no-probe
python3 -B tests/integration/arm_handoff.py "$PAIR"
```

Set `PAIR` to the output directory printed by the packaging command.
The ARM test leaves all peripherals unmapped and checks the original
tree, kernel bytes and registers at two load addresses.

For a verified kernel, supply these properties in the trusted firmware
tree. The firmware must also supply usable bootargs and initrd bounds.

```dts
chosen {
    k0,boot-source = "APP", "/kernels/kernel-1/kernel.zip", "boot.img";
    k0,manifest = "/kernels/kernel-1/latest.json";
    k0,handoff = <1>;
};
```

This example keeps the temporary USB initramfs. For an entire verified
release, use [full kit handoff](#full-kit-handoff).
A split request still requires both digest pins. The firmware input
stays unchanged on success and on fallback. Only the copied Linux tree
receives the composed bootargs and two initrd bounds. A malformed
request stops before device access. An unavailable or rejected kit
leaves the embedded kernel selected.

With the [signed fixture variables](#signed-release) set, use the same
procedure to exercise a boot from eMMC. Replace `PAIR` after packaging.

```sh
make MODULES="handoff" ZIMAGE="$BUILD/zImage"
python3 -B tools/mocha/probe.py "$BUILD" "$MKBOOTIMG" --no-probe \
    --handoff --verify /kernels/kernel-1/latest.json \
    --boot-source APP /kernels/kernel-1/kernel.zip boot.img
python3 -B tests/integration/normal_boot.py "$PAIR"
```

Here `--verify` specifies the manifest. In ordinary mode it requires
`--handoff` and emits no `k0,verify` result buffer. A marked release
still requires the marker, the 360-byte trace plus its terminator,
and a zeroed 40-byte result. Missing any of these outputs invalidates
the diagnostic request. `--no-probe` rejects diagnostic options.

## Boot source

Supply a single NUL-terminated string list in the firmware DTB. The
first two strings are the GPT name and absolute path. An optional
third string names a stored ZIP member. No filesystem field is needed.

```dts
chosen {
    k0,boot-source = "APP", "/kernels/kernel-1/kernel.zip", "boot.img";
};
```

The partition name allows 1–36 ASCII letters, digits, dots, underscores
or hyphens. Path components use the same alphabet, with up to eight
components and 255 bytes total. The member is a flat name of at most
64 bytes. Empty components, `.` and `..` are invalid in paths and
member names. The file reader must be present. The third string also
requires the ZIP reader.

Use the same binary for both examples. Replace the two shell variables
in the test command with the nonce printed by each invocation.

```sh
make MODULES="ext4 zip android display" ZIMAGE="$BUILD/zImage"
python3 tools/mocha/probe.py "$BUILD" "$MKBOOTIMG" \
    --boot-source APP /kernels/kernel-1/kernel.zip boot.img
python3 tools/mocha/probe.py "$BUILD" "$MKBOOTIMG" \
    --boot-source SYSTEM /standalone/boot.img
python3 -B tests/integration/boot_source.py "out/probe/$ARCHIVE_NONCE" \
    "out/probe/$PLAIN_NONCE"
```

The example locations need not exist for this validation test. The
model leaves all peripherals unmapped, checks that the two payloads
are identical and rejects a malformed path before any marker change.
A source cannot be combined with storage diagnostics such as
`--read-app` or `--file`. A location alone leaves the embedded kernel
selected and requires no handoff marker.

## Verify over USB

Use only temporary `fastboot boot`. Do not flash either file. Be prepared
to return the device to fastboot manually if the probe stalls. Use the
serial reported by `fastboot devices -l` and identify the new USB ACM port
after each boot. On the machine connected to the tablet, set `PAIR` to
the directory containing both verified images, `SERIAL` to the tablet
serial and `CONTROL` to SmokeMainline's `scripts/control.py`.

```sh
fastboot -s "$SERIAL" boot "$PAIR/control.img"
# Once the ACM device appears, set PORT to its device path.
python3 "$CONTROL" --port "$PORT" --serial "$SERIAL" --timeout 15 status
python3 "$CONTROL" --port "$PORT" --serial "$SERIAL" fastboot
```

Confirm the same serial in fastboot. Repeat with `k0.img` and recheck
the port. USB can enumerate before the initramfs is ready for commands.
Retry a timed-out status request after a few seconds.

A valid pair reports the same kernel release, different boot IDs and
the same eight-digit nonce. The control reports `k0=0-<nonce>`. Only k0
changes the first byte of `/chosen/k0,probe` to produce `k0=1-<nonce>`.
An acknowledgement from fastboot alone does not establish a handoff.

## Optional board checks

The same build supports these flags on `tools/mocha/probe.py`. They
reserve diagnostic fields in the test DTB. No flag is needed for the
original handoff test. The tests assume the firmware has already set up
the board. They do not initialize a powered-off panel or storage rail.

- `--trace` records the clock gates, reset state and accessible peripherals.
  k0 briefly enables the host clock if needed to inspect the display.
- `--read-emmc` adds a 512-byte buffer for user LBA 1. k0 checks for an
  idle, powered SDMMC4 with the expected clock source. It reinitializes
  the card at approximately 398 kHz in single-bit SDR, checks sector
  addressing and EXT_CSD, then reads one block using CMD17 via PIO.
  No partition switch, media write or DMA is requested. The card clock
  is stopped before handing off to Linux.
- `--display` uses the existing 1536 by 2048 continuous DSI mode.
  k0 hides the active windows, commits two background colors for about
  two seconds each and restores the previous window options and
  background. It never writes through a firmware framebuffer pointer.
- `--read-app` is shorthand for `--partition APP`. The packaging tool
  places the name in `/chosen/k0,partition`. Pass `--partition NAME` to
  check another unique GPT entry on the same eMMC. Use 1 to 36 ASCII
  letters, digits, dots, underscores or hyphens. The legacy `k0,app`
  output buffer and USB field names stay the same for every label.
  Regenerate old partition probes to supply the label.
  It reads one 512-byte sector at byte offset 1024 inside the partition.
  This includes the start of the superblock on an ext4 filesystem.
  Linux independently selects the label by PARTNAME and hashes sector 2 through
  the partition device. Neither side mounts the filesystem.

These checks imply `--trace` and can be used together. Before
booting, run the register models for the enabled checks. The eMMC model
checks the command sequence and controller cleanup on success and on a
simulated error during EXT_CSD.

```sh
python3 tools/mocha/probe.py "$BUILD" "$MKBOOTIMG" --display --read-emmc --read-app
# Set NONCE to the directory printed above.
python3 -B tests/integration/arm_handoff.py "out/probe/$NONCE"
python3 -B tests/integration/display.py "out/probe/$NONCE"
python3 -B tests/integration/emmc.py "out/probe/$NONCE"
```

Check the USB status after Linux starts. For an eMMC run, require a
successful read and a matching capacity before comparing `k0.lba1` and
`linux.lba1`. Linux hashes the buffer passed in the tree and independently
reads the sector from the eMMC block device. A hash of an empty or
untouched buffer does not demonstrate a read. This checks one sector
only. The separate APP check uses the partition table. Linux still
starts from the embedded zImage in both cases.

### Partition verification

The reader supports GPT 1.0 with 92-byte headers, 512-byte sectors and
up to 128 entries of 128 bytes each. It checks each header's CRC and
location, reciprocal pointers, disk GUID agreement, usable bounds,
array metadata, byte equality of the tables and their CRC. All occupied
ranges must fit without overlapping. If either copy is invalid or the
name is ambiguous, the probe skips the partition and continues to Linux.

Use the control and candidate with the same nonce. Check that
`linux.app.name` matches the requested label. Require exactly one
MMC device, a 512-byte block size and `linux.app.count=1`. Compare the
decimal `linux.app.start` and `linux.app.sectors` with slots 36 and 37
in hexadecimal. Require slot 35 to be 1, slot 38 to be 0 and
`k0.app.block2` to equal `linux.app.block2` from both runs. The control
buffer must still be empty. A magic value of `ef53` at offset 56 is
consistent with ext2/3/4. It does not establish filesystem integrity.
Use small partition-relative offsets with the test initramfs. Its ARM
BusyBox can truncate large byte offsets and fall back to a sequential
read of the entire disk.

### File verification

Use a trusted, clean ext4 partition and a known regular file. The
following command selects the label APP and a path for this test.
The reader is optional. Its tests and the ARM model need `mkfs.ext4`.

```sh
make MODULES="ext4 display" host-test
make MODULES="ext4 display" ZIMAGE="$BUILD/zImage"
python3 tools/mocha/probe.py "$BUILD" "$MKBOOTIMG" \
    --read-app --file /kernels/kernel-1/latest.json
# Set NONCE to the printed directory name.
python3 -B tests/integration/arm_handoff.py "out/probe/$NONCE"
python3 -B tests/integration/emmc.py "out/probe/$NONCE"
```

The model creates its own ext4 volume with the example path. It checks
the returned bytes, a missing file and cases where GPT validation
prevents the read. The image packager accepts other simple absolute
paths of up to 255 bytes and eight components.

On the tablet, verify both temporary boots as above. The initramfs
mounts the selected partition with `ro,noload,nodev,nosuid,noexec`
to skip journal replay. Require the same `linux.file.path`,
`linux.file.size` and `linux.file.sha256` in both replies and
`linux.file.unmounted=1` after each reference read.

The control has `k0.file.result=0`. The candidate must return the
reference size and a matching `k0.file.sha256`. Linux computes this
second digest over the bytes returned by k0 in the DTB. k0 writes a
little-endian length into the first four bytes of `k0,file-data`,
followed by 1–4096 bytes of data. A zero result means no completed
read. Check the transport and partition trace before interpreting it.

| Result | Meaning |
| --- | --- |
| 65537 | Partition access error |
| 65538 | Unrecognized filesystem |
| 65539 | Unsupported layout or file type |
| 65540 | Inconsistent metadata |
| 65541 | Missing path component |
| 65542 | File size, directory size or sector budget outside limits |
| 65543 | Invalid path |
| 65544 | Filesystem requires journal recovery |

The reader accepts 1, 2 and 4 KiB blocks, directories up to 16 KiB
and at most four initialized extents stored in each inode. It allows
256 sector reads per lookup. It rejects symlinks, holes and filesystems
requiring journal recovery. It does not validate ext4 checksums or
authenticate file contents. The returned bytes are diagnostic data.
Linux always starts from the embedded image.

### Archive member verification

This is a separate check from the small-file comparison. Use the same
trusted archive on the host and the tablet. For the sample below, set
`ARCHIVE` to the host copy of `kernel.zip`.

```sh
make MODULES="ext4 zip display" host-test
make MODULES="ext4 zip display" ZIMAGE="$BUILD/zImage"
python3 tools/mocha/probe.py "$BUILD" "$MKBOOTIMG" \
    --read-app --file /kernels/kernel-1/kernel.zip --member boot.img
# Set NONCE to the printed directory name.
python3 -B tests/integration/arm_handoff.py "out/probe/$NONCE"
python3 -B tests/integration/emmc.py "out/probe/$NONCE"
python3 - "$ARCHIVE" <<'PY'
import hashlib, pathlib, sys, zipfile
path = pathlib.Path(sys.argv[1])
print("archive", path.stat().st_size, hashlib.sha256(path.read_bytes()).hexdigest())
with zipfile.ZipFile(path) as archive:
    data = archive.read("boot.img")[:4096]
    print("member prefix", len(data), hashlib.sha256(data).hexdigest())
PY
```

- First verify the partition and handoff markers. Both Linux reference
  reads must match the **archive** size and digest above and report
  `linux.file.unmounted=1`. The reference hashes archives up to 32 MiB.
- Require `k0.member=boot.img` and `k0.file.result=0` on the control.
  Compare the candidate's `k0.file.result` and `k0.file.sha256` to the
  **member prefix** length and digest. Linux hashes the returned DTB
  bytes. Do not compare this digest to the archive digest.

The packager places the flat member name in `/chosen/k0,member`. The
reader supports up to 16 consecutive stored entries in directory order
with 1–64 byte ASCII names, no flags, extras or comments. It requires
matching local and central headers and exactly one requested name.
A missing ZIP module with ext4 enabled reports 65539. The same 256
sector budget covers path resolution, index lookup and data. k0 checks
neither the payload CRC nor the release signature in this diagnostic.
The test exercises the first 4096 bytes at most. It does not boot the
archive member.

### Boot image sections

Run the same paired test with `--sections` to inspect a legacy Android
boot image. With a standalone file, omit `--member` and the ZIP module.
The ARM model uses `/kernels/kernel-1/boot.img` for the standalone case.

```sh
make MODULES="ext4 zip android display" host-test
make MODULES="ext4 zip android display" ZIMAGE="$BUILD/zImage"
python3 tools/mocha/probe.py "$BUILD" "$MKBOOTIMG" \
    --read-app --file /kernels/kernel-1/kernel.zip --member boot.img --sections
# Set NONCE to the printed directory name.
python3 -B tests/integration/arm_handoff.py "out/probe/$NONCE"
python3 -B tests/integration/emmc.py "out/probe/$NONCE"
```

Require the same archive checks and empty control as above. The
candidate returns `k0.file.result=216`. The first 24 bytes encode
three little-endian pairs of image-relative offset and unpadded size.
The next 192 bytes hold 64 bytes from each section, in kernel, ramdisk
and DTB order. Compare `k0.sections` and `k0.file.sha256` to this host
reference for a release with a 2048-byte page.

```sh
python3 - "$ARCHIVE" <<'PY'
import hashlib, struct, sys, zipfile
with zipfile.ZipFile(sys.argv[1]) as archive:
    image = archive.read("boot.img")
assert image[:8] == b"ANDROID!"
kernel, _, ramdisk, _, second, _, _, page, tree = struct.unpack_from("<9I", image, 8)
assert page == 2048 and second == 0
ranges = samples = b""
offset = page
for size in (kernel, ramdisk, tree):
    assert size >= 64
    ranges += struct.pack("<II", offset, size)
    samples += image[offset:offset+64]
    offset += (size + page - 1) // page * page
assert offset == len(image)
print("k0.sections=" + ranges.hex())
print("k0.file.sha256=" + hashlib.sha256(ranges + samples).hexdigest())
PY
```

The supported layout has a separate DTB, no second stage, a zero
reserved word at offset 44 and a page size of 2, 4, 8 or 16 KiB.
The diagnostic requires a standalone ARM zImage, a gzip prefix and a
DTB with a matching declared size. An error clears the output and the
embedded boot continues. These samples do not verify the full contents,
image ID, target compatibility or release signature.

### Full member read

Use the paired procedure with the following options. Include the same
module list in host tests and lint. The eMMC driver selects the bus
mode automatically after identification.

```sh
make MODULES="ext4 zip android" ZIMAGE="$BUILD/zImage"
python3 tools/mocha/probe.py "$BUILD" "$MKBOOTIMG" \
    --read-app --file /kernels/kernel-1/kernel.zip --member boot.img --stream
python3 -B tests/integration/emmc.py "out/probe/$NONCE" --fast
```

The 4096-byte result buffer doubles as scratch. On success the result is
eight bytes, the little-endian member size and CRC-32. Check
`k0.stream.bytes` and `k0.stream.crc32` against the matching entry from
`unzip -v`. The CRC detects read errors. It cannot authenticate a release.
The USB init checks block-level read-only mode before mounting the
reference partition with journal replay disabled.

Path lookup has a 256-sector limit. After lookup the stream allows up
to 20 MiB plus one boundary sector and 256 sectors for the bounded ZIP
index. Each SDMMC session checks a 60-second deadline before and after
commands. Waits also have individual time and iteration limits. A late
controller error discards the result and resets command and data lines.
k0 does not program the watchdog.

### Placement check

Add `--plan` to `--sections`. The six big-endian cells of `k0.plan`
give start and exclusive end for each of the kernel, ramdisk and DTB.
The gap after the kernel includes 128 KiB for decompression. The last
range includes 16 KiB for later DTB edits. All zeros mean that
no plan was issued. This probe does not copy bytes to those destinations.
The ARM test uses `dtc` and `fdtoverlay` on PATH to model the firmware's
initramfs properties. Use `--fast` to include additional rate and clock failure cases.

### Stage sections in RAM

The `stage` module enables the file, ZIP and Android readers and adds
RustCrypto SHA-256 without an allocator. This diagnostic can overwrite
the proposed destinations. Check the [port layout](../../docs/mocha.md)
against firmware measurements before using it on a different device.

```sh
make MODULES="stage display" ZIMAGE="$BUILD/zImage"
python3 tools/mocha/probe.py "$BUILD" "$MKBOOTIMG" \
    --stage --boot-source APP /kernels/kernel-1/kernel.zip boot.img
python3 -B tests/integration/arm_handoff.py "out/probe/$NONCE"
python3 -B tests/integration/emmc.py "out/probe/$NONCE" --fast
```

The ARM model also needs `dtc` and `fdtoverlay` on PATH. It checks guard
regions, individual section failures and the original embedded entry.
Use the paired procedure. The control image must report zeros. A successful
candidate reports three big-endian start/end pairs in `k0.stage`, followed
by `k0.kernel.sha256`, `k0.ramdisk.sha256` and `k0.tree.sha256`. Compare
each hash with the corresponding release section. The reported DTB end
excludes spare edit capacity. The 60-second transport deadline and
120-second digest deadline are separate. Slot 33 records the stack
watermark and slot 34 records the time after hashing. Neither image
executes the staged bytes.

### Signed release

The single-source request below targets the original SmokeMainline
kernel-1 manifest and its `boot.img` member. The calendar-tag format
with release notes is outside this profile.
The firmware checks the Ed25519 signature, archive length and SHA-256,
then extracts from the same bytes. It never follows the release URL.

Use a trusted raw 32-byte Ed25519 public key for `K0_PUBLIC_KEY`. The
key must come from the trusted build inputs. The following example
expects a trusted SmokeMainline checkout in `RECIPE`. Use the separate
release directory for the two reference files. Keep them out of Git.

```sh
mkdir -p out/release
openssl pkey -pubin -in "$RECIPE/rootfs/apps/mipad-manager/release.pub" \
    -outform DER -out out/release/public.der
python3 - <<'PY'
from pathlib import Path
data = Path("out/release/public.der").read_bytes()
assert len(data) == 44 and data[:12] == bytes.fromhex("302a300506032b6570032100")
Path("out/release/public.raw").write_bytes(data[12:])
PY
export K0_PUBLIC_KEY="$PWD/out/release/public.raw"
export K0_TEST_KEY="$K0_PUBLIC_KEY"
export K0_TEST_MANIFEST="$RELEASE/components/kernel-1/latest.json"
export K0_TEST_ARCHIVE="$RELEASE/components/kernel-1/kernel.zip"
export MODULES="verify display"
make host-test
make lint ZIMAGE="$BUILD/zImage"
make ZIMAGE="$BUILD/zImage"
python3 tools/mocha/probe.py "$BUILD" "$MKBOOTIMG" --acm \
    --verify /kernels/kernel-1/latest.json \
    --boot-source APP /kernels/kernel-1/kernel.zip boot.img
python3 -B tests/integration/arm_handoff.py "out/probe/$NONCE"
python3 -B tests/integration/acm.py "out/probe/$NONCE"
python3 -B tests/integration/emmc_tree.py "out/probe/$NONCE"
python3 -B tests/integration/emmc_faults.py "out/probe/$NONCE"
python3 -B tests/integration/release.py "out/probe/$NONCE"
```

For high-speed mode and fallback coverage, run
`python3 -B tests/integration/emmc_modes.py "$K0_CONTROL"` with the
test manifest and archive above. Supply a plain Android control image
with the Mocha firmware tree and a standalone kernel. The test builds
a temporary image and signs its own fixtures. It checks both fast modes,
power and calibration constraints, CMD21, a fresh SDR retry after CMD18
failure, restoration, trace and K0BR. Use `--rails-only` for the
supply-provider matrix. The model omits physical elapsed time.

The eMMC tree test watches all four host windows in the ARM model.
It simulates an unpowered card and checks which registers the loader
reads before returning to the embedded kernel. It also checks the release
control tree as a second firmware fixture when present. The release test
then exercises the complete transfer from a simulated eMMC.

For a separate USB control add `--release-control "$RELEASE/components/kernel-1"`
to the packaging command. This enables `--acm` and uses OpenSSL to check the
signed manifest with the trusted checkout's public key. The helper checks
the entire local ZIP, kernel version and built-in initramfs and USB drivers.

The third image, `release-control.img`, contains the release zImage, its
command line and its DTB with just a `0-<nonce>` marker added. It shares the
temporary USB initramfs with both other images. It has no k0 loader, APP
request or Debian initramfs. Require the extra image explicitly with
`python3 -B tests/integration/release.py "out/probe/$NONCE" --control-only`.
Then run the same offline tests as above. Together they check the
CPIO file list, the ACM helper with simulated controllers, the release
sections and the decompiled control tree.

When testing on hardware, verify the release control independently before
trying direct entry. Expect the **release** kernel version with marker
`0-<nonce>`. Check the serial and return to fastboot. A successful direct
entry would report that same version with `1-<nonce>`. A return to the
embedded kernel would report the **test** version with `1-<nonce>`.

The host archive fixture runs when `K0_TEST_ARCHIVE` is set. To compare
the real DTB before and after the edit, put `fdtput` on `PATH` and set `K0_TEST_DTB` to the unmodified
release DTB and `K0_TEST_OUTPUT` to an output file. Run
`cargo test --locked --test release_tree -- --ignored` and decompile both
with `dtc -I dtb -O dts`. Only the four chosen properties should differ.

The `verify` build returns to the embedded Linux image. Compare the first
32 bytes of `k0.verify` with the release archive SHA-256. The remaining
two big-endian cells hold the edited tree address and length. All zeros
mean no completed result. Slots 35–37 contain the firmware argument
status, property length and first string length. Status 1 means usable,
0 absent, 2 duplicate, 4 nonzero trailing data and 5 empty or invalid
UTF-8. EBT can omit the NUL terminator on `bootargs`. In that case the
two lengths match and k0 reads exactly the property bytes. Older builds
reported status 3 for this case. Slot 39 records the last completed step.

| Value | Step |
| --- | --- |
| 1 | Received a verification request |
| 2 | Authenticated the descriptor and read the archive or all three files |
| 3 | Matched the expected digest(s) and validated the sections |
| 4 | Checked platform compatibility and edited the tree |

The `--acm` option adds [a configfs ACM helper](acm.sh) to the temporary
USB initramfs. It uses the existing serial gadget if present. Otherwise
it configures a single ACM function following the
[Linux gadget procedure](https://docs.kernel.org/usb/gadget_configfs.html).
This is needed for the release kernel without `CONFIG_USB_G_SERIAL`.
Check the newly enumerated port after each boot. Its name can change
when switching between the serial gadget and configfs ACM.

On both ACM paths, `status` includes [selected early kernel events](release-status.sh).
Compare PSCI, online CPUs, memory, eMMC geometry, the watchdog driver
and display and USB state alongside the release and boot ID. The status
probe checks for a watchdog device without opening it. Registration alone
does not establish that the watchdog is armed. The sleep files report
available modes only.

For the direct-entry **ARM model**, repeat the build with
`MODULES="handoff display"`, add `--handoff` to the packaging
command, and run `release.py` with the new pair and `--handoff`. The
model stops at the first Linux instruction. It checks registers, kernel
bytes, USB initramfs bounds, tree contents, failure paths and controller
cleanup. Missing manifest and archive fixtures exercise separate opens.
With malformed firmware arguments the memory controller stays unmapped in
the model. For these and for RAM banks that do not match, the model accepts
exactly two SDMMC reads, vendor clock and clock control, and no writes. The
model cannot confirm Linux startup or USB enumeration.

A three-image RAM test on Mocha confirmed the following results with the
same diagnostic initramfs. All three boots had distinct boot IDs and
returned to fastboot over USB. Only the candidate read the kit from APP.

| Image | Kernel suffix | Probe marker |
| --- | --- | --- |
| Embedded control | `28aeac512d33` | `0-<nonce>` |
| Release control | `f4277af8b3ed` | `0-<nonce>` |
| k0 with direct entry | `f4277af8b3ed` | `1-<nonce>` |

Use both the marker and version to identify the path. On failure, k0
may still set the marker and start the embedded kernel. This test covers
kernel entry with the temporary USB initramfs. The public Debian
initramfs is deliberately excluded from execution.

### Comparing memory reservations

Add `--entry-map` when packaging a direct entry pair with
`--release-control`. Run the ACM and release model checks above. Save the
USB `status` output for the release control and for k0, checking the same
release version, the two distinct markers and fresh boot IDs.

The shared test initramfs reports the memory data for both boots, even
when the tree supplied to Linux contains no `k0,entry-map` property.
Compare the following fields from each run.

| Field | Contents |
| --- | --- |
| `early=… Memory: …` | Linux's early totals, including reserved and CMA memory |
| `dt.header` | First 128 bytes of the Linux FDT when exported. Bytes 4–7 hold the big-endian total size. |
| `dt.bootargs.bytes` | Raw property length including any terminator. The full command line stays on the tablet. |
| `dt.chosen/linux,initrd-*` | Actual start and exclusive end of the temporary initramfs |
| `dt.memory…`, `dt.reserved-memory/…` | Memory banks and static reservation cells |
| `linux.…`, `iomem.…` | Selected firmware arguments and ranges visible in `/proc/iomem` |

Only the original probe tree has the optional input map of the k0 image
and firmware DTB. The release tree may be at a different address and
have a different size. A pre-boot file cannot account for changes made
by firmware. These observations can narrow a discrepancy. They cannot
reconstruct all early memblock allocations after Linux has booted.

#### Replay early Linux allocation on the host

The paired Mocha run of Linux `7.3.9-smoke-f4277af8b3ed` reported
39,432 KiB reserved through firmware and 39,424 KiB through k0. Both
reported 2,054,144 KiB of RAM and 65,536 KiB of CMA. The difference is
two 4 KiB pages. The [ARM replay](../../tests/integration/early_memory.py)
reproduces both totals by varying two inputs independently.

Use the signed fixture variables and a `--handoff --release-control`
pair from above. The test expects the original kernel-1 Image and the
temporary USB initramfs. It uses Unicorn 2.1.4 and the same host tools
as the release test.

```sh
python3 -B tests/integration/early_memory.py "out/probe/$NONCE"
```

| Modeled input | DTB bytes | Bytes per command line copy | Pages freed | Reserved KiB |
| --- | ---: | ---: | ---: | ---: |
| Tree prepared by k0 | 84,997 | 146 | 487,296 | 39,424 |
| Expanded tree, short arguments | 86,808 | 146 | 487,295 | 39,428 |
| Tree at the 21-page limit, long arguments | 86,016 | 937 | 487,295 | 39,428 |
| Expanded tree, long arguments | 86,808 | 937 | 487,294 | 39,432 |
| Expanded tree with board information and estimated control arguments | 86,808 | 943 | 487,294 | 39,432 |

- **Tree size.** The firmware model adds 2,048 bytes to the 84,760-byte
  control DTB. That allowance was observed on an earlier probe. ARM
  `setup_arch` reserves the range starting at `r2` for the FDT's total
  size. Increasing 86,016 to 86,020 bytes adds one page. Swapping the
  page-aligned addresses `0x83400000` and `0x84968000` leaves the counts
  unchanged.
- **Command line.** Linux `setup_command_line` allocates two copies
  aligned to 64 bytes. The k0 text has 145 bytes plus its terminator.
  The long test property has 937 bytes without a terminator. Linux
  bounds its copy to that property length. With the larger buffers, the
  772-byte per-CPU boundary bitmap moves from `0xaf0104c0` to
  `0xaefc5cc0`. The dentry and inode hash tables move down by 832 bytes.
  The latter starts at `0xaef05cc0` instead of `0xaef06000`, touching
  the extra page at `0xaef05000`. With fixed tree size and space padding,
  the transition occurs between 704 and 705 bytes per copy. This threshold
  is specific to this build and allocation order.

The test runs the real k0 handoff in the storage model. It then starts
the decompressed Linux Image with the MMU off and emulates PSCI 0.2.
It stops at `kmem_cache_init` after `memblock_free_all`, counts pages
returned through `__free_pages_core` and cross-checks the union of
reserved and unmapped pages in `memblock`. The reported KiB exclude CMA.
The Image digest guards all build-specific addresses and layouts.

The 937-byte property was measured at k0 entry. The separate release
control starts with a 75-byte command line instead of 56 bytes. Its
`console=tty0` should suppress the firmware's 13-byte `console=none `
addition. This predicts 943 bytes. Both lengths use the same 960-byte
alignment step. Adding the firmware's five-cell `/chosen/board_info` node
also leaves the page totals unchanged with either short or long arguments.

The control uses a reconstructed tree and synthetic arguments. The
original paired run did not capture the final FDT headers or the control's
exact argument length. Confirm those on hardware using the procedure above.
The replay does not exercise the physical firmware or later Linux startup.

### Full kit handoff

The `handoff` module supports two mutually exclusive packaging options.

| Option | Firmware request | Initramfs passed to the verified kernel |
| --- | --- | --- |
| `--handoff` | `k0,handoff = <1>` | Temporary USB control from the firmware image |
| `--kit-handoff VERSION` | `k0,handoff = <2>` and `k0,kernel-version` | The selected kit's own verified initramfs |

**The kernel-1 initramfs can write to UDA.** Its `/init` locates the
MMC partition named UDA, makes the block device read-only and inspects
ext4 with `ro,noload`. If `/etc/smokemainline-release` contains the
`smokemainline-armhf-v1` line, the script unmounts the partition,
enables writes, mounts it with `rw,noatime` and runs Debian through
`switch_root`. An early failure calls `/bin/bootloader`. This behavior
belongs to the release. A RAM boot can therefore change persistent data.
For a read-only hardware check keep the USB control or use an independently
reviewed, signed kit whose init does not enable writes.

To package a model input with the [manual selection](#manual-kit-selection)
file and the expected version of kernel-1, run

```sh
make MODULES="handoff split display" ZIMAGE="$BUILD/zImage"
python3 -B tools/mocha/probe.py "$BUILD" "$MKBOOTIMG" --no-probe \
    --kits kits.toml --select working --kit-handoff 7.3.9-smoke-f4277af8b3ed
# Set PAIR to the printed output directory. Use the original signed ZIP fixture.
python3 -B tests/integration/normal_boot.py "$PAIR" --kit-handoff
```

For separate files add `--split` and use the two-digest tables described
below. The version is a single NUL-terminated ASCII string of 1–63
characters. It starts with a letter or digit and also permits dots,
underscores and hyphens. The selected archive digest is mandatory.
The version must match the signed `latest.json` payload or `kernel-manifest.bin`
field exactly. The release producer is responsible for matching the
kernel and modules to this version. k0 never installs modules.

The copied DTB receives the filtered command line and exact initramfs
bounds from the verified kit. Its exclusive end excludes page padding.
The control image still contains the original USB initramfs. A failed
verification selects the embedded kernel, original tree and original
initramfs together. Once Linux takes over, k0 cannot recover from a
failing init. Keep a known working request available for a manual reboot.

The [split kit model](#split-kit-model) tests both formats with and
without diagnostic fields. For both full kit paths it also replays
kernel-1's ARM decompressor and compares the initramfs and edited DTB
byte for byte at Image entry. A separate replay checks their Linux
memblock reservation through `kmem_cache_init`. Neither replay executes
userspace. The test substitutes the working ramdisk into the trial
directory, checks fallback and then boots the working selection from
the same disk.

### Storage recovery

With a plain control image in `K0_CONTROL`, build `handoff split` using
its exact zImage. This exercises the one-line path through a failed first
EXT_CSD or GPT read, including a lost reset response and both fallback
policies. It checks the complete embedded K0BR record or the PMC request.

```sh
python3 -B tests/integration/storage_recovery.py "$K0_CONTROL" out/mocha/k0.bin
```

For a late timeout or failed controller close, use the same test inputs
as the split kit model below. This checks both plan and direct requests,
all three destinations including DT edit space, and the ARM entry registers.
The display model also checks the active framebuffer across a failed close.

```sh
python3 -B tests/integration/late_release.py "$K0_CONTROL"
python3 -B tests/integration/boot_logo.py "$K0_CONTROL"
```

### Maximum-size signed handoff

With the signed kernel-1 inputs exported, pass an ordinary control
image without any k0 request. The test generates a temporary signing
key, fills two 20 MiB split kits and damages the last trial DTB byte.

```sh
python3 -B tests/integration/large_kit.py "$K0_CONTROL"
for candidate in 1 2; do
    for recovery in embedded bootloader; do
        python3 -B tests/integration/large_kit.py "$K0_CONTROL" "$candidate" "$recovery"
    done
done
```

### Split kit model

Use the original `K0_TEST_MANIFEST`, `K0_TEST_ARCHIVE` and `K0_TEST_KEY`
from [Signed release](#signed-release). Run with Python 3.11 or newer,
Unicorn, OpenSSL, `mkfs.ext4`, `debugfs`, `dtc` and `fdtoverlay`.
The test builds in a temporary directory with a fresh test public key.

```sh
python3 -B tests/integration/split_kit.py "$BUILD" "$MKBOOTIMG"
```

The test builds `MODULES="handoff split"`. It packages
both `working` and `trial` using one binary and two trusted request trees.
The synthetic trial changes the gzip timestamps of both the kernel
and ramdisk while preserving their decompressed bytes. The same binary also handles the original ZIP.
The [example generator](../../docs/kit-layouts.md#reproduce) shows how to
inspect the files separately. The production key cannot authenticate
the generated test record.

For `--kits split.toml --select working --split`, use the
[manual selection](#manual-kit-selection) schema below and add
`kit_sha256` to **both** tables. Supply 64 lowercase hex digits from
the trusted release for each field. Use different directories, ZIP
digests and descriptor digests for the two roles. ZIP requests continue
to use the original two-field tables and reject the extra field.

| TOML key | Trusted input in `/chosen` | SHA-256 covers |
| --- | --- | --- |
| `sha256` | `k0,archive-sha256` | Original ZIP |
| `kit_sha256` | `k0,kit-sha256` | All 512 bytes of the signed `kernel-manifest.bin` |

Both properties contain 32 raw bytes. Use trusted host inputs for both
digests. Repackage older split requests that only contain a ZIP digest.
A malformed request fails before the handoff marker changes. A valid
request whose disk record fails verification falls back to the embedded
kernel.

The working example uses `APP` and `/kernels/kernel-1/zImage` with no
member. The manifest is `/kernels/kernel-1/kernel-manifest.bin`.
For old layouts, add `--legacy-manifest` to `--split` to request `kit.bin`. A successful report
still contains the original ZIP digest. USB control stops in the model
at zImage entry. Full kit handoff also checks decompression as above.

For each role the test changes only the sequence and signs the record
again with the same test key. The ZIP and all three sections stay intact.
The old request must reject that record before opening any section.
Changing just the requested record digest must accept it. The model
also reuses the working request while the substituted trial remains on
the same disk.

For split reads the model leaves archive RAM unmapped. It rejects a
missing, empty, 511-byte or 513-byte record before reading any section.
It checks file access, rejects mismatched pins, signatures and boards, and tests
a damaged section, missing or truncated tree, late I/O error and rejected
firmware arguments. The prefilled buffers distinguish an early refusal
from clearing all three destinations after a partial load.

### Standalone working kit over USB

Use a trusted standalone USB build with a matching `tunnel4.ko`. The
following command builds a laboratory pair with a temporary signing key.
The private key is discarded. The output directory must be new.

```sh
python3 -B tests/integration/usb_plan.py "$BUILD" "$MKBOOTIMG" out/usb-pair
```

If APP already contains an installed plan, use the
[isolated replay procedure](#replay-an-existing-usb-kit-alongside-an-installed-plan) below.

The test checks the actual pair on the ARM model before exporting
`APP/`. Install its immutable kit and signed plan following the
[installation order](../../docs/boot-plan.md#release-and-installation).
This working-only test uses no state sectors. It does not prepare a
Manager installation. Leave other partitions and the installed boot
image unchanged. Keep both RAM images with the matching APP files and
`public.raw`, the verification key for rebuilding k0 against this test kit.

Use the [USB commands](#verify-over-usb) for each image. Compare the
kernel release, distinct boot IDs, the loaded module and initrd ranges.
The direct control and signed kit contain the same USB initramfs and
module. The embedded rescue initramfs omits the module. For the k0 path
decode the hex field `k0.result` and compare all bytes with
`expected.k0br`. Require working and reason 0. Return to stock fastboot
from both boots. Measure USB enumeration separately from model read
counts. Neither proves which transfer mode k0 negotiated on hardware.

For a kernel that appends `log_buf_len=1M`, add `--memory-controls` to
export two more direct RAM boots with the same kernel, initrd and DTB.
`log1m.img` explicitly requests the log buffer at the original command
line length. `short.img` omits the console font to leave 20 more bytes
for built-in arguments. Compare `dt.bootargs.bytes` and Linux's early
`Memory:` line across the four boots. A long firmware command line can
truncate the appended log setting. Include the ring's descriptor and
record storage when comparing reserved memory.

### Replay an existing USB kit alongside an installed plan

Use the trusted files exported by `usb_plan.py`. Check their recorded
SHA-256 values, including the public key. Keep the saved direct control
and fallback. Rebuild only k0 in a separate checkout on the build host.

```sh
fixture=/absolute/path/to/usb-pair
make MODULES="handoff split fast-emmc" K0_PUBLIC_KEY="$fixture/public.raw" \
    ZIMAGE="$fixture/APP/kernels/usb-test/zImage"
python3 -B tests/integration/replay_app.py "$fixture" out/mocha/k0.bin out/replay.img
```

The script requests `/kernels/usb-test/boot-plan.bin` in the RAM image.
It models success, a dirty volume and a missing test plan with valid
neighbouring plans. It never writes to the tablet.

Before installation, record hashes of existing plans and their kits.
Use a fresh `/kernels/usb-test/` directory on APP. If one already exists,
reuse it only after confirming an exact match. Copy only `zImage`,
`initramfs.cpio.gz`, `board.dtb` and `kernel-manifest.bin` from the saved
kit there, then put the fixture's `APP/kernels/boot-plan.bin` **inside
the same test directory**. Never copy the whole fixture over APP.
Verify all five hashes and compare the installed files against the hashes
recorded before installation, then unmount APP.
Use temporary RAM boots of the saved `control.img` and `out/replay.img`.
Apply the USB checks above. The result identifies the plan by digest.
The path comes from the RAM image.

### Measure the signed APP boot

Use the isolated replay procedure with `MODULES="app-profile fast-emmc"`
and pass `--profile` to `replay_app.py`. This diagnostic build exports
a K0P2 record only on a successful dev signed boot. The normal input
rules still reject a probe marker on a signed request. The outgoing
Linux tree has its own `/chosen/k0,trace` string. Its first word identifies
the layout, independent of the public 176-byte K0BR v2 property.
Save one [USB status reply](#verify-over-usb) to `status.txt`.
An embedded fallback has no phase report. Read the failure from K0BR.

```sh
python3 -B tools/app_profile.py < status.txt
```

The phase clock starts after decoding the firmware request, at acquisition
of the platform timer. It stops after storage cleanup and sealing the
verified target, before serializing the result. It excludes any subsequent
display retirement, final ARM branch, Linux and USB enumeration.
Use identical display settings across runs. Keep direct RAM controls
and uninstrumented boots in the same series.

* `display` includes the optional logo. `setup` includes resource checks,
  card identification, timing negotiation and tuning.
* `partition` covers GPT. Plan and manifest file phases cover filesystem
  lookup, reads, record digests and policy parsing. The check phases
  isolate Ed25519 public key decoding and signature verification.
* `reserve` includes placement and initialization. `components` covers
  filesystem access and reading the three payloads into final RAM.
  `verify` covers the three section hashes and digest comparisons.
* `tree` covers structural validation and Linux preparation. `close` includes card and controller
  restoration. Repeated phases accumulate across candidates and sessions.
  In a diagnostic build, tree preparation includes locating the output
  slot by traversing the edited DTB after any framebuffer publication.
* Command, CMD23, CMD13, buffer wait, FIFO and completion times are nested in
  the phases. Never add them to the total. `outside_pio_us` includes other
  commands, CPU work and any incomplete failing intervals. Timer cost
  is also present in measured intervals, with two reads per PIO block.
  Failed commands are counted separately before storage cleanup. The read histogram counts
  commands issued, including unsuccessful attempts. The card setting
  is the final negotiated setting. A retry also reports the prior mode,
  its rate and the read failure. The last negotiation rejection is separate.
  Use only `valid_for_speed` records for steady-state measurements.
  The clock rate is derived from the programmed clock, not a frequency
  counter. Stack usage is the high-water mark up to publication.
* `processor` holds MIDR, ACTLR, NSACR, L2CTLR and the power partitions as k0
  found them. Reading them changes nothing. `use` names what happened while
  hashing. `off` means that the build has no cache module, `refused` that a
  condition was not met and `failed` that a scope did not run as built.
  `icache` and `icache+dcache` appear only if SCTLR showed exactly these
  enables in every scope. `refused` and `failed` clear `valid_for_speed`.

To compare the [cache modules](../../docs/mocha.md#caches-during-verification),
build three images from one commit and replay each against the same fixture.

| `MODULES` | `replay_app.py` options |
| --- | --- |
| `app-profile fast-emmc` | `--profile` |
| `app-profile fast-emmc icache` | `--profile --caches icache` |
| `app-profile fast-emmc dcache` | `--profile --caches dcache` |

1. Compare the bootloader hashes on the tablet.
2. Boot the first image. It has no cache module. Compare the `processor`
   values with the table in the port description. Stop if one differs.
3. Boot the second and third image. Continue only while `use` matches the
   build. Compare `verify` and `total_us` over several boots of each.
4. Check after each boot that Linux has started all CPUs and that the K0BR
   result is unchanged.

For a separate memory experiment, build with `ram-bench fast-emmc`
and pass `--ram-bench` to `replay_app.py` to require the sample.
This includes app-profile and uses the already reserved kernel buffer
before any component read. The shorter of the embedded and target kernel
lengths bounds the sample. Fill, copy and zero times exclude validation.
Timer cost covers 1000 reads plus the closing timestamp. The checks and
the experiment are part of the reserve phase. Exclude these boots from
the baseline. The record keeps the K0P1 layout, with the sample in place of
the processor state. Offsets are bytes modulo 64. The benchmark consumes
part of the same 58-second session budget as the payload. Expiry can
lead to embedded fallback. No cache control register is modified.

### Manual kit selection

Keep two temporary RAM images, one for each role. Choose a role at
packaging time with Python 3.11 or newer. Both images contain the same
k0 binary. Each requests exactly one kit. A failed trial starts the
embedded USB kernel. To return to the working kit, go back to fastboot
and boot the previously prepared working `k0.img`. A hung kernel may
require a manual reset.

Create a trusted `kits.toml` on the build host. Replace the trial
placeholder with the 64 lowercase hex digits of the complete trial
ZIP's SHA-256 from the trusted release. The working example uses the
original kernel-1 archive. The directory names have no special meaning.

```toml
partition = "APP"

[working]
directory = "/kernels/kernel-1"
sha256 = "c48fd1adc97a6ad92af7e352379b171f0d79a7cbb89aeab96a01a6eb78c24023"

[trial]
directory = "/kernels/kernel-2"
sha256 = "<trial archive SHA-256>"
```

Each directory contains `latest.json` and `kernel.zip` with a stored
`boot.img`. The two directories and digests must be distinct. Supply
both roles and select one explicitly. Use the same trusted key and
build inputs as in [Signed release](#signed-release).

```sh
make MODULES="handoff display" ZIMAGE="$BUILD/zImage"
for role in working trial; do
    python3 -B tools/mocha/probe.py "$BUILD" "$MKBOOTIMG" \
        --kits kits.toml --select "$role" --handoff --out "out/$role"
done
```

Keep each printed nonce with its role. Omitting both handoff options
runs the verification diagnostic only in a marked pair. The packaging tool derives both paths
from one directory and writes the expected ZIP digest to the firmware
tree as 32 bytes in `/chosen/k0,archive-sha256`. The pin is an input.
The existing `k0,verify` field remains an output. The release tree
passed to Linux carries neither field.

Pinned requests accept the original numbered format with a positive
sequence below 2³¹ and a matching `kernel-<sequence>` URL tag. The
signature, device, system, peer, size and digest checks still apply.
An unpinned request retains the kernel-1 restriction. This test profile
does not install modules, accept the current Manager catalog or save
the choice after reset.

To exercise both roles without a second published release, set the
original fixture variables above and run the test with Unicorn, OpenSSL,
`mkfs.ext4`, `debugfs`, `dtc` and `fdtoverlay` available.

```sh
python3 -B tests/integration/kit_choice.py "$BUILD" "$MKBOOTIMG"
```

The test builds in a temporary directory with an ephemeral signing key.
It changes gzip timestamps in the trial zImage and initramfs so the
staged bytes differ while the decompressed data stays identical. It checks both
entry addresses, read isolation and explicit recovery on the same APP
image. No test key or test kit is needed on the tablet.

### Trace fields

For a leading word of `4b305031` or `4b305032`, use the [profile decoder](#measure-the-signed-app-boot)
instead of this table.

The `k0.trace` line contains zero-based hexadecimal fields. Dashes mean
that the corresponding measurement was skipped.

| Slots | Contents |
| --- | --- |
| 0–6 | Clock gates L, reset L, gates H and U, power domains, SDMMC4 source, start time in microseconds |
| 7–11 | SDHCI present state, host/power, clock, interrupt status, vendor clock |
| 12–16 with passive storage only | Vendor misc, pad control, auto-calibration configuration, interval and status (0x120, 0x1e0, 0x1e4, 0x1e8, 0x1ec) |
| 12–17 with active storage and free display slots | Data lines, timing (0 legacy, 1 HS SDR, 2 DDR52, 3 HS200), card clock in Hz, CMD18 count, cleanup failure (1 reset, 2 card, 3 controller) and last command issued during cleanup (blank if none, 0 for CMD0) |
| 18–19 with active storage and free display slots | First rejected timing and reason, or failed timing and reason 10 after a full SDR retry |
| 12–19 with display | Display command, power, state access, state control, window selector, outputs, active size, background |
| 20 | Time after display checks |
| 21–25 | Transport success (1), failure (0) or unconfirmed cleanup (2), last command (11 hex for CMD17), interrupt status, card response, sector count |
| 26–29 | Final present state, clock, end time, initial auto-command status and host control 2 |
| 30–34 with `--display` | Enabled window mask, two active colors, restore success (1), last display stage (3 for both holds) |
| 30–33 with storage only | Raw CSD TRAN_SPEED, faster clock active, requested sector count, stack watermark in bytes for full member reads |
| 29–39 with passive storage, fixed PLLP and SDMMC4 source 0x0e | GMA drive control, pinmux for CLK, CMD, DAT0 through DAT7 |
| 35–39 with only a sector read | Calibration stage, pad control, config, status and elapsed microseconds before restoration |
| 35–39 with partition probe | APP read success, start LBA, sector count, GPT result, little-endian word at byte 56 |

For an active HS200 probe, slot 14 reports `09ba3c00` (163.2 MHz)
or `04dd1e00` (81.6 MHz). At 81.6 MHz, blank slots 18–19 indicate no
recorded rejection. The higher point may have been skipped by a width,
frequency or [power constraint](../../docs/mocha.md#core-supply-check).
A recorded HS200 tuning failure followed by 81.6 MHz shows a retry.
These slots do not identify a specific regulator fault.

For a single-sector probe, calibration stages are 1 (comparator power),
2 (waiting for ACTIVE), 3 (busy), 4 (checking codes), 5 (readback) and
6 (ready). A blank stage means calibration was never attempted. A GMA
readback error takes precedence over that sample. Stage 7 means the drive
profile failed to apply and 8 means restoration failed. In these two cases
words 36–39 hold the original GMA, requested GMA, observed GMA and zero.

For a passive snapshot use `MODULES=storage` and `--trace` alone.
Word 29 is the inherited GMA register. Decode UP at bits 24–20, DN at
18–14 and HSM at bit 2. A passive probe issues no SDMMC command and
leaves GMA unchanged. For an active probe, stage 6 requires a confirmed
board drive profile before calibration. Check word 21 separately for
the outcome of the transfer and cleanup.

Display probes have priority over slots
12–19. An active probe reports the last session's counters. A rejection
can describe a wider attempt at the same timing. Reason 1 means card
capabilities, 2 host, 3 wiring or rate limit, 4 clock, 5 calibration,
6 power class, 7 transition, 8 tuning, 9 transfer-rate verification
and 10 a data read followed by a fresh SDR attempt.

GPT results are 0 for success, 1 for header format, 2 for header CRC,
3 for geometry, 4 for array CRC, 5 for range, 6 for overlap, 7 for a
duplicate name, 8 for a missing name and 9 for disagreeing copies.
Transport errors leave the GPT result unset. The ARM eMMC model checks
the full sequence with APP in the final entry and a corrupt array case.

A successful display check requires physical confirmation as well as
register readback. The USB connection may take several extra seconds
to appear because the color or logo hold happens before Linux starts.

## Panel state

`--panel-state` requests `k0,display = <4>` and its own trace. It needs
`display`. Use the same `BUILD`, `MKBOOTIMG` and USB procedure as above.

```sh
make MODULES="storage display" ZIMAGE="$BUILD/zImage"
python3 -B tools/mocha/probe.py "$BUILD" "$MKBOOTIMG" --panel-state
# Set NONCE to the directory printed above.
python3 -B tests/integration/arm_handoff.py "out/probe/$NONCE"
python3 -B tests/integration/panel_state.py "out/probe/$NONCE"
```

This diagnostic does not commit a frame, drive GPIOs, access I²C or
write DSI registers. It temporarily ungates HOST1X and switches the DC
read selector when required. Their original state is restored. The
display trace reuses the storage slots.

| Slots | Contents |
| --- | --- |
| 0–6, 12–20 | Standard clock, DC and timer values. Unavailable DC slots remain blank. |
| 7–11 | CAR reset H/U, W gates, PLLD base, APB MIPI pad selector |
| 21–24 | PH3 reset, PI4 VSP, PS2 VSN, PBB4 backlight I/O. GPIO CNF, OE, OUT, IN in bits 0–3. Raw pinmux begins at bit 8. An unavailable sample stays blank. |
| 25–30, 31–36 | DSI A and B. Each reports POWER, CONTROL, STATUS, ganged enable, first column and packed half widths. Both groups stay blank when access, DSIB routing or continuous video in both banks cannot be confirmed. |
| 37 | 1 for a matching running configuration. 0 means unknown, including stopped and inaccessible hardware. |
| 38 | PLLD miscellaneous control |
| 39 | LP clock source and divisor for A in the low half and B in the high half. Each half packs the source into bits 10–8 and the divisor into bits 7–0. |

Slot 39 also stores the entry DISP1 source selector in bits 13–11
and the first reason for skipping inspection in bits 31–27.
Standalone logo and window inspection record the same reason codes
in slot 7 if the head is inaccessible. Mask each packed LP value with `0x7ff` before decoding it.

| Code | Reason |
| --- | --- |
| 0 | Both hosts were sampled. Check slot 37 for the classification. |
| 1 | Head or HOST1X unavailable at entry |
| 2, 3 | Partition power or isolation check failed |
| 4, 5 | Unsupported clock source or PLLD not ready |
| 6, 7 | HOST1X or DISP1 unavailable after entry, or HOST1X delay failed |
| 8, 9 | DSI clock/reset or DSIB pad route failed |
| 10, 11 | Entry bank busy or mismatched, or active video not confirmed |
| 16–19, 21–23 | Unsupported HOST1X source. The low three bits give the selector from CAR offset `0x180`. |
| 24, 25, 26 | PLLP registers unreadable, bypass active, or PLLP disabled |
| 27, 28, 29 | PLLP reference disabled, lock detection disabled, or PLLP unlocked |

The supported HOST1X selector is 4 (PLLP_OUT0). Codes 24–29 mean
the selector matched but the clock could not be confirmed.

Slot 4 records PMC power status. Isolation clamps are checked separately.
Slot 9 carries the LP gates in bits 19 and 20. Slot 39 records the source
and divider fields even for a gated LP clock. Both DSI groups require a
matching continuous mode in the entry and active DC banks, the DSIB pad
route, accessible partitions, module clocks and locked PLLD. Reading
these registers does not require the LP clocks used for panel commands.

A high output latch only shows a requested level. This probe cannot
read the Palmas supplies or establish that a panel is electrically off.
Check the Linux boot ID and DSI status independently after each boot.
The [model](../../tests/integration/panel_state.py) rejects any extra
MMIO writes and checks the disabled-domain paths.

## Boot logo

For a combined boot, build `MODULES="handoff logo"` and
add `--logo` to the [verified boot command](#boot-without-diagnostics).
This sets `k0,display = <3>`. An unavailable head skips the logo. On a
supported head k0 reads the card with the logo visible, without a timed
hold. A signed plan can [hand the frame to Linux](../../docs/display.md#framebuffer-handoff)
with a compatible kit. Otherwise k0 disables window A and leaves the
background black. Failure to confirm disable stops handoff.

Omit `--no-probe` to package a second pair with release diagnostics.
The release owns the shared trace slots. Slot 38 alone reports the logo
stage for this combination. Zero means skipped, 1 means programming
started and 2 means the frame was confirmed. A failed disable can
prevent any trace from reaching Linux.
With the reference frame generated below, run both pairs through
`python3 -B tests/integration/normal_boot.py "$PAIR" --logo out/expected.rgba --marked-pair "$MARKED_PAIR"`.
The test checks every card command while the logo is active. To exercise
both ZIP and split handoff with a temporary test key and a plain v0
control, set `K0_TEST_MANIFEST` and `K0_TEST_ARCHIVE` as for the split
tests, pin `K0_VERSION`, install `dtc`, `fdtget` and `fdtput`, then run
`python3 -B tests/integration/boot_logo.py "$K0_CONTROL" --trees out/trees`.

### Standalone display probes

Use the [matched pair](#prepare-a-matched-pair) procedure with one of
these standalone display requests. Each implies `--trace` and occupies
slots otherwise used by storage. A matching module is required.

- `--display-info` requires `display`. It reads window A without committing
  a frame. Slots 21–23 contain MC offsets `0x010`, `0x228` and `0x240`.
  Slots 24–39 follow the [window trace order](../../src/probe/display.rs).
- `--logo` requires `logo`, which includes `display`. Slots 21–23 use
  the same MC layout. Slots 30–34 report buffer address, position, size,
  restore success and stage. Stage 1 means programming started, 2 means
  the active window matched and 3 means the three-second hold completed.
  Check restoration independently. The [measured trace](../../docs/display.md)
  includes both values. Slot 35 reports frame preparation in hexadecimal
  microseconds, including scratch initialization and decoding. The hold
  and display commits are outside that measurement.

Use ImageMagick 7 with SVG support, DejaVu Sans Mono and a trusted local
image on the build host. Pin the [build date](../../README.md#versioning) once for Make
and the reference frame. Run the ARM tests with Unicorn.
The test reads the 512 × 1088 RGBA window from guest RAM. It adds the
controller's black margins to reconstruct a 512 × 2048 strip for comparison.

```sh
export K0_VERSION="$(python3 -B tools/version.py)"
export K0_LOGO="$PWD/assets/k0.svg"  # or an absolute path to a PNG
make MODULES=logo ZIMAGE="$BUILD/zImage"
python3 -B tools/logo.py "$K0_LOGO" out/expected.rgba --screen-height 2048 --preview out/logo.png
python3 -B tools/mocha/probe.py "$BUILD" "$MKBOOTIMG" --logo
# Set NONCE to the directory printed above.
python3 -B tests/integration/arm_handoff.py "out/probe/$NONCE"
python3 -B tests/integration/logo.py "out/probe/$NONCE" out/expected.rgba --capture out/display.rgba
cmp out/expected.rgba out/display.rgba
unset K0_LOGO K0_VERSION
```

The default caption is `k0 YYYY.MM.DD`. For a development image,
run `export K0_DEV_REVISION="$(git rev-parse --verify HEAD)"` before both
Make and the preview command. This adds `-dev.` and the first eight hex digits
of the supplied commit. Local edits do not change that identifier.
Run `unset K0_DEV_REVISION` before returning to regular builds.

Rebuild and repackage after changing the image, version or development ID.
Boot the control and
candidate from RAM, check the logo visually and check the new Linux
boot ID and trace over USB. The previous firmware frame should return
before Linux. A missing or unfamiliar display is skipped. An attempted
restore that cannot be confirmed stops k0 before Linux can reuse the RAM.

## RAM report

This image answers one question about a tablet: does the firmware pass the
`mem=` arguments that match the memory window it configured? k0 shows both
on the screen and stops. The image has no Linux and no storage driver. k0
writes nothing to the memory controller and leaves the caches off.

### Build and check

Run this from the root of k0 on the build host. It needs ImageMagick 7 for
the `logo` module and Unicorn for the ARM model. Set `CONTROL` to the
absolute path of an Android v0 image that already boots on Mocha and has
no `k0,*` requests. Only its device tree is used.

```sh
export CONTROL=/absolute/path/to/control.img
tools/scratch.sh make host-test MODULES=ram-info
tools/scratch.sh make lint MODULES=ram-info
tools/scratch.sh --keep out/k0-ram-info.img --keep out/k0-ram-info.img.sha256 bash -ec '
  make integration MODULES=ram-info
  package=$(echo out/mocha/integration/k0-mocha-*.zip)
  python3 -B tools/mocha/ram_info.py "$package" "$CONTROL" out/unchecked.img
  python3 -B tests/integration/ram_report.py "$package" "$CONTROL" out/unchecked.img
  cd out
  mv unchecked.img k0-ram-info.img
  sha256sum k0-ram-info.img > k0-ram-info.img.sha256'
```

Only the checked image and its SHA-256 stay, in `out/kept/`. To look at the
screen of the model, add `--capture out/screen.rgba` to the test and keep
that file too. It holds 1536 x 2048 RGBA pixels.

The intermediate ZIP has no packer for a kernel, so it cannot replace a
[normal package](../../docs/integration.md). `ram_info.py` adds 64 bytes in
place of the kernel. They have the zImage header that the entry checks and
code that only waits. k0 never enters them. The initramfs is an empty
archive. k0 takes frame memory only if the firmware reports an initramfs.

### Run

Use only `fastboot boot`. Do not flash the image and do not pass `--cmdline`.
A `mem=` in the image's own command line would change what the firmware passes.

```sh
(cd out/kept && sha256sum -c k0-ram-info.img.sha256)
fastboot -s "$SERIAL" boot out/kept/k0-ram-info.img
```

Take a photo as soon as the text appears. It is not known if a watchdog of
the firmware runs during a long stop. Hold Power to switch the tablet off.

### Read the result

| Result | Meaning |
| --- | --- |
| `Match` | The window and the arguments are one of the two pairs below |
| `Mismatch` | Both are known, but for different sizes |
| `Cannot compare` | One of them is missing, damaged or not known. The lines above name it |

| Window | `mem=` arguments, in this order |
| --- | --- |
| `0x00000800`, 2048 MiB | `2006M@2048M` |
| `0x00000c00`, 3072 MiB | `2006M@2048M`, `1024M@4096M` |

- The window comes from `MC_EMEM_CFG`. The value is taken from the BCT.
  nvtboot applies the BCT settings again after it identifies the RAM. The
  register does not measure the installed DRAM.
- `Not readable` means all ones. Other registers of this controller read
  so on this entry. `Unsupported value` covers zero, a base at 0 GiB,
  reserved bits and every other size. The raw word is always shown.
- The arguments come from `/chosen/bootargs` of the incoming tree. k0 shows
  only banks in the form `<number>M@<number>M` and never the rest of the
  line, which can hold a serial number and keys.
- `MC_EMEM_CFG reading...` as the last line means that k0 stopped during
  the register read or could not switch to the second frame. The arguments
  above it are still valid.
- The firmware's picture without this text means no result. The display or
  an input failed a check. It says nothing about the RAM.

## Check module combinations

With `K0_PUBLIC_KEY` set as above, check packaging from RAM-only through
`handoff` with `python3 -B tests/integration/probe_build.py "$BUILD" "$MKBOOTIMG"`.
This includes mismatched records and a cached rebuild. It leaves a `verify`
build in `out/mocha`. Rebuild with the desired modules before the next probe.

Use a pair built with both `--display` and `--read-app`. From the
repository root, run the following in the Unicorn environment.

```sh
python3 -B tests/integration/modules.py "out/probe/$NONCE" "$BUILD/zImage"
```

This rebuilds each module combination, verifies the linker map on
cache hits and runs the ARM binary with omitted devices left unmapped.
The last build restores the default modules. For a synthetic GPT label
other than APP, pass the same label as the second argument to
`tests/integration/emmc.py`.
