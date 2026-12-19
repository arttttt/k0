//! Tegra30 and later GPIO banks. Pinmux and ownership belong to the port.
use crate::drivers::Registers;

#[derive(Clone, Copy)]
pub struct Pin(pub u8);

impl Pin {
    fn port(self) -> usize {
        let pin = usize::from(self.0);
        (pin / 32) * 0x100 + (pin / 8 % 4) * 4
    }

    /// Bits 0..3 report CNF, OE, OUT and IN. IN may be disabled on outputs.
    pub fn sample(self, io: &impl Registers) -> u32 {
        (0..4).fold(0, |value, field| {
            let bit = io.read(self.port() + 0x10 * field) >> (self.0 % 8) & 1;
            value | (bit << field)
        })
    }

    #[cfg(feature = "panel")]
    pub fn output(self, io: &impl Registers) -> Option<bool> {
        let value = self.sample(io);
        (value & 3 == 3).then_some(value & 4 != 0)
    }

    /// The caller must own an already configured, non-tristated output.
    /// Use the masked output register so other pins in the bank cannot change.
    #[cfg(feature = "panel")]
    pub fn set(self, io: &mut impl Registers, high: bool) -> bool {
        if self.output(io).is_none() {
            return false;
        }
        let bit = 1 << (self.0 % 8);
        io.write(self.port() + 0xa0, (bit << 8) | if high { bit } else { 0 });
        self.output(io) == Some(high)
    }
}
