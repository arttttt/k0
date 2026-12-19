//! Resolve the supported Tegra124 eMMC wiring from the firmware tree.
//! A register tuple can only select a known window. It never becomes a pointer.
use super::{CAR_BASE, CAR_SIZE};
use k0::linux::{Node, visit_nodes};

pub(super) const BASE: usize = 0x700b0600;
pub(super) const SIZE: usize = 0x200;

pub struct Sdmmc {
    gate: u32,
}

fn enabled(status: Option<&[u8]>) -> bool {
    matches!(status, None | Some(b"okay\0" | b"ok\0"))
}

fn window(base: usize, size: usize) -> [u8; 16] {
    ((base as u128) << 64 | size as u128).to_be_bytes()
}

impl Sdmmc {
    pub(super) fn gate(&self) -> u32 {
        self.gate
    }

    pub fn emmc(tree: &[u8]) -> Option<Self> {
        let mut car = None;
        let mut host = None;
        visit_nodes(tree, |node| {
            match node.depth {
                0 => {
                    let cells = node.properties([b"#address-cells", b"#size-cells"])?;
                    if cells != [Some(2u32.to_be_bytes().as_slice()); 2] {
                        return None;
                    }
                }
                1 => {
                    let [reg] = node.properties([b"reg"])?;
                    if reg == Some(&window(BASE, SIZE)) {
                        if host.is_some() || !node.name.starts_with(b"mmc@") {
                            return None;
                        }
                        host = Some(node);
                    } else if reg == Some(&window(CAR_BASE, CAR_SIZE)) {
                        if car.is_some() {
                            return None;
                        }
                        car = Some(node);
                    }
                }
                _ => {}
            }
            Some(())
        })?;
        let host = host?;
        let [
            compatible,
            status,
            width,
            fixed,
            no_mmc,
            clocks,
            resets,
            clock_name,
            reset_name,
        ] = host.properties([
            b"compatible",
            b"status",
            b"bus-width",
            b"non-removable",
            b"no-mmc",
            b"clocks",
            b"resets",
            b"clock-names",
            b"reset-names",
        ])?;
        if compatible? != b"nvidia,tegra124-sdhci\0"
            || !enabled(status)
            || width? != 8u32.to_be_bytes()
            || !fixed?.is_empty()
            || no_mmc.is_some()
            || clock_name? != b"sdhci\0"
            || reset_name? != b"sdhci\0"
            || clocks? != resets?
        {
            return None;
        }
        let (phandle, id) = clocks?.split_at_checked(4)?;
        let gate = u32::from_be_bytes(id.try_into().ok()?);
        if gate != 15 || phandle != car_handle(car?)? {
            return None;
        }
        // phandles are tree-wide. A second owner, even below a bus,
        // makes the controller's clock and reset references ambiguous.
        let mut found = false;
        visit_nodes(tree, |node| {
            let [handle] = node.properties([b"phandle"])?;
            if handle == Some(phandle) {
                if found {
                    return None;
                }
                found = true;
            }
            Some(())
        })?;
        Some(Self { gate })
    }
}

fn car_handle(node: Node<'_>) -> Option<&[u8]> {
    let [compatible, status, clocks, resets, handle] = node.properties([
        b"compatible",
        b"status",
        b"#clock-cells",
        b"#reset-cells",
        b"phandle",
    ])?;
    let handle = handle?;
    if compatible? != b"nvidia,tegra124-car\0"
        || !enabled(status)
        || clocks? != 1u32.to_be_bytes()
        || resets? != clocks?
        || matches!(u32::from_be_bytes(handle.try_into().ok()?), 0 | u32::MAX)
    {
        return None;
    }
    Some(handle)
}
