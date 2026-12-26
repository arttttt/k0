<p align="center">
  <img src="docs/images/k0.svg" alt="k0 logo" width="128" height="128">
</p>

<h1 align="center">k0</h1>

<p align="center">
  A small, modular bootloader that starts <strong>Linux</strong> directly<br>
  Freestanding Rust &nbsp;·&nbsp; No allocator &nbsp;·&nbsp; No intermediate kernel
</p>

k0 supports the **Xiaomi Mi Pad** (`mocha`, ARMv7-A). Firmware
loads k0, a standalone zImage, an initramfs and a device tree into RAM.
k0 validates the image and tree and enters Linux in place. The normal
embedded path passes the firmware tree through unchanged. Optional
checks read eMMC, locate a named GPT partition,
read files and stored ZIP members, stage Linux images in RAM and
show a logo on a running display.

## Integrate k0

Run `make integration` to build a standalone k0 package without Linux.
The [integration guide](docs/integration.md) shows how to combine it
with a prebuilt ARM zImage using Python alone and pass the result to
your image builder.

## Documentation
- [Architecture and component ownership](docs/architecture.md)
- [Mocha entry, memory layout and wiring](docs/mocha.md)
- [Display ownership, hardware results and panel startup](docs/display.md)
- [Signed boot plans and recovery](docs/boot-plan.md)
- [Automatic trial policy and failure model](docs/trials.md)
- [Kernel kit format, measurements and migration](docs/kit-layouts.md)
- [Build paired test images and verify on Mocha](tools/mocha/README.md)

## Build

For a signed APP boot with a logo and embedded fallback, select the
[Mocha configuration](configs/mocha_defconfig) on the Linux build host.

```sh
make mocha_defconfig
export K0_PUBLIC_KEY=/absolute/path/to/public.raw
make integration
```

This saves the board and modules in `out/.config`. The selection also
applies to `make ZIMAGE=/path/to/zImage`, `make lint` and `make host-test`.
A command-line `MODULES=...` replaces the module list for one invocation.
Remove `out/.config` to return to the defaults. Reselect after a preset
update to refresh the local copy. Keep keys, version and image paths
outside the preset. Storage builds compile the board DTS with `dtc` (or `DTC=/path/to/dtc`). The firmware DTB constrains live hardware and supplies the
[boot request](docs/boot-plan.md) at runtime.

Without a saved selection the default build has no external Rust dependencies.
Use GNU Make, stable Rust with Cargo (tested with Rust 1.100.1) and
`llvm-objcopy` and Python 3 for the build record and host probe tests. Rust supplies the linker.

```sh
rustup target add armv7a-none-eabi
make host-test
make lint ZIMAGE=/path/to/zImage
make ZIMAGE=/path/to/zImage
```

Make selects the only available board automatically. Set `BOARD=mocha`
to select it explicitly. The default modules are `storage` and `display`.
Use a space-separated list to change the selection without editing code.

```sh
make MODULES="ext4 zip display" ZIMAGE=/path/to/zImage
make MODULES="ext4 display" ZIMAGE=/path/to/zImage
make MODULES=storage ZIMAGE=/path/to/zImage
make MODULES=display ZIMAGE=/path/to/zImage
make MODULES=logo ZIMAGE=/path/to/zImage
make MODULES= ZIMAGE=/path/to/zImage
```

