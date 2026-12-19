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
  │           └─ inspect(inputs, access)
  │               ├─ acquire(access)    → Clocks, Counter
  │               ├─ with_display       → Display  → display probe
  │               └─ with_sdmmc4        → Controller → storage probe
  └─ back in _start
      ├─ status == 0                    → jump to the embedded zImage
      └─ status != 0                    → wait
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
    ├── __kernel_offset − 4096         bottom of private stack
    ├── __kernel_offset                initial SP and first byte of zImage
    └── __image_size                   exclusive end of loaded image
```

Offsets are relative to the runtime load address. The stack grows
downward. The linker rejects nonempty BSS because the entry has no BSS
clear loop. The entry code saves the machine ID and DTB pointer across
Rust, then enters Linux with r0 zero, r1 restored and r2 pointing at the
updated tree. Porting the entry requires checking both the firmware ABI
and the kernel ABI.
