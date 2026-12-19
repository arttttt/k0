//! Mocha display wiring shared by the entry probe and the power provider.
use k0::drivers::{
    display::tegra::state::PanelSignals,
    gpio::tegra::{Pin, tegra124},
};

pub const PANEL: PanelSignals<Pin> = PanelSignals {
    reset: tegra124::PH3,
    vsp: tegra124::PI4,
    vsn: tegra124::PS2,
    backlight_io: tegra124::PBB4,
};
