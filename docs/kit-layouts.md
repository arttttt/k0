# Kernel kit on APP

Use **one signed record and three sibling files** for the next k0 boot
path. Keep the firmware-facing Android image and the existing signed
`kernel.zip` distribution. The optional `split` module exercises the new
path on an ARM model. Only the ZIP path has booted on Mocha.

## Measured cost

The [ARM test](../tests/integration/split_kit.py) runs one k0 binary with
both readers against the same GPT and 64 MiB ext4 image with 4 KiB
blocks. The table compares the working kernel-1 kit in both formats.
Both descriptors use a temporary test identity.
Each CMD17 reads one 512-byte sector.

| Signed input | CMD17 | Bytes held in payload buffers | Stack watermark |
| --- | ---: | ---: | ---: |
| `latest.json` + `kernel.zip` | 21,018 | 20,573,162 | 12,816 |
| `kit.bin` + three files | 19,234 | 9,830,016 | 12,816 |

The section buffers hold 7,944,712 bytes of zImage, 1,784,193 of initramfs,
84,727 of DTB and 16,384 for edits. ZIP also needs a 10,743,146-byte copy.
The split test leaves the ZIP workspace unmapped. These counts exclude
alignment gaps, the [128 KiB decompressor workspace](mocha.md#staging-policy),
firmware inputs and the embedded fallback. The 1,784 fewer
reads (8.5%) measure I/O volume only. Timing on the tablet remains open.

| Mocha build with `display fast-emmc` | ZIP | ZIP + split |
| --- | ---: | ---: |
| `verify` | 172,216 B | 175,736 B |
| `handoff` | 172,232 B | 175,784 B |

Sizes are `k0.bin` minus the embedded zImage, including the 32 KiB stack.
Adding the second reader costs 3,520 bytes for verification and 3,552
bytes for handoff. A build with `split` includes `verify` and keeps the
existing readers.

## Other layouts

The earlier [layout comparison](../tests/integration/kit_layouts.py)
isolates the effect of packaging on reads. Only its original ZIP row
includes a signature. The other rows use unsigned JSON for sizing.

| Input | Payload bytes | Descriptor bytes | Data sectors | GPT and ext4 sectors | Total reads |
| --- | ---: | ---: | ---: | ---: | ---: |
| kernel.zip | 10,743,146 | 466 | 20,984 | 34 | 21,018 |
| boot.img | 9,820,160 | 336 | 19,181 | 34 | 19,215 |
| Inline FIT | 9,814,447 | 336 | 19,170 | 34 | 19,204 |
| zImage, initramfs, DTB | 9,813,632 | 550 | 19,171 | 64 | 19,235 |

Each layout opens APP once and looks up every file from scratch.
The data count includes file rounding. The signed split record fits in
one sector, saving one read over the 550-byte JSON sample.

- Reading just the boot sections avoids loading the module package.
  Skipping bytes inside the current ZIP would break its whole-file hash.
- Standalone `boot.img` still binds the APP format to Android layout and
  padding. The extra 19 reads for the signed split example buy direct
  placement without a container parser or an image-sized intermediate copy.
- The [inline FIT sample](https://fitspec.osfw.foundation/) saves 30 reads
  over signed split before accounting for authentication. A FIT reader
  would also have to resolve configurations, validate image references
  and check data bounds. Its placement cells cannot replace k0's live
  memory checks. No FIT reader or FIT executable size was measured.

Keep the DTB separate. k0 checks the board, edits the command line and
initramfs bounds and passes the final tree in
[r2](https://docs.kernel.org/arch/arm/booting.html). The zImage header
must describe the entire kernel file. No current input needs an importer
for concatenated images or a kernel built with
[ARM_APPENDED_DTB](https://github.com/torvalds/linux/blob/master/arch/arm/Kconfig).

## Experimental kit.bin v1

The [reader](../src/loader/release/split.rs) requires an exact 512-byte file.
Offsets are decimal bytes. Integers are little-endian u32. Text fields
hold nonempty printable ASCII, a NUL and zero padding. Kernel version
uses the numbered release identifier syntax. The profile fixes component
`kernel` and peer `*`. The sequence is the channel counter. No tag,
calendar revision, disk address, filename or algorithm choice is stored
in the record. The original ZIP reader requires a numbered tag.
**Calendar releases use only the split path in k0.**

| Offset | Length | Field |
| ---: | ---: | --- |
| 0 | 8 | Magic and profile version, hex `4b 30 4b 49 54 00 01 00` |
| 8 | 4 | Sequence, 1 through 2³¹ − 1 |
| 12 | 8 | Zero |
| 20 | 32 | Device |
| 52 | 32 | System |
| 84 | 64 | Kernel version |
| 148 | 128 | Base kernel command line |
| 276 | 32 | Original ZIP SHA-256, also pinned by the trusted request |
| 308 | 32 | Module package SHA-256, required and nonzero |
| 340 | 36 | `zImage` size and SHA-256 |
| 376 | 36 | `initramfs.cpio.gz` size and SHA-256 |
| 412 | 36 | `board.dtb` size and SHA-256 |
| 448 | 64 | Ed25519 signature over bytes [0, 448) |

All digests are raw bytes. The three files must be nonempty and total
at most 20 MiB, including at most 2 MiB of DTB. The trusted request pins
the SHA-256 of the entire 512-byte file, including its signature. k0
checks this digest, the signature, board, system and ZIP pin before
reserving RAM. It verifies all three section hashes in their destinations
before interpreting their contents.
The ZIP digest in the report identifies the signed release. The split
reader never opens the ZIP or the module package. A release signer must
bind the correct four artifacts to that identity.

## Update and rollback

[Manager](https://github.com/arttttt/SmokeMainline/blob/167f69744a17578227f726afd7ac84a22c9e1b6e/rootfs/apps/mipad-manager/update.cpp#L363-L380)
expects precisely `boot.img` and `smokemainline-kernel.deb` in the kernel ZIP.
It [writes and checks LNX](https://github.com/arttttt/SmokeMainline/blob/167f69744a17578227f726afd7ac84a22c9e1b6e/rootfs/apps/mipad-manager/update.cpp#L420-L486).
Installing k0 there would require changing that update path first.

1. The [publisher](https://github.com/arttttt/SmokeMainline/blob/patches/PUBLISHING.md#kernel-releases-for-k0)
   signs a separate `kit.bin` from the exact distributed ZIP for independent
   kernels. The signed calendar catalog binds both files. The top-level
   `size` and `sha256` cover the ZIP. `kit.size` and `kit.sha256` cover the
   whole signed record. Fetch it beside the ZIP under the same signed tag.
   Catalogs with an exact Mesa dependency or without a kit are ineligible
   for k0 installation. An existing k0 installation must never fall back
   to updating LNX when the kit is unavailable.
2. A k0-aware Manager must verify both signatures, the ZIP length and
   digest, matching release metadata, the extracted bytes and module
   package identity, version and content. Stage into an inactive directory.
   Retain the working kit and its matching installed modules. Validate
   readback against the trusted inputs before publishing a trial selection.
3. The current RAM probe puts both digests in the trusted firmware tree.
   For persistent operation, keep them together in the
   [installation plan](trials.md#proposed-automatic-trials) outside the
   firmware image. Give each new plan a fresh epoch. Keep the first stage
   unchanged on kernel updates. Define who may update the selection and
   how to recover from interrupted writes before enabling it.
4. Promote a trial only after Linux confirms that release and its modules.
   Rollback selects the complete previous pair. Today's RAM probe uses
   [manual selection](../tools/mocha/README.md#manual-kit-selection).
   There is no persistent choice, retry counter or automatic rollback.

## Reproduce

Follow the [signed release setup](../tools/mocha/README.md#signed-release)
for the original kernel-1 inputs and raw public key. Use a fresh directory
and keep generated payloads on the build host. The example contains the
release's Debian initramfs.

```sh
python3 -B tests/integration/pack_split.py out/example-1
python3 -B tests/integration/split_kit.py "$BUILD" "$MKBOOTIMG"
for profile in verify handoff; do
    for extra in "" split; do
        make MODULES="$profile $extra display fast-emmc" ZIMAGE="$BUILD/zImage"
        echo "$profile $extra $(( $(stat -c%s out/mocha/k0.bin) - $(stat -c%s "$BUILD/zImage") ))"
    done
done
```

The example verifies the original signed envelope and pinned ZIP,
generates a temporary Ed25519 key and writes `kit/` and `test-public.raw`.
Only the public key survives. The generator prints both TOML digests.
A fresh key changes the signature and `kit_sha256` on each invocation,
while the original ZIP digest remains the same.
The ARM test creates its own isolated example, checks the firmware entry
registers and replays kernel-1 through early Linux memory reservation.
See the [model instructions](../tools/mocha/README.md#split-kit-model) for tools.

To test a calendar release from the offline publisher, set `SOURCE` to a
local kernel export containing `boot.img`, `kernel-release`,
`smokemainline-kernel.deb` and `SHA256SUMS`. Use a trusted SmokeMainline
checkout and the USB control build from the model instructions.

```sh
python3 -B tests/integration/published_kit.py ../SmokeMainline "$SOURCE" "$BUILD" "$MKBOOTIMG"
```

This test uses a disposable key and synthetic calendar tag. It verifies
both signed descriptions, boots the extracted files without a ZIP on the
simulated APP partition, runs the ARM decompressor and checks the Linux
banner, initramfs and copied DTB. It then changes one ramdisk byte and
expects the embedded entry. No GitHub release or device is involved.

For the earlier unsigned comparison, include `dtc` and `mkfs.ext4` on PATH.

```sh
export K0_TEST_LAYOUT="$PWD/out/layouts-1"
python3 -B tests/integration/kit_layouts.py
cargo test --locked --no-default-features --features verify \
    --test release compare_layout_reads -- --ignored --nocapture
```
