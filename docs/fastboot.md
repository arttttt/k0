# Fastboot on a USB device port

The optional `fastboot` module provides a protocol engine and device
controller code. Mocha still uses stock fastboot for recovery. Building
this module does not expose a USB device on the tablet.

## Entry and trust

The board must receive an explicit local request before opening a port.
A boot failure alone must preserve the configured recovery path. The
[profile](../src/fastboot/usb/profile.rs) takes the product owner's
assigned VID/PID, the board serial number and product name, and a trusted
SHA-256 digest for one legacy Android image. The test identity exists only
in host fixtures. No identity has been assigned to the Mocha port.

A download uses a dedicated RAM buffer of at most 20 MiB. The USB client
cannot change the digest. The session accepts one complete command per
packet and allows a download to span packets. A new download discards
the old one. A disconnect or reset clears partial and complete downloads.

| Command | Effect |
| --- | --- |
| `getvar` | Read version, version-bootloader (`k0`), product, max-download-size or is-userspace. |
| `download` | Receive exactly the requested number of bytes within the buffer. |
| `boot` | Check the digest, then use the shared [staging path](../src/loader/stage.rs). |
| `continue` | Request the ordinary boot path. |
| `reboot-bootloader` | Request stock recovery. |
| Other commands, including `flash` and `erase` | Return FAIL and clear the download. |

The board passes its staging callback to `serve`. The digest check
precedes the callback. Inside `stage::downloaded`, the shared Android
reader validates the sections and passes the command line and owned
destinations to the board. The board must validate the command line,
check DT compatibility and prepare the final Linux tree. A refusal
clears the destinations. The raw protocol reply carries a provisional
result. USB service releases it only after the host acknowledges OKAY
and the queues stop. The caller must additionally require success from
`with_device` before using it.

## Controller ownership

The [Tegra124 adapter](../src/drivers/usb/tegra124.rs) requires live
USBD clocks, a released controller and a warm device PHY with valid VBUS.
The port supplies the operational register window, a timer and a
dedicated coherent 4 KiB DMA page. The driver uses the low-power
register layout. Keep the grant exclusive until shutdown. A refusal
before use leaves the controller with its previous owner. `Running`
means that DMA may still be active. `Quarantined` means the controller
stopped but ownership of every queue could not be established. Both
errors forbid Linux entry and reuse of the page.

`serve` counts the total session budget in microseconds between polls,
including completed requests. The current bounded transfer can run
past this limit. A new SETUP supersedes an unfinished control transfer.
A completed status handshake still takes effect. An OUT packet completed
during flush is consumed once. A failed descriptor terminates the
session. A reset discards the download. Wait for the port change and
for reset to clear before reading the speed. If the returned
`Failure::Speed` differs from the grant, finish controller shutdown,
rebuild the endpoint list with the reported speed and open a fresh
session.

The [queue implementation](../src/drivers/usb/chipidea/dma/) separates
control and bulk heads, transfer descriptors and packet buffers. The
[link](../src/drivers/usb/chipidea/link.rs) handles setup, control data,
status and both directions of endpoint one. See the upstream
[ChipIdea register layouts](https://github.com/torvalds/linux/blob/v6.6/drivers/usb/chipidea/core.c#L49-L94),
[DMA formats](https://github.com/torvalds/linux/blob/v6.6/drivers/usb/chipidea/udc.h#L16-L54)
and [Tegra USB roles](https://github.com/torvalds/linux/blob/v6.6/drivers/usb/chipidea/ci_hdrc_tegra.c#L55-L89).

Before connecting Mocha, verify PHY and clock ownership across controller
reset, the DMA address seen through the SMMU and the entire buffer map.
Reserve the download, output sections and queue page without overlap.
An active controller or unknown owner must be left alone. Assign a USB
identity and define how USB boot and continue interact with trial
accounting and the boot report before enabling the port.

## Reproduce the checks

```sh
make MODULES=fastboot host-test
K0_CONTROL=/path/to/control.img cargo test --locked --no-default-features \
  --features fastboot --test fastboot -- --ignored --nocapture
```

The first command exercises a simulated controller at both packet sizes,
including reset races. The second runs the host fastboot client against
a loopback TCP fixture. Supply a compatible Mocha dev image. The test
computes its digest before accepting the client and stops after staging.
A separate fixture computes matching digests for a foreign DT and an
unsupported command line and requires both to fail board validation.
Neither command enumerates a physical USB device or jumps to Linux.
