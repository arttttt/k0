//! Read-only evidence about the controller and DSI hosts.
//! Wiring, power ownership and trace slot numbers belong to callers.
use super::{DSI, Host, car::PllD, dsi, window};
use crate::drivers::Registers;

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
        const DSIB_MODE: u32 = 1 << 1;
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

#[derive(Clone, Copy)]
pub struct Translation {
    pub smmu_config: u32,
    pub client_gates: u32,
    pub dc_asid: u32,
}

impl Translation {
    /// The global fields can read as all ones. Require an exact zero for DC.
    pub fn dc_asid_disabled(self) -> bool {
        self.dc_asid == 0
    }
}

#[derive(PartialEq, Eq)]
pub struct WindowState {
    pub options: u32,
    pub byte_swap: u32,
    pub color_depth: u32,
    pub position: u32,
    pub size: u32,
    pub prescaled_size: u32,
    pub h_initial_dda: u32,
    pub v_initial_dda: u32,
    pub dda_increment: u32,
    pub line_stride: u32,
    pub blend_layer_control: u32,
    pub start_addr: u32,
    pub h_offset: u32,
    pub v_offset: u32,
    pub surface_kind: u32,
    pub start_addr_hi: u32,
}

impl WindowState {
    #[cfg(any(feature = "logo", feature = "panel"))]
    pub(super) fn linear_rgba(position: u32, size: u32, stride: u32, address: u32) -> Self {
        const RGBA8888: u32 = 13;
        const DDA_HALF_PIXEL: u32 = 0x800;
        const DDA_UNIT_XY: u32 = 0x1000_1000;
        const BLEND_BYPASS: u32 = 1 << 24;
        const HEIGHT_MASK: u32 = 0xffff_0000;
        Self {
            options: super::ENABLE,
            byte_swap: 0,
            color_depth: RGBA8888,
            position,
            size,
            prescaled_size: (size & HEIGHT_MASK) | stride,
            h_initial_dda: DDA_HALF_PIXEL,
            v_initial_dda: DDA_HALF_PIXEL,
            dda_increment: DDA_UNIT_XY,
            line_stride: stride,
            blend_layer_control: BLEND_BYPASS,
            start_addr: address,
            h_offset: 0,
            v_offset: 0,
            surface_kind: 0,
            start_addr_hi: 0,
        }
    }

    #[cfg(feature = "panel")]
    pub(super) fn registers(&self) -> [(usize, u32); 16] {
        [
            (window::OPTIONS, self.options),
            (window::BYTE_SWAP, self.byte_swap),
            (window::COLOR_DEPTH, self.color_depth),
            (window::POSITION, self.position),
            (window::SIZE, self.size),
            (window::PRESCALED_SIZE, self.prescaled_size),
            (window::H_INITIAL_DDA, self.h_initial_dda),
            (window::V_INITIAL_DDA, self.v_initial_dda),
            (window::DDA_INCREMENT, self.dda_increment),
            (window::LINE_STRIDE, self.line_stride),
            (window::BLEND_LAYER_CONTROL, self.blend_layer_control),
            (window::START_ADDR, self.start_addr),
            (window::H_OFFSET, self.h_offset),
            (window::V_OFFSET, self.v_offset),
            (window::SURFACE_KIND, self.surface_kind),
            (window::START_ADDR_HI, self.start_addr_hi),
        ]
    }

    pub(super) fn read(read: impl Fn(usize) -> u32) -> Self {
        Self {
            options: read(4 * window::OPTIONS),
            byte_swap: read(4 * window::BYTE_SWAP),
            color_depth: read(4 * window::COLOR_DEPTH),
            position: read(4 * window::POSITION),
            size: read(4 * window::SIZE),
            prescaled_size: read(4 * window::PRESCALED_SIZE),
            h_initial_dda: read(4 * window::H_INITIAL_DDA),
            v_initial_dda: read(4 * window::V_INITIAL_DDA),
            dda_increment: read(4 * window::DDA_INCREMENT),
            line_stride: read(4 * window::LINE_STRIDE),
            blend_layer_control: read(4 * window::BLEND_LAYER_CONTROL),
            start_addr: read(4 * window::START_ADDR),
            h_offset: read(4 * window::H_OFFSET),
            v_offset: read(4 * window::V_OFFSET),
            surface_kind: read(4 * window::SURFACE_KIND),
            start_addr_hi: read(4 * window::START_ADDR_HI),
        }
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
