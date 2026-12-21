# Integrating k0

For signed kits on storage, build k0 with the [signed plan reader](boot-plan.md).
The minimal integration package omits this reader.

This guide covers the Xiaomi Mi Pad (`mocha`, ARMv7-A) with
early firmware that has initialized RAM. The deliverable is a Python ZIP
application containing k0. Start with the minimal profile to verify that
your image builder can insert k0 and preserve the original Linux boot
inputs. The same template can serve successive kernels. This profile
carries no Linux image, keys, DTB, ramdisk or installer. Use it at image build time. The resulting raw payload is
one input to your firmware image builder. **Do not flash the ZIP, the
template or the raw payload.**

## Use a package

Use a trusted package for your board. Verify its SHA-256 against a value
obtained through your release process before running it. The ZIP contains
executable Python code. A checksum printed by the tool identifies bytes
and provides no authentication.

With Python 3.9+ and a prebuilt standalone ARM zImage, run the following
in a fresh output directory. Set `K0` to the absolute path of the ZIP.

```sh
python3 -m zipfile -l "$K0"
python3 "$K0" /path/to/zImage k0-linux.bin
```

This step needs only the Python standard library. The command creates a
new file and prints its SHA-256. Use a local filesystem with hard links.
The tool finishes writing a temporary file before linking it into place.
Stop on any nonzero exit. Existing files are never replaced. Reuse the same ZIP with a new output path for the
next kernel. No recompilation of k0 or Linux is required.

1. Supply a standalone 32-bit ARM zImage. Its little-endian magic at byte
   36 must be `0x016f2818` and the end minus start in its header must match
   its byte length. Keep the DTB separate. A truncated file, appended DTB,
   Android boot image or bare Image fails this check. Authenticate your
   inputs separately. The header cannot prove a kernel will run.
2. Pass **k0-linux.bin** as the entire kernel field of your existing
   image builder. Keep the matching ramdisk, DTB and command line in
   their normal fields. Recompute header sizes, alignment, checksums and
   any signatures for the new container. Do not append the zImage again.
3. For example, with the legacy Android v0 mkbootimg variant that accepts
   `--dt`, the Mocha test layout uses the command below. Supply your own
   executable, ramdisk, DTB and command line. These header offsets differ
   from the physical RAM addresses chosen by firmware.

```sh
python3 "$MKBOOTIMG" --header_version 0 --base 0x10000000 --pagesize 2048 \
  --kernel_offset 0x8000 --ramdisk_offset 0x02000000 --tags_offset 0x100 \
  --kernel k0-linux.bin --ramdisk "$INITRAMFS" --dt "$DTB" \
  --cmdline "$CMDLINE" --output boot.img
```

## Firmware contract

- Enter the first byte in privileged ARM state with MMU and D-cache off.
  With either bit set the entry code halts before using the stack or
  accessing memory through the supplied addresses. This includes embedded
  boots. No report, logo or recovery request is possible on invalid entry.
  Load the complete payload into writable, executable, 8-byte aligned RAM
  in `[0x80000000, 0x88000000)`. The stack is part of the payload.
- The Mocha integration profile budgets 22 MiB from payload base
  `0x80a00000` to initramfs base `0x82000000`. It reserves 128 KiB after
  the zImage for the decompressor. The ZIP enforces the remaining
  22,937,600 bytes for k0 and zImage together. This bounds the initial
  load only. **It cannot establish that decompression leaves the ramdisk
  intact.**
- Check relocation separately before booting. For an Image starting at
  `0x80008000` and a decompressor copying itself above the expanded Image,
  budget at least the following, including alignment padding. Use byte
  counts from your kernel build. The package has no expanded Image size.

  ```text
  expanded Image + padding + relocated zImage + workspace
      <= 0x82000000 - 0x80008000
  ```

  For example, a 24 MiB Image and a 10 MiB zImage fail this check even
  though the initial load fits. Verify relocation, output range and actual
  workspace for each kernel. The 128 KiB allowance is profile-specific.
- Pass the machine ID in r1 and an 8-byte aligned physical DTB address
  in r2. The writable tree must fit in `[0x80000000, 0xfd000000)` and
  be at most 2 MiB. Keep payload, tree, initramfs and decompressor
  workspace disjoint. Check the actual firmware placement and kernel
  workspace before use. The packer cannot infer them from the zImage.
- Supply normal Linux boot arguments and any initramfs bounds through
  the firmware tree. Omit k0 diagnostic and storage requests. In this
  configuration k0 checks the kernel and tree, leaves the DTB unchanged
  and enters the zImage with r0 zero, the original r1 and the original r2.
  Invalid mandatory inputs stop before Linux. There is no recovery menu.
- The minimal package does not access peripherals. APP selection, signed
  kit experiments, operating system updates and persistent installation
  are outside this interface. The consumer owns recovery and deployment.

An updater that writes LNX, including the existing Manager flow, can
replace k0. Keep persistent installation separate. Starting a real initramfs
can write to UDA even during a temporary RAM boot. No retry or rollback
logic protects that filesystem.

## Diagnose a failed handoff

The minimal build has no console. A blank screen alone cannot identify
the failing stage. First compare the kernel field extracted from the outer
image with the exact packer output. Then run the ARM check below with the
firmware tree. A debugger can break on the entry wait loop and inspect
r0 for a validation failure.

| r0 | Check |
| --- | --- |
| 1 | Loaded image bounds and RAM window |
| 2 | DTB address and 8-byte alignment |
| 3 | DTB overlap with the loaded image |
| 4 | Kernel offset, ARM zImage magic and exact length |
| 5 | DTB header, structure and chosen properties |
| 6 | Display controller may still be reading the k0 frame |
| 7 | Requested bootloader reset returned without entering Linux |

