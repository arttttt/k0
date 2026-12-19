# How k0 is assembled

The board is the **composition root**. Its job is to choose a memory
layout, acquire the peripheral resources available at entry and connect
concrete objects. A port can supply storage without a display or start
Linux with neither. There is no mandatory board interface, global device
registry or runtime lookup of dependencies.

Start with [the Mocha wiring](../src/board/mocha/mod.rs). For example,
the display path combines a controller, a shared timer and a board
mode. A callback limits the exclusive register borrow to the interval
when the clock is available.

```rust
clocks.with_display(&timer, |io, dsi| {
    let display = Display::new(io, &timer, 1536, 2048);
    probe::display::inspect(display, dsi && requested, &mut trace);
});
```

The board chooses the mode. The controller handles register ordering.
The probe owns the result format. Adding a display to another port
requires no changes to the storage stack or the Linux entry ABI.

## Entry and lifetime of a boot

The current ARM32 port follows this path.

```text
firmware
  → ARM entry (private stack, image bounds, saved machine ID and DTB)
  → board composition
      → firmware memory adapter + MemoryMap
      → zImage and FDT validation
      → optional diagnostics with borrowed output buffers
  → ARM handoff (original machine ID and DTB, in-place zImage)
```

The assembly entry sets up a 4 KiB stack before calling Rust. Firmware
must have made that RAM usable already. The board supplies physical
limits. The entry adapter checks addresses before creating slices. Only
the validated DTB fields are borrowed mutably by diagnostics. The
kernel remains in place. All peripheral borrows end before the final
branch. Invalid inputs stop the handoff. A failed optional measurement
is reported in the tree and Linux can still start.

**Early initialization is a separate producer of usable memory.** A
future port starting from SRAM can run a memory controller component
before the common RAM path. Its entry code must first have a usable
stack and then establish the placement of the image and reserved
regions. A firmware entry can skip this component entirely. Both paths
can feed the same board composition once their memory contracts match.
The current port only implements the firmware path. No dummy early
initializer is required. The decision to link early code separately
belongs to the port.

## Dependency boundaries

| Area | Responsibility |
| --- | --- |
| `src/hardware/arch/` | Entry ABI, stack, barriers and final jump |
| `src/hardware/entry.rs` | Map trusted firmware addresses into bounded Rust slices |
| `src/board/` | Select the port and wire its dependencies |
| `src/hardware/soc/` | Peripheral addresses, clock gates, resets, power checks and timer |
| `src/boot/` | Check RAM limits, arithmetic and non-overlap |
| `src/linux/` | Validate zImage and parse the firmware tree |
| `src/drivers/` | Register protocols and eMMC identification |
| `src/storage/` | Sector reads, GPT validation and partition-relative access |
| `src/probe/` | Translate optional measurements into the trace format |

The library, board code and build script use `forbid(unsafe_code)`.
Cargo denies unsafe code everywhere else by default. One exception in
`src/main.rs` covers the private `hardware` module. This module owns
assembly, raw memory and MMIO. It exposes safe operations for preparing
the image and accessing live peripherals. Callers cannot manufacture
the firmware entry, pass arbitrary pointers or supply unchecked code
to bypass validation. An unused exception fails the build.
`make lint` checks formatting and runs Clippy on the host library,
tests and target binary. Every unsafe block needs a safety comment.

The firmware constructor requires exclusive access at entry. After
validation it passes a single-use `PeripheralAccess` value to the board.
Acquiring the clocks and timer consumes that value. The SoC still has
to check the individual power domains, resets and clock gates before
creating register handles. Callbacks limit how long drivers can borrow
them.

Use small contracts at actual substitution points. Pass dependencies
through constructors or function arguments. Prefer generics and scoped
callbacks so the compiler can resolve calls statically. Keep concrete
types where there is only one operation to express. Avoid a platform
object that every consumer must borrow to access a single device.

### Storage example

```text
clock and reset checks → SDMMC registers + timer → controller session
  → Host → UserArea → ReadBlocks → GPT partition → relative sector read
```

The controller owns register setup and teardown. A session implements
`Host` and restores controller state on return, including error paths.
Identification borrows the session and grants a bounded user area.
GPT consumes only `ReadBlocks`. An open partition borrows its parent
and translates checked relative offsets. Consumers cannot issue raw
card commands through the partition. No layer has a media write API.

### Display example

The port supplies the expected active mode. The SoC code temporarily
enables the host clock if needed and releases it after the display
operation. The display component shares a timer and borrows the head
register handle exclusively for that scope. It checks the inherited mode and
restores window selection, options and background after the color test.
Cold panel bring-up is outside the current port.

## Three different configuration decisions

1. **Build** selects one board and the available modules. Make forwards
   the selection to Cargo. A module that is absent cannot be enabled
   by the device tree.
2. **Image inputs** come from two steps. The build embeds a zImage.
   The packaging tool adds the initramfs and DTB. For the
   current probe, a partition label comes from `/chosen/k0,partition`.
   The host tool supplies the Mocha default. The label selects a read
   test only. It never redirects execution.
3. **Boot policy** will eventually select an image or a configuration
   file on a device. Keep that policy outside the hardware drivers.
   A future filesystem or image reader should recognize the format
   from the data and reject unsupported or ambiguous inputs. The
   current loader only accepts a standalone embedded zImage and a
   separate firmware DTB. Filesystems, appended DTBs, external boot
   menus and configuration files remain future work.

## Adding a component

Start with the smallest interface needed by its consumer. Implement the
protocol against that interface, add a host test for invalid inputs and
test cleanup after failure. Connect hardware in the port, keeping
addresses in the SoC and board-specific constraints in the board.
If the component is optional, test a build without it. Exercise the
linked ARM binary with register models before a temporary hardware
boot. See the [Mocha procedure](../tools/mocha/README.md).

## Adding a port

1. Define one board feature in `Cargo.toml` that enables `firmware`.
   Select the board entry in `src/board/mod.rs` and the SoC modules in
   `src/hardware/soc/mod.rs`. Keep optional drivers independent of board names.
2. Supply `src/board/<name>/board.mk` with the architecture, and a
   linker script for the port. Select that script in `build.rs`. Reuse
   the architecture entry only if its ABI and stack assumptions apply.
3. Give the entry adapter a checked RAM layout. Construct only devices
   that are available at that point. Pass their resources to consumers
   explicitly. Keep the port free of partition labels and filesystem
   policy.
4. Provide a host packaging procedure and a way to verify handoff.
   Build a minimal image first. Enable optional modules individually
   and repeat the same handoff test.
