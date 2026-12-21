# Automatic boot trials

## Selection on Mocha

A [signed plan](boot-plan.md) can select a split kit on disk. A working
override takes precedence over either trial mode. Mode 2 always chooses
working on Mocha. The board has no writer for automatic trial state.
An unusable trial falls back to the signed working kit in the same
healthy session. If working fails, k0 uses the embedded path or stock
recovery. A storage transport error ends selection immediately.

## APP tail model

The [ARM test](../tests/integration/app_arm.py) creates both console
profiles, temporary signed kits and a memory-backed disk. The
[single-attempt model](../src/loader/release/trial/app.rs) uses two
[K0TRY v2 records](#app-tail-v1-records) outside ext4 in the final 1 MiB
of APP. It verifies
that the loader commits the attempt before arming the watchdog and
that only a timely confirmation for the running kit changes the next
boot. Mocha stays read-only even with `k0,trial-state = "app-tail-v1";`.

The model supplies the allowed GPT label and watchdog period together.
The request and signed plan must both match that label. A second model
uses `OS-B` and 12 seconds. The legacy K0BR v1 request cannot describe
that source and is rejected before I/O. With K0BR v2 the test checks
the entire selection path on a synthetic disk, including the attempt
debit, watchdog registers, exact ticket bytes and confirmation.
The Tegra124 timer accepts whole seconds from 1 through 255. The model
checks this before admitting a pending attempt. An unsupported period
leaves both records intact.

Use the [split test inputs](../tools/mocha/README.md#split-kit-model),
LLVM, LLD and a plain Android v0 RAM control image with a distinct initramfs.

```sh
python3 -B tests/integration/app_arm.py "$CONTROL"
```

### app-tail-v1 records

This is the on-disk format shared by an installer, the loader and a
Linux health service. `app-tail-v1` names the placement of the records.
Each record is `K0TRY` version 2. In this repository only the test model
writes them.

Run the host checks for K0TRY v2 with Rust and Cargo, Python 3,
OpenSSL 3.0 or newer with Ed25519 support and `mkfs.ext4` (e2fsprogs).
The tests use disposable images.

```sh
make MODULES=trial-model host-test
```

#### Placement

The port names the partition, APP on Mocha, and the signed plan must
name the same one. Sectors are 512 bytes. For a partition of `N` sectors
the two records are:

| Record | Sector in the partition | Offset from the end of the partition |
| --- | --- | --- |
| A | `N - 2048` | 1 MiB |
| B | `N - 1024` | 512 KiB |

Each record fills one sector. The loader reads and writes no other
sector of the final 1 MiB. The records are usable only when all of the
following hold. They are checked before the pair is read and again
before a record is written.

- `N - 2048` is greater than 2.
- The absolute sector `partition_start + N - 2048` is a multiple of 8.
  The tail therefore starts on a 4096-byte boundary.
- An ext4 filesystem starts with the partition and ends at or before
  sector `N - 2048`. The upper 32 bits of its block count are zero.
- The filesystem passes the checks of the
  [ext4 reader](../src/fs/ext4.rs). Among other things it is marked
  clean and needs no journal replay.

Only a mode 2 plan uses the records. If the plan is readable but the
tail is unusable or the attempt limit differs from 1, k0 skips the
trial and verifies working. If the filesystem needs journal recovery,
k0 cannot read the plan or either kit. It follows the configured
[recovery path](boot-plan.md#release-and-installation) before reading
the records (K0BR v2 reason 10, v1 reason 2 on embedded handoff).

#### Record layout

Integers are little endian.

| Offset | Bytes | Content |
| --- | --- | --- |
| 0 | 8 | ASCII `K0TRY`, version byte 2, two zero bytes |
| 8 | 8 | Plan generation, the same bytes as at plan offset 8 |
| 16 | 1 | Attempt limit, 1 |
| 17 | 1 | Spent attempts |
| 18 | 1 | Confirmed flag |
| 19 | 5 | Zero |
| 24 | 32 | SHA-256 of all 576 bytes of the signed plan |
| 56 | 32 | SHA-256 of the trial ZIP, from plan offset 448 |
| 88 | 32 | SHA-256 of the trial kit manifest, from plan offset 480 |
| 120 | 8 | Sequence |
| 128 | 380 | Zero |
| 508 | 4 | CRC-32 of bytes 0–507 |

The CRC is the zlib CRC-32: reflected polynomial `0xedb88320`, initial
value and final XOR `0xffffffff`. The plan digest binds a record to one
signed [plan](boot-plan.md#wire-format), including its signature. The
two trial digests identify the kit. The manifest is `kernel-manifest.bin`
for a version 2 plan and `kit.bin` for version 1.

A record is in one of three phases.

| Phase | Byte 17 | Byte 18 | Sequence |
| --- | --- | --- | --- |
| fresh | 0 | 0 | 0 |
| spent | 1 | 0 | 1 |
| confirmed | 1 | 1 | 2 |

A reader builds the expected bytes for the current plan and compares all
512. A record with a valid CRC and any other difference is invalid.

#### Valid pairs

| A | B | Meaning | Automatic selection |
| --- | --- | --- | --- |
| fresh | fresh | Attempt available | Trial after verification and debit. Without a ready watchdog, working with reason 8 |
| fresh | spent | Attempt consumed, not confirmed | Working, reason 7 |
| confirmed | spent | Trial confirmed | Trial after verification, without a ticket or watchdog |

A pending attempt also needs a [boot report](boot-plan.md#boot-report)
to carry its ticket. Without one the loader selects working and leaves
the records alone. A trial that fails verification consumes nothing.
Every other pair is invalid and selects working with reason 6. The
sequence follows from the phase. It does not choose between the copies:
A only ever holds fresh or confirmed, B holds fresh or spent.

#### Initialization

The loader never creates or repairs records. An installer owns this
order under exclusive update ownership, with no concurrent health
service.

A new trial takes two signed plans with the same new generation. The
checkpoint selects only the currently accepted kernel as its working
kit. The final plan keeps that working kit and adds the trial.

1. Install the kits and their modules and verify them. Keep both plans
   unpublished.
2. [Publish](boot-plan.md#release-and-installation) the checkpoint and
   read it back. From here no record can grant an attempt, and the
   accepted kernel stays selectable.
3. Confirm the placement conditions above. Write the final plan's fresh
   record to A, then to B, through the APP block device. Flush the device
   cache after each write. Read both sectors back from the medium and
   compare all 512 bytes.
4. Publish the final plan and read it back.

Start only when the old trial plan is confirmed or its attempt is spent,
or when the old plan has no trial and both sectors are zero. Do not
overwrite an unused attempt or unrecognized content. Do not offer a
kernel again after its attempt was not confirmed.

After an interruption, resume only the same two plans. Record them and
the two old sectors durably before step 2. Each sector must still hold
its old or its new content, with B new only if A is new. Never write
fresh records once the final plan was published. That would return a
consumed attempt.

#### Debit and confirmation

The loader debits an attempt after the trial kit is verified and staged:

1. Repeat the placement checks and require the pair fresh, fresh.
2. Write the spent record to B and flush.
3. Read both records and require fresh, spent.
4. Arm the watchdog and verify that it runs. Only then enter Linux.

A failed check or a readback mismatch selects working with reason 9. A
storage error during a write, flush or read ends the session. A watchdog
that is confirmed off after a failed start selects working with reason
8. The attempt stays consumed.

The health service confirms under exclusive update ownership:

1. Require a healthy system before the deadline.
2. Read the active plan again and verify its signature.
3. Require the 41-byte ticket of this plan with attempt 1. It holds the
   plan digest, the generation in big endian and the attempt number.
4. Require the running kit to match both trial digests.
5. Repeat the placement checks and require the pair fresh, spent.
6. Write the confirmed record to A, flush, read both records and require
   confirmed, spent.

#### Power loss

| Power lost | Pair at the next boot | Automatic selection |
| --- | --- | --- |
| Before the debit changed B | fresh, fresh | Trial, the attempt remains |
| While writing B | fresh, damaged | Working |
| After B is durable | fresh, spent | Working |
| While writing A during confirmation | damaged, spent | Working |
| After A is durable | confirmed, spent | Trial |

A damaged pair stays damaged until it is initialized for a new plan.
The format assumes that writing one sector leaves the other record
intact and that flush is honest. It does not detect a replay of both
records together with their plan.

#### Reference records

`tests/vectors/k0try-v2` holds a plan signed with a test-only key, its
public key and the fresh, spent and confirmed sectors for that plan.
[The encoder](../tests/k0try_vectors.py) builds them from this section
without product code. [The test](../tests/k0try.rs) compares the loader
with these bytes, including every invalid pair and every changed byte.

```sh
python3 -B tests/k0try_vectors.py
```

### Watchdog handoff in the ARM model

After the durable write and readback, the [Tegra124 driver](../src/drivers/watchdog/tegra124.rs)
programs simulated TMR5 and WDT0 registers. It requires exclusive access
to an idle pair. A rejected configuration consumes the attempt and allows
working only after verifying that the pair is inactive. An ambiguous
START stops the model before either OS can run.

| Register | Expected value at handoff |
| --- | --- |
| TMR5 PTV | `0xc003d090` (periodic, reload 250000) |
| WDT0 CFG | `0x81e5` (source 5, period 30, PMC2CAR reset) |
| WDT0 STATUS | bit 0 set (enabled) |

The OS should issue START immediately after checking the pending report
and live registers. The 30000 ms in K0BR is a nominal period measured
from START in k0. Time spent entering Linux consumes that budget.
A ping restarts the watchdog counter and leaves the health deadline intact.

The [timing test](../tests/integration/watchdog.py) uses Tegra K1 TRM
DP-06905-001 v03p §§7.7–7.10. At 1 MHz the timer ticks every 250001 µs.
The fourth expiration occurs on tick 120. The model varies the phase of
the first tick, checks an early and a last-tick ping, and rejects a ping
at reset. It does not execute Linux or measure the hardware reset path.

## Host-selected RAM images

The operator [selects one role](../tools/mocha/README.md#manual-kit-selection)
when packaging a temporary RAM image. k0 verifies the selected kit and
reads storage without writing to it. A rejected kit starts the embedded
USB kernel. A hang can require a manual reset. Returning to the working
kit requires booting its RAM image. The device stores no selection,
attempt count or confirmation.

Both roles in `kits.toml` use the same format and distinct directories.

| Format | `sha256` | `kit_sha256` |
| --- | --- | --- |
| ZIP | SHA-256 of the entire original `kernel.zip` | Omitted |
| Split | SHA-256 of the ZIP used to produce this kit | SHA-256 of all 512 bytes of the signed `kernel-manifest.bin` |

The ZIP digests must differ between `working` and `trial`. Two descriptions
of one ZIP cannot stand in for two releases. Split roles also require
distinct descriptor digests. The [descriptor](kit-layouts.md#kernel-manifest-v1)
signature covers the first 448 bytes. The descriptor digest covers those
bytes **and** the 64-byte signature. For split kits, k0 compares the
trusted ZIP digest to the value in the signed descriptor. It reads the
three files directly without opening the ZIP.

## Earlier K0STATE experiment on a synthetic disk

This experiment uses `K0TRY` version 1 in its own partition. It is not
the [app-tail-v1 format](#app-tail-v1-records). Neither reader accepts
the other's records.

The [policy model](../tests/trial.rs) exercises decisions and deadlines.
The [loader implementation](../src/loader/release/trial/mod.rs) uses a
`StateIo` device. Only tests provide one. The ARM test starts a new CPU
with the surviving disk bytes after each simulated interruption.

Use a 32-byte release public key, the ARM Rust target, LLVM tools, LLD
and Python with Unicorn installed.

```sh
export K0_PUBLIC_KEY=/path/to/public.raw
make MODULES=trial-model host-test
python3 -B tests/integration/trial_arm.py
```

The first and last sectors of a dedicated synthetic GPT partition
`K0STATE` hold two 512-byte records. Initialization requires two zeroed
sectors. Bytes 0–7 contain `K0TRY`, version 1 and two zeros. Bytes 8–18
hold the little-endian generation, limit, spent count and confirmed flag.
Bytes 24–119 hold SHA-256 digests of the entire signed plan, trial ZIP
and trial descriptor in order. Other bytes through 507 are zero. Bytes
508–511 hold the little-endian CRC32 of the preceding 508 bytes.

### Decisions and owners

| Event | Writer | Durable effect |
| --- | --- | --- |
| Install a verified pair | Installer | Create a fresh plan with zero spent attempts. Retain the old working kit and its modules. |
| Prepare a trial | k0 | Increase the spent count once before the watchdog is armed and before Linux entry. |
| Reset before confirmation | None | A spent attempt stays spent, regardless of reset cause. |
| Confirm the current trial | Linux health service | Mark that exact attempt confirmed. Future automatic boots select that release. |
| Manually boot the old working kit | None | Bypass automatic selection for one boot. Leave both records unchanged. |

A trusted plan identifies the installation epoch, the digest or digest
pair for each role and the attempt limit. Reinstalling the same bytes
must allocate a fresh epoch. The model uses two attempts as an example.
Each record binds the plan digest to a spent count and confirmation bit. Changing either role's `kit_sha256` invalidates the
previous records even when both copies agree and both ZIPs are unchanged.

### Boot and confirmation

1. An explicit working request takes precedence. Automatic selection
   requires two matching valid records for the trusted plan. On missing,
   inconsistent or stale state, choose the original working kit. Never
   reset the count as a side effect of reading it.
2. A confirmed trial is now the automatic choice. Otherwise an exhausted
   budget or unavailable watchdog selects the working kit. Every selection
   still goes through signature, digest, compatibility and RAM checks.
   If verification fails, use the embedded recovery path.
3. For an eligible trial, finish verification and staging, then commit
   the incremented count. Wait for durability and read back both copies.
   Arm the watchdog and verify that it is running. An uncertain commit
   or failed arm prevents entry. The loader returns an error requiring independent
   recovery. A failed arm can consume an attempt.
4. The loader serializes a 41-byte ticket for a pending trial. It holds
   the plan hash, big-endian generation and spent count. Mocha does
   not yet publish it under `/chosen`. Linux must compare it
   with the current pending record and the running kit. For a split
   trial, the running kit must match both `sha256` and `kit_sha256`.
   The health service checks the expected kernel release, matching
   modules, root filesystem and required services before confirming. Neither a k0
   marker nor opening a watchdog proves that this succeeded.
5. The health service commits confirmation once before handing normal
   watchdog maintenance to the system. Expired, repeated, wrong-kit and
   unhealthy reports cannot promote the trial. A normal reboot before
   confirmation has the same cost as a watchdog reset.

The model uses ten abstract ticks as its confirmation deadline. A board
needs a measured deadline and a timer that spans the handoff. A hang
that stops watchdog servicing should cause a reset. A stalled service
can leave the scheduler and watchdog feeder running. The feeder must
stop at the deadline unless the health check has completed. Suspend
during a pending trial would also need explicit handling.

### Interrupted writes

The model requires two independently durable copies. Commit the first,
flush, commit the second, flush, then verify both. A torn or unreadable
copy decodes as invalid. No automatic repair runs during boot.

| Power cut | State seen at restart |
| --- | --- |
| Before the first change | Old decision. No new trial was entered. |
| During either write or between copies | Missing or disagreeing records select working. |
| After both flushes, before readback | New decision. A debit can survive without a jump. |
| After entry, before confirmation | Debit retained. The next boot uses the remaining budget. |
| After confirmation is durable | Automatic choice is the confirmed kit. |

This trades availability for a bounded number of starts. A damaged pair
requires explicit repair from a known working environment. The installer
must preserve the old kit until the next complete plan is durable. The
model assumes one writer at a time, independent failures and trustworthy
flushes. It cannot detect coordinated replay of both copies or establish
physical eMMC write guarantees.

### Before enabling on a board

- Establish a trusted source for the plan, a per-boot ticket transport
  and a way to verify the running release. The model passes these values
  directly and assumes a trusted Linux confirmation service.
- Choose storage with independent failure domains, versioned records,
  integrity checks and enforceable write ordering. Exercise interrupted
  writes and recovery on disposable copies before considering device I/O.
- Measure watchdog expiry on the board through k0, early Linux and
  userspace takeover. Test a stalled boot and a live feeder with a failed
  health service. Verify that the next reset really returns to selection.
  A temporary RAM boot cannot prove the next reset re-enters k0.
- Keep a working recovery path independent of the trial state. Verify
  the two module sets can coexist and that updates preserve k0.
