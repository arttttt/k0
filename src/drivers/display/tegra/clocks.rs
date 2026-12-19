//! Read-only Tegra124 CAR audit for two four-lane RGB888 links.
//! The caller holds a stable tree, DIS/SOR power and the calibration
//! reference, and must establish a fresh reset and exclusive pad access.
//! Gate and reset readback alone cannot establish those conditions.
use crate::drivers::Registers;

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Domain,
    Reference,
    Pll,
    Source,
    LowPower,
    Rate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rates {
    pub lane_hz: u32,
    pub parent_hz: u32,
    pub pixel_hz: u32,
    pub lp_hz: u32,
    /// Program this SHIFT_CLK_DIVIDER with PIXEL_CLK_DIVIDER_PCD1.
    pub shift: u8,
}

// OSC_CTRL encodings in t12x/arclk_rst.h. Restrict PLL_REF to inputs
// supported by the fixed 408 MHz PLLP table in Linux clk-tegra124.c.
fn reference_khz(osc: u32) -> Result<u32, Error> {
    let khz = match osc >> 28 {
        0 => 13_000,
        1 => 16_800,
        4 => 19_200,
        5 => 38_400,
        8 => 12_000,
        9 => 48_000,
        12 => 26_000,
        _ => return Err(Error::Reference),
    };
    match khz >> ((osc >> 26) & 3) {
        v @ (12_000 | 13_000 | 16_800 | 19_200 | 26_000) => Ok(v),
        _ => Err(Error::Reference),
    }
}

