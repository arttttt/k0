# k0

A small, modular bootloader that starts Linux directly. k0 uses
freestanding Rust with no allocator, external crates or intermediate
Linux instance.

The first port is the **Xiaomi Mi Pad** (`mocha`, ARMv7-A). Firmware
loads k0, a standalone zImage, an initramfs and a device tree into RAM.
k0 validates the image and tree, updates a handoff marker and enters
Linux in place. Optional checks read eMMC, locate a named GPT partition
and exercise the running display.

- [Architecture and component ownership](docs/architecture.md)
- [Build paired test images and verify on Mocha](tools/mocha/README.md)

## Build

Use GNU Make, stable Rust with Cargo (tested with Rust 1.100.1) and
`llvm-objcopy`. Rust supplies the linker.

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
make MODULES=storage ZIMAGE=/path/to/zImage
make MODULES=display ZIMAGE=/path/to/zImage
make MODULES= ZIMAGE=/path/to/zImage
```

Each build produces one image in `out/<board>/`. The directory contains
`k0.bin` (including the zImage), `k0.elf` and `k0.map`. Without `ZIMAGE`
the result stops before handoff. The raw binary needs packaging before
a temporary RAM boot.

## Development status

The current port expects trusted firmware inputs and a dedicated
`/chosen/k0,probe` marker. The storage path checks both GPT copies and
reads one sector relative to a partition. Linux still comes from RAM.
There is no filesystem reader, persistent installation, image
authentication or automatic recovery yet. Invalid boot inputs leave
the CPU waiting. Use the paired test procedure and keep a way to
return to fastboot.
