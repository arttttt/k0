//! Accept only an explicitly released USB1 controller and a warm device PHY.
//! The port supplies the operational register window and observes VBUS.
//! No shared PLL, pad, or charger configuration is changed here.
use super::chipidea::{
    Layout,
    dma::{Page, Ring},
};
use crate::drivers::{Registers, Timer, clock::tegra124 as car};

const USBD: u32 = 1 << 22;
pub trait Phy {
    /// Includes the pin route, device role, valid clock and VBUS state.
    fn ready(&self) -> bool;
    /// The previous owner has released the entire function, including DMA.
    fn released(&self) -> bool;
}

pub use super::chipidea::device::Error;

/// The board must keep the clock and PHY grant live throughout this call.
/// The ring cannot escape the callback. A failed stop overrides any boot
/// result so the caller cannot hand off memory that may still be in use.
pub fn with_device<R: Registers, P: Page, O>(
    clocks: &impl Registers,
    phy: &impl Phy,
    timer: &impl Timer,
    regs: &mut R,
    layout: Layout,
    ring: &mut Ring<'_, P>,
    run: impl FnOnce(&mut R, &mut Ring<'_, P>) -> O,
) -> Result<O, Error> {
    if !car::live(clocks, car::GATES_L, car::RESET_L, USBD) {
        return Err(Error::NoClock);
    }
    if !phy.released() {
        return Err(Error::InUse);
    }
    if !phy.ready() {
        return Err(Error::NoPhy);
    }
    super::chipidea::device::with_device(|| phy.ready(), timer, regs, layout, ring, run)
}