/// Check the requested mode against the supplied tree before LP commands.
/// Rates are inferred from the strap and dividers, rounded down by less
/// than 1 Hz. Oscillator error and jitter require independent validation.
/// DC may still be unprogrammed. The pixel rate assumes the returned shift.
pub fn audit(car: &impl Registers, pixel_hz: u32) -> Result<Rates, Error> {
    let enabled = |reg, mask| {
        let value = car.read(reg);
        value != u32::MAX && value & mask == mask
    };
    // HOST1X and DISP1, DSIA and MIPI_CAL, DSIB. LP has gates only.
    for (reset, mask) in [
        (0x04, (1 << 28) | (1 << 27)),
        (0x08, (1 << 16) | (1 << 24)),
        (0x0c, 1 << 18),
    ] {
        if car.read(reset) & mask != 0 || !enabled(reset + 0xc, mask) {
            return Err(Error::Domain);
        }
    }
    let reference = reference_khz(car.read(0x50))?;
    // Enabled, locked, reference present, no bypass. Both links and
    // DISP1 must use PLLD_OUT0. Require lock detection and divider running.
    const RUNNING: u32 = (1 << 30) | (1 << 27);
    let base = car.read(0xd0);
    let misc = car.read(0xdc);
    if base & 0xe800_0000 != RUNNING || misc & 0x40c0_0000 != 0x4040_0000 {
        return Err(Error::Pll);
    }
    if base & (1 << 25) != 0 || car.read(0x138) >> 29 != 2 {
        return Err(Error::Source);
    }
    // Linux initializes DSIALP and DSIBLP to PLLP * 2 / (10 + 2).
    // Only the fixed, non-overridden PLLP configuration is supported.
    const LP: u32 = (1 << 19) | (1 << 20);
    if car.read(0xa0) & 0xf800_0000 != RUNNING
        || !enabled(0xac, 1 << 18)
        || !enabled(0x364, LP)
        || [0x620, 0x624]
            .iter()
            .any(|&r| car.read(r) & 0xe000_00ff != 10)
    {
        return Err(Error::LowPower);
    }

    // Linux pll_d_params bounds the comparison frequency and VCO.
    // kHz keeps even the largest 11-bit N product within u32.
    let m = base & 31;
    let n = (base >> 8) & 0x7ff;
    let p = (base >> 20) & 7;
    let product = reference * n;
    if m == 0
        || !(1000 * m..=6000 * m).contains(&reference)
        || !(500_000 * m..=1_000_000 * m).contains(&product)
    {
        return Err(Error::Pll);
    }
    let div = m << p;
    let lane_hz = (product / div) * 1000 + (product % div) * 1000 / div;
    // 24 bits / 8 lanes. Require full payload capacity and allow only
    // the upward rounding to a whole MHz requested by DRM tegra/dsi.c.
    let need = pixel_hz.checked_mul(3).ok_or(Error::Rate)?;
    if need == 0 || lane_hz < need || product > need.div_ceil(1_000_000) * 1000 * div {
        return Err(Error::Rate);
    }
    Ok(Rates {
        lane_hz,
        parent_hz: lane_hz / 2,
        pixel_hz: lane_hz / 3,
        lp_hz: 68_000_000,
        shift: 1,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const MODE: u32 = 214_824_000;

    struct Car([u32; 0x628 / 4]);

    impl Registers for Car {
        fn read(&self, offset: usize) -> u32 {
            self.0[offset / 4]
        }

        fn write(&self, _: usize, _: u32) {
            panic!("clock audit must not write")
        }
    }

    fn ready() -> Car {
        let mut car = Car([0; 0x628 / 4]);
        for (reg, value) in [
            (0x10, 0x1800_0000),
            (0x14, 0x0101_0000),
            (0x18, 1 << 18),
            (0x50, 8 << 28),
            (0xa0, 0x4800_0000),
            (0xac, 1 << 18),
            (0xd0, 0x4800_0000 | (645 << 8) | 12),
            (0xdc, 0x4040_0000),
            (0x138, 2 << 29),
            (0x364, 3 << 19),
            (0x620, 10),
            (0x624, 10),
        ] {
            car.0[reg / 4] = value;
        }
        car
    }

    #[test]
    fn derive_rates_from_plld_and_pll_ref() {
        let mut car = ready();
        let rates = Rates {
            lane_hz: 645_000_000,
            parent_hz: 322_500_000,
            pixel_hz: 215_000_000,
            lp_hz: 68_000_000,
            shift: 1,
        };
        assert_eq!(audit(&car, MODE), Ok(rates));
        car.0[0x50 / 4] = (9 << 28) | (2 << 26); // 48 MHz / 4
        assert_eq!(audit(&car, MODE), Ok(rates));
        car.0[0xd0 / 4] = 0x4800_0000 | (376 << 8) | 7;
        assert_eq!(audit(&car, MODE).unwrap().lane_hz, 644_571_428);
        car.0[0xd0 / 4] |= 1 << 20;
        assert_eq!(audit(&car, MODE), Err(Error::Rate));
    }

    #[test]
    fn reject_insufficient_capacity_and_excess_rounding() {
        let mut car = ready();
        for request in [0, 214_000_000, 215_000_001, u32::MAX] {
            assert_eq!(audit(&car, request), Err(Error::Rate));
        }
        car.0[0x50 / 4] = (5 << 28) | (1 << 26); // 38.4 MHz / 2
        car.0[0xd0 / 4] = 0x4800_0000 | (537 << 8) | 16;
        assert_eq!(audit(&car, MODE), Err(Error::Rate)); // 644.4 MHz
        assert_eq!(audit(&car, 214_800_000).unwrap().lane_hz, 644_400_000);
    }

    #[test]
    fn require_every_gate_reset_source_and_lock() {
        for (reg, mask) in [
            (0x04, 0x1800_0000u32),
            (0x08, 0x0101_0000),
            (0x0c, 1 << 18),
            (0x10, 0x1800_0000),
            (0x14, 0x0101_0000),
            (0x18, 1 << 18),
            (0xa0, 0xf800_0000),
            (0xac, 1 << 18),
            (0xd0, 0xea00_0000),
            (0xdc, 0x40c0_0000),
            (0x138, 7 << 29),
            (0x364, 3 << 19),
            (0x620, 0xe000_00ff),
            (0x624, 0xe000_00ff),
        ] {
            for bit in 0..32 {
                if mask & (1u32 << bit) != 0 {
                    let mut car = ready();
                    car.0[reg / 4] ^= 1 << bit;
                    assert!(audit(&car, MODE).is_err(), "{reg:x} bit {bit}");
                }
            }
        }
        for (reg, value) in [
            (0x50, 3 << 28),
            (0x50, (8 << 28) | (3 << 26)),
            (0xd0, 0x4800_0000 | (645 << 8)),
            (0xd0, 0x4800_0000 | 12),
            (0xd0, 0x4800_0000 | (1290 << 8) | 12 | (1 << 20)),
            (0x364, u32::MAX),
        ] {
            let mut car = ready();
            car.0[reg / 4] = value;
            assert!(audit(&car, MODE).is_err());
        }
    }
}
