//! Resolve the supported Tegra124 eMMC wiring from the firmware tree.
//! A register tuple can only select a known window. It never becomes a pointer.
use super::{CAR_BASE, CAR_SIZE, GPIO_BASE, GPIO_SIZE};
use k0::drivers::mmc::tegra::{Calibration, Delays, DriveProfile, Wiring};
use k0::drivers::{clock::tegra124 as gates, mmc::emmc::Width};
use k0::formats::fdt::{Node, visit_nodes};

pub(super) const BASE: usize = 0x700b0600;
pub(super) const SIZE: usize = 0x200;

#[cfg(feature = "sd")]
pub(super) const SD_BASE: usize = 0x700b0400;

pub struct Hosts {
    pub emmc: Option<Sdmmc>,
    #[cfg(feature = "sd")]
    pub sd: Option<Sdmmc>,
}

#[derive(Clone, Copy)]
pub struct Sdmmc {
    gate: u32,
    pub width: Width,
    pub max_hz: Option<u32>,
    pub(super) wiring: Wiring,
    hs200_limit: u32,
    fixed_supply: bool,
    allows_hs200: bool,
    allows_ddr: bool,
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

    /// The built-in description supplies the upper bound. An inherited
    /// host must independently resolve to the same validated CAR/window.
    fn onboard(tree: &[u8]) -> Option<Self> {
        let (mut port, host) = Self::find(tree, BASE, gates::SDMMC4_GATE, None)?;
        let [slow, limit, offsets, class, tap, trim, ddr_trim] = host.properties([
            b"k0,sdr-max-hz",
            b"k0,ddr-max-hz",
            b"k0,calibration-offsets",
            b"k0,max-power-class",
            b"k0,tap-delay",
            b"k0,trim-delay",
            b"k0,ddr-trim-delay",
        ])?;
        let cell = |v: &[u8]| Some(u32::from_be_bytes(v.try_into().ok()?));
        let max = port.max_hz?;
        port.max_hz = Some(cell(slow?)?.min(max));
        let wiring = &mut port.wiring;
        port.hs200_limit = if port.allows_hs200 { max } else { 0 };
        wiring.ddr_hz = if port.allows_ddr {
            cell(limit?)?.min(max)
        } else {
            0
        };
        let [ohms, high_speed] = host.properties([b"k0,drive-ohms", b"k0,high-speed-mode"])?;
        if high_speed.is_some_and(|v| !v.is_empty()) {
            return None;
        }
        wiring.drive = Some(DriveProfile::new(cell(ohms?)?, high_speed.is_some())?);
        wiring.calibration = Some(Calibration::new(cell(offsets?)?)?);
        wiring.delays = Some(Delays::new(cell(tap?)?, cell(trim?)?, cell(ddr_trim?)?)?);
        wiring.power_class = cell(class?)?.try_into().ok()?;
        if wiring.power_class > 15 {
            return None;
        }
        Some(port)
    }

    pub fn hs200_limit(&self) -> u32 {
        self.hs200_limit
    }

    pub fn grant_hs200(&mut self, hz: u32) {
        self.wiring.hs200_hz = self.hs200_limit.min(hz);
    }

    pub fn delays(&self) -> Option<Delays> {
        self.wiring.delays
    }

    fn constrained_by(mut self, running: Self) -> Self {
        self.width = self.width.min(running.width);
        if !running.fixed_supply {
            // The SDR qualification still uses the board trim.
            self.hs200_limit = 0;
            self.wiring = Wiring {
                delays: self.wiring.delays,
                ..Wiring::default()
            };
        } else {
            self.wiring.vcc = Some(k0::drivers::mmc::emmc::Supply::High);
            let maximum = running.max_hz.unwrap_or(u32::MAX);
            self.hs200_limit = if running.allows_hs200 {
                self.hs200_limit.min(maximum)
            } else {
                0
            };
            // The on-board tree independently grants DDR. A firmware tree
            // can describe the same fixed 1.8 V bus through HS200 alone.
            // Neither capability is inferred from inherited TAP or HC2.
            self.wiring.ddr_hz = if running.allows_ddr || running.allows_hs200 {
                self.wiring.ddr_hz.min(maximum)
            } else {
                0
            };
        }
        // No power-bus access is needed for the conservative PLLP point.
        self.grant_hs200(gates::sdmmc::NORMAL_HZ);
        self.max_hz = match (self.max_hz, running.max_hz) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        self
    }

    pub fn discover(board: &[u8], tree: &[u8], #[cfg(feature = "sd")] pins: [u32; 2]) -> Hosts {
        Hosts {
            emmc: Self::onboard(board)
                .zip(Self::find(tree, BASE, gates::SDMMC4_GATE, None))
                .map(|(port, (running, _))| port.constrained_by(running)),
            #[cfg(feature = "sd")]
            sd: Self::find(tree, SD_BASE, gates::SDMMC3_GATE, Some(pins)).map(|(port, _)| port),
        }
    }

