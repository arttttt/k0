# Mocha port

The [architecture](architecture.md) defines the port's responsibilities.
This page describes the ARM32 firmware entry used on Xiaomi Mi Pad.
For packaging and verification see the [RAM boot procedure](../tools/mocha/README.md).

## Entry and peripherals

```text
ARM _start
  ├─ board_main                         constructs Firmware once
  │   └─ board::start(entry)            selects the board's MemoryMap
  │       └─ entry.prepare(...)         validates RAM, zImage and DTB
  │           └─ inspect(inputs, access, memory)
  │               ├─ acquire(access)    → Clocks, Counter
  │               ├─ with_display       → Display  → display probe
  │               └─ with_sdmmc4        → Controller → storage probe
  └─ back in _start
      ├─ r1 != 0                        → checked kernel and tree in r0 and r1
      ├─ r1 == 0 and r0 == 0            → embedded zImage
      └─ r1 == 0 and r0 != 0            → invalid firmware input, wait
```

With no trace buffer the board skips device acquisition. With
`MODULES=` the device code is absent even if the DTB requests every
probe. In both cases the same ARM entry starts the same embedded kernel.

### Display lifetime

This is the display branch of the [composition root](../src/board/mocha/mod.rs),
with imports shortened. The storage branch uses the same timer.

```rust
let fields = inputs.probe;
let (mut clocks, timer) = tegra124::acquire(access);
let mut trace = Trace::start(buffer, clocks.snapshot(), timer.now());

clocks.with_display(&timer, |io, dsi| {
    let display = Display::new(io, &timer, 1536, 2048);
    probe::display::inspect(display, dsi && fields.display, &mut trace);
});
```

| Decision | Owner | Consequence |
| --- | --- | --- |
| Which head and panel geometry belong to this board? | [Mocha](../src/board/mocha/mod.rs) | The driver receives width and height in its constructor. |
| Is the head accessible? | [Tegra124 clocks](../src/hardware/soc/tegra124/mod.rs) | Skip the callback if power, reset or clocks prevent access. |
| Can the color test run? | [Display](../src/drivers/display/tegra.rs) | Check the active mode and pending updates before touching windows. |
| Where does the result go? | [Display probe](../src/probe/display.rs) | Record the window mask, both colors, restore status and stage in slots 30–34. |

The display borrows `&mut R` for its registers and `&T` for time.
The register borrow ends inside the callback. A caller cannot retain
the display when the SoC releases the temporary HOST1X clock. After
the callback the board can borrow the clocks for SDMMC4.

## Physical layout

The port permits the loaded image in `[0x80000000, 0x88000000)`.
The aligned DTB must fit below `0xfd000000` without overlapping the
image. These limits describe the inherited RAM layout. The entry
does not configure the memory controller.

### Why the linker script is part of the port

[layout.ld](../src/board/mocha/layout.ld) and
[entry.S](../src/hardware/arch/arm32/entry.S) agree on this layout.

```text
load address                           _start, first instruction
    │                                  code and read-only data
    ├── __stack_bottom                 bottom of private stack
    ├── __kernel_offset                initial SP and first byte of zImage
    └── __image_size                   exclusive end of loaded image
```

Offsets are relative to the runtime load address. The stack grows
downward. It reserves 8 KiB by default and 32 KiB with `verify`.
The linker rejects nonempty BSS because the entry has no BSS
clear loop. The entry code saves the machine ID and DTB pointer across
Rust, then enters Linux with r0 zero, r1 restored and r2 pointing at the
updated tree. Porting the entry requires checking both the firmware ABI
and the kernel ABI.

## Staging policy

[The port](../src/board/mocha/memory.rs) confines proposed destinations
to `[0x84000000, 0x88000000)`. This leaves the low 64 MiB free for kernel
decompression and keeps all three inputs within the first 128 MiB of
RAM. The measured kernel expands into `[0x80008000, 0x81370064)`.
Recheck the decompression footprint for a new kernel.

The loaded image includes the stack and embedded kernel. Its bounds
come from entry, the tree length comes from its validated header, and
the initramfs bounds come from the firmware's chosen node. The port
requires all three ranges to be present, disjoint, within usable RAM
and clear of the inherited framebuffer. The first 128 MiB also exclude
the observed framebuffer and upper firmware reservations.

[The planner](../src/boot/placement.rs) aligns each section to 4 KiB
and checks the complete span, including gaps and tree growth. Addresses
in the Android header have no role in this calculation.

## Card read clock

The inherited SDMMC4 source must match 51 MHz. Identification uses
the /128 divider in one-bit SDR. With `fast-emmc` the host switches to
/8 (6.375 MHz) after EXT_CSD if CSD TRAN_SPEED permits it. Unknown or
slower encodings keep /128. A failed clock readback aborts the session.
The host restores the original clock and timing before Linux entry.

## Temporary release entry

The [release profile](../src/board/mocha/release.rs) reserves the upper
half of the staging window for one archive of at most 20 MiB. The lower
half holds the sections and up to 16 KiB for DTB growth. The firmware
inputs must be clear of the entire window. The port currently requires
an empty FDT reservation map and checks the release's named reservations,
memory geometry, board compatibility and PSCI method.

Verification alone prepares the release ramdisk addresses. Direct entry
instead preserves the temporary USB initramfs at `0x82000000` and limits
its end to `0x83400000`. The release initramfs is never executed in this
mode. The release tree receives four properties in its empty chosen node.
The [argument policy](../src/board/mocha/args.rs) checks the known release
command line and imports only the firmware memory limit, LP0 vector and
device serial number.

The assembly entry preserves the firmware machine ID. For freshly copied
code it checks that the MMU and data cache are off, issues barriers and
invalidates the instruction cache. Linux receives zero in r0, the
machine ID in r1 and the edited DTB address in r2, following the
[ARM Linux entry protocol](https://docs.kernel.org/arch/arm/booting.html).
