# SmokeMainline handoff on Mocha

One LNX contains k0, an emergency Linux zImage, its matching initramfs,
DTB and command line. APP holds the [signed plan](boot-plan.md) and
[split kits](kit-layouts.md). Updating a kit or the plan leaves LNX
unchanged. This path uses `kit.bin` v1 and `plan.bin` v1.

## Image builder

Build with a raw 32-byte Ed25519 public key. Keep the signing key on the
release host. The minimal integration ZIP omits the split reader.

```sh
make MODULES="handoff split fast-emmc" K0_PUBLIC_KEY=/path/to/public.raw \
  ZIMAGE=/path/to/emergency/zImage
```

Package `out/mocha/k0.bin` in the kernel field with the emergency Linux
inputs. Use the same profile for the emergency Linux and both APP kits.
The image builder supplies these properties under the firmware DTB's
`/chosen` node. Each line of zeros represents 32 bytes.

```dts
k0,signed-plan;
k0,boot-source = "APP", "/kernels/plan.bin";
k0,handoff = <2>;
k0,boot-result = [
    00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00
    00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00
    00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00
    00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00
];
```

Omit `k0,on-failure`. A reporting request requires the embedded fallback
and eMMC APP. An invalid request fails before storage access. A legacy
plan without the output property still works and emits no report.
The firmware must supply valid initrd bounds and the observed platform
arguments. k0 preserves the original firmware bootargs for embedded Linux.

For development add `k0,profile = "dev";`. The default is `"public"`.
The signed command in each APP descriptor must match its profile exactly.

| Profile | Signed command | Required original APP DTB /chosen |
| --- | --- | --- |
| public | `rdinit=/init fbcon=font:TER16x32 consoleblank=0 panic=10 console=tty0 quiet` | Empty |
| dev | `rdinit=/init fbcon=font:TER16x32 console=tty0 console=ttyS0,115200n8 consoleblank=0 panic=10` | Only `stdout-path = "serial0:115200n8";` |

Both profiles append exactly `mem=2006M@2048M lp0_vec=2896@0xfdfff000 androidboot.serialno=SERIAL`
using the validated firmware values. The output DTB carries the verified
kit's initramfs bounds. An incompatible command or tree rejects the kit.

## Linux result

Read 128 binary bytes from `/sys/firmware/devicetree/base/chosen/k0,boot-result`.
Validate the magic, version, length and reserved bytes. A missing property
or an untouched zero buffer supplies no result. All integers below are big
endian. A hash covers the entire named file including its signature, if any.

| Offset | Bytes | K0BR v1 |
| --- | --- | --- |
| 0 | 4 | ASCII `K0BR` |
| 4 | 1 | Version 1 |
| 5 | 1 | Actual source, 1 APP or 2 embedded LNX |
| 6 | 1 | Actual role, 0 embedded, 1 working, 2 trial |
| 7 | 1 | Reason from the table below |
| 8 | 8 | Signed plan generation |
| 16 | 32 | SHA-256 of actual kit.bin or embedded zImage |
| 48 | 32 | SHA-256 of plan.bin |
| 80 | 1 | Pending attempt number, zero without a ticket |
| 81 | 1 | Signed attempt limit |
| 82 | 1 | Requested profile, 0 public or 1 dev |
| 83 | 1 | Requested role before overrides, 0 unknown, 1 working, 2 trial |
| 84 | 4 | Watchdog period in milliseconds, zero without a ticket |
| 88 | 32 | SHA-256 of requested kit.bin |
| 120 | 8 | Reserved, all zero |

The requested source for this ABI is always a signed plan on eMMC APP.
Without a trusted selection the plan, requested role, limit, generation
and requested digest fields are zero. The actual digest still identifies
the emergency zImage. An APP handoff writes only the staged DTB. Embedded
handoff fills just the reserved property in the original tree.

| Reason | Meaning |
| --- | --- |
| 0 | Selected the requested kit |
| 1 | Local working override |
| 2 | Plan unavailable, invalid or filesystem rejected |
| 3 | Media, controller or session failure |
| 4 | Trial missing, corrupt or incompatible, working selected |
| 5 | Working also unavailable or incompatible, embedded selected |
| 6 | Automatic accounting unavailable, unsupported or invalid |
| 7 | Pending attempt consumed without confirmation |
| 8 | Watchdog unavailable or failed to arm |
| 9 | State commit or readback failed |

The final failure takes precedence. For example, a broken trial followed
by a broken working kit yields reason 5. Reason 7 establishes only that
confirmation is absent. The reset cause and health of previous boots are
unknown. A current handoff report alone cannot prove Linux started.

```python
from pathlib import Path
p = Path("/sys/firmware/devicetree/base/chosen/k0,boot-result")
r = p.read_bytes()
if len(r) != 128 or r[:5] != b"K0BR\x01" or any(r[120:]):
    raise ValueError("unrecognized k0 report")
print("source", r[5], "role", r[6], "reason", r[7], "sha256", r[16:48].hex())
if (r[5:8], r[80:82], r[83], int.from_bytes(r[84:88], "big")) == (
        bytes([1, 2, 0]), bytes([1, 1]), 2, 30000):
    ticket = r[48:80] + r[8:16] + r[80:81]
    print("pending", ticket.hex())
```

