# Signed split-kit selection

The port supplies a trusted public key and an absolute plan path. Build
with `MODULES="handoff split fast-emmc"`. The firmware DT needs only
these properties under `/chosen` for this path.

```dts
k0,signed-plan;
k0,boot-source = "APP", "/kernels/plan.bin";
k0,handoff = <2>;
k0,on-failure = "bootloader";
```

The last property selects [stock fastboot](mocha.md#stock-fastboot-recovery).
Omitting it keeps embedded Linux as the fallback. See the
[SmokeMainline handoff](smoke-handoff.md) for reporting and profiles. Do not mix the
plan with manifest, version, probe or digest properties. The storage
layer detects the filesystem. The reader never searches other partitions.

## Release and installation

Prepare split kits in distinct immutable directories on the release
host. Keep the signing key there. For a first installation omit `--trial`.
The release signer verifies both descriptors and their three files before
publishing. The installer copies the resulting file without the key.

```sh
python3 tools/boot_plan.py staging staging/kernels/plan.bin \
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
or creates `/kernels/plan.bin.working` on APP from recovery. Put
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
| 0 | 8 | `K0PLAN`, byte 1, byte 0 |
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
32-byte original ZIP SHA-256 and 32-byte signed kit.bin SHA-256. Mode 0
has only working. Mode 1 selects trial with the local override above.
Both require limit zero. Mode 2 requires a nonzero limit and two roles.
It selects working on Mocha until durable records and watchdog handoff
are proven. A generation identifies a plan. Without a trusted monotonic
counter a writer on APP can replay an older signed plan.

Run `tests/integration/split_kit.py BUILD --control CONTROL --plans-only`
with the same fixture environment as the split test. The ARM image and
incoming request stay fixed while the disk changes.
