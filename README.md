# k0

k0 is a small ARM32 bootloader project for starting Linux directly.
The first target is the Xiaomi Mi Pad (`mocha`, Tegra124).

## Current scope

The entry stub sets up a stack inside the loaded image and passes the
firmware registers and image bounds to the board code. The common code
checks whether the first eight bytes at the proposed device tree address
are aligned, fit in the address space and lie outside k0. It never reads
through that pointer.

Execution stops in a wait loop with the check result in `r0`, even on
success. There is no Linux handoff, device initialization or storage I/O.
The binary is an unverified development payload. Do not flash it.

## Source layout

- `src/arch/arm32/entry.S` sets up the C calling environment.
- `src/board/mocha/` owns the image layout and firmware argument mapping.
- `src/boot/` checks boot inputs independently of the hardware.
- `tests/` contains host tests for address ranges and boot inputs.

The entry code assumes privileged ARM state, an 8-byte aligned image in
writable RAM and a DTB address in `r2`. These assumptions need verification
on hardware. The linker uses image-relative offsets. The final 4 KiB of
the binary provide stack space. There is no runtime relocation or BSS
initialization.

## Build interface

The Makefile uses GNU Make and an ARM bare-metal GCC toolchain. The
default tool prefix is `arm-none-eabi-` and can be set with `CROSS_COMPILE`.

```sh
make
```

The board output directory is `out/mocha/`. It contains `k0.elf`, the
linker map `k0.map` and the raw payload `k0.bin`. Packaging a firmware
boot image is outside the current scope.

Host tests use a native C11 compiler selected with `HOSTCC`.

```sh
make host-test
```
