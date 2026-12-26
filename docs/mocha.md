# Mocha port

The [architecture](architecture.md) defines the port's responsibilities.
This page describes the ARM32 firmware entry used on Xiaomi Mi Pad.
For packaging and verification see the [RAM boot procedure](../tools/mocha/README.md).

## Entry and peripherals

```text
ARM _start
  ├─ board_main                         binds the selected memory profile once
  │   └─ board::start(entry)            composes the board peripherals
  │       └─ entry.prepare(...)         validates RAM, zImage and DTB
  │           ├─ describe(tree)         resolves the eMMC controller
  │           ├─ request::parse         validates inputs and optional outputs
  │           └─ run(inputs, access, memory, emmc)
  │               ├─ ordinary embedded  → return without MMIO
  │               ├─ acquire(access)    → Clocks, Counter
  │               ├─ with_display       → temporary logo or display probe
  │               └─ with_sdmmc         → Emmc → release, staging or inspection
  └─ back in _start
      ├─ r1 != 0                        → checked kernel and tree in r0 and r1
      ├─ r1 == 0 and r0 == 0            → embedded zImage
      └─ r1 == 0 and r0 != 0            → invalid firmware input, wait
```

The board skips device acquisition when there is neither a release
request nor a hardware trace. A release can use eMMC without a trace.
A missing or unavailable host leaves the embedded kernel selected.

With `MODULES=` there is no peripheral code. A diagnostic tree can
still carry the legacy color request (`k0,display = <1>`) and storage
samples. This lets the isolation test reuse one tree across builds.
Omitted peripherals remain untouched. Window inspection (2), a logo (3)
and panel state (4) require their respective modules. An unsupported
request stops before changing the marker. In particular, a logo requires
`logo` in both the standalone and combined modes.

### Display lifetime

The [display adapter](../src/board/mocha/display.rs) calls
`clocks.with_display(&timer, |io, dsi, soc| …)`. The callback receives
exclusive access to head A, the combined gate/reset check for both DSI
hosts and a shared SoC reference for reading memory translation state.
It constructs `Display` with the panel size of 1536 × 2048.

| Decision | Owner | Consequence |
| --- | --- | --- |
| Is the head accessible? | [Tegra124 clocks](../src/hardware/soc/tegra124/mod.rs) | Check DISP1, the display domain and HOST1X reset. Temporarily enable HOST1X if necessary. |
| Which operation was requested? | [Board](../src/board/mocha/display.rs) | Dispatch the DTB request to inspection, colors or the optional logo. |
| Can the controller use our scratch RAM? | [Logo](../src/board/mocha/logo.rs) and [entry](../src/hardware/entry.rs) | Check addressing and borrow a bounded buffer outside the live inputs. |
| Can the current window be changed? | [Scanout](../src/drivers/display/tegra/scanout.rs) | Check both register banks and require a known linear window. Check the active window after presentation and after release. |
| Can RAM be reused? | [Board](../src/board/mocha/display.rs) | Reserve an accepted frame or confirm retirement before Linux entry. |

