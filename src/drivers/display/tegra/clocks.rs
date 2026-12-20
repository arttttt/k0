//! Read-only Tegra124 CAR audit for two four-lane RGB888 links.
//! The caller holds a stable tree, DIS/SOR power and the calibration
//! reference, and must establish a fresh reset and exclusive pad access.
//! Gate and reset readback alone cannot establish those conditions.
use super::car::{self, PllD};
use crate::drivers::Registers;

const OSC_CTRL: usize = 0x50;
const PLLP_BASE: usize = 0xa0;
const PLLP_MISC: usize = 0xac;
const DISP1_SOURCE: usize = 0x138;
const PLLD_OUT0: u32 = 2;
const LP_DIVIDER: u32 = 10;
const PLLP_HZ: u32 = 408_000_000;
const BITS_PER_PIXEL_PER_LANE: u32 = 24 / (2 * 4); // RGB888, two four-lane links.
const DDR_EDGES: u32 = 2;
const HZ_PER_KHZ: u32 = 1_000;
const HZ_PER_MHZ: u32 = 1_000_000;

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
    pub lane_bits_per_second: u32,
    pub parent_hz: u32,
    pub pixel_hz: u32,
    pub lp_hz: u32,
    /// Program this SHIFT_CLK_DIVIDER with PIXEL_CLK_DIVIDER_PCD1.
    pub shift: u8,
}

// OSC_CTRL encodings in t12x/arclk_rst.h. Restrict PLL_REF to inputs
// supported by the fixed 408 MHz PLLP table in Linux clk-tegra124.c.
fn reference_khz(osc: u32) -> Result<u32, Error> {
    const OSC_FREQ_SHIFT: u32 = 28;
    const REF_DIV_SHIFT: u32 = 26;
    const REF_DIV_MASK: u32 = 3;
    let khz = match osc >> OSC_FREQ_SHIFT {
        0 => 13_000,
        1 => 16_800,
        4 => 19_200,
        5 => 38_400,
        8 => 12_000,
        9 => 48_000,
        12 => 26_000,
        _ => return Err(Error::Reference),
    };
    match khz >> ((osc >> REF_DIV_SHIFT) & REF_DIV_MASK) {
        v @ (12_000 | 13_000 | 16_800 | 19_200 | 26_000) => Ok(v),
        _ => Err(Error::Reference),
    }
}

fn lp_ready(io: &impl Registers) -> bool {
    const OVERRIDE: u32 = 1 << 28;
    const LOCK_ENABLE: u32 = 1 << 18;
    const SOURCE_MASK: u32 = 7 << car::SOURCE_SHIFT;
    const PLLP_OUT0: u32 = 0;
    let pllp = io.read(PLLP_BASE);
    pllp & (car::BYPASS | car::ENABLE | car::REF_DISABLE | OVERRIDE | car::LOCK)
        == car::ENABLE | car::LOCK
        && car::enabled(io, PLLP_MISC, LOCK_ENABLE)
        && car::enabled(io, car::GATES_W, car::DSIA_LP | car::DSIB_LP)
        && [car::LP_SOURCE_A, car::LP_SOURCE_B].into_iter().all(|reg| {
            io.read(reg) & (SOURCE_MASK | car::LP_DIVISOR)
                == (PLLP_OUT0 << car::SOURCE_SHIFT) | LP_DIVIDER
        })
}

