//! Start the controller for one session and stop it before anything
//! the session produced escapes.
use super::{
    ADDRESS, COMMAND, FLUSH, LIST, MODE, PRIME, Presence, Queues, STATUS,
    dma::{Page, Ring},
    link::Link,
};
use crate::drivers::{Registers, Timer};

const INTERRUPTS: usize = 8;
const RUN: u32 = 1;
const RESET: u32 = 1 << 1;
const ROLE: u32 = 3;
const DEVICE: u32 = 2;
const SETUP_LOCKOUT_DISABLE: u32 = 1 << 3;

/// Why a session never started. The controller did not run for k0, so
/// no descriptor was armed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The clock or reset line is not live.
    NoClock,
    /// The PHY reports no valid VBUS or device role.
    NoPhy,
    /// The controller is busy or owned by someone else.
    InUse,
    /// The DMA page is missing, busy or quarantined.
    NoMemory,
    /// A register did not read back.
    Readback,
    /// The controller reset did not complete. It was idle before.
    ResetTimeout,
    /// RUN was not confirmed. The stop sequence still ran.
    RunTimeout,
}

/// Why no session result is returned. The split matters to the caller:
/// Linux may be entered only when DMA stopped and nothing is forbidden.
#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    /// The session never started.
    Refused(Refusal),
    /// The controller stopped, but a queue could not be confirmed idle.
    /// The DMA page is quarantined.
    Quarantined,
    /// The controller did not stop. DMA may still be active.
    Running,
}
impl Error {
    /// No descriptor of this session is left with the controller. False
    /// only when the controller failed to stop.
    pub fn dma_stopped(&self) -> bool {
        !matches!(self, Self::Running)
    }
    /// Linux must not be entered after this error.
    pub fn boot_forbidden(&self) -> bool {
        matches!(self, Self::Quarantined | Self::Running)
    }
}

fn idle(regs: &impl Registers) -> bool {
    regs.read(COMMAND) & (RUN | RESET) == 0
        && [PRIME, FLUSH, STATUS]
            .iter()
            .all(|off| regs.read(*off) == 0)
}

/// The caller provides a stopped controller and an idle ring. The
/// presence object stays valid for the whole session and is polled
/// during every transfer, so a removed cable ends a wait at once.
/// Nothing from `run` escapes before the controller has stopped. A
/// failed stop overrides any session result, so the caller cannot hand
/// off memory that the controller may still use.
pub(crate) fn with_device<'a, 'p, R: Registers, T: Timer, P: Page, O>(
    presence: &'a dyn Presence,
    timer: &'a T,
    regs: &'a mut R,
    ring: &'a mut Ring<'p, P>,
    run: impl FnOnce(&mut Link<'a, 'p, R, T, P>) -> O,
) -> Result<O, Error> {
    if !ring.connected() || !ring.idle() {
        return Err(Error::Refused(Refusal::NoMemory));
    }
    if !idle(regs) || regs.read(INTERRUPTS) != 0 {
        return Err(Error::Refused(Refusal::InUse));
    }
    regs.write(COMMAND, RESET);
    if !timer.wait(|| regs.read(COMMAND) & RESET == 0) {
        return Err(Error::Refused(Refusal::ResetTimeout));
    }
    if !presence.present() {
        return Err(Error::Refused(Refusal::NoPhy));
    }
    let device_mode = DEVICE | SETUP_LOCKOUT_DISABLE;
    regs.write(MODE, device_mode);
    if regs.read(MODE) & (ROLE | SETUP_LOCKOUT_DISABLE) != device_mode {
        return Err(Error::Refused(Refusal::Readback));
    }
    regs.write(ADDRESS, 0);
    regs.write(LIST, ring.list_address());
    if regs.read(LIST) != ring.list_address() || !presence.present() {
        regs.write(LIST, 0);
        return Err(Error::Refused(Refusal::Readback));
    }
    regs.write(COMMAND, RUN);
    let (result, regs, ring) = if timer.wait(|| regs.read(COMMAND) & RUN != 0) {
        let mut link = Link::start(regs, timer, ring, presence);
        let result = run(&mut link);
        let (regs, ring) = link.release();
        (Ok(result), regs, ring)
    } else {
        (Err(Error::Refused(Refusal::RunTimeout)), regs, ring)
    };
    regs.write(COMMAND, 0);
    if !timer.wait(|| idle(regs)) {
        ring.quarantine();
        return Err(Error::Running);
    }
    regs.write(LIST, 0);
    if regs.read(LIST) != 0 || !ring.connected() || !ring.idle() {
        ring.quarantine();
        return Err(Error::Quarantined);
    }
    result
}