An address overflow can stop in assembly before Rust returns a code.
Reaching the first zImage instruction with the register values above
confirms the handoff. Check the kernel's own output from that point.

## Signed storage profile

For a ZIP built with the Mocha preset, the outer image builder supplies
the request in the firmware tree. This example assumes a new layout
with the signed plan on the GPT partition named `APP`.

```dts
/ {
    chosen {
        k0,signed-plan;
        k0,boot-source = "APP", "/kernels/boot-plan.bin";
        k0,handoff = <2>;
        k0,display = <3>;
    };
};
```

Merge the properties into the existing `/chosen` node. Omit
`k0,display` to leave the display alone. With a compatible live display,
the logo stays visible during reads. By default k0 retires it before
Linux entry. To keep it, a compatible kernel kit may include this
property in the root of its own DT **before signing**.

```dts
/ {
    k0,framebuffer-handoff-v1 = <&{/host1x@50000000/dc@54200000}>;
};
```

Leave the input `/chosen` and `/reserved-memory` layout unchanged.
The selected signed kit can receive a `simple-framebuffer` under
`/chosen` and a matching `no-map` reservation. Check both output nodes,
the display phandle and actual scanout before taking ownership. The
Mocha surface starts at `0x87400000`, spans 12 MiB and uses 1536 × 2048
`a8b8g8r8` pixels with a 6144-byte stride. Enable the property only after
the kernel can preserve clocks, power and DMA mappings until its display
driver takes over. Embedded fallback retains the ordinary boot path.

The signed plan version selects the manifest in each kernel directory.
K0PLAN v2 requires `kernel-manifest.bin`. K0PLAN v1 still requires
`kit.bin` and accepts the old `/kernels/plan.bin` path. Keep the tree
path in sync with the installed plan. Renaming a manifest alone will
break that plan.

### Boot report contract

A package with both `handoff` and `split` includes `boot_report` in
`k0.json` with `{"version": 2, "bytes": 176}`. A package without this field
makes no promise about report support. The outer image builder supplies
the firmware tree. The ZIP only attaches the kernel and cannot check that tree.

For a signed plan with embedded fallback, omit `/chosen/k0,boot-result`
or reserve exactly 176 zero bytes (44 cells). **A 128-byte reservation
halts k0 before either kernel can run.** Update the firmware DTB and
report reader together with the template. Never replace only the template
in an image with the old reservation. Check both the selected kit and
embedded fallback with the assembled image before deploying it. The
[report layout](boot-plan.md#boot-report) is independent of the plan version.

## Build the package from k0 source

Storage builds also need the device tree compiler (`dtc`).
On a Linux build host use GNU Make, Python 3.9+, stable Rust with Cargo,
`llvm-objcopy` and `llvm-nm`. From the repository root run

```sh
rustup target add armv7a-none-eabi
unset ZIMAGE K0_DEV_REVISION
make integration BOARD=mocha MODULES=
```

To build for signed kits, run `make mocha_defconfig` first and omit
`MODULES=` from the integration command. Export `K0_PUBLIC_KEY` as the
absolute path to the raw 32-byte public key used to verify the plan.
For a development build also export `K0_DEV_REVISION=$(git rev-parse HEAD)`.
Only the public key goes into the firmware. The logo needs
`k0,display = <3>;` in the firmware tree along with the signed plan
properties. The embedded kernel is attached when the ZIP is run.

Make prints the ZIP hash and path under `out/mocha/integration/`. Use
the exact path printed for this build. The filename includes the board
and CalVer. Additional Cargo features appear in the filename. Set
`K0_VERSION` to pin the date or release number. The minimal configuration
above is the reference profile. Use a separate build directory for
concurrent jobs. For traceability, record `git rev-parse HEAD` alongside
the ZIP digest in your build log from a clean checkout. For a release
associate that revision with the matching CalVer tag. Only development
builds add a revision to the version string.

The ZIP contains `INTEGRATION.md`, the Python entry `__main__.py`,
`k0.template` and `k0.json`. The record identifies the board, Rust target,
CalVer, enabled Cargo features, template size, maximum combined payload (`max_payload`) and SHA-256. The packer
uses the linker-exported byte offset `size_word` to set the ARM entry's
little-endian total size. The kernel starts immediately after the template.
Concatenating the files by hand leaves the entry's size at the template
length and k0 will stop.

## Verify the result in the k0 checkout

For the minimal profile set `K0` as above, `ZIMAGE` to the same input
and `DTB` to a matching plain firmware tree. Install Unicorn 2.1.4 in a
test environment. These commands exercise the integration without a device.

```sh
make BOARD=mocha MODULES= ZIMAGE="$ZIMAGE"
python3 -B tests/integration/package.py "$K0" "$ZIMAGE" "$DTB" out/mocha/k0.bin
```

For a signed-plan package, install `dtc` and `fdtoverlay` on the test host.
Keep the same board preset, public key, logo and version as the package build.
Omit `MODULES=` from the direct build and use the matching ZIP in the
same test. This checks the report metadata and verifies that an obsolete
128-byte request returns `r0 = 5` before MMIO.

The test compares the packaged output with the directly linked image
and runs the ARM entry at two load addresses without mapped peripherals.
It checks the Linux entry registers, unchanged tree and kernel, and
rejection of malformed inputs. It stops before the first Linux instruction.
This does not validate the outer boot image, board firmware or Linux.
