//! Prepare a previously quiesced pair under an exclusive port lease.
//! The caller keeps DIS, SOR, HOST1X, DISP1, MIPI_CAL, PLLD and the
//! analog rail stable. No access to a gated host, no PLL retuning.
use super::{Host, car, clocks, cold, prepare, state};
use crate::drivers::{Registers, Timer, clock::tegra124 as gates};

/// Only an owner that excludes both CSI and inherited scanout may
/// provide this capability. No firmware path implements it on Mocha.
pub trait Exclusive {
    fn cold_and_isolated(&self) -> bool;
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Ownership,
    Head,
    Parent(clocks::Error),
    Pad,
    Busy(Host),
    Clock(Host),
    Reset(Host),
    Timing,
}

pub struct Resources<'a, C, M, O> {
    pub clocks: &'a mut C,
    pub misc: &'a mut M,
    pub owner: &'a mut O,
}
pub struct Ready {
    pub timing: prepare::Timing,
    pub shift: u8,
}

struct Channel {
    host: Host,
    reset: usize,
    assert: usize,
    release: usize,
    mask: u32,
    lp: usize,
    gate: u32,
}
const CHANNELS: [Channel; 2] = [
    Channel {
        host: Host::A,
        reset: car::RESET_H,
        assert: gates::ASSERT_H,
        release: gates::RELEASE_H,
        mask: car::DSIA,
        lp: car::LP_SOURCE_A,
        gate: car::DSIA_LP,
    },
    Channel {
        host: Host::B,
        reset: car::RESET_U,
        assert: gates::ASSERT_U,
        release: gates::RELEASE_U,
        mask: car::DSIB,
        lp: car::LP_SOURCE_B,
        gate: car::DSIB_LP,
    },
];
impl Channel {
    fn set_reset(&self, car: &impl Registers, clock: &impl Timer, hold: bool) -> Result<(), Error> {
        car.write(if hold { self.assert } else { self.release }, self.mask);
        if !clock.wait(|| {
            let value = car.read(self.reset);
            value != u32::MAX && (value & self.mask != 0) == hold
        }) {
            return Err(Error::Reset(self.host));
        }
        Ok(())
    }
    fn low_power(&self, car: &impl Registers, clock: &impl Timer) -> Result<(), Error> {
        let value = car.read(self.lp);
        let gate = car.read(car::GATES_W);
        if value == u32::MAX || gate == u32::MAX {
            return Err(Error::Clock(self.host));
        }
        let source = (value & !((7 << car::SOURCE_SHIFT) | car::LP_DIVISOR)) | clocks::LP_DIVIDER;
        if gate & self.gate == 0 {
            car.write(self.lp, source);
            if car.read(self.lp) != source {
                return Err(Error::Clock(self.host));
            }
            car.write(gates::SET_W, self.gate);
        }
        if !clock.wait(|| car::enabled(car, car::GATES_W, self.gate) && car.read(self.lp) == source)
        {
            return Err(Error::Clock(self.host));
        }
        Ok(())
    }
}

impl<C: Registers, M: Registers, O: Exclusive> Resources<'_, C, M, O> {
    /// Both hosts must be readable and idle before asserting either reset.
    /// On failure the owner retains the domain and must quiesce the pair.
    pub fn prepare(
        &mut self,
        dc: &impl Registers,
        a: &impl Registers,
        b: &impl Registers,
        clock: &impl Timer,
        pixel_hz: u32,
        timing: prepare::TimingConfig,
    ) -> Result<Ready, Error> {
        if !self.owner.cold_and_isolated() {
            return Err(Error::Ownership);
        }
        let car = &*self.clocks;
        if !car::live(car, car::GATES_L, car::RESET_L, car::HOST1X | car::DISP1)
            || !car::live(car, car::GATES_H, car::RESET_H, car::MIPI_CAL | car::DSIA)
            || !car::live(car, car::GATES_U, car::RESET_U, car::DSIB)
            || !car::PllP::read(car).fixed_rate()
        {
            return Err(Error::Parent(clocks::Error::Domain));
        }
        let rates = clocks::parent_rates(car, pixel_hz).map_err(Error::Parent)?;
        if rates.lane_bits_per_second != timing.bits_per_second
            || pixel_hz.checked_mul(3) != timing.bytes_per_second.checked_mul(8)
        {
            return Err(Error::Timing);
        }
        let timing = prepare::Timing::new(timing).ok_or(Error::Timing)?;
        prepare::stopped(a, Host::A).map_err(|_| Error::Busy(Host::A))?;
        prepare::stopped(b, Host::B).map_err(|_| Error::Busy(Host::B))?;
        if !cold::idle(dc) {
            return Err(Error::Head);
        }
        let pad = self.misc.read(state::MIPI_PAD_CTRL);
        if pad == u32::MAX {
            return Err(Error::Pad);
        }
        for ch in &CHANNELS {
            ch.set_reset(car, clock, true)?;
        }
        let routed = pad | state::DSIB_MODE;
        if pad != routed {
            self.misc.write(state::MIPI_PAD_CTRL, routed);
        }
        if self.misc.read(state::MIPI_PAD_CTRL) != routed {
            return Err(Error::Pad);
        }
        for ch in &CHANNELS {
            ch.low_power(car, clock)?;
        }
        if !self.owner.cold_and_isolated() {
            return Err(Error::Ownership);
        }
        for ch in &CHANNELS {
            ch.set_reset(car, clock, false)?;
        }
        let actual = clocks::audit(car, pixel_hz).map_err(Error::Parent)?;
        if actual != rates {
            return Err(Error::Timing);
        }
        Ok(Ready {
            timing,
            shift: rates.shift,
        })
    }
}
