# Display ownership and panel startup

[Boot with a logo](../tools/mocha/README.md#boot-logo) borrows a running
display. On verified boot k0 shows the mark and version during storage
access and verification. A compatible signed kit can take over the live
frame. Otherwise k0 disables its window before Linux entry, leaving a black
background. The panel stays powered at firmware timings. The standalone probe still
holds the image for three seconds and restores the original window. The [entry probe](../tools/mocha/README.md#panel-state)
records the inherited state. [Independent startup](#independent-panel-startup)
currently runs only against register models.

## Framebuffer handoff

The [display driver](../src/drivers/display/tegra/scanout.rs) supplies a
[framebuffer description](../src/boot/framebuffer.rs) from the confirmed window.
The byte stride includes row padding. The port supplies the controller identity.
The [Linux adapter](../src/linux/handoff.rs)
reads the root property `k0,framebuffer-handoff-v1` from the selected,
verified kit. The value must reference the enabled controller. Disabled
ancestors, ambiguous handles, a conflicting framebuffer or reservation,
or insufficient space leave the ordinary prepared tree intact. The
FDT writer requires an empty reservation map, fixed two-cell addresses
and sizes under `/reserved-memory`, and empty `ranges`. The output nodes
are the handoff signal. The logo trace records only presentation.

The [FDT writer](../src/formats/fdt/simplefb.rs) adds a [simple-framebuffer](https://github.com/torvalds/linux/blob/master/Documentation/devicetree/bindings/display/simple-framebuffer.yaml)
under `/chosen` and a matching `no-map` region under `/reserved-memory`.
Both edits are sized before either is applied. The tree keeps its original
address, boot arguments, initrd range, report and console. The selection
result carries the display decision with the kernel and tree. Discarding
a candidate also discards its decision.

On Mocha, the input property is
`k0,framebuffer-handoff-v1 = <&{/host1x@50000000/dc@54200000}>;`.
Use this **only** with a kernel that preserves scanout through DC and
IOMMU attachment. The resulting `framebuffer@87400000` nodes cover
`[0x87400000, 0x88000000)`. DC0 A reads 1536 × 2048 pixels at stride
6144. RGBA bytes in increasing address order are `a8b8g8r8` on this
little-endian CPU. The `display` property references DC0.

The full surface is prepared before the signed plan is read, including
when the selected kit ultimately declines handoff. k0 checks both
register banks, format, addressing and sibling windows on activation.
The port owns the display throughout storage access. Storage must leave
DC, display translation and its clocks untouched. After publication k0
does not reprogram the controller or reacquire HOST1X. Only the selected kit
with both output nodes keeps the window. A missing or unconfirmed frame,
an unmarked kit, ZIP boot and embedded fallback never request transfer.
When k0 has a live window to retire, an unconfirmed disable stops entry.

Linux must keep the display domain, clocks, DSI links, panel and backlight
running, preserve DMA addressing across IOMMU attachment, and take over
at a frame boundary before reusing the reserved pixels. The root property
alone cannot establish that k0 transferred a frame. The ARM model stops
at kernel entry and cannot verify that transition on hardware.

## Logo layout on Mocha

[The board](../src/board/mocha/logo.rs) accepts one known firmware
layout. A changed firmware base address alone is enough to skip the logo.
k0 never dereferences the old address or writes into the old image.

| Window A | Firmware | Compact logo | After retirement |
| --- | --- | --- | --- |
| Enabled | Yes | Yes | No on boot, yes after standalone probe |
| Buffer register | `0xad012000` | `0x87de0000` | `0xad012000` |
| Position | 0, 0 | 512, 896 | 0, 0 |
| Size | 1536 × 2048 | 512 × 1088 | 1536 × 2048 |
| Source width in bytes × height | 6144 × 2048 | 2048 × 1088 | 6144 × 2048 |
| Line stride register | `0x0c001800` | `0x00000800` | `0x0c001800` |

The [shared layout](../src/board/logo.rs) places both assets at the same
coordinates in the full and compact surfaces. The compact window covers rows 896 through 1983. The 512 × 256 logo starts
at row 896, as before. A separate 512 × 64 band starts at row 1920 and
centers the version 96 pixels above the bottom edge. Black rows separate
the two assets. The controller supplies the black margins outside A.
Windows B and C stay disabled.

1. [SoC access](../src/hardware/soc/tegra124/mod.rs) checks the display
   domain, isolation clamps, gates and resets. The supported firmware
   profile requires HOST1X from locked PLLP_OUT0, DISP1 from locked
   PLLD_OUT0 and the DSI clock output
   enabled before the first DC read. Other clock trees skip presentation.
   It temporarily ungates HOST1X if necessary.
   The logo requires the two DSI clocks on and both hosts out of reset.
   This path does not probe the DSI hosts or send panel commands.
2. [Scanout](../src/drivers/display/tegra/scanout.rs) checks continuous
   DSI output, black background, disabled windows B and C, matching
   active and assembly registers for A, linear RGBA8 and no pending
   update. The board requires the CPU MMU and data cache off and a zero
   DC address-space register. The other two MC reads returned all ones.
   They cannot establish the global SMMU state.
3. [Entry](../src/hardware/entry.rs) requires known initrd bounds, an
   empty FDT reservation map and all inputs outside staging. It carves
   the surface out of staging before loading any candidate. The signed
   plan uses the last 12 MiB. A probe or ZIP boot uses the last
   2.125 MiB at `0x87de0000`. The archive starts at `0x86000000`
   and its 20 MiB limit leaves either frame untouched.
   [ARM32](../src/hardware/arch/arm32/mod.rs) initializes the aligned
   buffer to opaque black in groups of eight words using STMIA. It
   refuses empty or partial blocks. [Frame](../src/drivers/display/frame.rs)
   validates every run and skips stores for pixels already black.
   The build host rasterizes the caption, so k0 needs no font renderer.
4. The [driver](../src/drivers/display/tegra/scanout.rs) programs the
   assembly bank and requests UPDATE and ACT_REQ for general state and
   A. It checks the active bank before returning a `Scanout` that owns
   the frame. The board releases temporary HOST1X access between commits.
5. The [board](../src/board/mocha/display.rs) chooses the lifetime.
   The probe waits and restores the original frame. Verified boot starts
   reading immediately. When retiring a frame after storage, k0 reacquires display
   access and checks that A still shows its frame. It submits the
   original geometry and address with A **disabled** in one update.
   The active and assembly banks must confirm the change before k0 can
   enter either kernel. A requested bootloader reset after storage
   failure takes precedence over disable. That path never hands RAM to
   Linux, even if the reset fails.

A refusal before programming leaves the original frame untouched. If
presentation times out, k0 attempts to restore the previous window.
An unconfirmed restore or disable after two attempts stops handoff with
`Error::Scanout`. Dropping the Rust borrow cannot stop display DMA.

### ARM execution with a modeled display

[The Unicorn test](../tests/integration/logo.py) executes the ARM image
against a register model, captures window A from guest RAM and checks
the bytes against the [reference frame](../tools/logo.py). For a successful
presentation with the version, trace slots 30–34 should read
`87de0000 03800200 04400200 00000001 00000003`. Slot 35 measures scratch initialization
and decoding in hexadecimal microseconds. It excludes both display
commits and the three-second hold. Only the tablet can supply the actual
elapsed time.

[The combined test](../tests/integration/boot_logo.py) checks the active
window on every card command, compares guest pixels after staging and
checks the final DT at the address passed in ARM r2. It covers the live
frame, refusal at activation, unmarked kits and embedded fallback. A
failed disable is retried once. The test can export the dev input and
Linux trees with `--trees DIR` for independent comparison.

### Measurements on Mocha

These measurements predate the change of frame address and boot policy.

RAM boots used the same `7.3.9-smoke-c2de5df13fb4` kernel and default
logo. Slot 35 measures preparation only. Each row below reports one boot
unless multiple measurements are listed.

| k0 commit | Pair | Render path | Microseconds |
| --- | --- | --- | ---: |
| `a92ec7b` | `be36d6ac` | Original 512 × 256 logo | 140396 |
| `cd6f42d` | `4c2c78ab` | Caption in a 512 × 2048 window | 1077767 |
| `9c2227c` | `bd4e0fb7` | Cropped window and aligned pixels | 313201 |
| `8b5df94` | `dcc86a8e` | Single-word fill | 274657 |
| `dbd088e` | `055d956d` | ARM store multiple | 84587 |
| `fc88516` | `6fccfdb4` | Skip redundant background stores | 36150, 36149, 36158 |

All three timing runs reported `1-6fccfdb4` with distinct Linux boot IDs.
Trace slots 30–34 matched the values above. Slot 35 read `00008d36`,
`00008d35` and `00008d3e`. Linux reported `tegradrmfb` and DSI-1 connected
and enabled. The modeled output matched the original full-height version
frame byte for byte. On a fourth boot of the same image, the operator
confirmed that the version was visible on the tablet. Slot 35 again
reported 36149 microseconds.

### Hardware evidence for the earlier 512 × 256 window

RAM boot of [c86934b](https://github.com/arttttt/k0/commit/c86934b729673c6f767a98a2db6f7432556ea528)
used kernel `7.3.9-smoke-28aeac512d33`. Inspection pair `28fce15b`
established the original window layout. Logo pair `31017eb6` changed
the USB marker from `0-31017eb6` to `1-31017eb6` on a fresh boot.
Trace slots 30–34 recorded the following values.

```text
84000000 03800200 01000200 00000001 00000003
address  position size     restored hold complete
```

The logo was visible on the tablet. Linux reported `tegradrmfb` and DSI-1 connected
and enabled. The [ARM model](../tests/integration/logo.py) independently
checks the frame bytes, failure paths and handoff. Neither the trace nor
the visible logo tells us which earlier firmware stage supplied each rail.

## How other bootloaders handle the display

| Implementation | Decision and mechanism | Application to k0 |
| --- | --- | --- |
| [lk2nd build selection](https://github.com/msm8916-mainline/lk2nd/blob/main/lk2nd/display/rules.mk) | [Continuous splash](https://github.com/msm8916-mainline/lk2nd/blob/main/lk2nd/display/cont-splash/target_display.c) reads a running Qualcomm display pipe, maps its buffer and sets up refresh. A panel build uses [selection code](https://github.com/msm8916-mainline/lk2nd/blob/main/lk2nd/display/panel/oem_panel.c) and [LK display setup](https://github.com/msm8916-mainline/lk2nd/blob/main/dev/gcdb/display/gcdb_display.c). | Select capabilities independently. A failed attempt to adopt firmware state gives no authority to cycle power. |
| [Hekate on Tegra210](https://github.com/CTCaer/hekate/blob/9bd664520bfb9a82c49924168b3120cf83678780/bdk/display/di.c#L353-L601) | Stops previous hardware if needed, sets up power, clocks, pins and low-speed DSI, identifies the panel and sends its commands. It transitions to video and calibrates the PHY. Window setup, backlight control and [shutdown](https://github.com/CTCaer/hekate/blob/9bd664520bfb9a82c49924168b3120cf83678780/bdk/display/di.c#L682-L806) are separate operations. | Split the DSI transport, panel protocol and presentation. Switch regulator, PLL and panel tables are specific to its hardware. |
| [coreboot on Tegra124](https://github.com/coreboot/coreboot/blob/e29d16ab53c19dc254ecab1b2260c5784cf1d249/src/soc/nvidia/tegra124/display.c#L197-L319) | Configures DC, PLLD, an eDP link through SOR, a framebuffer and backlight. Publishes the buffer to its payload. | Useful DC and memory reference. Its eDP path cannot drive the Sharp panel. |
| [coreboot on Tegra210](https://github.com/coreboot/coreboot/blob/e29d16ab53c19dc254ecab1b2260c5784cf1d249/src/soc/nvidia/tegra210/dsi.c#L920-L1024) | Brings up DSI hosts, programs PHY timing, calls the JDI panel preparation code, starts video and hands mode information to the payload. | The closest coreboot example of the split between host and panel. |
| [U-Boot Mocha WIP](https://github.com/Insei/u-boot/blob/ab0249bc72498b6122502ce6798d37b3541349a8/drivers/video/tegra124/display.c#L343-L375) | Attaches two DSI hosts. The [backlight hook](https://github.com/Insei/u-boot/blob/ab0249bc72498b6122502ce6798d37b3541349a8/drivers/video/tegra124/panel.c#L105-L192) also powers the panel and sends DCS commands before the hosts enter video mode. | Useful board-specific precedent. Its success message does not establish that both hosts started. |

The Mocha port needs careful review. In this revision the
[DSI initialization](https://github.com/Insei/u-boot/blob/ab0249bc72498b6122502ce6798d37b3541349a8/drivers/video/tegra124/dsi_new.c#L989-L1012)
reverses the value and address in the DSIB pad-control write. It also
ignores preparation errors. [Earlier pinmux setup](https://github.com/Insei/u-boot/blob/ab0249bc72498b6122502ce6798d37b3541349a8/board/nvidia/mocha/pinmux-config-mocha.h#L309-L312)
selects DSIB too, so the bad write alone does not explain panel behavior.
The [U-Boot tree](https://github.com/Insei/u-boot/blob/ab0249bc72498b6122502ce6798d37b3541349a8/arch/arm/dts/tegra124-mocha.dts#L35-L50)
places the ganged-mode reference on B. The [Linux tree](https://github.com/arttttt/SmokeMainline/blob/d88db0afbbce4f1e9d73fcd16ec4ed872b6a5bc5/arch/arm/boot/dts/nvidia/tegra124-xiaomi-mocha.dts#L38-L97)
places it on A. Compare physical link addresses and pixel ranges before
translating labels such as master and slave. Test with an asymmetric
image that exposes swapped or missing halves.

## Independent panel startup

The Mocha entry point can inspect the display with `--panel-state`.
The [board](../src/board/mocha/display.rs) reports a matching video configuration
only if reset is released, both bias supplies are requested and the
[dual-link registers](../src/drivers/display/tegra/state.rs) agree with
the expected split. It treats all other cases as unknown. Neither result
grants permission to take over the panel.

The [probe](../src/hardware/soc/tegra124/panel.rs) borrows HOST1X and
restores the DC read selector. It requires a continuous 1536 × 2048 DSI
mode in both banks on Mocha. It checks power and isolation for DIS and
SOR, the module clocks and resets, the DSIB pad route and the locked
PLLD output. It reads six registers per host and leaves the receive FIFO
alone. It never writes DSI registers.

The earlier RAM pair `44f2cc2b` recorded the DSIA low-power clock gated
and the DSIB low-power clock enabled. Its old access rule skipped both
hosts. The NVIDIA downstream `dbg_dsi_show` path in `dsi_debug.c` reads
host registers with `tegra_dsi_clk_enable` in `dsi.c`. That function
enables the main module clocks. Panel read transactions enable LP clocks
separately. The [ARM replay](../tests/integration/panel_state.py) combines
the original CAR values with simulated host registers.

On Mocha, RAM pair `3a762dac` at k0 `83879da` returned the following
registers in 402 µs. The DSIA low-power gate was still off. Slot 37
was 1 and slot 39 was `000c1600`. The control left all 40 slots blank.

| Host | POWER | CONTROL | STATUS | GANGED | START | SIZE |
| --- | --- | --- | --- | --- | --- | --- |
| A | 1 | `00103032` | 0 | 1 | 0 | `03000300` |
| B | 1 | `00103032` | 0 | 1 | 768 | `03000300` |

Both hosts used the expected 768-column halves. The matching logo test
`93656004` reported a completed hold and restored window A. These pairs
used the USB console kernel `7.3.9-smoke-c2de5df13fb4`. Its build manifest
includes the DSI handoff and Sharp power patches linked below. The earlier
kernel `7.3.9-smoke-28aeac512d33` lacked both. During the earlier test
the firmware logo returned after k0, then the panel appeared gray despite
Linux reporting an enabled connector. With the newer kernel, the observer
confirmed visible Linux console text both on direct boot and after the
k0 logo. The comparison does not isolate a particular patch.
A repeat of the old direct boot also showed text, as did the
new snapshot run. The old gray screen has no established cause.

[Command preparation](../src/drivers/display/tegra/clocks.rs) still
requires both LP clocks from PLLP at 68 MHz. Its target for two four-lane
RGB888 links is three bits per lane per pixel. The DDR clock is half the
per-lane bit rate. The audit rejects PLLD slow mode, which adds a divide
by eight in NVIDIA's `ap15rm_clock_config.c`. The command profile does
not describe the inherited firmware clock tree.

Run `make MODULES=panel host-test` to exercise the optional drivers.
[Mocha tests](../tests/mocha_panel.rs) connect the board pins and Palmas
to the Sharp power sequence and exercise the two DSI register banks
through command mode, video and shutdown. The [DSI preparation tests](../tests/mocha_panel/prepare.rs)
also exercise this model with missing writes and a busy host. The
[Palmas model](../tests/mocha_panel/supplies.rs) distinguishes a lost
acknowledgement with working readback from a bus that stays unavailable.
The [packet model](../tests/mocha_panel/controller.rs) runs the Tegra
controller with a port-supplied reset callback. After an uncertain write,
only a fresh read can unlock writes. A failed reset keeps the original
Palmas owner and pending shutdown. The production reset path still needs
the port's bus ownership, clock and pinmux guarantees. The integrated
[backlight test](../tests/mocha_panel/backlight.rs) uses a simulated
frame callback. DC frame progress and RAM release are tested separately. Completion of
a host transfer alone cannot confirm that the panel accepted a command.

The firmware does not construct [panel power](../src/board/mocha/panel/mod.rs).
A real entry must first establish bus and GPIO ownership, determine who
controls shared LDO5 and supply measured clocks. The [clock checks](../src/drivers/display/tegra/clocks.rs)
require a stable configuration. They cannot start PLLD or establish the
actual rate. The model's reset timeout of `0x2000` ticks also needs
validation on the board.

A stopped display controller does not prove that the panel is powered
off. The [Linux handoff fix](https://github.com/arttttt/SmokeMainline/blob/ff15ba62ea4fe5db61847ea009eeaf02bd1cb820/patches/dsi-handoff/0001-drm-tegra-dsi-firmware-stream.patch)
describes both hosts staying busy after STOP. The [panel fix](https://github.com/arttttt/SmokeMainline/blob/ff15ba62ea4fe5db61847ea009eeaf02bd1cb820/patches/sharp-panel/0001-drm-panel-sharp-lq079-power-sequence.patch)
describes an active controller with both halves scanning and a dark
panel. Distinguish three entry conditions.

| Observed state | Permitted action |
| --- | --- |
| Known running firmware layout | Borrow window A and release it according to the boot or probe policy above. |
| Known off, with exclusive control of the required resources | The board may construct the startup path below. Require explicit selection for the first experiments. |
| Partially initialized, unknown or shared | Skip presentation. Record accessible state. Never power-cycle a panel as a fallback for an unfamiliar window. |

### Component boundaries

Keep one Mocha target. Its composition root chooses the entry path.
The logo renderer needs only a frame. It has no reason to know whether
firmware or k0 prepared the panel. The components follow the existing
[ownership rules](architecture.md).

| Location | Responsibility |
| --- | --- |
| `hardware/soc/tegra124/` | Grant register access while domains, clocks and resets permit it. Manage pinmux and shared clock ownership. |
| `drivers/display/tegra/` | Separate DC mode and window programming from a pair of DSI hosts, D-PHY timing and MIPI calibration. Report which host failed and at what step. |
| `drivers/display/panel/` | [Sharp LQ079L1SX01](../src/drivers/display/panel/sharp/lq079l1sx01/mod.rs) owns power sequencing and delays. [Commands](../src/drivers/display/panel/sharp/lq079l1sx01/commands.rs) use `DisplayCommandSetWriter` for short MIPI Display Command Set writes. |
| `drivers/backlight/` | Check LP8556 configuration and control brightness over an injected I²C bus. |
| `board/mocha/` | Specify LDO voltages, CABC mode, panel endpoints and GPIO wiring. Connect the above objects to the clock, GPIO, I²C and Palmas providers. Decide when the frame may be released. |

The [panel connector](https://www.beyondinfinite.com/lcd/Library/Sharp/LQ079L1SX01.pdf#page=16)
defines IOVCC, VSP, VSN and reset. The [Mocha adapter](../src/board/mocha/panel/mod.rs)
uses one verified IOVCC source. Mocha P2B schematic sheets 8, 10 and 24
(PDF pages 13, 15 and 29) show these connections to J1101 pin 17.

| Assembly | Electrical path | Control used by k0 |
| --- | --- | --- |
| P2B as drawn | U600 E1 → AVDD_LCD_LDO2 → R1103 (0 Ω) → VDD_1V8_LCDIO | LDO2 only. S1100 and R1109 are marked NM. |
| Alternative, only if verified | SMPS8 → S1100 A2 to A1 → VDD_1V8_LCDIO, R1103 absent | GPIO4 (U600 G9) → EN_VDD_1V8_LCD → S1100 B2. The board must verify the SMPS8 input. |

An unknown assembly, both paths fitted or neither fitted must use
`IoSource::Unverified`. Check the revision, population, continuity and
1.7–1.9 V at pin 17 before assigning a profile. No reading of the GPIO4
latch identifies that population. An existing shared supply must stay
stable throughout the session. Releasing it leaves IOVCC powered. The
driver requires independently switchable VSP and VSN.

The board requests 1800 mV on LDO2 and 1200 mV on LDO5. The Palmas
driver rejects unrepresentable requirements during construction and checks
VSEL before switching an LDO. It never writes VSEL. Account for other
consumers, including camera and HSIC supplies, before granting control.

The early platform entry establishes access to shared services.
Panel initialization stays optional even for a board with early init.
A target using an inherited window can omit the panel, PMIC and DSI
command drivers entirely.

### Mocha reference sequence

These values come from the linked Linux tree and board patches. They are
inputs to a register model and still require validation at k0 entry.
The [Sharp LCY-W13Z51 power-on table](https://www.beyondinfinite.com/lcd/Library/Sharp/LQ079L1SX01.pdf#page=21)
sets minimum delays of 10, 10 and 20 ms between I/O, positive bias,
negative bias and reset release. The reset pulse needs 10, 10 and 30 ms.
Step 3 follows the slightly longer Linux delays. Confirm the panel
revision and actual fixed supplies before testing.

1. **Establish ownership.** Capture the state at the actual entry point.
   Compare it with the fastboot RAM entry. Account for DIS/SOR, HOST1X,
   DISP1, PLLD, both DSI and low-power clocks, reset lines, pad mux and
   the shared DSI/CSI supply. A firmware `boot-on` declaration alone
   cannot tell us what an earlier stage enabled. Keep the light off.
2. **Prepare the hosts.** Resolve DSI-A at `0x54300000` and DSI-B at
   `0x54400000`. Confirm LDO5 at 1.2 V and DSIB pinmux. Calibrate both
   groups, masks `0x060` and `0x180` from the [SoC tree](https://github.com/arttttt/SmokeMainline/blob/d88db0afbbce4f1e9d73fcd16ec4ed872b6a5bc5/arch/arm/boot/dts/nvidia/tegra124.dtsi#L207-L249). On Tegra124 the latter uses the
   [CIL C/D registers for pads 7 and 8](https://github.com/arttttt/SmokeMainline/blob/ff15ba62ea4fe5db61847ea009eeaf02bd1cb820/patches/dual-dsi/0002-host1x-tegra124-dsi-pad-calibration.patch).
   Set timeouts and D-PHY timing before sending commands. Bound all waits.
3. **Bring up Sharp.** Follow the [board supplies](https://github.com/arttttt/SmokeMainline/blob/d88db0afbbce4f1e9d73fcd16ec4ed872b6a5bc5/arch/arm/boot/dts/nvidia/tegra124-xiaomi-mocha.dts#L2635-L2665)
   and [reset sequence](https://github.com/arttttt/SmokeMainline/blob/ff15ba62ea4fe5db61847ea009eeaf02bd1cb820/patches/sharp-panel/0001-drm-panel-sharp-lq079-power-sequence.patch).
   Hold PH3 low. Enable the verified IOVCC path above. Wait 12 ms,
   raise VSP (PI4), wait 12 ms, raise VSN (PS2), wait 20 ms. Each delay
   begins after the provider's rise time and readback. The nonzero rise
   and discharge bounds in the model are synthetic. Measure them on the target.
   Drive PH3 high for 10 ms, low for 10 ms, then high for 32 ms.
4. **Send commands to both links.** The [Sharp driver](https://github.com/arttttt/SmokeMainline/blob/d88db0afbbce4f1e9d73fcd16ec4ed872b6a5bc5/drivers/gpu/drm/panel/panel-sharp-lq079l1sx01.c#L72-L86)
   sends sleep out, waits 120 ms, sets brightness to `0xff`, power save
   to `0x01` and display control to `0x2c`, then sends display on. The
   k0 model substitutes Sharp's `0x02` for Linux's `0x01`. The
   board patch adds a 150 ms settling delay. A failure on either host
   aborts the pair. Panel brightness and backlight current are separate.
5. **Start video.** Use four lanes per link, RGB888, A for the left
   768 columns and B for the right 768. The [panel mode](https://github.com/arttttt/SmokeMainline/blob/d88db0afbbce4f1e9d73fcd16ec4ed872b6a5bc5/drivers/gpu/drm/panel/panel-sharp-lq079l1sx01.c#L107-L119)
   has totals 1728 × 2072 at 60 Hz. The [Linux clock calculation](https://github.com/arttttt/SmokeMainline/blob/d88db0afbbce4f1e9d73fcd16ec4ed872b6a5bc5/drivers/gpu/drm/tegra/dsi.c#L990-L1050)
   starts at 214824 kHz, yields 80559000 bytes/s per lane and rounds the
   bit rate up to 645 MHz. It requests a 322.5 MHz parent and shift
   divider field 1. Check achieved rates on hardware. Program a known
   window, latch the mode and verify frame progress on both halves.
6. **Enable the backlight last.** BB4 controls the 1.8 V enable supply.
   The [LP8556 node](https://github.com/arttttt/SmokeMainline/blob/d88db0afbbce4f1e9d73fcd16ec4ed872b6a5bc5/arch/arm/boot/dts/nvidia/tegra124-xiaomi-mocha.dts#L967-L1050)
   specifies I²C address `0x2c`, device control `0x83`, initial brightness
   `0x1f` and board configuration bytes. Check [register readback](https://github.com/arttttt/SmokeMainline/blob/ff15ba62ea4fe5db61847ea009eeaf02bd1cb820/patches/lp855x-backlight/0001-backlight-lp855x-register-readback.patch)
   and confirm a visible pattern on both halves. With control `0x83`
   and PWM_DIRECT clear, [brightness depends on both PWM and the register](https://www.ti.com/lit/ds/symlink/lp8556.pdf#page=15).
   The [board session](../src/board/mocha/panel/backlight.rs) accepts a fresh
   frame-end event, raises PBB4 and waits 2 ms before I²C. The
   [driver](../src/drivers/backlight/lp8556.rs) requires evidence
   of a high PWM input and a completed frame before lighting the panel.
   It writes only the brightness register and leaves EPROM untouched.

### Differences to resolve before testing

Steps 4 and 5 describe the [Tegra Linux implementation](https://github.com/arttttt/SmokeMainline/blob/d88db0afbbce4f1e9d73fcd16ec4ed872b6a5bc5/drivers/gpu/drm/tegra/dsi.c#L923-L976).
Sharp lists video transfer before sleep out and a wait of six frames.
Linux prepares the panel before enabling video and waits 120 ms after
sleep out. Six frames at 60 Hz take 100 ms. A timer alone cannot prove
those frames were transmitted. The model follows Linux and
sends commands before video. Entering host mode replaces the DSI control
word and clears video enable.

For CABC command `0x55`, the Mocha model selects on (`0x02`). The k0 driver
exposes only off (`0x00`) and on, as documented by Sharp LCY-W13Z51
tables 15 and 19. Linux's `0x01` is outside those tables. This choice
still needs hardware validation. Compare the fixed rail descriptions
(Sharp lists nominal ±5.6 V, Mocha names
5.5 V supplies). Do not retune a rail from a nominal value in the table.

### Failure and handoff

For the first independent startup, shut the display down before Linux.
If brightness might have changed, read it again before attempting zero.
A pending shutdown keeps its original I²C session. Before the first
brightness write, return only the enable line raised by this session
to its verified low state. This shuts down the part even if its ROM
profile differs (TI SNVS871M §8.4.1). Never adopt an inherited high EN. After a confirmed zero, retry only the remaining enable-gate
operation. If the controller faulted before transfer or during a packet,
the exclusive port restores the controller before a fresh read. A write
alone cannot trigger recovery.
The [Sharp power-off table](https://www.beyondinfinite.com/lcd/Library/Sharp/LQ079L1SX01.pdf#page=22)
turns off backlight and display, waits at least 100 ms before sleep in,
then waits at least 150 ms before stopping video. It distinguishes LP
and HS command requirements. The model follows a different order.
After confirming backlight off, it stops DC, checks the active window
and route, waits for both hosts to become idle and returns them to LP.
It sends display off (`0x28`), waits 100 ms, sends sleep in (`0x10`)
and waits 150 ms. Verify this order on the panel. Confirm DC has stopped
fetching before releasing RAM. Assert reset, then disable VSN, VSP and I/O in order with
10 ms before each step. Wait for the provider's discharge bound and
check the output again before starting the next 10 ms interval. If a
wait fails, repeat it even if the latch is already low. Preserve shared
regulators. On partial failure
unwind only completed steps. Never release frame RAM on a timeout with
unknown fetch state.

When the light callback cannot confirm darkness, `cold::present` returns
`Failure::Pending`. Keep that owner, the light session and frame memory.
Call `pending.retry(timer, || session.retry_off().is_ok())`. A failure
returns the owner again. Only after a successful stop may the caller
stop both DSI links, issue sleep commands and power down the panel.

A successful retry reports any original presentation error separately
from completion of the stop. A persistent LP8556 status fault prevents
lighting, but once register mode and zero brightness are confirmed it
does not prevent shutdown.

On Linux, `make MODULES=panel host-test` also runs the end-to-end test
with a low static address for the ARM32 frame. To run it separately, use

```sh
RUSTFLAGS=-Crelocation-model=static cargo test --locked --no-default-features \
  --features panel --test mocha_panel retry_light_then_stop -- --ignored
```

Keeping the logo on screen into Linux would need a separate contract.
[lk2nd's simplefb path](https://github.com/msm8916-mainline/lk2nd/blob/main/lk2nd/display/simplefb.c) reserves the
buffer and describes its geometry to Linux. k0 would also need to keep
the clocks, rails and address mapping valid until DRM takes over. The
current staging buffer is temporary and has no such reservation.

Acceptance requires a cold entry with the initial state recorded, an
asymmetric visible frame, independent link and backlight checks, bounded
failure tests for each step, confirmed shutdown and a fresh Linux boot
with working display. A restart of an already powered panel exercises a
different transition and should be recorded separately.
