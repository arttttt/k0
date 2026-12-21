# Signed split-kit selection

Build with a raw 32-byte Ed25519 public key and an embedded fallback kernel.

```sh
make MODULES="handoff split" K0_PUBLIC_KEY=/path/to/public.raw \
  ZIMAGE=/path/to/zImage
```

Package `out/mocha/k0.bin` with the fallback initramfs and DTB. Set the
following properties under the firmware DTB's `/chosen` node.

```dts
k0,signed-plan;
k0,boot-source = "APP", "/kernels/boot-plan.bin";
k0,handoff = <2>;
```

The default fallback is embedded Linux. To request [stock fastboot](mocha.md#stock-fastboot-recovery)
on failure, add `k0,on-failure = "bootloader";`. See [console profiles](mocha.md#console-profiles)
for UART. Do not mix the plan with manifest, version, probe or digest
properties. The reader detects the filesystem on the selected partition.

## Files and compatibility

`boot-plan.bin` is the signed selection policy for a partition. It names
the working and optional trial directories and pins both manifests. Its
path comes from the incoming tree and can be changed independently.
`kernel-manifest.bin` describes **one** kernel version, command line,
three files and their hashes. See the [512-byte layout](kit-layouts.md#kernel-manifest-v1).

| Signed plan | Required file in each directory | Signer |
| --- | --- | --- |
| K0PLAN v2 | `kernel-manifest.bin` | `tools/boot_plan.py` |
| K0PLAN v1 | `kit.bin` | Add `--legacy` |

The signed version selects exactly one name even if both files exist.
The manifest bytes and signature format stay unchanged. Existing v1
plans at `/kernels/plan.bin` remain valid. For migration, deploy a
compatible k0 first, install both new manifests alongside the old ones,
sign the v2 plan and switch the incoming path together with any
`.working` override. Keep the v1 files until the old boot path is retired.
The report version is independent of the plan version.

## Release and installation

Prepare split kits in distinct immutable directories on the release
host. Keep the signing key there. For a first installation omit `--trial`.
The release signer verifies both descriptors and their three files before
publishing. The installer copies the resulting file without the key.

```sh
python3 tools/boot_plan.py staging staging/kernels/boot-plan.bin \
  --key /private/release.pem --generation 7 --partition APP \
  --working /kernels/kernel-1 --trial /kernels/kernel-2
```

Keep APP clean and read-only during ordinary boots. Install the new kit
and its matching modules first. Keep the previous working kit and its
modules intact. Publish the entire plan last using a temporary sibling,
file sync, readback, atomic rename, then parent directory sync. Unmount
cleanly. A failure after rename can expose the new plan. Both plans must
name the same known-good working kit during a trial installation.
A filesystem requiring journal replay is refused. Use recovery to repair
it before enabling another boot. k0 never replays a journal.

A signed manual trial stays selected until the operator changes the plan
or creates `/kernels/boot-plan.bin.working` on APP from recovery. Put
`working` followed by a newline in that file, sync and unmount. Its mere
presence favors working. Remove it only to resume a signed manual trial.
Anyone who can remove this marker can reselect the signed trial. Publish
a working-only plan when this is undesirable. The working override skips
the trial files. Manual mode never reads mutable attempt records.

If trial is absent, invalid or incompatible, k0 verifies working from
the same authenticated plan in the current session. A bad working kit,
an invalid plan or a transport error leads to the configured recovery.
No second kit is read on a failed storage session. A manual trial that
hangs after entry remains selected until the operator changes the plan
or sets the override.

## Wire format

All integers are little endian. Text fields are printable ASCII with a
required NUL followed by zero padding. The Ed25519 signature covers the
first 512 bytes. The entire file must be exactly 576 bytes.

| Offset | Bytes | Meaning |
| --- | --- | --- |
| 0 | 8 | `K0PLAN`, version byte (1 or 2), byte 0 |
| 8 | 8 | Nonzero generation allocated by the release owner |
| 16 | 2 | Mode and attempt limit |
| 18 | 6 | Zero |
| 24 | 32 | Device |
| 56 | 32 | System |
| 88 | 40 | GPT label matching the request |
| 128 | 192 | Working role |
| 320 | 192 | Trial role or all zero |
| 512 | 64 | Signature |

Each role contains a 64-byte absolute directory, a 64-byte kernel version,
32-byte original ZIP SHA-256 and 32-byte signed kernel-manifest.bin SHA-256. Mode 0
has only working. Mode 1 selects trial with the local override above.
Both require limit zero. Mode 2 requires a nonzero limit and two roles.
It selects working on Mocha until durable records and watchdog handoff
are proven. A generation identifies a plan. Without a trusted monotonic
counter a writer on APP can replay an older signed plan.

Run `tests/integration/split_kit.py BUILD --control CONTROL --plans-only`
with the same fixture environment as the split test. The main cases keep the ARM image and incoming request fixed while the
disk changes. The final cases reuse the k0 payload with a plan at
`OS-B` → `/boot/next`, with and without K0BR v2. They check both
manifest layouts and reject a v1/v2 name mismatch.

## Boot report

Reserve an all-zero byte array in the firmware `/chosen/k0,boot-result`
property. The exact length selects the format. Omit the property for no
report. Both versions require signed-plan mode with embedded fallback.
Do not set `k0,on-failure` with a report.

| Request | Output |
| --- | --- |
| 176 zero bytes (44 cells) | K0BR v2 for any supported medium and GPT label |
| 128 zero bytes (32 cells) | K0BR v1 for eMMC APP only |

Upgrade k0 and OS readers **before** switching to 176 bytes. Older
firmware stops in `wfi` on this request, before it can start even the
embedded Linux image. A new k0 continues to emit v1 for
existing 128-byte images. Wrong sizes, nonzero bytes and duplicate
properties are errors. There is no implicit downgrade.

On disk handoff k0 writes the selected kit's Linux tree. On embedded
fallback it fills the original property. Read either with
[`tools/k0br.py`](../README.md#read-a-boot-report). Integers are big endian.
Hashes include signatures. An all-zero buffer means no report.

| Offset | Bytes | K0BR common fields |
| --- | --- | --- |
| 0 | 4 | ASCII `K0BR` |
| 4 | 1 | Version 1 or 2 |
| 5 | 1 | Actual source, 1 disk or 2 embedded RAM (v1 names them APP and LNX) |
| 6 | 1 | Actual role, 0 embedded, 1 working, 2 trial |
| 7 | 1 | Reason from the table below |
| 8 | 8 | Signed plan generation |
| 16 | 32 | SHA-256 of actual kernel-manifest.bin or embedded zImage |
| 48 | 32 | SHA-256 of boot-plan.bin |
| 80 | 1 | Pending attempt number, zero without a ticket |
| 81 | 1 | Signed attempt limit |
| 82 | 1 | Requested profile, 0 public or 1 dev |
| 83 | 1 | Requested role before overrides, 0 unknown, 1 working, 2 trial |
| 84 | 4 | Watchdog period in milliseconds, zero without a ticket |
| 88 | 32 | SHA-256 of requested kernel-manifest.bin |
| 120 | 8 | Reserved, all zero |

K0BR v2 appends the requested plan location. On embedded fallback this
location still identifies the attempted storage request. Byte 5 always
identifies the actual handoff. The location is diagnostic input from
the request and cannot authorize a write or establish a valid plan.

| Offset | Bytes | K0BR v2 extension |
| --- | --- | --- |
| 128 | 1 | Requested medium, 1 eMMC or 2 SD |
| 129 | 1 | GPT label length in bytes, 1 through 36 |
| 130 | 36 | ASCII letters, digits, dot, underscore or hyphen, zero padded |
| 166 | 10 | Reserved, all zero |

Without a trusted selection the generation, plan hash, limit, requested
role and requested hash are zero. A transport failure terminates selection. A failed trial state commit
retains reason 9 if transport fails during commit or while subsequently
reading the working kit. Reason 2 requires
no authenticated plan, reason 5 requires an authenticated plan, and
reasons 6 through 9 require a trial with a nonzero attempt limit.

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

For a pending attempt, concatenate bytes 48–79, 8–15 and 80 in that
order to obtain the 41-byte ticket. Reason 7 indicates a missing
confirmation. The reset cause is unknown.
