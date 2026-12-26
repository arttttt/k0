# k0 architecture

k0 is a freestanding Rust program with two compilation boundaries.
The [library](../src/lib.rs) contains boot decisions, parsers and
device protocols. It can run against memory buffers and simulated
devices on a development host. The [binary](../src/main.rs) supplies
physical access and connects those components for one target.

The two crate roots are the only files directly under `src/`. A module
with child files owns a directory and declares them in `mod.rs`. A leaf
uses a single file. Keep feature gates on the modules they enable.

## Dependency rules

Arrows mean “imports”. This is a dependency map, independent of the
order in which the boot code runs.

```text
binary
  board             → hardware public API, library
  hardware/arch     → board::{start, Destination, MEMORY, RESERVED},
                      hardware/entry, boot, hardware/soc::SoleCpu (icache)
  hardware/entry    → boot, formats::{fdt, zimage}, config::request, boot::buffers (stage),
                      hardware/arch::fill_words (logo),
                      hardware/window (logo, dcache)
  hardware/window   → core
  arm32::{registers, barriers} → core
  arm32::cortex_a15 → arm32::registers
  arm32::icache     → arm32::{barriers, registers}
  arm32::span       → core
  arm32::dcache     → arm32::{barriers, registers, span}
  arm32::translation → arm32::{registers, span}
  arm32::transition → arm32::registers
  arm32::cp15       → arm32::{barriers, cortex_a15, dcache, icache, registers,
                       span, transition, translation}
  arm32::qualified  → arm32::cortex_a15
  arm32::cached_hash → arm32::{cp15, icache, qualified, registers, span, translation},
                       hardware/entry, hardware/soc::SoleCpu,
                       loader::release::hash
  hardware/soc      → hardware/entry, driver interfaces, formats::fdt

library
  probe             → boot, drivers, storage, fs, formats::{zip, android, fdt, zimage}, config::{request, firmware}
  probe::stage      → boot::buffers, config::request, sha2
  drivers/clock     → drivers::{Registers, Timer}
  drivers/watchdog  → drivers::Registers (trial model only)
  drivers/memory    → core (verify or ram-info)
  drivers/mmc       → drivers::{Registers, Timer, WAIT_WINDOW_MS, WAIT_WINDOW_US, clock::SdmmcClock}, storage::{Block, ReadBlocks}
  drivers/display   → drivers::{Registers, Timer, clock}, drivers/power, boot::framebuffer
  drivers/gpio      → drivers::Registers
  drivers/i2c       → drivers::{Registers, Timer}
  drivers/power     → drivers::Timer
  drivers/pmic      → drivers::Timer, drivers/i2c
  drivers/backlight → drivers::Timer, drivers/i2c
  linux::chosen     → formats::fdt
  linux::handoff    → formats::fdt, boot::framebuffer (display)
  config::firmware  → formats::fdt
  config::memory    → boot::banks, config::firmware (ram-info)
  config::request   → boot, config::{firmware, source}, formats::{fdt, k0br}, fs (ext4)
  loader::stage     → boot, boot::buffers, storage, config::source, fs,
                      formats::{zip, android, fdt, zimage}
  loader::release   → boot::buffers, loader::stage, config::source, storage, fs, sha2,
                      formats::{zip, android}, loader::release::manifest
    hash            → sha2
    manifest        → boot, ed25519-dalek, base64ct
    split           → boot, formats::fdt, loader::release, loader::release::manifest, loader::stage,
                      boot::buffers, storage, config::source, fs, ed25519-dalek
    plan            → boot, split, manifest, report, config::source, storage, fs,
                      boot::buffers, ed25519-dalek
    report          → config::{request, source}, formats::k0br, sha2
    trial (model)   → plan, report, config::{request, source}, storage, fs
  config::source    → storage::gpt (storage), fs::valid_path, formats::zip::valid_name (when enabled)
  fs                → storage::{ReadBlocks, ReadAt}
  formats::zip      → storage::ReadAt
  formats::android  → storage::ReadAt, formats::fdt (header size)
  formats::fdt      → boot::Error
  formats::fdt::simplefb → boot::framebuffer (display)
  formats::{k0br, zimage} → core
  boot, storage     → core
```

The port supplies the result property name and the bytes produced by
`report`. The request parser checks the permitted wire lengths and requires
a zero-filled destination. The Linux editor only validates property names,
collisions and available space. It accepts opaque binary values.

The `android` and `zip` readers can each be enabled alone. The `stage`
feature adds the loader and selects both readers, ext4 and SHA-256.
`verify` adds release verification including its manifest reader.
`split` adds the signed split reader to that release module.
The type `config::source::BootSource` is available in every build.
Its constructor needs `ext4`, and archive members also require `zip`.

- **Composition.** The port chooses concrete objects and passes dependencies
  through constructors or arguments. Only the architecture entry calls
  `board::start`. Library components cannot import the binary. An optional
  capability can be omitted without implementing a stub on a shared
  `Board` type.
- **Small interfaces.** Define the operations a consumer needs. Implement
  them on the provider. Use generics for static dispatch across providers
  and concrete values for data such as `MemoryMap`. Adding a trait for
  each struct would obscure which dependencies can actually be replaced.
- **No global device lookup.** A driver receives its register access and
  timer explicitly. A filesystem receives sector access. Neither can
  acquire another peripheral through a global platform object.
- **Separate policy from mechanism.** The caller decides which partition
  and path to request. GPT validates partition boundaries. A filesystem
  recognizes its format from the medium. The result is bytes. Deciding
  whether those bytes may be executed is a separate boot decision.

## Configuration and device trees

A board defconfig selects the port and compiled modules. The board DTS
describes resources available to k0 before opening a disk. An inherited
entry may further restrict those resources based on firmware state.
The SoC adapter validates register windows and grants access only to
supported controllers. The board composes those resources with drivers.

