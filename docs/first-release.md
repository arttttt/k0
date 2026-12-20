# First usable k0 release

**Status: development.** The current RAM images are test inputs.
Keep the existing boot image in LNX. The current Manager can still replace
LNX during a kernel update.

The first supported configuration is a Xiaomi Mi Pad (Mocha) with stock
early firmware, eMMC and an existing SmokeMainline Debian installation.
The owner should be able to start Linux from power-off without a host,
install a kernel update, recover a working system and remove k0.
An independent computer and stock fastboot remain available for repair.
No UART is required for acceptance.

## What must work

| Step | Observable result | Current evidence and missing work |
| --- | --- | --- |
| Prepare a kernel | One release supplies a signed catalog, the unchanged ZIP and a signed descriptor for the same kernel, ramdisk, DTB and modules. | [Offline publisher test](kit-layouts.md#reproduce) uses temporary keys. Require the same checks against the chosen candidate. |
| Install | Validate the board, layout, power, recovery path and available space. Save and verify the original LNX image off-device before replacing it. Read back the installed image. | Installation and removal need rehearsal on copies. No persistent install is approved by a RAM boot. |
| Start | A cold boot with no cable starts the selected kernel, its DTB and its initramfs from APP. The installed modules match the running kernel. | The [USB control](../tools/mocha/README.md#signed-release) ran on Mocha. The [full kit](../tools/mocha/README.md#full-kit-handoff) ran on the ARM model. Selection is still fixed at packaging time. |
| Update | Manager authenticates both records, stages an inactive kit, retains both module trees and verifies readback before publishing the new selection. LNX stays byte-identical. | Manager currently writes LNX. It needs a k0 path and interruption tests. Unrecognized or incomplete k0 state must stop the update. |
| Recover | With a missing or damaged trial, the previous working kit remains selectable. A hung trial consumes a bounded attempt. Linux can confirm only its own healthy boot. | [Trial policy](trials.md) runs in host tests. Durable selection, watchdog operation and Linux confirmation still need implementation and hardware proof. |
| Remove | Restore the saved LNX image for this device, verify it byte for byte and boot the previous system. | Rehearse on copies, then exercise the complete path on the test tablet. |

## Candidate contents

The following is the proposed distribution for the first candidate.
The current RAM packer does not produce this bundle.

| File | Purpose |
| --- | --- |
| `k0-mocha.img` | Firmware-loadable LNX image with a release key and recovery behavior. Never flash the raw `k0.bin`. |
| `install`, `restore` | Device-specific preflight, backup, readback and restoration tools. |
| `INSTALL.md`, `RECOVERY.md` | Supported versions, power and storage requirements, stock fastboot entry, installation and removal procedures. |
| `release.json`, `SHA256SUMS`, `SHA256SUMS.sig` | CalVer, board, source revision, features, compatible Manager and kernel releases, and signed checksums for the delivery files. |

Obtain the matching Manager and initial working kernel separately. The
kernel release supplies `latest.json`, `kit.bin` and `kernel.zip`. Only
the verified descriptor, `zImage`, `initramfs.cpio.gz` and `board.dtb`
belong in the selected kit directory. Retain the matching module tree.
The original LNX backup and its device identity and checksum are private
per-device outputs of installation. Never distribute them with the release.

## When no kit can boot

The RAM probe currently starts an embedded USB test kernel on a failed
read or verification. The installed candidate must have an independent
route to stock fastboot or recovery when APP is unreadable, the selection
is invalid or neither kit verifies. It must work without Linux, a usable
display or files on APP. Reject a candidate that enters a reset loop,
starts an unverified kit or exposes a diagnostic shell. Demonstrate the
hardware recovery action before replacing LNX.

## Candidate checks

1. **Trust and selection.** Use the release verification key and a clean
   CalVer build. Record the source revision, enabled modules, supported
   firmware, expected kernel version and SHA-256 of every delivered file.
   Production images must exclude test keys, debug shells and probe
   initramfs payloads. Validate the selected directory, generation and
   both digests. A missing catalog entry or incompatible peer cannot
   authorize an LNX update on a k0 device.
2. **Failure before Linux.** Inject interrupted writes and read errors
   while updating each kit component, installed modules and selection
   state. Check both old and new bytes after restart. A failed trial must
   leave the previous working kit and an independent recovery route.
   Distinguish an I/O failure from an unconfirmed controller reset before
   reusing the device. Never combine sections from different kits.
3. **Failure after entry.** Force a trial hang before userspace, a missing
   module set and an unhealthy system with a live watchdog feeder. Verify
   attempt consumption, stale confirmation rejection and return to the
   working kit. Test the manual recovery action independently of the trial
   and of the normal display, including with a corrupt APP selection.
4. **Tablet acceptance.** Start from a documented recovery baseline.
   Record one control and the candidate on the same board. Compare boot
   ID, release, module paths, root device, four CPUs, memory, eMMC, USB,
   display, network, suspend and resume, reboot and new kernel errors.
   Repeat from cold power with the cable disconnected. Check stock
   fastboot and recovery before and after the install and removal cycle.
5. **Release report.** Attach artifact hashes, logs, observed failures,
   recovery steps, compatibility limits and a pass or fail for each step
   to the exact candidate. A different binary or kernel needs its own
   evidence. Publish only after the remaining failures are resolved.

## Storage boundary

The release initramfs can mount UDA read-write after recognizing Debian.
Running it from RAM can change persistent files. Use the USB control when
only observing handoff. A trial with the actual Debian init needs a
deliberate decision about UDA writes and a recovery plan. Do not format
UDA or change partition boundaries, stock early firmware, SOS, BKB or TOS.
Installing k0 in LNX is a separate operation from installing a kernel.

The first release can rely on the inherited display and stock fastboot.
Cold panel initialization, k0's own USB fastboot service, microSD and
replacement of the early firmware can ship separately.