    fn find(
        tree: &[u8],
        base: usize,
        gate_id: u32,
        pins: Option<[u32; 2]>,
    ) -> Option<(Self, Node<'_>)> {
        let removable = pins.is_some();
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
                    if reg == Some(&window(base, SIZE)) {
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
            maximum,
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
            b"max-frequency",
        ])?;
        let width = match u32::from_be_bytes(width?.try_into().ok()?) {
            1 if !removable => Width::One,
            4 => Width::Four,
            8 if !removable => Width::Eight,
            _ => return None,
        };
        let max_hz = match maximum {
            Some(bytes) => Some(u32::from_be_bytes(bytes.try_into().ok()?)),
            None => None,
        };
        if compatible? != b"nvidia,tegra124-sdhci\0"
            || !enabled(status)
            || if removable {
                fixed.is_some()
            } else {
                !fixed?.is_empty() || no_mmc.is_some()
            }
            || clock_name? != b"sdhci\0"
            || reset_name? != b"sdhci\0"
            || clocks? != resets?
        {
            return None;
        }
        if let Some([detect_pin, power_pin]) = pins {
            let [no_sd, detect, power, vmmc, vqmmc] = host.properties([
                b"no-sd",
                b"cd-gpios",
                b"power-gpios",
                b"vmmc-supply",
                b"vqmmc-supply",
            ])?;
            let detect = detect?;
            let power = power?;
            if no_sd.is_some()
                || detect.len() != 12
                || power.len() != 12
                || detect[..4] != power[..4]
                || detect[4..] != (u64::from(detect_pin) << 32).to_be_bytes()
                || power[4..] != (u64::from(power_pin) << 32).to_be_bytes()
                || vmmc?.len() != 4
                || vqmmc?.len() != 4
            {
                return None;
            }
            let mut matching = false;
            visit_nodes(tree, |n| {
                let [handle] = n.properties([b"phandle"])?;
                if handle == Some(&detect[..4]) {
                    let [reg, status, controller, cells] =
                        n.properties([b"reg", b"status", b"gpio-controller", b"#gpio-cells"])?;
                    if matching
                        || reg? != window(GPIO_BASE, GPIO_SIZE)
                        || !enabled(status)
                        || !controller?.is_empty()
                        || cells? != 2u32.to_be_bytes()
                    {
                        return None;
                    }
                    matching = true;
                }
                Some(())
            })?;
            if !matching {
                return None;
            }
        }
        let (phandle, id) = clocks?.split_at_checked(4)?;
        let gate = u32::from_be_bytes(id.try_into().ok()?);
        if gate != gate_id || phandle != car_handle(car?)? {
            return None;
        }
        let [hs, ddr, no_18, io, device] = host.properties([
            b"mmc-hs200-1_8v",
            b"mmc-ddr-1_8v",
            b"no-1-8-v",
            b"vqmmc-supply",
            b"vmmc-supply",
        ])?;
        let allows_hs200 = hs == Some(&[][..]) && no_18.is_none();
        let allows_ddr = ddr == Some(&[][..]) && no_18.is_none();
        // Resolve all global references in one walk, even when the supply
        // providers precede the host or belong to a nested bus.
        let mut found = false;
        let mut vccq = FixedRail::new(io, 1_800_000);
        let mut vcc = FixedRail::new(device, 3_300_000);
        visit_nodes(tree, |node| {
            let [handle] = node.properties([b"phandle"])?;
            if let Some(id) = handle {
                if id == phandle {
                    if found {
                        return None;
                    }
                    found = true;
                }
                vccq.observe(id, &node);
                vcc.observe(id, &node);
            }
            Some(())
        })?;
        let fixed_supply = !removable
            && hs.is_none_or(|value| value.is_empty())
            && ddr.is_none_or(|value| value.is_empty())
            && (allows_hs200 || allows_ddr)
            && vccq.valid()
            && vcc.valid();
        Some((
            Self {
                gate,
                width,
                max_hz,
                wiring: Wiring::default(),
                hs200_limit: 0,
                fixed_supply,
                allows_hs200,
                allows_ddr,
            },
            host,
        ))
    }
}

// A supply reference must have exactly one enabled, fixed, always-on provider.
// This checks the firmware description, not a physical voltage measurement.
struct FixedRail<'a> {
    handle: Option<&'a [u8]>,
    microvolts: u32,
    matches: Option<bool>,
}

impl<'a> FixedRail<'a> {
    fn new(handle: Option<&'a [u8]>, microvolts: u32) -> Self {
        Self {
            handle: handle.filter(|id| id.len() == 4 && *id != [0; 4] && *id != [0xff; 4]),
            microvolts,
            matches: None,
        }
    }

    fn observe(&mut self, id: &[u8], node: &Node<'_>) {
        if self.handle != Some(id) {
            return;
        }
        let voltage = self.microvolts.to_be_bytes();
        self.matches = Some(
            self.matches.is_none()
                && node
                    .properties([
                        b"status",
                        b"regulator-min-microvolt",
                        b"regulator-max-microvolt",
                        b"regulator-always-on",
                    ])
                    .is_some_and(|[status, min, max, on]| {
                        enabled(status)
                            && min == Some(&voltage[..])
                            && max == min
                            && on == Some(&[][..])
                    }),
        );
    }

    fn valid(&self) -> bool {
        self.matches == Some(true)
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

// SDMMC4 routing, Tegra K1 TRM 8.12.91–100. The native function is
// zero on every pin in this group. No SDMMC3 mux is acquired.
pub(super) fn sdmmc4_signals(
    drive: u32,
    mux: &impl k0::drivers::Registers,
) -> k0::drivers::mmc::tegra::Signals {
    const CLK: usize = 0x258;
    const CMD: usize = 0x25c;
    const DAT0: usize = 0x260;
    const PIN_BYTES: usize = 4;
    k0::drivers::mmc::tegra::Signals {
        drive,
        clock: mux.read(CLK),
        command: mux.read(CMD),
        data: core::array::from_fn(|i| mux.read(DAT0 + i * PIN_BYTES)),
    }
}
