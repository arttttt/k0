//! Tegra124 GPIO ports and APB_MISC pin groups. Register addresses follow
//! Linux drivers/pinctrl/tegra/pinctrl-tegra124.c (PINGROUP_REG_A).
use super::Pin;

enum Port {
    H = 7,
    I = 8,
    R = 17,
    S = 18,
    V = 21,
    BB = 27,
}

const fn pin(port: Port, bit: u8, register: u16) -> Pin {
    const PINMUX_BASE: u16 = 0x3000;
    assert!(bit < 8 && register >= PINMUX_BASE && register < 0x4000 && register & 3 == 0);
    Pin {
        port: port as u8,
        bit,
        mux_offset: register - PINMUX_BASE,
    }
}

pub const PH3: Pin = pin(Port::H, 3, 0x321c);
pub const PI4: Pin = pin(Port::I, 4, 0x324c);
pub const PR0: Pin = pin(Port::R, 0, 0x32bc); // KB_ROW0
pub const PV2: Pin = pin(Port::V, 2, 0x33e8); // SDMMC3_CD_N
pub const PS2: Pin = pin(Port::S, 2, 0x32e4); // KB_ROW10
pub const PBB4: Pin = pin(Port::BB, 4, 0x329c);
