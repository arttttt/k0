# Reading a kernel kit from APP

The experiment keeps the Mocha firmware input unchanged. It measures the
reads needed to fetch one release on the other side of k0. Only the original
kernel-1 ZIP has a signed descriptor and an implemented release path.

| Input | Payload bytes | Descriptor bytes | Data sectors | GPT and ext4 sectors | Total reads |
| --- | ---: | ---: | ---: | ---: | ---: |
| kernel.zip | 10,743,146 | 466 | 20,984 | 34 | 21,018 |
| boot.img | 9,820,160 | 336 | 19,181 | 34 | 19,215 |
| Inline FIT | 9,814,447 | 336 | 19,170 | 34 | 19,204 |
| zImage, initramfs, DTB | 9,813,632 | 550 | 19,171 | 64 | 19,235 |

Each row counts 512-byte reads through k0's block interface on the same
synthetic GPT and 4 KiB ext4 filesystem. Each run opens APP once and
looks up each file from scratch. Data includes the descriptor and file
rounding. The three experimental descriptors contain sizes, SHA-256 values,
the command line and release identity. They are unsigned. The counts
exclude any future signature envelope, device timings and Linux startup.

## What changes the result

- Reading the entire ZIP includes the modules package. Fetching just
  `boot.img` with its own descriptor saves 1,803 reads here. Skipping
  bytes in the original ZIP would invalidate the current verification path.
- Splitting `boot.img` removes 6,528 bytes of headers and padding. Two
  extra file lookups and a larger descriptor cost 20 more reads overall.
  Separate files allow the loader to read straight into the planned
  destinations and check each part there. This could remove the archive
  buffer and second copy. No firmware implementation was measured for this.
- The [FIT fixture](https://fitspec.osfw.foundation/) has one configuration
  and inline data. It requires a reader for configuration references, image
  types and data bounds. Its placement cells describe this example only.
  k0 would still need to validate destinations against live memory.

The ARM handoff is independent of the container. Pass the edited DTB in
[r2](https://docs.kernel.org/arch/arm/booting.html) with the final initramfs
bounds. The release already supplies a standalone zImage. There is no need
for [appended DTB support](https://github.com/torvalds/linux/blob/master/arch/arm/Kconfig)
for these bytes.

## Update constraints

[Manager](https://github.com/arttttt/SmokeMainline/blob/167f69744a17578227f726afd7ac84a22c9e1b6e/rootfs/apps/mipad-manager/update.cpp#L363-L380)
expects precisely `boot.img` and `smokemainline-kernel.deb` in the kernel ZIP.
It [writes and checks LNX](https://github.com/arttttt/SmokeMainline/blob/167f69744a17578227f726afd7ac84a22c9e1b6e/rootfs/apps/mipad-manager/update.cpp#L420-L486).
Installing k0 there would require changing that update path first.

A migration can keep the ZIP for existing clients. Publish a separately
signed boot descriptor alongside it, binding one board, system, version,
sequence, module compatibility, command line and all section sizes and hashes.
Install into an inactive directory and retain the previous complete kit
until the new one is confirmed. A local extraction alone cannot create a
trusted descriptor. The experiment leaves release publication and slot
selection unchanged.

## Reproduce

Use the [signed release setup](../tools/mocha/README.md#signed-release)
with the original kernel-1 files, public key, `dtc` and `mkfs.ext4` on PATH.
Choose a fresh output directory under `out/`.

```sh
export K0_TEST_LAYOUT="$PWD/out/layouts-1"
python3 -B tests/integration/kit_layouts.py
cargo test --locked --no-default-features --features verify \
    --test release compare_layout_reads -- --ignored --nocapture
```

The generator checks the pinned archive digest, reconstructs the Android
image byte for byte and checks all three payloads in the FIT. The Rust test
authenticates the original release, compares its sections with the separate
files and reads back each layout. The generated examples include the
release's Debian initramfs. Keep them on the build host.