/// Check the requested mode against the supplied tree before LP commands.
/// Rates are inferred from the strap and dividers, rounded down by less
/// than 1 Hz. Oscillator error and jitter require independent validation.
/// DC may still be unprogrammed. The pixel rate assumes the returned shift.
pub fn audit(car: &impl Registers, pixel_hz: u32) -> Result<Rates, Error> {
    for (gates, reset, mask) in [
        (car::GATES_L, car::RESET_L, car::HOST1X | car::DISP1),
        (car::GATES_H, car::RESET_H, car::DSIA | car::MIPI_CAL),
        (car::GATES_U, car::RESET_U, car::DSIB),
    ] {
        if !car::live(car, gates, reset, mask) {
            return Err(Error::Domain);
        }
    }
    let reference = reference_khz(car.read(OSC_CTRL))?;
    let pll = PllD::read(car);
    if !pll.running() {
        return Err(Error::Pll);
    }
    if !pll.feeds_dsi() || car.read(DISP1_SOURCE) >> car::SOURCE_SHIFT != PLLD_OUT0 {
        return Err(Error::Source);
    }
    if !lp_ready(car) {
        return Err(Error::LowPower);
    }

    // Linux pll_d_params bounds the comparison frequency and VCO.
    // kHz keeps even the largest 11-bit N product within u32.
    const DIV_M: u32 = 0x1f;
    const DIV_N_SHIFT: u32 = 8;
    const DIV_N: u32 = 0x7ff;
    const DIV_P_SHIFT: u32 = 20;
    const DIV_P: u32 = 7;
    let m = pll.base & DIV_M;
    let n = (pll.base >> DIV_N_SHIFT) & DIV_N;
    let p = (pll.base >> DIV_P_SHIFT) & DIV_P;
    let product = reference * n;
    if m == 0
        || !(1000 * m..=6000 * m).contains(&reference)
        || !(500_000 * m..=1_000_000 * m).contains(&product)
    {
        return Err(Error::Pll);
    }
    let div = m << p;
    let lane_bits_per_second = (product / div) * HZ_PER_KHZ + (product % div) * HZ_PER_KHZ / div;
    // 24 bits / 8 lanes. Require full payload capacity and allow only
    // the upward rounding to a whole MHz requested by DRM tegra/dsi.c.
    let need = pixel_hz
        .checked_mul(BITS_PER_PIXEL_PER_LANE)
        .ok_or(Error::Rate)?;
    if need == 0
        || lane_bits_per_second < need
        || product > need.div_ceil(HZ_PER_MHZ) * HZ_PER_KHZ * div
    {
        return Err(Error::Rate);
    }
    Ok(Rates {
        lane_bits_per_second,
        parent_hz: lane_bits_per_second / DDR_EDGES,
        pixel_hz: lane_bits_per_second / BITS_PER_PIXEL_PER_LANE,
        lp_hz: PLLP_HZ * 2 / (LP_DIVIDER + 2),
        shift: (BITS_PER_PIXEL_PER_LANE - 2) as u8, // divider = 2 / (shift + 2)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Independent CAR fixture from t12x/arclk_rst.h. Check the actual
    // addresses and field positions even if production constants change.
    const MODE: u32 = 214_824_000;
    const RESET_L: usize = 0x04;
    const RESET_H: usize = 0x08;
    const RESET_U: usize = 0x0c;
    const GATES_L: usize = 0x10;
    const GATES_H: usize = 0x14;
    const GATES_U: usize = 0x18;
    const OSC: usize = 0x50;
    const P_BASE: usize = 0xa0;
    const P_MISC: usize = 0xac;
    const D_BASE: usize = 0xd0;
    const D_MISC: usize = 0xdc;
    const DISPLAY: usize = 0x138;
    const GATES_W: usize = 0x364;
    const LP_A: usize = 0x620;
    const LP_B: usize = 0x624;
    const WORD: usize = size_of::<u32>();
    const WORDS: usize = LP_B / WORD + 1;
    const HOST_AND_DC: u32 = (1 << 28) | (1 << 27);
    const DSI_AND_CAL: u32 = (1 << 16) | (1 << 24);
    const DSIB: u32 = 1 << 18;
    const BOTH_LP: u32 = (1 << 19) | (1 << 20);
    const ENABLED_LOCKED: u32 = (1 << 30) | (1 << 27);
    const OUTPUT_AND_LOCK_DETECT: u32 = (1 << 30) | (1 << 22);
    const P_LOCK_DETECT: u32 = 1 << 18;
    const SLOW_MODE: u32 = 1 << 31;
    const DIV_RESET: u32 = 1 << 23;
    const LP_68_MHZ: u32 = 10;
    const OSC_12_MHZ: u32 = 8 << 28;

    struct Car([u32; WORDS]);

    impl Car {
        fn reg(&mut self, offset: usize) -> &mut u32 {
            &mut self.0[offset / WORD]
        }

        fn set_plld(&mut self, n: u32, m: u32, p: u32) {
            *self.reg(D_BASE) = ENABLED_LOCKED | (n << 8) | m | (p << 20);
        }
    }

    impl Registers for Car {
        fn read(&self, offset: usize) -> u32 {
            assert!(offset.is_multiple_of(WORD));
            self.0[offset / WORD]
        }

        fn write(&self, _: usize, _: u32) {
            panic!("clock audit must not write")
        }
    }

    fn ready() -> Car {
        let mut car = Car([0; WORDS]);
        *car.reg(GATES_L) = HOST_AND_DC;
        *car.reg(GATES_H) = DSI_AND_CAL;
        *car.reg(GATES_U) = DSIB;
        *car.reg(OSC) = OSC_12_MHZ;
        *car.reg(P_BASE) = ENABLED_LOCKED;
        *car.reg(P_MISC) = P_LOCK_DETECT;
        car.set_plld(645, 12, 0);
        *car.reg(D_MISC) = OUTPUT_AND_LOCK_DETECT;
        *car.reg(DISPLAY) = 2 << 29; // PLLD_OUT0
        *car.reg(GATES_W) = BOTH_LP;
        *car.reg(LP_A) = LP_68_MHZ;
        *car.reg(LP_B) = LP_68_MHZ;
        car
    }

    #[test]
    fn derive_rates_from_plld_and_pll_ref() {
        let mut car = ready();
        let rates = Rates {
            lane_bits_per_second: 645_000_000,
            parent_hz: 322_500_000,
            pixel_hz: 215_000_000,
            lp_hz: 68_000_000,
            shift: 1,
        };
        assert_eq!(audit(&car, MODE), Ok(rates));
        *car.reg(OSC) = (9 << 28) | (2 << 26); // 48 MHz / 4
        assert_eq!(audit(&car, MODE), Ok(rates));
        car.set_plld(376, 7, 0);
        assert_eq!(audit(&car, MODE).unwrap().lane_bits_per_second, 644_571_428);
        car.set_plld(376, 7, 1);
        assert_eq!(audit(&car, MODE), Err(Error::Rate));
    }

    #[test]
    fn reject_insufficient_capacity_and_excess_rounding() {
        let mut car = ready();
        for request in [0, 214_000_000, 215_000_001, u32::MAX] {
            assert_eq!(audit(&car, request), Err(Error::Rate));
        }
        *car.reg(OSC) = (5 << 28) | (1 << 26); // 38.4 MHz / 2
        car.set_plld(537, 16, 0);
        assert_eq!(audit(&car, MODE), Err(Error::Rate)); // 644.4 MHz
        assert_eq!(
            audit(&car, 214_800_000).unwrap().lane_bits_per_second,
            644_400_000
        );
    }

    #[test]
    fn require_every_gate_reset_source_and_lock() {
        const PLL_CONTROL: u32 = ENABLED_LOCKED | (1 << 31) | (1 << 29);
        const PLLP_OVERRIDE: u32 = 1 << 28;
        const DSIA_SOURCE: u32 = 1 << 25;
        const SOURCE: u32 = 7 << 29;
        const LP_FIELDS: u32 = SOURCE | 0xff;
        for (reg, mask, error) in [
            (RESET_L, HOST_AND_DC, Error::Domain),
            (RESET_H, DSI_AND_CAL, Error::Domain),
            (RESET_U, DSIB, Error::Domain),
            (GATES_L, HOST_AND_DC, Error::Domain),
            (GATES_H, DSI_AND_CAL, Error::Domain),
            (GATES_U, DSIB, Error::Domain),
            (P_BASE, PLL_CONTROL | PLLP_OVERRIDE, Error::LowPower),
            (P_MISC, P_LOCK_DETECT, Error::LowPower),
            (D_BASE, PLL_CONTROL, Error::Pll),
            (D_BASE, DSIA_SOURCE, Error::Source),
            (
                D_MISC,
                OUTPUT_AND_LOCK_DETECT | DIV_RESET | SLOW_MODE,
                Error::Pll,
            ),
            (DISPLAY, SOURCE, Error::Source),
            (GATES_W, BOTH_LP, Error::LowPower),
            (LP_A, LP_FIELDS, Error::LowPower),
            (LP_B, LP_FIELDS, Error::LowPower),
        ] {
            for bit in 0..u32::BITS {
                if mask & (1 << bit) != 0 {
                    let mut car = ready();
                    *car.reg(reg) ^= 1 << bit;
                    assert_eq!(audit(&car, MODE).unwrap_err(), error, "{reg:x} bit {bit}");
                }
            }
        }
        let mut car = ready();
        *car.reg(GATES_W) = u32::MAX;
        assert_eq!(audit(&car, MODE), Err(Error::LowPower));
    }

    #[test]
    fn reject_unknown_reference_and_invalid_dividers() {
        let mut car = ready();
        for osc in [3 << 28, OSC_12_MHZ | (3 << 26)] {
            *car.reg(OSC) = osc;
            assert_eq!(audit(&car, MODE), Err(Error::Reference));
        }
        *car.reg(OSC) = OSC_12_MHZ;
        for (n, m, p) in [(645, 0, 0), (0, 12, 0), (1290, 12, 1)] {
            car.set_plld(n, m, p);
            assert_eq!(audit(&car, MODE), Err(Error::Pll));
        }
    }
}