The register borrow ends before HOST1X returns to its original state.
The color check can run alongside SDMMC4. Window inspection, panel
diagnostics and a standalone logo each skip storage. An explicit verified
handoff can request a logo first. The [display contract](display.md#framebuffer-handoff)
uses a full 12 MiB surface for a signed plan and a compact 2.125 MiB
surface otherwise. The selected, compatible kit may take over the full
surface. Other paths retire the boot window after closing the card. A requested fastboot reset
after storage failure never enters Linux and skips that display step. A disabled head can skip
presentation safely.
[Panel diagnostics](../src/hardware/soc/tegra124/panel.rs) read the
[Mocha pins](../src/board/mocha/pins.rs) and both DSI banks when the
power and clock checks permit it. The [Tegra124 pin table](../src/drivers/gpio/tegra/tegra124.rs)
associates each GPIO with its pinmux register. Mocha assigns those pins
to reset, VSP, VSN and backlight I/O. Both the probe and the power
provider use that assignment. Only the trace encoder orders the four
samples into slots 21–24. See
[display ownership](display.md) for the measured register values and
the separate work required to start a powered-off panel.

## Physical layout

The port permits the loaded image in `[0x80000000, 0x88000000)`.
The aligned DTB must fit below `0xfd000000` without overlapping the
image. These limits describe the inherited RAM layout. The entry
does not configure the memory controller.

### Integration package limits

The board [build profile](../src/board/mocha/board.mk) uses the input
addresses from the [Mocha ARM test](../tests/integration/release.py).
The model places the payload at `BASE = 0x80a00000`, the initramfs at
`USB_INITRD = 0x82000000` and the DTB at `IN_TREE = 0x83400000`.
These are assumptions for the packaging budget. The ARM entry still
derives its load address from the PC and the DTB address from r2.

The initial load limit subtracts the 128 KiB workspace described below
from the gap before the ramdisk. An embedded kernel can relocate while
decompressing. The [integration guide](integration.md#firmware-contract)
gives the separate check for the relocated copy and expanded Image.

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
The port also defines an absolute `__stack_fill` word for the ARM scanner.
The build script inserts the same repeated byte into the linker fill
pattern and final stack word. The scanner compares the value directly,
without adding the runtime load address.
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
ARM's compressed kernel also needs writable memory immediately **after**
the zImage file. Mocha leaves 128 KiB there before aligning the ramdisk.
The gap is outside the payload length and all hashes. For kernel-1 the
file ends at `0x84793a08`. BSS and the stack extend to `0x84794a20`, with
up to 64 KiB of heap above the stack. Starting the ramdisk at the next
page alone would let the decompressor overwrite it.

| kernel-1 data | Start | Exclusive end |
| --- | --- | --- |
| zImage | `0x84000000` | `0x84793a08` |
| Verified initramfs | `0x847b4000` | `0x84967981` |
| DTB including edit capacity | `0x84968000` | `0x84980af7` |

The workspace is a port assumption for these builds. Recheck both the
output footprint and workspace with each new kernel. The ARM model
[executes the decompressor](../tests/integration/early_memory.py)
and compares the initramfs and edited DTB at the Image entry point.

The loaded image includes the stack and embedded kernel. Its bounds
come from entry, the tree length comes from its validated header, and
the initramfs bounds come from the firmware's chosen node. The port
requires all three ranges to be present, disjoint, within usable RAM
and clear of the inherited framebuffer. The first 128 MiB also exclude
the observed framebuffer and upper firmware reservations.

[The planner](../src/boot/placement.rs) aligns each section to 4 KiB
and checks the complete span, including gaps and tree growth. Addresses
in the Android header have no role in this calculation.

## Partition and file selection

The packer places the request in the outer boot image's firmware DTB.
On the inherited entry EBT passes that tree in r2. For example, the
signed-plan layout uses these properties inside `/chosen`.

```dts
k0,boot-device = "emmc";
k0,boot-source = "APP", "/kernels/boot-plan.bin";
k0,signed-plan;
k0,handoff = <2>;
```

Omitting `k0,boot-device` selects eMMC. There is no implicit partition
or plan path. The board DTS describes the controller. A plain embedded
boot with no request never looks for a plan.

| Selection | Source |
| --- | --- |
| Medium, GPT label and absolute plan path | Incoming [request](../src/config/request.rs) |
| First sector and length | Matching entry in the checked [GPT](../src/storage/gpt.rs) |
| Expected GPT label and directories for both roles | [Signed plan](boot-plan.md#wire-format) |
| Local working override | Plan path with `.working` appended |
| Files within each directory | New plans use `kernel-manifest.bin`, `zImage`, `initramfs.cpio.gz` and `board.dtb` |
| Embedded fallback | Kernel in the loaded payload, initramfs and tree supplied at entry |

Moving the plan within a partition requires updating the incoming path
and moving any override with it. Changing the label or kit directories
also requires signing a matching plan. Neither change requires recompiling
the generic reader. Keep the packer and installer in sync. k0 never
opens a partition named `LNX` for fallback. Linux userspace selects its
own root filesystem.

The [Mocha port](../src/board/mocha/reporting.rs) binds the selected
medium and GPT label to [K0BR v2](boot-plan.md#boot-report) before
peripheral access. Embedded fallback preserves the requested location.

## Finding eMMC

The [Mocha port](../src/board/mocha/mod.rs) has three distinct trees.

| Tree | Available | Use |
| --- | --- | --- |
| [k0 board tree](../src/board/mocha/mocha.dts) | Compiled into storage builds | CAR and soldered eMMC wiring and limits |
| Firmware DTB | ARM entry register r2 from EBT | Live host constraints, boot request, initramfs bounds and embedded Linux inputs |
| Signed kit DTB | After reading APP and verifying the kit | Linux hardware description and edited handoff properties |

For the stock Mocha layout the outer Android boot image contains its
DTB in the legacy `--dt` section. EBT reads that section, adds firmware
arguments and initramfs bounds to the copy and passes its address in r2.

The inherited entry requires both hardware descriptions to agree on the
controller and provider. Use the narrower bus and lower ceiling. Firmware
can restrict the board resources. It cannot grant an extra eMMC host.
Removable SD still requires the separate inherited socket description.
The k0 tree contains no Linux policy and never replaces the Linux DTB.
An independent entry will need to establish powered hardware, supply
boot inputs and obtain a Linux tree without EBT. Embedding the board
description alone does not provide that entry.

| Tegra124 host | Board connection | Access by k0 |
| --- | --- | --- |
| SDMMC1 | Wi-Fi over SDIO | None |
| SDMMC2 | Disabled | None |
| SDMMC3 | microSD slot | Optional read-only SDHC, requires inherited power and clock |
| SDMMC4 | Soldered eMMC | PIO when available |

The [Tegra124 adapter](../src/hardware/soc/tegra124/sdmmc.rs) accepts a
single root-bus host with the SDMMC4 window at `0x700b0600` of size
`0x200`. It checks the compatible string, status, one, four or eight wired data lines
and `non-removable`. The Wi-Fi controller also has `non-removable`.
Reordering the `mmcN` aliases has no effect.

Both the clock and reset must reference the same enabled Tegra124 CAR
provider and line 15. The phandle value can change between builds.
Only the SoC adapter can grant access to the register window, after checking
the live clock and reset. Missing or conflicting device descriptions skip
storage checks and preserve the embedded path.

## Card read clock

The port starts with the firmware's 51 MHz SDMMC4 input and identifies
the card on one line at /128 (398.44 kHz). The [board description](../src/board/mocha/mocha.dts)
sets independent limits for each timing. The [board policy](../src/board/mocha/card.rs)
tries each operating point in order, widest supported bus first.
Mocha's `max-frequency` is the 200 MHz HS200 bus ceiling. With the
current PLLP divider choices, k0 can select up to 163.2 MHz on eight
lines or 81.6 MHz on four lines.

| Timing | Lines | Card clock | Additional requirements |
| --- | --- | --- | --- |
| HS200 | 8 | 163.2 MHz | Same card and tuning requirements as 81.6 MHz, plus the [core supply check](#core-supply-check) |
| HS200 | 8 or 4 | 81.6 MHz | eMMC 4.5+, HS52 and HS200 at 1.8 V, confirmed CMD21 window |
| DDR52 | 8 or 4 | 40.8 MHz | eMMC 4.4+, HS52 and DDR at 1.8 V, DDR width switch |
| High-speed SDR | 8, 4 or 1 | Up to 25.5 MHz | TAP 0, TRIM 4, timeout field 0xe and HS support |
| Legacy SDR | 8, 4 or 1 | Limited by CSD and port | Other inherited delays or short timeout restrict SDR to one line at up to 6.375 MHz |

The [Tegra124 adapter](../src/hardware/soc/tegra124/sdmmc.rs) checks
the incoming bus width and frequency ceiling. Both fast timings need
unambiguous, enabled, always-on supplies with equal minimum and maximum
values of 1.8 V for VCCQ and 3.3 V for VCC. A `no-1-8-v` property rules
them out. HS200 needs `mmc-hs200-1_8v` in the firmware tree. Mocha's own
board tree grants DDR52 independently. Either `mmc-ddr-1_8v` or
`mmc-hs200-1_8v` in the firmware tree identifies the fixed 1.8 V bus for
this grant. The latter alone says nothing about DDR support on the card.
Eight lines require the SDHCI capability bit in every timing.

The [SDMMC clock resource](../src/drivers/clock/tegra124/sdmmc.rs) checks a locked
fixed PLLP and the initial SDMMC4 source. The chainloaded port still
requires powered rails, configured pinmux, a live controller out of reset,
a stable internal clock and the 51 MHz source. An autonomous entry must
establish those prerequisites. k0 leaves the PLL and rails unchanged.

The [pad driver](../src/drivers/mmc/tegra/pads.rs) takes the pull-up
and pull-down offsets from the [board DTS](../src/board/mocha/mocha.dts).
On this fixed 1.8 V bus, `k0,calibration-offsets` uses bits 6:0 for
pull-up and 14:8 for pull-down, as in R24.1 `calib-1v8-offsets`.
Tegra124 uses VREF 7 and a 1 µs calibration step.

Clock delays are independent of pad calibration. The built-in SDMMC4
node supplies `k0,tap-delay` (8 bits), `k0,trim-delay` and
`k0,ddr-trim-delay` (5 bits each). Missing or out-of-range values
invalidate that board host. The host also requires `max-frequency`,
`k0,sdr-max-hz`, `k0,calibration-offsets` and `k0,max-power-class`.
DDR support requires `k0,ddr-max-hz`. The incoming tree can limit the
bus width and clock but cannot replace the board profile.

The board checks CLK, CMD and all eight data pins before granting fast
timings. Mismatched routing restricts the session to SDR. k0 does not
rewrite the pinmux. The SoC adapter lends the [drive group](../src/drivers/mmc/tegra/drive.rs)
one register for the duration of the session.

The built-in node requires `k0,drive-ohms` (33 or 50 at 1.8 V).
The boolean `k0,high-speed-mode` selects HSM. Mocha uses 50 ohms with
HSM enabled, as in R24.1 `drive_gma`. The static codes from K1 TRM
table 63 are UP 2 and DN 1. They are independent of the calibration
offsets. The group must already select the low-impedance driver,
fastest slew and disabled Schmitt trigger.

With SDCLK gated and the internal clock stable, k0 checks the drive
settings before powering the comparator. If the calibration engine is
disabled, k0 saves the original word, applies only the UP, DN and HSM
fields if needed and checks the result. An enabled engine requires the
existing drive settings to match. Passive probes never write this group.

For each fast transition k0 gates the card clock while keeping the internal
clock running, saves the writable controls, sets VREF 7, powers the
comparator and triggers calibration with offsets 2/2. It waits at most
10 ms with a separate poll limit. The driver requires ACTIVE to assert
and then clear, checks the configuration and four nonzero, nonsaturated
codes, then powers down the comparator. Missing that pulse rejects the
transition. An enabled engine with the same profile also gets a fresh
cycle. For a live engine, the voltage reference and offsets must match
the board. A fresh code measured with different settings cannot serve
the original profile after handoff. A disabled engine requires no such
match. Periodic calibration, overrides and busy hardware rule out this path.

On exit k0 restores and checks the writable controls. Generated codes
are read-only. They remain refreshed for an enabled profile and have
no effect once auto-calibration is disabled. A stuck calibration retains
the internal clock with SDCLK gated. If calibration stays busy or the
original pad controls cannot be confirmed, k0 leaves GMA at the applied
profile. If the GMA write itself fails to restore, its state is unknown.
In either case the embedded kernel may inherit changed drive settings.
An unconfirmed restoration bars further card access, including an SDR retry.

The SDMMC4 source stays on the fixed 408 MHz PLLP. CAR divider codes
14, 8 and 3 supply 51, 81.6 and 163.2 MHz respectively. The SDHCI
BASE_CLK_FREQ field rounds the two transfer inputs up to 82 and 164 MHz.
Clock calculations use the exact rates. DDR52 divides 81.6 MHz by two.
The vendor clock follows the R24.1 Tegra12 quirks with PADPIPE override
enabled and SPI override cleared during the session.

### Core supply check

The SoC adapter caps HS200 at 81.6 MHz on discovery. The Mocha board can
raise that cap for an active eMMC request only when both trees allow
eight lines and at least 163.2 MHz. A lower ceiling in either tree wins.
Passive probes and SD reads skip I2C5.

* Check the clocked fuse shadow for SKU `0x27`. R24.1
  `tegra12_speedo.c` maps it to SoC speedo ID 0. For that group the
  SDMMC4 row in `tegra12_dvfs.c` requires at least 1125 mV above
  136 MHz. The board limits the grant to 1150 mV.
* Require gated I2C5 with its inherited PLLP /9 source, live CL_DVFS,
  DVCO held in reset and the documented DFLL reset profile including
  arbitration. Check for pending I²C requests twice, 2 µs apart, before
  opening the gate, around reset and after the exchange. No DFLL writes.
* Validate the packet configuration and observe FIFO counts and interrupt
  state for 600 µs. On this port PACKET_TRANSFER_STATUS can retain BUSY
  after ALL_DONE and RX drain. It cannot establish a fresh packet boundary.
  Reset only I2C5 and verify reset defaults. Restore the packet settings
  and check CONFIG_LOAD and readback before sending a packet.
* Read TPS65913 SMPS7 control and voltage twice. Require identical pairs,
  AUTO or PWM and the low range. Steps are 10 mV, so the accepted setpoints
  are 1130, 1140 and 1150 mV. This checks the programmed setpoint. It cannot
  detect transient voltage drops. k0 writes no regulator settings.
* Close the clock gate and verify it before any card access. An unknown
  SKU, an incompatible static configuration or an unsuitable sample leaves
  the lower cap in force. A lone NACK allows the same fallback after a
  50 µs STOP delay and confirmed controller reset and restoration.

Activity detected after opening the gate, a timeout, arbitration loss or
unconfirmed restoration forbids Linux entry. If the bus may still be active,
k0 leaves its clock on. With [stock recovery](#stock-fastboot-recovery)
configured, k0 requests a reboot into the bootloader. Otherwise the ARM
entry stub stops with `PowerBus` (9). The screen may remain still. Hold
Power to force a restart. No boot report can be delivered to Linux here.

### Card negotiation and tuning

CMD6 can change only volatile BUS_WIDTH, HS_TIMING and POWER_CLASS.
For wide SDR the power class must be zero at the qualified VCC, or
zero in both voltage tables if VCC is unknown. The fast modes read the
width-specific class from EXT_CSD for the device supply. Mocha caps it
at 13, the class observed on SDW16G under Linux. k0 verifies any nonzero
class by reading it back. A class retained after CMD0 is cleared and
checked on the one-line identification bus.

The host checks CMD13 after switching and compares stable EXT_CSD
fields after changing width and again at transfer speed. BUS_WIDTH is
write-only. DDR52 uses TAP 4 and TRIM 0. HS200 starts at TAP 4 and TRIM 4,
then tests taps 11 through 255. Each CMD21 uses 128 bytes on eight lines
or 64 bytes on four. A passing sample requires Buffer Read Ready, no
error, Execute Tuning clear and Sampling Clock Select set. The host
keeps SDCLK running for 1 ms after a corrupt command response. It
rechecks the point three quarters across the widest passing window of
at least six taps. A failed transition requires reidentification and
matching card fields before the next candidate. After a failed 163.2 MHz
tuning attempt, k0 restores the 51 MHz input, identifies the card again
and tunes independently at 81.6 MHz. Without a high-rate grant it goes
straight to 81.6 MHz. It never repeats that point for the same width.

Single sectors use CMD17. A contiguous extent can use up to 128 sectors
per request. CMD23 gives the card the same nonzero count as SDHCI
(JESD84-B51 §6.6.7.1). CMD18 uses PIO, a buffer-ready event per block,
transfer completion and a TRAN check. A successful counted read ends
itself. On interruption, query the state and issue CMD12 only in DATA.
Even a failed stop gets a bounded reidentification attempt. A failed
read never resumes midway or starts another candidate on that lease.

See [storage session failure](#storage-session-failure) for shutdown
order, recovery checks and the one permitted SDR retry.

On one Mocha with an SDW64G, RAM probes found the widest passing CMD21
windows at taps 75–176 at 163.2 MHz and 75–223 at 81.6 MHz. The selected
taps (150 and 186) passed the final check. A diagnostic read of the first
MiB of APP in 256 eight-sector transfers matched the SHA-256 from Linux
at both rates. These observations cover one device under warm restart.

A passive fastboot probe on one Mocha with an SDW16G found calibration
disabled and GMA at 0x00108040. Two RAM boots read LBA 1 over eight
lines. All 512 bytes matched Linux in both modes. The HS200 probe at
81.6 MHz spent 46 µs in pad calibration. The DDR52 probe at 40.8 MHz
spent 45 µs. The second probe restricted the incoming tree to DDR,
which also limited the embedded Linux kernel. These measurements cover
the pad calibration step only. They exclude CMD21 and card transfers.
See the [trace fields](../tools/mocha/README.md#trace-fields) for the actual
mode and the first rejection.

## Temporary release entry

The [release profile](../src/board/mocha/release.rs) reserves the upper
half of the staging window for one archive of at most 20 MiB. The lower
half holds the sections and up to 16 KiB for DTB growth. The firmware
inputs must be clear of the entire window. The port currently requires
an empty FDT reservation map and checks the release's named reservations,
2 GiB memory node, board compatibility and PSCI method.

Verification alone prepares the release ramdisk addresses for inspection.
USB control (`k0,handoff = <1>`) preserves the temporary initramfs at
`0x82000000` and limits its end to `0x83400000`. Full kit handoff
(`k0,handoff = <2>`) uses the verified initramfs at its staged address.
The firmware initramfs remains available for the embedded fallback.
The release tree receives bootargs and both initrd bounds. Diagnostics
add the updated `k0,probe` marker. A [signed plan](boot-plan.md) can
request a [boot report](boot-plan.md#boot-report).

The assembly entry preserves the firmware machine ID. For freshly copied
code it checks that the MMU and data cache are off, issues barriers and
invalidates the instruction cache. Linux receives zero in r0, the
machine ID in r1 and the edited DTB address in r2, following the
[ARM Linux entry protocol](https://docs.kernel.org/arch/arm/booting.html).

### Caches during verification

The optional modules [`icache` and `dcache`](architecture.md#cpu-cache-control)
speed up the section hashes of a signed plan. `mocha_defconfig` selects
neither. Without them k0 writes no cache register.

A build with one of them is experimental and only for a temporary
`fastboot boot` on a tablet whose firmware has been checked as below. Do not
install it in LNX. k0 cannot read whether the firmware left modified lines in
L2, and neither the device tree nor a version string proves it. The evidence
comes from the code of one bootloader:

* The stock bootloader of V9.2.4.0 (`bootloader.bin`, 4194304 bytes) clears
  SCTLR.C and cleans and invalidates every level up to the level of coherency.
  Then it turns the MMU off, clears ACTLR.SMP, I and Z, and branches in SVC
  mode with interrupts masked.
* Clean lines from its own instruction fetches can remain. k0 removes them
  before it enables a cache.

The caches also require that neither the AVP nor any DMA master writes to the
k0 image or to staging from the entry on. k0 cannot check this. For
`fastboot boot` the port accepts it as an assumption, not as a proven fact.
k0 without caches already relies on exclusive use of this memory, and the
[ARM boot protocol](https://docs.kernel.org/arch/arm/booting.html) requires
all DMA devices to be quiet before a kernel starts. The caches add one
exposed object, the translation tables, while a scope with `dcache` runs.

The firmware code supports the assumption in these points:

* USB: the transfer of the image into DRAM has completed before the
  bootloader starts it. The bootloader checks the transfer status and length.
  The same queue then receives the `boot` command into IRAM, and the replies
  are sent from IRAM. Before it loads the kernel, the bootloader stops the USB
  device controller.
* AVP: after it has started the CPU, the first boot stage halts the AVP in a
  loop. It writes the STOP mode without a wake event to HALT_COP_EVENTS
  (Tegra K1 TRM, 15.2.2). No code that starts the AVP again has been found.
  One branch of the bootloader and the flow controller accesses of TOS have
  not been examined for this.
* eMMC: the bootloader closes SDMMC4 before it copies the kernel. It releases
  the DMA buffer and stops the card clock. This depends on a reference count
  that the code alone does not prove. Earlier k0 records agree with it. They
  show no active transfer and a stopped card clock at the entry.

Not established are the channels of the APB DMA, the BSEV and the devices
behind the clock registers V, W and X. The TRM gives no independent guarantee
that all USB writes have reached memory. The CPU admission neither reads nor
stops any of these bus masters. The storage driver of k0 initializes SDMMC4
separately and transfers data without DMA. A start from LNX is not qualified.
The same code covers the CPU state there, but DMA has not been examined.

Compare the installed firmware before every first use of such a build on a
tablet, and again after any firmware update. EBT is the boot partition, RBL
its backup, NVC the first boot stage and TOS the secure monitor. Set each
variable to the block device with that partition label. The commands only
read.

```sh
for part in "$EBT" "$RBL"; do head -c 4194304 "$part" | sha256sum; done
head -c 100324 "$NVC" | sha256sum
head -c 1667584 "$TOS" | sha256sum
```

| Partition | Image | SHA-256 |
| --- | --- | --- |
| EBT, RBL | `bootloader.bin` of V9.2.4.0 | `37cc04f3569899c818875d34b151907980fbda98cd4421e3b272dad16f239fa6` |
| NVC | `nvtboot.bin` of V9.2.4.0 | `4cb0c3941e66fd5768cc0845a2d827b617cebf916ba7940737e63e6c61695d73` |
| TOS | `tos-psci-0.2-uart-stage3.img`, the patched PSCI 0.2 image | `00161e2102504bdac77c8bf364fc1b1de32afe3d367b0e93495cb20de2593300` |

With any other value do not start a build with `icache` or `dcache`.

k0 checks the following on every boot. The requirements come from the Tegra
K1 TRM, 14.1.1 and 9.2.15, and from the firmware code. The values were read on
one tablet after `fastboot boot`, by a build without the cache modules.

| Register | Requirement | Read at entry |
| --- | --- | --- |
| MIDR | Cortex-A15 r3p3 | `413fc0f3` |
| SCTLR | M, C, I and Z clear | `10c5007a` |
| ACTLR | SMP, bit 6, clear | `00000000` |
| NSACR | NS_SMP, bit 18, set | `00060c00` |
| L2CTLR | Data RAM latency, bits 2:0, of at least 3 cycles | `03801402`, 3 cycles |
| PWRGATE_STATUS | CE0 and C0NC on. CE1 to CE3, CELP and C1NC off. | `01fec15f` |

L2 of this SoC has no ECC or parity, so L2CTLR needs nothing else. An
unexpected value keeps the inherited state. The [measurement](../tools/mocha/README.md#measure-the-signed-app-boot)
reports the values and which caches were really on.

A fault or hang while a cache is on has no way out. k0 has no exception
handler and starts no watchdog there, and it waits for good if the MMU or data
cache cannot be turned off. The screen stays still. Hold Power to force a
restart.

### Console profiles

For a signed plan, set `k0,profile = "dev";` under the firmware DTB's
`/chosen` to enable UART. The default is `public`. The [board policy](../src/board/mocha/args.rs)
requires an exact match between the profile, signed command and kit DTB.
Changing an allowed signed command requires updating the corresponding
k0 profile and deploying a compatible k0 build before switching kits.

| Profile | Signed command | Required original APP DTB /chosen |
| --- | --- | --- |
| public | `rdinit=/init fbcon=font:TER16x32 consoleblank=0 panic=10 console=tty0 quiet` | Empty |
| dev | `rdinit=/init fbcon=font:TER16x32 console=tty0 console=ttyS0,115200n8 consoleblank=0 panic=10` | Only `stdout-path = "serial0:115200n8";` |

Both profiles append the validated firmware arguments `mem=`,
`lp0_vec=2896@0xfdfff000` and `androidboot.serialno`. Embedded Linux keeps
the firmware command line.

### RAM banks

For a release request with valid bootargs, k0 reads `MC_EMEM_CFG` once.
The [board](../src/board/mocha/ram.rs) accepts a window of 2 or 3 GiB and
calculates the banks from it. EBT keeps the top 42 MiB below 4 GiB, and RAM
from 4 GiB on forms a second bank.

| Window | Required `mem=` arguments, in this order |
| --- | --- |
| 2048 MiB | `mem=2006M@2048M` |
| 3072 MiB | `mem=2006M@2048M mem=1024M@4096M` |

The number, order and values of the firmware's banks must match. Linux then
receives all of them. An unknown window, a different list or a command line
that fills EBT's 1024-byte buffer disables the external kernel before any
card command. A signed plan reports reason 2. The trace of a direct request
has 1 in slot 39. The usual fallback follows.
The [RAM report](../tools/mocha/README.md#ram-report) uses the same check.

A match means that the firmware's two sources agree. It does not measure or
test the installed DRAM. k0 itself never uses RAM above 4 GiB. The memory
node of the release tree must still describe 2 GiB. Linux replaces it with
the banks from `mem=`. A kernel without LPAE ignores the second bank and
runs with the first one. Memory timings and suspend on a 3 GiB tablet are
the kernel's task.

What has been checked so far:

- **3 GiB tablet.** The RAM report read `MC_EMEM_CFG = 0x00000c00` and
  matched both firmware banks to the 3072 MiB window. The diagnostic stops
  before starting Linux and does not access the high bank. We have yet to
  boot an external Linux kernel through k0 on this tablet.
- **2 GiB tablet.** The same report read `MC_EMEM_CFG = 0x00000800` and
  matched the single firmware bank to the 2048 MiB window. In a separate
  RAM boot, k0 loaded a signed kit from APP. All 176 bytes of K0BR v2
  matched the expected result (working, reason 0). Linux received
  `mem=2006M@2048M` and listed `80000000-fd3fffff` as System RAM in
  `/proc/iomem`. The two `no-map` regions in the kit's device tree cover
  the last 2 MiB of that bank (`0xfd400000` through `0xfd5fffff`).
- **ARM model.** The [kernel-1 replay](../tests/integration/early_memory.py)
  continues from k0's output tree. [app_arm.py](../tests/integration/app_arm.py)
  runs it for both sizes with the public profile. `arm_add_memory` receives
  one bank for 2 GiB and both banks for 3 GiB. This kernel has no LPAE and
  keeps only the low bank, so the replay does not show Linux using RAM above
  4 GiB.

### Storage session failure

A transfer error and the cleanup result are reported independently.
Trace word 21 describes the last session, including the SDR session
after a retry. It is 1 on success, 0 on ordinary failure and 2 when
reset, card recovery or controller restoration could not be confirmed.
When storage owns the diagnostic slots, word 16 identifies the first
unrecovered step. Code 1 means the command/data line reset failed,
2 means reselecting or checking the card failed, and 3 means the host
could not restore its bus, PHY or controller state. Word 17 records the
last command issued during recovery, including when the final register
check fails. It stays blank (`--------`) if no command was issued.
A zero means CMD0. Words 22–24 retain the original command, IRQ and response.

After an eMMC error, mode change or counted read, the host recovers any
interrupted transfer. For an orderly HS200 exit it first reduces the
clock and switches the card to HS. On both fast paths it then gates
SDCLK and restores the calibration controls. Once these are confirmed,
it restores and reads back the original GMA word if changed. It also
restores and verifies the SDMMC4 source in CAR, vendor clock and
vendor misc, and clears the active signaling mode. It restarts at the
identification clock on one line, sends CMD0 and reselects the card.
Emergency recovery can reset the command and data lines and proceed
directly to the identification bus. Finally the host gates SDCLK and
checks the restored host width, timing and divider. Failures during
initialization after the first configuration write also run cleanup.

A failed session discards its download. Only a fast data read error
with confirmed cleanup permits the release job to open one fresh SDR
session. It restarts at the partition table, clears the previous report
and repeats verification within the original work deadline. A signature
failure or an unconfirmed cleanup cannot initiate a retry. No DMA
addresses are armed.

The embedded fallback can still start and Linux must initialize its own
host. A configured stock bootloader fallback still takes precedence.
This policy applies to read-only PIO. A future bus master or an armed
watchdog needs a separate transfer-of-ownership contract.

The storage job reserves the last 2 s of a 60 s budget for cleanup. Its
58 s work deadline includes identification, reads and verification of
both candidates in a signed plan. Checks run between blocks and hash
chunks. These bounds cannot preempt a synchronous operation. The
physical port uses `ReadOnly` and cannot commit or arm a trial.

For two 20 MiB payloads the minimum data time alone is 52.63 s at
6.375 MHz on one line and 1.64 s at 25.5 MHz on eight. At identification
speed the same payload would need 842 s. The lower bounds exclude
metadata, command overhead, CPU work, hashing and recovery. A late trial
failure can exhaust the budget before working finishes. The embedded
path remains available. The [ARM stress test](../tests/integration/large_kit.py)
uses signed synthetic kits and models data clocks. It cannot establish
a wall-clock bound on a physical board.

The low bank from the firmware has 2006 MiB. It starts at 0x80000000 and
ends at 0xfd600000. k0 stops its usable range 6 MiB earlier at 0xfd000000,
keeping a conservative margin including ramoops and the firmware
reservations at 0xfd400000 and 0xfd4c0000. The LP0 vector at 0xfdfff000
lies above both limits.

### Optional microSD

Build with `MODULES="sd stage"` for a staging probe or add `sd` to an
existing handoff build. In the firmware tree put `k0,boot-device = "sd";`
beside the existing `k0,boot-source` in /chosen. Omitting the device
keeps eMMC. An unknown device, a repeated property or requesting SD
without the module rejects the request before modifying probe outputs.

Mocha uses the enabled SDMMC3 node with four data pins and CAR clock
and reset ID 69. The driver requires an inherited 51 MHz source,
an already powered 3.3 V socket, PV2 low and PR0 driven high. It never
switches supplies or selects SDMMC1. On a missing or unusable card it
does not try the eMMC partition with the same name. SD v2 high capacity
cards with default TRAN_SPEED 0x32 start at 398 kHz, then switch to
6.375 MHz after selection. Identification alone would take over 190 s
to read a 9.7 MB kit, exceeding the 60 s session limit. The hardware
data timeout must already be set to 0xe. SD uses one-bit PIO and the same ReadBlocks,
GPT and loader interfaces as eMMC. Byte-addressed cards are unsupported.
The DT uses GPIO flags 0. The model assumes insertion
pulls PV2 low and also requires SDHCI insertion and stability. The
inserted level and EBT setup with a card remain unverified. In all 21
available firmware traces the SDMMC3 gate was off. k0 refuses that
state. It checks the host voltage selection, signaling and PR0 only.
It cannot measure the rails or enable vmmc, which is shared with eMMC.
Only the model has transferred data from SD. Test with
`python3 -B tests/integration/emmc.py "$PAIR" --sd` on a stage pair.

### Stock fastboot recovery

For ordinary full-kit handoff only, add `k0,on-failure = "bootloader";`
to /chosen. A missing source, failed verification or failed kit preparation
requests the Tegra bootloader reboot mode. k0 preserves unrelated scratch
bits, verifies the write, then requests one PMC reset. If a mode is already
pending or reset fails, execution stops. This assumes EBT honors bootloader
mode, as tested on Mocha. An invalid incoming DT or a failure before
parsing the request still stops at entry. USB controls and probes must
omit this property. Without it the embedded fallback remains available
for ordinary kit failures. An unresolved [power bus fault](#core-supply-check)
blocks both Linux paths and honors the same reboot request.

For a manual recovery from power-off, hold Volume Down and Power and
check `fastboot devices` over USB. The automatic path was checked from
stock fastboot using a RAM-only image with a nonexistent APP kit. The same
serial disappeared and returned in 2.7 s, answering `getvar product` with
Mocha. Neither a visible screen nor UART was needed for this check.
Use `tests/integration/recovery.py CONTROL K0_BIN` for the ARM failure
and pending-mode checks. The test only creates an image with `--image`.