Keep the runtime boot request separate. The current ARM entry obtains it
from the incoming tree. A future autonomous entry must provide its own
source for the request and initialize any required resources. The kernel
receives its matching Linux tree. The private board description stays in k0.

## Display ownership at handoff

The display driver holds the pixel buffer for as long as the controller
reads it. A confirmed, full-screen window can yield a copy of the
[framebuffer description](../src/boot/framebuffer.rs). This value carries
the physical address, dimensions, byte stride and pixel format. Copying it
grants neither memory access nor permission to reuse the buffer.

The port supplies the display controller's path and compatible string
through [Device](../src/formats/fdt/device.rs). The type carries both
constants so the linked image needs no table of absolute string pointers.
Only the [Linux handoff](../src/linux/handoff.rs) names the signed request
property. It resolves that reference and asks the [FDT writer](../src/formats/fdt/simplefb.rs)
to describe and reserve the frame. The port keeps the window active only
if the selected target accepted the transfer. See [display ownership](display.md#framebuffer-handoff)
for the fallback behavior and the kernel's responsibilities.

## Hardware initialization

A driver must have a path from the documented reset state to the state
it uses. The board supplies wiring, clocks, resets, supplies and limits
through composition. The driver sequences those resources, bounds each
wait and checks the result before exposing the device. A board-specific
register snapshot is a test fixture. It must never become the definition
of a working device.

Keep the entry contract explicit. An autonomous entry owns initialization
of the resources it grants. A chainloaded entry can borrow a running
resource after validating its configuration. Record the writable state
before changing it and define what is restored or transferred at handoff.
If the previous state cannot be recovered, stop using that resource.
A passive diagnostic must remain read-only.

Test reset, an already configured device, an incomplete transition and a
failed restoration separately. Document any missing prerequisite in the
port until its autonomous initialization path is implemented.

## Selecting a device mode

Use this pattern when a device can operate in multiple configurations.

1. The device driver describes each supported mode with a typed constant.
   A mode names the protocol timing, allowed widths and rate bounds.
   Keep the programming sequence in the implementation of that mode.
   Register offsets and bit masks belong to the controller driver.
2. The board composes a device, a controller and the resources routed
   to that connector. Supply allowed modes in preference order and
   constrain them with the actual wiring, supply and clock limits.
   A device tree describes facts such as connected lanes. It cannot
   prove that the attached device supports a given rate.
3. The protocol driver intersects those choices with device capabilities
   and the rates the controller can actually generate. Decide on a
   concrete setting before touching hardware. An unsupported choice
   may be skipped. An incomplete transition requires recovery.
4. The protocol driver orders the device and controller operations.
   Confirm the result by readback or a transfer. Expose data access only
   after verification. The owner of a failed transition must restore a
   known state before trying a slower setting. If recovery is uncertain,
   end the session and propagate that fact to the owner of the handoff.

For example, an eMMC advertises timings in EXT_CSD. The port limits
bus width and supplies a clock. SDHCI encodes the divider. For a panel
the panel driver describes display timings, a DSI host constrains lane
rates, and the board provides routed lanes, power and reset. Keep these
types local to their protocols. A shared mode registry across unrelated
devices would couple their lifecycles.

## Device contracts and board wiring

Name a driver for the part or a verified family of compatible parts.
Its inputs describe what the component needs at its pins. The board
builds those inputs from the available controllers and connections.
A new board with the same part should require no board checks inside
the driver.

The [LQ079L1SX01 driver](../src/drivers/display/panel/sharp/lq079l1sx01/mod.rs)
defines `PowerResources`. Its three supplies and reset use the small
[`Supply` and `Reset` interfaces](../src/drivers/power.rs). The board
lends each resource for one operation, so multiple outputs can use the
same GPIO bank. The board retains ownership across the entire sequence.
The [command writer](../src/drivers/display/panel/mod.rs) is a separate
borrow. The caller can lend it again after stopping video.

- An optional input can use `Option<T>` when the part supports its absence.
- A required input still needs a provider when the supply is permanently
  on. The provider must guarantee that the input stays valid. It can
  release the borrow without switching off a shared source.
- A board may combine multiple controls into one supply. It must track
  partial changes and confirm release, even after a lost acknowledgement.
- If the provider cannot establish the initial state, reject startup
  before the first write. Verify new wiring with a second implementation
  of the same contract in a host test.

The Mocha port borrows the GPIO bank once. `Power::split` lends separate
panel and backlight controls. Only the latter writes PBB4. The panel
can check whether the light is off during startup and shutdown. Inside
the frame-end callback, confirm zero LP8556 brightness and a low enable
latch before stopping video. The register checks cannot measure light output.

Keep the [Mocha light session](../src/board/mocha/panel/backlight.rs) and
its original bus until the callback confirms darkness. On `Light::Unknown`,
inspect `Session::failure`, preserve scanout and call `retry_off()` after
resolving the fault. PBB4 low alone cannot confirm a previous brightness
request was cleared. The power owner retains the pending phase across
borrows and refuses panel shutdown until cleanup succeeds.

The supply provider owns rise time, discharge time and readback. The panel driver owns
the delays between stable inputs. It rejects shared bias rails before
startup and checks VSN again before releasing VSP. A failed shutdown
returns `StopError` with the original resource borrow. On a start failure,
`StartError::rollback` holds the same recovery object if cleanup failed.
Call `retry()` after resolving the fault. Completed releases stay complete
and the recovery object cannot issue panel commands.

### Display diagnostics

1. The [SoC adapter](../src/hardware/soc/tegra124/panel.rs) returns
   individual GPIO samples. The board cannot write registers through a
   sample. The adapter checks access again before reading DSI.
2. [Mocha wiring](../src/board/mocha/pins.rs) maps each level to a
   logical request using the same polarity as the output provider.
   Each required input has a value or is unknown. A PMIC-backed supply
   can supply a logical value without a GPIO sample.
3. [Tegra display state](../src/drivers/display/tegra/state.rs) describes
   named DC and link fields. The board specifies which host drives the
   left half and combines the matching stream with its power requests.
   No observation grants ownership of a supply.
4. The [trace encoder](../src/probe/display.rs) alone orders these fields
   into slots. Moving a field in a Rust structure cannot reorder the trace.

## Who owns each decision

| Change | Implement it in | Keep out of this component |
| --- | --- | --- |
| Calling convention, stack setup, final transfer | [hardware/arch](../src/hardware/arch/) | Device selection, image policy |
| Order CPU cache and MMU operations, encode translation tables, restore inherited control bits | [hardware/arch/arm32](../src/hardware/arch/arm32/) | Memory maps, board addresses, boot policy |
| Convert trusted physical inputs to Rust borrows | [hardware/entry](../src/hardware/entry.rs) | Board constants, device protocols |
| Set physical addresses and check peripheral availability | [hardware/soc](../src/hardware/soc/) | Card commands, panel policy |
| Choose available devices, RAM limits and connections | [board](../src/board/) | Register sequences, partition names |
| Validate address ranges, lengths and overlap | [boot](../src/boot/) | Pointer dereferences, image formats |
| Decode k0 properties and reject conflicting requests | [config/request](../src/config/request.rs) | Hardware access, Linux tree traversal |
| Own writable staging slices and clear them on failure | [boot/buffers](../src/boot/buffers.rs) | Trace layout, hashes, disk I/O |
| Check a location independent of its transport | [source](../src/config/source.rs) | Device access, executing an image |
| Read and edit a flattened tree, resolve phandles | [formats/fdt](../src/formats/fdt/) | Boot policy, device registers |
| Check an ARM zImage header and length | [formats/zimage](../src/formats/zimage.rs) | Loading, execution |
| Describe the physical extent and pixel layout of a linear frame | [boot/framebuffer](../src/boot/framebuffer.rs) | Register access, DT paths, OS selection |
| Prepare the selected tree for Linux | [linux](../src/linux/) | Disk reads, display control |
| Implement a controller or card protocol | [drivers](../src/drivers/) | GPT, paths, trace encoding |
| Decode a bounded frame and program the display window | [drivers/display](../src/drivers/display/) | Physical RAM allocation, board wiring and image selection |
| Validate and translate partition-relative reads | [storage](../src/storage/) | Card commands, filesystem types |
| Resolve a path and map file offsets to sectors | [fs](../src/fs/) | Partition selection, executable selection |
| Resolve a stored archive member and translate byte offsets | [zip](../src/formats/zip.rs) | Filesystem paths, boot image formats |
| Read boot image sections and the legacy command line | [android](../src/formats/android.rs) | Physical destinations, handoff, archive discovery |
| Copy sections into caller-provided buffers | [loader/stage](../src/loader/stage.rs) | Trust policy, physical addresses |
| Verify the selected kit and prepare its image | [loader/release](../src/loader/release/) | Board arguments, final transfer |
| Request optional measurements and encode results | [probe](../src/probe/) | Required boot validation, hardware cleanup |

The selected port owns the SoC choice, linker layout and stack budgets.
It supplies one memory map to the architecture entry. Before borrowing
physical inputs, the entry checks the staging window for alignment, RAM
limits, size and reserved framebuffer overlap. Borrowing scratch RAM
additionally requires disjoint live inputs and an empty FDT reservation
map. No device name or staging address belongs in the ARM entry.
A headless port can supply an empty reservation list. The numeric
`Error::Scanout` remains in the entry status ABI because it reports
that RAM is still in use at handoff. No display driver is required.

The compiler enforces the library/binary split. Dependencies between
modules in the same crate are review rules. For instance, a GPT change
that imports an eMMC driver breaks the intended dependency direction
even if it compiles.

## Ownership and lifetime

| Resource | Contract | What ends the access |
| --- | --- | --- |
| Firmware inputs | The private entry creates one `Firmware`. Its `prepare(self, …)` consumes it, checks the RAM layout and validates the image and tree. | The callback returns. It cannot retain a mutable DTB field. |
| Peripheral access | A single `PeripheralAccess` value grants the right to acquire devices. It implements neither `Copy` nor `Clone`. | Acquisition consumes the value. |
| Registers and time | Borrow registers exclusively for the interval in which the device can be accessed. Share the timer by immutable reference. | The enclosing callback ends before the clock owner withdraws access. |
| [Display frame](display.md) | The board holds a scanout handle across storage. Its frame is excluded from all staging allocations. | Verify window disable on boot or restoration after a standalone probe. If the controller could still fetch the frame, stop before handoff. |
| Storage controller state | The session owns cleanup of the state it changed. | The PIO session explicitly restores timing, control and clock, clears IRQ status and disables interrupts on success and failure. It reports the original error separately from reset, card and controller recovery. |
| Storage | A partition borrows its parent and exposes offsets relative to its own start. The caller owns the output buffer. | The partition borrow ends before its parent is reused. Only a successful read defines a valid byte count. |

### Device discovery

The board supplies a function to `Firmware::prepare` that reads the incoming
tree and returns an owned description of the devices it needs. Discovery
finishes before the entry grants writable access to the probe fields.
A missing optional device can be represented by `None`. The SoC adapter
validates each requested resource and owns physical access. No address
from a device tree is converted directly into a register pointer.

### Why the sector interface is separate

```rust
pub type Block = [u8; 512];

pub trait ReadBlocks {
    type Error;
    fn sectors(&self) -> u32;
    fn read(&mut self, lba: u32, out: &mut Block) -> Result<(), Self::Error>;
    // Defaults to single-sector reads.
    fn read_blocks(&mut self, lba: u32, out: &mut [Block]) -> Result<(), Self::Error>;
}
```

Both a whole device and a checked partition implement
[`ReadBlocks`](../src/storage/mod.rs). If a partition begins at sector
100 and contains 20 sectors, reading offset 2 requests sector 102.
Offset 20 fails before any device I/O. A filesystem uses the same
interface on either side of that translation.

A new eMMC transport implements [`Host`](../src/drivers/mmc/mod.rs) and
[`EmmcHost`](../src/drivers/mmc/emmc/mode.rs) for command I/O, clock
selection, bus width and recovery. The [card protocol](../src/drivers/mmc/emmc/mod.rs)
owns the order of CMD6, CMD23, CMD18, status checks and conditional CMD12.
The board composes a list of [modes](../src/drivers/mmc/emmc/mode.rs)
and a port. A mode describes its timing, widths and rate ceiling. The
card protocol checks EXT_CSD and power requirements. The SDHCI session
owns SDCLK, host signaling, CMD21 framing, error status and line resets.
It verifies the requested rate against the actual divided clock before
enabling the card clock. The default [PHY](../src/drivers/mmc/sdhci/phy.rs)
grants no advanced timings. A PHY reports why preparation failed and keeps
ownership of its changes until restoration succeeds. While calibration
is busy the host must retain the internal clock and reject reuse.

For PIO, the session checks buffer readiness and the deadline for each
sector. It asks the port to drain exactly one block from a single FIFO
register. The default port accepts byte-aligned buffers. The Tegra adapter
forwards this operation to its register provider. The physical MMIO
provider checks the register once per block and uses word stores only
when the entire destination is aligned. The source remains a sequence
of volatile reads from the same address. No DMA or extra staging is used.

A tuning strategy starts a sequence, requests blocks and reads the
completion, EXECUTE and SAMPLED flags independently. An automatic PHY
can issue several CMD21s per sequence. The [Tegra strategy](../src/drivers/mmc/tegra/host.rs)
instead asks the session to gate SDCLK for each TAP change and starts a
new sequence per point. It owns the valid window, drain delay, signaling
hold and DDR divider. Its clock resource owns the parent check, source
selection and restoration. Only the SoC binding can combine a physical
window, live gate and reset, pin group and writable source.

The optional SDHCI observer receives named standard registers at entry
and after cleanup. The board composes these observations with a vendor
clock sample and either passive pad state or the recorded adjustment.
Only [probe](../src/probe/storage.rs) assigns trace slots and stage codes.
For a dev signed plan in an `app-profile` build, the observer also enables
PIO timing. The loader announces phase boundaries without accessing a
timer. The board ties these boundaries to the same timer as the driver.
The [profile encoder](../src/probe/profile.rs) owns a distinct output
layout. It locates a placeholder in the prepared Linux tree. After
successful restoration and sealing, entry memory grants the corresponding
field for writing. Neither the boot decision nor K0BR depends on the
presence or contents of this optional output.
A passive observation does not open a session or change the device.

A failed data read carries its timing and cleanup result through
`SessionError`. The release policy can request a fresh lease only after
confirmed restoration. The board lends the same staging window again
after the first borrow ends and resets the report before a complete
retry. Trace collection is optional and cannot authorize a retry.

The default transfer limit is one sector. A transport advertising a higher
limit must accept counted reads. A failed transfer invalidates the entire
range and the lease, including bytes copied before the failure. A new sector device can implement
`ReadBlocks` directly. In both cases GPT and filesystem code stay
unchanged. A test can substitute an in-memory disk and verify that an
invalid offset never reaches the parent.

### Byte access above the filesystem

[`ReadAt`](../src/storage/mod.rs) exposes a fixed size and exact byte
reads. Opening a file borrows its partition and one caller-owned cache
sector. Opening a ZIP member borrows that file and returns another
`ReadAt`. The member checks the requested range before adding its
start offset. A consumer of image bytes can use the same interface
for a standalone file and a stored archive member.

The Android reader returns offsets relative to the image. An offset
is never a physical destination. The reader checks section layout and
padding against the source length. The diagnostic checks the signatures
of the individual payload formats. Neither decides where to place or
execute the image.

The file lookup and all member reads share the same I/O budget. A read
error invalidates the entire destination, including bytes copied before
the failure. The diagnostic caller clears its output on error.

## Early initialization

The common RAM path requires a usable stack, known memory bounds and
a loaded image with non-overlapping inputs. A range check proves only
the arithmetic. It cannot establish that DRAM works.

- **Firmware entry, implemented.** Prior firmware has initialized DRAM.
  The port supplies bounds. The entry adapter checks the inputs before
  exposing any slices.
- **Cold entry, design only.** An early memory component would own the
  memory controller and timing parameters. Entry would need a temporary
  stack, typically in SRAM. After DRAM initialization it would place the
  image, establish reservations and switch to the normal stack. Only
  then could it provide the same inputs to the common path.

Early initialization is an independent component. A port that inherits
DRAM has no reason to construct one. Whether it must be linked as a
separate stage depends on the initial execution environment and available
memory. k0 currently requires no `EarlyInit` method on any board.

## Safety boundary

[`Cargo.toml`](../Cargo.toml) denies unsafe code. The library, board
and build script also use `forbid(unsafe_code)`, so a nested `allow`
cannot override the rule. [The binary](../src/main.rs) declares one
`#[expect(unsafe_code)]` on its private `hardware` module.

Keep each exception behind an operation with a specific contract.
For example, the entry adapter validates an image range before forming
a slice. Its caller supplies bounds and receives checked borrows.
A safe function accepting an arbitrary address and returning a slice
would let the caller bypass that proof.

`make lint` checks formatting and runs Clippy on the host tests, library
and target for the selected features. Unsafe operations require explicit
blocks and documented safety reasoning. Lints cannot prove exclusive
firmware access, correct register addresses or device restoration.
Use register models and hardware tests for those assumptions.

## CPU cache control

k0 runs with the caches and the MMU as it inherits them, which on Mocha means
off. Two optional modules change that for one operation, the SHA-256 of the
sections of a signed kit. Neither is part of a board configuration.

| Module | While hashing |
| --- | --- |
| none | Inherited state. No cache register is written. |
| `icache` | Instruction cache on. Data accesses stay uncached. |
| `dcache`, selects `icache` | Instruction cache, data cache and MMU on. |

### Hashing scopes

The library owns the digest. It hands a [`Step`](../src/loader/release/hash.rs)
with the hash state and the next bytes to a `HashEngine`. An engine can limit
the step and choose when it runs. It cannot see the state, skip bytes or
create the `Done` value that it must return. `Portable` runs 4 KiB steps in
the inherited state and is the only engine without the modules.

[`CachedHash`](../src/hardware/arch/arm32/cached_hash.rs) runs one step of up
to 512 KiB with the caches on and restores SCTLR before it returns. The scope
contains no device access, no timer and no code from its caller. The storage
deadline is checked between the steps. At the 0.9 MB/s measured without caches
a step takes 0.6 s, less than the 2 s that the session keeps for its cleanup.

With `dcache` the map has two regions, the k0 image with its stack and the
pages of the current step. Everything else faults, including the framebuffer,
device registers, the embedded kernel beyond the last page of the stack, and
the rest of staging. The tables are taken from the end of staging, below a
frame, and are not returned before Linux.

| Condition | Checked by | If it fails |
| --- | --- | --- |
| Signed plan requested | Board | Inherited state |
| Only the boot CPU has power | SoC adapter, once per entry | Inherited state |
| SVC mode, then the exact processor revision | MIDR | Inherited state |
| ACTLR.SMP as the qualified firmware leaves it | ACTLR | Inherited state |
| SMP writable, M, C, I and Z clear | NSACR, SCTLR | Inherited state |
| L2 data RAM latency | L2CTLR | Inherited state |
| WXN, EE and TTBCR.EAE clear, room for the tables (`dcache`) | SCTLR, TTBCR, entry memory | Inherited state |
| No modified line older than memory | Not readable. The port qualifies the firmware. | Do not build the module |
| No write by the AVP or a DMA master to the image or staging | Not checked. The port accepts it for a named entry and states the evidence. | Do not build the module |

A port qualifies an entry by naming its firmware and start method. It lists
what the firmware code shows and what it only assumes. For Mocha see
[Caches during verification](mocha.md#caches-during-verification).

All checks precede the first register write. This includes the room for the
tables and for at least one input beside them. The write sets ACTLR.SMP. The
table memory is taken only after the bit has read back as set, so no refusal
shortens staging.

A failure after admission ends the use of the caches for this boot. If the
step has not run, `Portable` takes it. No byte is hashed twice. At its end
`board_main` compares SCTLR with the value at entry. If they differ, k0 stops
with `Processor` (10) and starts neither Linux. This one comparison covers a
failed enable, a failed restoration and every return path. A requested
recovery reset still happens, since it does not enter Linux.

Every completed scope leaves no old line of the new kernel, whose components
are copied before they are hashed. The order at its end depends on the module:

- `icache` clears SCTLR.I, issues ICIALLU and BPIALL and then walks all
  levels. The walk removes the lines that fetches left in L2. It cannot
  refill the instruction cache, because fetches are non-cacheable by then.
- `dcache` does the same up to BPIALL, clears C, walks all levels, clears M
  and issues ICIALLU and BPIALL again. The last pair also drops what was
  fetched under the translation of the scope.

After either order I, C and M are clear, so nothing fills a cache before the
next scope or the jump. The entry stub repeats ICIALLU before the jump. It
issues no BPIALL, because Z is clear on this path and k0 never sets it.

### Modules

[`icache`](../src/hardware/arch/arm32/icache.rs) and
[`dcache`](../src/hardware/arch/arm32/dcache.rs) own the order of operations
and [`registers`](../src/hardware/arch/arm32/registers.rs) the architectural
fields. [`cortex_a15`](../src/hardware/arch/arm32/cortex_a15.rs) holds the
admission rule of that processor. [`translation`](../src/hardware/arch/arm32/translation.rs)
builds the memory map. None of them contains a CPU instruction.
[`cp15`](../src/hardware/arch/arm32/cp15.rs) issues the instructions behind
narrow interfaces. [`transition`](../src/hardware/arch/arm32/transition.rs)
holds the sequences during which data memory must not be accessed.

One `Cpu` value owns the cache state of the executing CPU. `Cpu::take`
creates it once the caller accepts these conditions:

- The CPU runs in SVC mode, as a Linux handoff without Hyp mode requires.
- The processor is a Cortex-A15. Branch prediction is off if the MMU is off.
  Otherwise old branch targets can steer fetches to any address, including
  registers with read side effects (erratum 784420).
- ACTLR.SMP is set, or `take` can set it. The processor requires it before
  any cache is enabled or maintained.
- Interrupts are masked, no other CPU runs k0 and no hypervisor traps
  the registers.
- While SCTLR.I is set, no line of a unified cache differs from memory for
  any executed instruction, including those of the k0 image. A full walk
  removes stale clean lines before. Code stored with the data
  cache on needs `publish_code` before it runs. ICIALLU stops at the point
  of unification. With SCTLR.I clear, fetches are non-cacheable. Setting it
  could expose an old L2 line that they had bypassed.
- Over other bytes, such as the stack, a modified line may only be newer
  than memory, as left by k0's own stores with the data cache on. An older
  one, left by the firmware, can overwrite live data at any eviction. The
  contracts of all data cache operations forbid it too.
- With the MMU off, fetches may speculate into the 4 KiB block after any
  executed block. Both must contain memory without read side effects.
- A system cache beyond the CP15 operations needs its own maintenance.

### Instruction cache

`with_icache` runs one closure with the instruction cache on and then
restores SCTLR.I. All other SCTLR bits keep their live value.

| Step | Reason |
| --- | --- |
| DSB, ICIALLU, BPIALL, DSB, ISB | Instruction cache contents are unknown after reset. Apply this to an enabled cache too. |
| Set SCTLR.I, ISB, read back | Later fetches use the cache. Skip this if it was already on. If the bit stayed clear, return the closure unused. |
| Run the closure | It has no means to synchronize code. |
| Restore SCTLR.I, ISB, read back | The next stage receives the inherited state. Report an unconfirmed restoration next to the result. |
| DSB, ICIALLU, BPIALL, DSB, ISB | The instruction cache holds no line from this scope. |

ARMv7-A requires BPIALL after a change of instructions. On Cortex-A15 it
does not empty the branch target buffer. ICIALLU would do so only with
ACTLR[0] set, which the TRM reserves for debugging.

Code executed by the closure, and blocks near it, may remain in L2 after
the scope. A next stage that turns on the data cache without maintenance
can hit those lines. The caller must keep that memory unchanged or write
back and drop the lines first.

### Data and unified caches

| Operation | Use |
| --- | --- |
| `clean_invalidate` | A device will read data stored by this CPU. |
| `give_to_device`, `take_from_device` | A device writes the buffer between the two calls. The second consumes the value returned by the first. |
| `publish_code` | Stored code will be executed by this CPU. |
| `clean_invalidate_all` | All lines must be written back and dropped. |

Each operation cleans and invalidates to the point of coherency.

- An invalidation without a clean would lose modified neighbours in a
  shared line. It is also unavailable by set/way, because Cortex-A15
  executes DCISW as DCCISW.
- A clean without an invalidation can corrupt memory on Cortex-A15 under
  the conditions of errata 827671 and 777774.
- The point of coherency lies at or beyond the point of unification, so
  code needs no separate clean.

`clean_invalidate` and `publish_code` accept any range and round outward
to whole lines, which cannot change a neighbour's value. `give_to_device`
refuses a range that shares a write-back granule, since a later eviction of
the neighbour would overwrite device data. The line and granule sizes come
from CTR. A range may end at the last byte of the address space.

`clean_invalidate_all` reads the levels from CLIDR and their geometry from
CCSIDR. It walks from L1 to the level of coherency with a DSB after each
level and restores CSSELR.

All operations assume that no line holds modified data older than memory. A
clean of such a line destroys the newer bytes. k0 cannot establish this
itself. Its entry code and compiled functions store to the stack before any
Rust function can run the walk, and those stores bypass the caches. An early
call is therefore no substitute. The integration must show that the firmware
left no modified lines over any memory it or k0 wrote with the caches off,
including the image and stack.

### ACTLR.SMP stays set

This is the one register that k0 does not return to its inherited value.
Firmware can clear SMP before it enters k0. `take` then sets it once, before
any cache operation, and changes no other bit.

- NSACR.NS_SMP must be set. Without it, Non-secure writes are ignored.
- The MMU and all caches must be off, as the TRM requires for this write.
- The processor must be an r3. On r2 the write can have no effect although it
  reads back (erratum 799270). The notice excludes r3.
- If the bit does not read back, `take` returns nothing.

The same notice names a power-down sequence as the only occasion to clear the
bit. k0 has none, so SMP stays set for either Linux. Linux itself sets it only
if it finds it clear.

### Data cache with the MMU

The data cache needs a memory map, because without the MMU every data access
is Strongly-ordered. `with_data_cache` runs one closure with both on. The
caller lends the table memory and lists the regions.

The map uses the short-descriptor format. It needs one 16 KiB table, plus
1 KiB for each section that a region covers only in part, and expresses both
1 MiB sections and 4 KiB pages. The long format would add 40-bit addresses,
which k0 does not use. Every address maps to itself. An address in no region
faults, so k0 never makes unknown memory cacheable or executable.

| Memory | Type | Execution |
| --- | --- | --- |
| `Code` | Normal, write-back, write-allocate | Allowed. Writable, since the image contains its stack. |
| `Data` | Normal, write-back, write-allocate | Never |
| `Uncached` | Normal, non-cacheable | Never |
| `Registers` | Strongly-ordered | Never |

All regions are global, non-shareable and accessible only from PL1. Domain 0
is a client, because a manager domain would ignore XN. The builder rejects
partial pages, any overlap, a region that includes the tables, and missing
or misaligned table memory. All of this happens before the first register
write.

| Inherited state | Behavior |
| --- | --- |
| Any mode but SVC | `Cpu::take` returns nothing. |
| M or C set, EE or WXN set, TTBCR.EAE set | Refused without a write. |
| TRE set, as on Mocha | Cleared before the TLB invalidation, set again at the end. |
| AFE set | Kept. The access flag of every entry is set. |
| Z | Never changed. With the MMU off it is clear on admission, so erratum 784420 cannot occur when the MMU turns off. |

Each transition is one assembly block that uses registers alone. The
compiler may use the stack before and after it, but not within it.

| Transition | Order |
| --- | --- |
| On | Walk all levels. Set TTBCR, TTBR0 and DACR, clear TRE, ISB. TLBIALL, ICIALLU, BPIALL, DSB, ISB. Set M and C, ISB, read back. |
| Off | DSB, clear C, ISB. Walk all levels. Clear M and restore TRE, ISB, read back. TLBIALL, ICIALLU, BPIALL, DSB, ISB. Then restore TTBCR, TTBR0 and DACR. |

- The walk before activation drops clean lines that are older than memory.
- With C clear, Cortex-A15 allocates no line but still hits existing ones. A
  store between the walk and clearing M could stay in a cache and be lost.
- Table walks are non-cacheable, because the tables were written with the
  data cache off.

If the enables do not take effect, the same off sequence runs and the closure
is returned unused. If SCTLR does not show M and C clear after that sequence,
the CPU waits inside the block for good. The tables may still be live then,
so neither they nor the table registers can be released. A watchdog is the
only way out. If only another SCTLR bit differs, the function returns and
reports an unconfirmed restoration.

The caller guarantees that the regions describe the hardware truthfully and
cover the whole image, stack and all other memory in use. The code checks
only the current instruction and stack addresses.

Without the MMU, a store to a buffer is ordered with the register write that
starts a device. Normal memory loses this order. The caller needs a DSB
between the two, and another between reading the completion status and
reading an `Uncached` result. A DSB after the register write is too late.
`clean_invalidate`, `give_to_device` and `take_from_device` include the
barriers for their ranges.

Firmware must have configured L2CTLR before this scope. Cortex-A15 requires
ECC, if present, to be enabled there before C is set, and ignores Non-secure
writes to the register. The scope does not check it. `CachedHash` compares
the latency field with the value of the SoC adapter. An external cache beyond
the level of coherency is not maintained and must be off or absent.

A wider scope would have to describe more memory. The framebuffer needs
`Uncached`, or `clean_invalidate` before each scanout. Before the kernel
starts, a loaded image needs `publish_code` and the scope must have ended.

### Tests and references

The [host model](../tests/arm32.rs) checks order, ranges and preserved bits.
[Another host test](../tests/entry_window.rs) checks the room for the tables.
The [ARM test](../tests/integration/arm32_cache.py) executes the real
instructions, decodes them and compares every set/way operand with the
architectural format for several geometries. It also runs a closure through
the real tables and rejects any data access inside a transition. The host
model reads the tables back with an independent walk. The CPU model has no
caches, so stale contents and timing still require a device test at
integration.

```sh
python3 -B tests/integration/arm32_cache.py
```

- [ARM DDI 0406C.d](https://developer.arm.com/documentation/ddi0406/cd),
  B2.2 for caches, B3.2 for fetches with the MMU off, B3.5.1 and B3.8.2 for
  descriptors, B3.10.2 for control register changes and B4.2.1 for the
  set/way format.
- [Cortex-A15 TRM](https://developer.arm.com/documentation/ddi0438/i),
  4.3.28 for ACTLR, 4.3.31 for NSACR, 4.3.48 for L2CTLR, 6.3 for the instruction cache, 6.4.3 for accesses with C
  clear and 7.2.3 for L2.
- Cortex-A15 errata notices
  [r2](https://documentation-service.arm.com/static/5fb64a3bd77dd807b9a80852) and
  [r4](https://documentation-service.arm.com/static/5fa29ec4b209f547eebd35a4).
  Mocha reports r3p3. Its notice was not available, so these errata are
  assumed to apply.
- [U-Boot v2025.01](https://github.com/u-boot/u-boot/blob/v2025.01/arch/arm/cpu/armv7/cache_v7.c)
  and [Linux v6.12](https://github.com/torvalds/linux/blob/v6.12/arch/arm/mm/cache-v7.S)
  for comparable sequences. U-Boot maps all 4 GiB, which k0 does not adopt.

## Boot source and diagnostics

[BootSource](../src/config/source.rs) holds an immutable partition label,
absolute path and optional archive member. The DTB adapter decodes
one string list and passes the fields to the constructor. An adapter
for another configuration format can call the same constructor.

The [firmware adapter](../src/config/firmware.rs) walks the incoming tree, collects
bootargs and initrd bounds and passes other properties to
[config/request](../src/config/request.rs). The request parser validates
the whole request and borrows disjoint ranges before changing a marker.
Only a diagnostic boot supplies one. A source on its own grants no I/O.

| Firmware request | Result |
| --- | --- |
| No k0 properties | Enter the embedded kernel with the original DTB and no peripheral access. |
| Source, manifest and explicit handoff | Verify the selected release. Preserve the input tree and edit only the copied release tree. |
| Source, signed plan and full handoff | Verify the plan, resolve one split kit and validate its descriptor and files before entry. |
| Marker, trace, source, manifest and verification result | Report the verified release and return to the embedded kernel unless handoff is explicitly requested. |
| Malformed request or incomplete diagnostic release | Stop before any marker change or peripheral access. |

The [board](../src/board/mocha/storage.rs) supplies the host and an
optional measurement sink. [Card](../src/board/mocha/card.rs) identifies
the user area inside a bounded host session. The controller restores
the session before returning the download. The release job returns
either a failure phase or a checked result. Only the result can supply
a transfer target. The observer encodes that outcome without choosing
a target. By default a failed release uses the embedded kernel.
An unresolved [power bus fault](mocha.md#core-supply-check) blocks
both Linux paths because the host cannot guarantee a safe handoff.
For full handoff the request can opt into [stock recovery](mocha.md#stock-fastboot-recovery)
with `k0,on-failure = "bootloader"`. Malformed requests still stop early.

An explicit staging request consumes a source, a sector reader and
a function that
can reserve three disjoint buffers once. The port picks the memory
window and the hardware adapter enforces its bounds. The reader has
no raw pointers or platform addresses.

A pending transfer owns the three destinations until the controller
closes. A transfer error, timeout or failed close clears them before
reuse. Only a successful close releases the buffers for hashing in RAM. The
[stage reporter](../src/probe/stage.rs) publishes all three ranges and
hashes together in a 120-byte record. The board then selects the
embedded kernel. The hashes describe the observed data. Authorization
to execute that data requires a separate trust decision.

## Release verification

The trusted inputs are the firmware RAM contract, the temporary
image including its test initramfs, and the public key selected at build
time. The disk cannot supply a new key. The diagnostic hashes alone
grant no execution rights.

For [manual kit selection](../tools/mocha/README.md#manual-kit-selection),
the host resolves a role to a directory, the expected ZIP digest and,
for split kits, the expected digest of the signed record. Only the
chosen paths, digests and requested kernel version reach k0. The reader
does not know role names.

For a [signed plan](boot-plan.md), the incoming request supplies the
partition label and path. The port provides the trusted public key.
The plan reader authenticates both roles and resolves the working override.
Each eligible role supplies its directory, pins and
kernel version to the same split reader. A rejected trial can yield only
to the working role in that verified plan. A transport failure ends
the session. The board supplies a read-only trial policy on Mocha.
The [ARM state model](trials.md#app-tail-model) composes the loader with a
durable store and watchdog through `plan::Control`. The control decides
whether to admit an automatic trial. A pending attempt carries the same
nonzero period into the report and the watchdog commit. The request parser
checks the fixed K0BR v2 reservation. The port binds the requested
medium and partition before acquiring peripherals. Only the checked target can reach the entry code.
The optional [boot report](boot-plan.md#boot-report) identifies the Linux that receives control.

The [request parser](../src/config/request.rs) distinguishes three modes.
Inspection edits a copy of the kit DTB and returns to the embedded kernel.
USB control enters the verified kernel with the firmware initramfs.
Full kit handoff requires an archive pin and the expected kernel version.
Both readers compare that version with signed metadata before opening
the payload. The [board](../src/board/mocha/release.rs) takes the exact
initramfs range from the same verified buffers that hold the kernel and
DTB. A bad section rejects the entire kit. Only the USB control mode
can pair the selected kernel with the temporary initramfs.

### ZIP input

1. [The manifest reader](../src/loader/release/manifest.rs) checks the selected
   profile and verifies the signature over the exact payload bytes.
   It returns a sequence, length and SHA-256 digest. The release policy
   compares the signed digest with the requested pin before opening the
   ZIP. Without a pin, only the original sequence is eligible.
2. [The release reader](../src/loader/release/mod.rs) reads the named archive once
   into a separate RAM grant. After the controller closes, it compares
   the digest of **all** the bytes with the signed digest. An immutable
   borrow of that copy is the only input to archive extraction.
   The [Android reader](../src/formats/android.rs) borrows the primary
   command line within the selected member. It requires a complete
   512-byte field, valid UTF-8 up to the first NUL and zero padding.
   The board decides which arguments to accept.
3. [The staging code](../src/loader/stage.rs) checks the image layout and asks
   the port for destinations. Copying or parsing a section cannot
   authorize a jump. The port verifies board compatibility, selects
   firmware arguments and edits the copied DTB within its capacity.
4. Only the release profile can construct a checked entry. Assembly
   receives the kernel and tree addresses together. A failed operation
   returns to the embedded path. No execution decision depends on a
   diagnostic buffer or a second disk read.

### Split input

A verification request without an archive member takes the optional
[split reader](../src/loader/release/split.rs). It requires a pinned
[kernel manifest](kit-layouts.md#kernel-manifest-v1) beside `zImage`.
A direct request specifies the path in `k0,manifest`. For signed plans the
[plan version](boot-plan.md#files-and-compatibility) selects the basename.
The trusted request must provide both digests. The reader compares the
SHA-256 of all 512 bytes with the selected record digest, verifies the
signature over the first 448 bytes and checks the signed ZIP digest
against the release selection. Only then may the port reserve three
disjoint destinations. The command line borrows the same record until
the tree edit finishes. The record cannot choose physical addresses.

The reader owns the grants through all file reads and hash checks.
Direct requests close the controller before hashing. A signed plan keeps
one PIO session open through verification and tree editing to allow a
working fallback. A short exclusive borrow of staging RAM ends before
the next slot can reuse it. Cleanup failure discards the checked target.
Only the signed lengths
participate in SHA-256, leaving the DTB edit allowance outside the hash.
A failed read, timeout or mismatch clears all three grants, including
the allowance. A pending split download owns the slices until verification.
A prepared candidate retains the exclusive lease and exact ranges until
the session closes. Dropping either on timeout or failed restoration
clears the destinations before another attempt can acquire them. This path never retries through the archive reader.

Both paths return `loader::release::Prepared` to the port. It contains validated
sections, the command line and the original ZIP identity. Board policy
and the tree edit still precede construction of the checked entry.
An accepted signature does not establish freshness. There is no stored
rollback counter.

## Configuration and failure policy

- **Build time** selects one port, a set of compiled capabilities and the
  embedded kernel. An omitted capability cannot be enabled at runtime.
- **Packaging** supplies the DTB and initramfs. Source properties
  select a partition, path and optional archive member. The filesystem
  is detected on the selected partition. A signed plan at a fixed path
  can change the release independently of the firmware DTB.
- **Runtime** validates mandatory inputs before handoff. An invalid image
  or malformed required tree stops the handoff. Once the tree is valid,
  a failed optional device read can be reported while Linux still starts.

The default path starts the embedded standalone zImage with a separate
DTB. The optional handoff uses a verified standalone zImage and its
own DTB. Its explicit mode selects either the firmware initramfs or
the verified kit initramfs. Appended DTBs remain future work.

The `ram-info` module is the exception. It replaces the board's `start`
with a diagnostic that has no success value, so the entry can only stop.
It rejects storage modules and an embedded kernel at build time. Its
package has no kernel packer. See the [RAM report](../tools/mocha/README.md#ram-report).

See the [Mocha port](mocha.md) for the actual entry sequence, physical
layout and peripheral wiring.
