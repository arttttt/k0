# Temporary RAM boot on Xiaomi Mi Pad

Use an ARM32 Linux test build with a standalone initramfs and USB CDC ACM
control. The probe expects a trusted firmware entry in privileged ARM state
with the MMU and data cache off. The payload must be 8-byte aligned and
within the first 128 MiB of DRAM. The stack occupies 4 KiB below the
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

Both active checks imply `--trace`. They can be used together. Before
booting, run the register models for the enabled checks. The eMMC model
checks the command sequence and controller cleanup on success and on a
simulated error during EXT_CSD.

```sh
python3 tools/mocha/probe.py "$BUILD" "$MKBOOTIMG" --display --read-emmc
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
only. It does not validate a partition table or load Linux from eMMC.

The `k0.trace` line contains zero-based hexadecimal fields. Dashes mean
that the corresponding measurement was skipped.

| Slots | Contents |
| --- | --- |
| 0–6 | Clock gates L, reset L, gates H and U, power domains, SDMMC4 source, start time in microseconds |
| 7–11 | SDHCI present state, host/power, clock, interrupt status, vendor clock |
| 12–19 | Display command, power, state access, state control, window selector, outputs, active size, background |
| 20 | Time after display checks |
| 21–25 | Read success (1), last command (11 hex for CMD17), interrupt status, card response, sector count |
| 26–29 | Final present state, clock, end time, initial auto-command status and host control 2 |
| 30–34 | Enabled window mask, two active colors, restore success (1), last display stage (3 for both holds) |

A successful display check requires physical confirmation as well as
register readback. The USB connection may take several extra seconds
to appear because the color holds happen before Linux starts.
