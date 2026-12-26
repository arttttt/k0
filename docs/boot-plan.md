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
Run the signer from the checkout with its sibling `kit_format.py`.
Before publishing it verifies both signed descriptors, their canonical
fields and the three files for each role. The combined limit is 20 MiB
per kit. The input DTB may occupy up to 2032 KiB, leaving 16 KiB for
handoff edits within the 2 MiB tree limit. A rejected input leaves the
installed plan untouched. Board compatibility and Linux image checks
remain the responsibility of k0. The installer copies the resulting file without the key.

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
The installer must unmount APP cleanly before publishing a bootable
system. A running system must keep APP unmounted or read-only during
a trial. A reset during a writable mount can leave ext4 requiring
journal recovery. In that case even a durable spent record cannot make
the plan readable. k0 refuses the filesystem before inspecting trial
state. If the superblock sets `needs_recovery`, embedded Linux receives
reason 10 in K0BR v2. A bootloader
recovery request still returns to the bootloader instead. k0
cannot promise working or reason 7. Repair the volume offline before
retrying. k0 never replays a journal.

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

## Admission and timeouts

The port gives plan selection the remaining transfer time and the
current link rate. Mocha allows 58 seconds for work and reserves two
seconds for cleanup. Identification and retries share the same starting
time. The separate verification timeout for a detached download does
not extend a live session.

A signed plan names manifests without stating payload lengths. Before
reading a candidate, k0 budgets the full 20 MiB allowed by the format at
the negotiated bit rate, plus one second per kit for verification. A
trial must leave room for working. A pending attempt also requires two
seconds for the debit. These are minimum admission margins. They cannot
guarantee that PIO or hashing will finish in time. k0 checks the clock
during reads and hashing, before trying working and again before debit.
If only working fits, k0 skips an incompatible manual or confirmed
trial (reason 4), or skips a pending debit (reason 6). When even working
does not fit, k0 chooses recovery with reason 3. No new debit is issued
on either path. An indeterminate watchdog start stops execution. An armed
watchdog also blocks fallback if card teardown fails.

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

For a K0BR v2 report, reserve exactly 176 zero bytes (44 cells) in
the firmware property `/chosen/k0,boot-result`. Omit the property to
boot without a report. A report requires signed-plan mode with embedded
fallback. It conflicts with `k0,on-failure`.

Any other length, nonzero data or duplicate property stops entry before
either kernel can run. When updating an existing image, check the
[package contract](integration.md#boot-report-contract) before replacing k0.

On disk handoff k0 writes the selected kit's Linux tree. On embedded
fallback it fills the original property. Read either with
[`tools/k0br.py`](../README.md#read-a-boot-report). Integers are big endian.
Hashes include signatures. An all-zero buffer means no report.

| Offset | Bytes | K0BR v2 fields |
| --- | --- | --- |
| 0 | 4 | ASCII `K0BR` |
| 4 | 1 | Version 2 |
| 5 | 1 | Actual source, 1 disk or 2 embedded RAM |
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

The report includes the requested plan location. On embedded fallback this
location still identifies the attempted storage request. Byte 5 always
identifies the actual handoff. The location is diagnostic input from
the request and cannot authorize a write or establish a valid plan.

| Offset | Bytes | Requested location |
| --- | --- | --- |
| 128 | 1 | Requested medium, 1 eMMC or 2 SD |
| 129 | 1 | GPT label length in bytes, 1 through 36 |
| 130 | 36 | ASCII letters, digits, dot, underscore or hyphen, zero padded |
| 166 | 10 | Reserved, all zero |

Without a trusted selection the generation, plan hash, limit, requested
role and requested hash are zero. With a trusted plan all three identities
(generation, plan hash and requested hash) are present. Only a requested
trial can have a nonzero limit. For a disk handoff the actual hash
identifies the requested manifest on success and a distinct working
manifest on fallback. Embedded handoff identifies the embedded kernel.

| Reason | Requested role | Limit | Actual role | Meaning |
| --- | --- | --- | --- | --- |
| 0 | Working or trial | As signed | Requested | Successful selection |
| 1 | Trial | As signed | Working | Local override |
| 2 | Unknown | 0 | Embedded | Invalid firmware arguments, RAM banks that differ from the memory controller window, missing or unusable initrd range, unavailable staging RAM, unavailable plan or rejected filesystem |
| 3 | Any, including unknown | As signed or 0 | Embedded | Media, controller, cleanup or session budget failure |
| 4 | Trial | As signed | Working | Trial missing, corrupt, incompatible or over budget |
| 5 | Working or trial | As signed | Embedded | Working missing, corrupt or incompatible |
| 6 | Trial | Positive | Working | Automatic accounting unavailable, invalid or over budget |
| 7 | Trial | Positive | Working | Attempt consumed without confirmation |
| 8 | Trial | Positive | Working | Watchdog unavailable or confirmed inactive |
| 9 | Trial | Positive | Working or embedded | State write, flush or readback failed |
| 10 | Unknown | 0 | Embedded | Plan filesystem requires journal recovery |

The last failure wins. A transport error during commit terminates the
session with reason 9. A comparison failure with usable media may still
select working with reason 9. A subsequent working I/O or close failure
replaces that reason with 3. Rejected working content replaces it with 5.
A pending ticket requires reason 0, actual trial, a positive attempt no
larger than the signed limit and a nonzero watchdog period. Both fields
are zero otherwise. Run `make host-test` to check the external decoder.
The ARM trial suite also decodes reports emitted by the Rust producer.

For a pending attempt, concatenate bytes 48–79, 8–15 and 80 in that
order to obtain the 41-byte ticket. Reason 7 indicates a missing
confirmation. The reset cause is unknown.
