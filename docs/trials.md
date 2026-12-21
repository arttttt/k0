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
K0TRY v2 records outside ext4 in the final 1 MiB of APP. It verifies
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

### Watchdog handoff in the ARM model

After the durable write and readback, the [Tegra124 driver](../src/drivers/watchdog/tegra124/handoff.rs)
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

### Watchdog experiment

The optional `wdt-probe` module isolates a reset experiment from normal
boots. On Mocha the first observed USB identity after a temporary RAM
test was Mi Pad Charging. USB observation alone does not establish
whether the watchdog expired, when reset occurred, which path caused it,
or whether Linux can take over servicing. Keep automatic trials disabled.

The experiment and the trial model share one
[register map](../src/drivers/watchdog/tegra124/mod.rs) and have separate
contracts. The [handoff](../src/drivers/watchdog/tegra124/handoff.rs)
passes a running counter to the OS. The
[experiment](../src/drivers/watchdog/tegra124/diagnostic.rs) never enters
an OS. It may send one more START between one and two seconds after the
first and waits nine seconds for the reset, which is due three seconds
after the last START. Each refuses a timer or watchdog which is in use.
The model tests check this arithmetic, not the reset path of the board.
