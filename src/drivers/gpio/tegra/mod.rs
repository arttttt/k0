//! Tegra GPIO banks. Pin and pad associations come from the SoC pin table.
use crate::drivers::Registers;

pub mod tegra124;

/// A GPIO and its matching pinmux register. Only the SoC table builds pins.
#[derive(Clone, Copy)]
pub struct Pin {
    port: u8,
    bit: u8,
    mux_offset: u16,
}

#[derive(Clone, Copy)]
pub struct Sample {
    /// CNF, OE, OUT and IN, in bits 0 through 3.
    pub gpio: u32,
    pub mux: u32,
}

impl Sample {
    pub fn input(self) -> Option<bool> {
        const INPUT_ENABLE: u32 = 1 << 5;
        const GPIO: u32 = 1;
        const OUTPUT_ENABLE: u32 = 1 << 1;
        const HIGH: u32 = 1 << 3;
        (self.mux != u32::MAX
            && self.mux & INPUT_ENABLE != 0
            && self.gpio & (GPIO | OUTPUT_ENABLE) == GPIO)
            .then_some(self.gpio & HIGH != 0)
    }

    /// The latch is meaningful only on a driven GPIO. The input receiver
    /// can be disabled, so this is not a measurement of the pin voltage.
    pub fn output(self) -> Option<bool> {
        const GPIO: u32 = 1;
        const OUTPUT_ENABLE: u32 = 1 << 1;
        const OUTPUT_HIGH: u32 = 1 << 2;
        const TRISTATE: u32 = 1 << 4;
        const DRIVEN: u32 = GPIO | OUTPUT_ENABLE;
        if self.mux & TRISTATE != 0 || self.gpio & DRIVEN != DRIVEN {
            return None;
        }
        Some(self.gpio & OUTPUT_HIGH != 0)
    }
}

impl Pin {
    pub const fn number(self) -> u32 {
        self.port as u32 * 8 + self.bit as u32
    }

    fn port_offset(self) -> usize {
        const PORTS_PER_BANK: usize = 4;
        const BANK_STRIDE: usize = 0x100;
        let port = usize::from(self.port);
        (port / PORTS_PER_BANK) * BANK_STRIDE + (port % PORTS_PER_BANK) * 4
    }

    pub fn sample(self, io: &impl Registers, mux: &impl Registers) -> Sample {
        const FIELD_STRIDE: usize = 0x10;
        let mux = mux.read(self.mux_offset.into());
        let gpio = (0..4).fold(0, |value, field| {
            let bit = io.read(self.port_offset() + FIELD_STRIDE * field) >> self.bit & 1;
            value | (bit << field)
        });
        Sample { gpio, mux }
    }

    /// The caller must own the output. A masked write preserves other pins.
    #[cfg(feature = "panel")]
    fn set(self, io: &impl Registers, mux: &impl Registers, high: bool) -> bool {
        const MASKED_OUT: usize = 0xa0;
        const WRITE_ENABLE: u32 = 1 << 8;
        if self.sample(io, mux).output().is_none() {
            return false;
        }
        let value = (WRITE_ENABLE | u32::from(high)) << self.bit;
        io.write(self.port_offset() + MASKED_OUT, value);
        self.sample(io, mux).output() == Some(high)
    }
}

/// Exclusive bank reservation. The board may lend disjoint pins from
/// this reservation because each output uses Tegra's masked write.
#[cfg(feature = "panel")]
pub struct Outputs<'a, G, M> {
    gpio: &'a G,
    mux: &'a M,
}

#[cfg(feature = "panel")]
impl<'a, G: Registers, M: Registers> Outputs<'a, G, M> {
    pub fn new(gpio: &'a mut G, mux: &'a M) -> Self {
        Self { gpio, mux }
    }

    pub fn sample(&self, pin: Pin) -> Sample {
        pin.sample(self.gpio, self.mux)
    }

    pub fn set(&self, pin: Pin, high: bool) -> bool {
        pin.set(self.gpio, self.mux, high)
    }
}