## Automatic trial model

**Mocha firmware remains read-only.** Its board composition supplies
`plan::ReadOnly`. Mode 2 selects working even with the property below.
The model supplies `AppTail`, a writable memory disk and a watchdog.
These require an explicit `k0,trial-state = "app-tail-v1";` in addition
to the result buffer, mode 2 and a signed limit of 1. Mode 1 is a manual
choice and supplies no automatic rollback after Linux entry.

The installer must reserve the final 1 MiB of APP **outside** clean ext4
when creating the filesystem. Check both GPT copies, sector bounds, 4 KiB
alignment and filesystem length. A is 1 MiB before the end of APP, B is
512 KiB before the end. Each record occupies one 512-byte sector. Never
infer spare space from unused files or reinitialize a spent plan. Publish
a new signed generation with new state under exclusive update ownership.

| Offset | Bytes | K0TRY v2, little endian |
| --- | --- | --- |
| 0 | 8 | ASCII `K0TRY` then bytes 02 00 00 |
| 8 | 8 | Plan generation |
| 16 | 3 | Limit 1, spent, confirmed |
| 19 | 5 | Zero |
| 24 | 32 | SHA-256 of plan.bin |
| 56 | 32 | Trial archive digest from the plan |
| 88 | 32 | Trial kit.bin digest from the plan |
| 120 | 8 | Sequence |
| 128 | 380 | Zero |
| 508 | 4 | IEEE CRC32 of bytes 0 through 507, as in zlib |

Only these canonical pairs with valid bindings are accepted.

| A, B sequence | State | Next decision |
| --- | --- | --- |
| 0, 0 | Both fresh (spent 0, confirmed 0) | Verify trial and prepare its complete Linux tree |
| 0, 1 | B spent (1, 0) | Working, reason 7 |
| 2, 1 | A confirmed (1, 1), B spent | Revalidate trial every boot, no ticket or watchdog |

An unknown pair selects working without repair. Before entering a fresh
trial, k0 checks watchdog availability, verifies the complete kit, rechecks
geometry and state, writes B, flushes durable media and reads both records
back. Only then can it arm a 30 s watchdog and pass the pending ticket.
A failed arm can consume the attempt. A failed transfer ends the session
and selects embedded. A known inactive watchdog or mismatched readback on
a usable device permits a working fallback.

Linux must take over the live watchdog within its period. Keep a bounded
health deadline even when servicing the watchdog. Under exclusive update
ownership, re-read and authenticate the active plan, compare its hash,
generation and attempt number with the 41-byte ticket and both trial
digests with the running kit. Require the exact pending pair, matching
modules, mounted root and required services before the deadline. Write
only A, flush and re-read both records. Reject stale, duplicate or late
confirmations. On failure allow reset without confirming. See the
[reference implementation](../src/loader/release/trial/app.rs).
A physical port still needs verified eMMC completion and cache flush,
reset routing and Linux watchdog takeover. The model cannot prove those.

## Joint model checks

Run from the k0 root on a build host with the ARM toolchain, LLVM, Unicorn,
dtc, fdtoverlay and mkfs.ext4. Use the exchanged v1 directory with
`dev/` and `public/` subdirectories containing `APP/`, `control.img`
and a common `k0-public.raw`. The independent emergency Android v0 control
must have a different initramfs and the usual Mocha firmware tree.
Set `CONTROL`, `FIXTURES` and an unused `RESULTS` path.

```sh
(cd "$FIXTURES" && sha256sum -c SHA256SUMS)
python3 -B - "$CONTROL" "$RESULTS.zImage" <<'PY'
from pathlib import Path
import sys
sys.path.insert(0, "tests/integration")
from probe_image import sections
with Path(sys.argv[2]).open("xb") as out:
    out.write(sections(Path(sys.argv[1]))[0])
PY
make MODULES="handoff split fast-emmc" K0_PUBLIC_KEY="$FIXTURES/dev/k0-public.raw" \
  ZIMAGE="$RESULTS.zImage"
python3 -B tests/integration/smoke.py "$FIXTURES" "$CONTROL" out/mocha/k0.bin
python3 -B tests/integration/app_arm.py "$FIXTURES" --output "$RESULTS"
```

The first runner checks both accepted and crossed profiles on the
firmware binary until Linux entry. The second runs the ARM loader library
with a new CPU on each boot and checks the simulated watchdog, faults and
confirmation. Pass `--image /path/to/copy-of-app-v1.img` to use an existing
64 MiB image with fresh records. It is read into memory. The outputs
`boot-result`, `spent-B` and `confirmed-A` allow byte-level comparison with
the OS implementation. No private signing key is needed for either runner.
