//! Read-only evidence about the controller and DSI hosts.
//! Wiring, power ownership and trace slot numbers belong to callers.
use super::{DSI, Host, car::PllD, dsi};
use crate::drivers::Registers;

pub const MIPI_PAD_CTRL: usize = 0x820;
pub const DSIB_MODE: u32 = 1 << 1;
pub struct Inputs {
    pub reset_h: u32,
    pub reset_u: u32,
    pub gates_w: u32,
    pub display_source: u32,
    pub lp_sources: [u32; 2],
    pub plld: PllD,
    pub pad: u32,
}

impl Inputs {
    pub fn dsib_routed(&self) -> bool {
        self.pad != u32::MAX && self.pad & DSIB_MODE != 0
    }
}

pub struct Scan {
    pub command: u32,
    pub outputs: u32,
    pub size: u32,
}

impl Scan {
    pub(super) fn matches(&self, mode: u32) -> bool {
        const COMMAND_MODE: u32 = 3 << 5;
        const CONTINUOUS: u32 = 1 << 5;
        self.command & COMMAND_MODE == CONTINUOUS
            && self.outputs != u32::MAX
            && self.outputs & DSI != 0
            && self.size == mode
    }
}

pub struct DcState {
    pub scan: Scan,
    pub power: u32,
    pub access: u32,
    pub activation: u32,
    pub header: u32,
    pub background: u32,
}

pub struct Link {
    pub power: u32,
    pub control: u32,
    pub status: u32,
    pub ganged: u32,
    pub start: u32,
    pub size: u32,
}

impl Link {
    pub fn read(io: &impl Registers) -> Self {
        Self {
            power: io.read(4 * dsi::POWER),
            control: io.read(4 * dsi::CONTROL),
            status: io.read(4 * dsi::STATUS),
            ganged: io.read(4 * dsi::GANGED),
            start: io.read(4 * dsi::START),
            size: io.read(4 * dsi::SIZE),
        }
    }

    fn video(&self, start: u32, columns: u32) -> bool {
        self.power == dsi::POWER_ENABLE
            && self.control & dsi::VIDEO_FIELDS == dsi::VIDEO
            && self.status & dsi::FIFO_FAULT == 0
            && self.ganged == dsi::GANGED_ENABLE
            && self.start == start
            && self.size == dsi::half_widths(columns)
    }
}

pub struct Links {
    pub a: Link,
    pub b: Link,
}

/// Earliest condition that prevented inspection, independent of trace encoding.
#[derive(Clone, Copy)]
pub enum Skip {
    HeadClock,
    Power,
    Isolation,
    Source,
    Pll,
    HostClock,
    HostSource(u32),
    HostPll(super::car::PllPFault),
    HostDelay,
    LinkClock,
    Routing,
    EntryBank,
    ActiveBank,
}

pub struct HeadState {
    pub dc: DcState,
    /// Requires the DSIB route and matching video in both DC banks.
    pub links: Result<Links, Skip>,
}

impl HeadState {
    pub fn streaming(&self, left: Host) -> bool {
        let Ok(links) = &self.links else {
            return false;
        };
        let (first, second) = match left {
            Host::A => (&links.a, &links.b),
            Host::B => (&links.b, &links.a),
        };
        let width = self.dc.scan.size & 0xffff;
        width > 0
            && width.is_multiple_of(2)
            && first.video(0, width / 2)
            && second.video(width / 2, width / 2)
    }
}