The optional [boot logo](tools/mocha/README.md#boot-logo) pulls in
`display`. It shows the k0 version at the bottom center.
The build host needs ImageMagick 7 and DejaVu Sans Mono. Set `K0_LOGO` to
a local SVG or PNG to replace [the default](assets/k0.svg). Request
`--logo` when packaging a test image. This requires an active panel.

The [RAM report](tools/mocha/README.md#ram-report) is a separate image
without Linux. It compares the RAM arguments of the firmware with the
configured memory window on the screen and stops.

Use [`--panel-state`](tools/mocha/README.md#panel-state) with `display`
to inspect firmware state without changing the displayed frame. The
optional [`panel` module](docs/display.md#independent-panel-startup)
builds the power, command and video protocols for model testing. The
Mocha firmware entry does not power-cycle the panel.

The optional `ext4` reader pulls in `storage`. Its tests require
`mkfs.ext4` on a Linux host. Run `make MODULES=ext4 host-test`.
The `split` and `trial-model` host tests also need OpenSSL with Ed25519
support for temporary signed plan fixtures.
See [file verification](tools/mocha/README.md#file-verification)
for the supported subset and how to select a path. Add the separate
[ZIP module](tools/mocha/README.md#archive-member-verification) to
inspect a stored member without buffering the archive. The optional
[Android image reader](tools/mocha/README.md#boot-image-sections)
checks section boundaries on either byte source. The Mocha probes can
[read a complete member](tools/mocha/README.md#full-member-read) or
[plan RAM destinations](tools/mocha/README.md#placement-check).
The [eMMC reader](docs/mocha.md#card-read-clock) negotiates its mode
automatically. Mocha tries HS200 at 163.2 MHz on a qualified eight-line
bus, then HS200 at 81.6 MHz, DDR52 and SDR. On an SDW64G the first MiB
of APP matched Linux at both HS200 rates. On one Mocha with
an SDW16G, k0 read the GPT header over eight lines at 81.6 MHz in HS200
and 40.8 MHz in DDR52. Both results matched Linux byte for byte.
Older build commands can keep `fast-emmc` as a compatibility
alias for `storage`.
The optional `sd` reader supports an already powered SDHC slot on Mocha.
It has been exercised on a model only.

With `handoff split`, a [signed plan](docs/boot-plan.md) on the selected
partition can switch kits without rebuilding or repackaging k0. The
request can direct a failed handoff to stock fastboot. The default
fallback remains the embedded kernel. Automatic trial accounting runs
on synthetic disks only.

Each build produces one image in `out/<board>/`. The directory contains
`k0.bin` (including the zImage), `k0.elf` and `k0.map`. The `k0.json` build record
records the firmware version, binary SHA-256 and enabled Cargo features. Without `ZIMAGE`
the result stops before handoff. The raw binary needs packaging before
a temporary RAM boot.

## Versioning

Firmware uses CalVer. Make selects the UTC date once per build, for
example `2026.01.09`. Set `SOURCE_DATE_EPOCH` to reproduce a build date or
`K0_VERSION` to pin the exact version. The unpublished Cargo crate keeps
its default internal version. Cargo's three numeric fields cannot encode
a zero-padded date with a fourth release number.

For a release, use a checkout with the complete tag history. The first
tag of a UTC day is `YYYY.MM.DD`. Further releases use one more than the
highest suffix for that date, starting at `.1`. To select the version
without creating a tag or publishing a release, run

```sh
export K0_VERSION="$(git tag --list | python3 -B tools/version.py --next)"
make MODULES=logo ZIMAGE=/path/to/zImage
unset K0_VERSION
```

Only [development builds](tools/mocha/README.md#boot-logo) with an
explicit `K0_DEV_REVISION` append a short commit ID.

## Boot source

The optional [boot source](tools/mocha/README.md#boot-source) lives in
the incoming DTB under `/chosen/k0,boot-source`. For example, the
[Mocha packaging layout](docs/mocha.md#partition-and-file-selection)
uses `"APP", "/kernels/boot-plan.bin"` for a signed plan. A single binary
accepts a GPT partition label, an absolute path and an optional archive member.
The default operation validates the location. The optional
[staging diagnostic](tools/mocha/README.md#stage-sections-in-ram)
copies sections into checked RAM and reports SHA-256 digests before
starting the embedded kernel. The experimental [release path](tools/mocha/README.md#signed-release)
can verify a signed archive. A separate `handoff` feature and explicit
DTB request are both required to enter its kernel.

## Read a boot report

The standalone [K0BR reader](tools/k0br.py) needs Python 3.9+ and the
standard library. Run it on Linux to read the device tree property, or
give it a saved 176-byte K0BR v2 report on any host.
See the [report layout](docs/boot-plan.md#boot-report) and
[boot report contract](docs/integration.md#boot-report-contract).

```sh
python3 tools/k0br.py
python3 tools/k0br.py boot-result
python3 tools/k0br.py - < boot-result
```

The [K0BR report](docs/boot-plan.md#boot-report) describes the handoff decision. It cannot establish whether
Linux later started successfully. Invalid or missing reports exit with
status 1. The reader never writes to the boot device.

## Development status

The current port expects trusted firmware inputs.
A [normal boot](tools/mocha/README.md#boot-without-diagnostics)
needs no diagnostic properties. The USB probes opt in with `/chosen/k0,probe`.
The storage path checks both GPT copies and
can inspect a partition sector or file. A temporary RAM boot on Mocha
has verified kernel-1 on APP and started its kernel with its own DTB.
The USB test initramfs reported the release version, a fresh boot ID
and the k0 marker, then returned the tablet to fastboot.

The USB control path retains the temporary initramfs. A separate
[full kit handoff](tools/mocha/README.md#full-kit-handoff) selects the
verified kernel, DTB and initramfs together. Only the ARM model has
exercised this path. The kernel-1 initramfs can mount UDA for writing.

The host can package
a [working or trial kit](tools/mocha/README.md#manual-kit-selection)
using the numbered release format. k0 checks the selected archive against
both its signed manifest and the digest supplied in the RAM image.

An optional [split reader](tools/mocha/README.md#split-kit-model) loads
a standalone zImage, initramfs and DTB directly into their destinations.
The trusted selection pins both the original ZIP and the signed
`kernel-manifest.bin`. The two-role example uses a temporary key in an ARM model.
These storage experiments are independent of the integration package.

There is no persistent installation or rollback state. Invalid mandatory
firmware inputs leave the CPU waiting.

The optional [microSD reader](docs/mocha.md#optional-microsd) uses an
explicit DTB device choice and requires an already powered socket.
