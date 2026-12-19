# k0

A lightweight bootloader for starting Linux directly.

The first milestone is a RAM-only handoff. Firmware loads k0, a Linux
kernel, an initramfs and a device tree. k0 checks the kernel header and
updates a test marker in the firmware-provided tree. It then jumps to
the embedded kernel in place. There is no intermediate Linux instance.

## Build

Use GNU Make, stable Rust with Cargo (tested with Rust 1.100.1) and
`llvm-objcopy`. Rust provides the linker. Supply a standalone ARM zImage
without an appended device tree.

```sh
rustup target add armv7a-none-eabi
make host-test
make ZIMAGE=/path/to/zImage
```

The only available board is selected automatically. Set `BOARD=<name>`
to choose a port explicitly. The output under `out/<board>/` contains
`k0.bin`, `k0.elf` and `k0.map`. The binary already includes the zImage.
Without `ZIMAGE` the build produces a stub that stops before handoff.

## Ports

| Board | Architecture | Test |
| --- | --- | --- |
| Xiaomi Mi Pad (`mocha`) | ARMv7-A | [RAM handoff, eMMC read and display checks](tools/mocha/README.md) |

## Layout

The loader uses `no_std` Rust with no allocator or external crates.
`src/lib.rs` forbids unsafe code and runs on the host for tests. The
freestanding binary in `src/main.rs` connects it to ARM assembly, firmware
memory and volatile register access. `build.rs` selects the linker script
and tracks the kernel file embedded by the binary.

- `src/boot/` checks input addresses and memory ranges.
- `src/linux/` handles the zImage and FDT formats.
- `src/arch/` supplies entry code and the calling convention for Linux.
- `src/board/` describes each board's RAM limits, layout and firmware inputs.
- `src/drivers/` contains the single-block MMC and display drivers.
- `src/storage/` checks both GPT copies and limits reads to a named partition.
- `src/soc/` supplies clock, timer and register definitions.
- `tests/integration/` executes the assembled image in an ARM emulator.

## Limits

This is a development probe for trusted inputs. The DTB must contain
the dedicated test property described in the port instructions. The
default probe changes one byte in RAM. Opt-in diagnostics can read an
eMMC sector, locate a partition and exercise an already running display. k0 still starts
the embedded kernel and does not authenticate images or implement
recovery. A rejected boot input leaves the CPU waiting.
The raw binary is not a flashable boot image.
