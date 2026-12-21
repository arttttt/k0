//! Accept only an explicitly released USB1 controller and a warm device PHY.
//! The port supplies the operational register window and observes VBUS.
//! Tegra K1 uses the low-power register layout, which the driver fixes.
//! No shared PLL, pad, or charger configuration is changed here.
use super::chipidea::{
    Presence,
    dma::{Page, Ring},
    link::Link,
};
use crate::drivers::{Registers, Timer, clock::tegra124 as car};

const USBD: u32 = 1 << 22;
pub trait Phy {
    /// Includes the pin route, device role, valid clock and VBUS state.
    fn ready(&self) -> bool;
    /// The previous owner has released the entire function, including DMA.
    fn released(&self) -> bool;
}

pub use super::chipidea::device::{Error, Refusal};

/// Every PHY observation counts as presence while a transfer waits.
impl<T: Phy> Presence for T {
    fn present(&self) -> bool {
        self.ready()
    }
}

/// The board must keep the clock and PHY grant live throughout this call.
/// The ring cannot escape the callback. The PHY is polled during every
/// transfer, so a removed cable ends the session at once. A failed stop
/// overrides any session result so the caller cannot hand off memory that
/// may still be in use.
pub fn with_device<'a, 'p, R: Registers, T: Timer, P: Page, O>(
    clocks: &impl Registers,
    phy: &'a impl Phy,
    timer: &'a T,
    regs: &'a mut R,
    ring: &'a mut Ring<'p, P>,
    run: impl FnOnce(&mut Link<'a, 'p, R, T, P>) -> O,
) -> Result<O, Error> {
    if !car::live(clocks, car::GATES_L, car::RESET_L, USBD) {
        return Err(Error::Refused(Refusal::NoClock));
    }
    if !phy.released() {
        return Err(Error::Refused(Refusal::InUse));
    }
    if !phy.ready() {
        return Err(Error::Refused(Refusal::NoPhy));
    }
    super::chipidea::device::with_device(phy, timer, regs, ring, run)
}
