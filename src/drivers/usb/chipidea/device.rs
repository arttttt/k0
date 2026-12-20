use super::{
    ADDRESS, COMMAND, FLUSH, LIST, Layout, PRIME, Queues, STATUS,
    dma::{Page, Ring},
};
use crate::drivers::{Registers, Timer};
const INTERRUPTS: usize = 8;
const RUN: u32 = 1;
const RESET: u32 = 1 << 1;
const ROLE: u32 = 3;
const DEVICE: u32 = 2;
const SETUP_LOCKOUT_DISABLE: u32 = 1 << 3;

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    NoClock,
    NoPhy,
    InUse,
    NoMemory,
    Timeout,
    Readback,
    Quarantined,
}

fn idle(regs: &impl Registers, layout: Layout) -> bool {
    let prime = layout.prime();
    regs.read(COMMAND) & (RUN | RESET) == 0
        && [PRIME, FLUSH, STATUS]
            .iter()
            .all(|off| regs.read(prime + off) == 0)
}

pub(crate) fn with_device<R: Registers, P: Page, O>(
    ready: impl Fn() -> bool,
    timer: &impl Timer,
    regs: &mut R,
    layout: Layout,
    ring: &mut Ring<'_, P>,
    run: impl FnOnce(&mut R, &mut Ring<'_, P>) -> O,
) -> Result<O, Error> {
    if !ring.connected() || !ring.idle() {
        return Err(Error::NoMemory);
    }
    if !idle(regs, layout) || regs.read(INTERRUPTS) != 0 {
        return Err(Error::InUse);
    }
    let mode = layout.mode();
    regs.write(COMMAND, RESET);
    if !timer.wait(|| regs.read(COMMAND) & RESET == 0) {
        return Err(Error::Timeout);
    }
    if !ready() {
        return Err(Error::NoPhy);
    }
    let device_mode = DEVICE | SETUP_LOCKOUT_DISABLE;
    regs.write(mode, device_mode);
    if regs.read(mode) & (ROLE | SETUP_LOCKOUT_DISABLE) != device_mode {
        return Err(Error::Readback);
    }
    regs.write(ADDRESS, 0);
    regs.write(LIST, ring.list_address());
    if regs.read(LIST) != ring.list_address() || !ready() {
        regs.write(LIST, 0);
        return Err(Error::Readback);
    }
    regs.write(COMMAND, RUN);
    let result = if timer.wait(|| regs.read(COMMAND) & RUN != 0) {
        Ok(run(regs, ring))
    } else {
        Err(Error::Timeout)
    };
    regs.write(COMMAND, 0);
    if !timer.wait(|| idle(regs, layout)) {
        ring.quarantine();
        return Err(Error::Quarantined);
    }
    regs.write(LIST, 0);
    if regs.read(LIST) != 0 || !ring.connected() || !ring.idle() {
        ring.quarantine();
        return Err(Error::Quarantined);
    }
    result
}
