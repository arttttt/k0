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

An exit is usable only after the host acknowledges the reply and the port
confirms shutdown. A staging callback must keep a prepared image private
until both operations succeed. Any error invalidates that image.

## Controller ownership

The [Tegra124 adapter](../src/drivers/usb/tegra124.rs) requires live
USBD clocks, a released controller and a warm device PHY with valid VBUS.
The port supplies the operational register window, register layout, a
timer and a dedicated coherent 4 KiB DMA page. It must keep that grant
exclusive until shutdown, including across error returns. A failed stop
quarantines the page and forbids Linux entry. The caller must re-establish
the speed after reset before rebuilding the endpoint list.

The [queue implementation](../src/drivers/usb/chipidea/dma/) separates
control and bulk heads, transfer descriptors and packet buffers. The
[link](../src/drivers/usb/chipidea/link.rs) handles setup, control data,
status and both directions of endpoint one. See the upstream
[ChipIdea register layouts](https://github.com/torvalds/linux/blob/v6.6/drivers/usb/chipidea/core.c#L49-L94),
[DMA formats](https://github.com/torvalds/linux/blob/v6.6/drivers/usb/chipidea/udc.h#L16-L54)
and [Tegra USB roles](https://github.com/torvalds/linux/blob/v6.6/drivers/usb/chipidea/ci_hdrc_tegra.c#L55-L89).

The physical port still needs verified PHY and DMA ownership after EBT,
a product identity, integration into board entry and testing on Mocha.
An active controller or unknown owner must be left alone.

## Reproduce the checks

```sh
make MODULES=fastboot host-test
K0_CONTROL=/path/to/control.img cargo test --locked --no-default-features \
  --features fastboot --test fastboot client -- --ignored --nocapture
```

The first command exercises a simulated controller at both packet sizes,
including reset races. The second runs the host fastboot client against
a loopback TCP fixture. It expects a compatible prebuilt boot image and
computes its test pin before accepting the client. It stops after staging.
Neither command enumerates a physical USB device or jumps to Linux.
