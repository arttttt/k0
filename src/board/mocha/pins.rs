//! GPIO numbers and byte offsets in Tegra124's pinmux bank at 0x70003000.
pub const RESET: (u8, u16) = (59, 0x21c); // PH3
pub const VSP: (u8, u16) = (68, 0x24c); // PI4
pub const VSN: (u8, u16) = (146, 0x2e4); // PS2
pub const BL_IO: (u8, u16) = (220, 0x29c); // PBB4
pub const PANEL: [(u8, u16); 4] = [RESET, VSP, VSN, BL_IO];
