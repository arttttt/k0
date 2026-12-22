//! Tegra K1 TRM 18.1.3.24, table 63. One drive group at 1.8 V.
use crate::drivers::{Registers, mmc::Error};
use core::cell::Cell;

pub(super) const CONTROL: usize = 0;
const UP: u32 = 20;
const DOWN: u32 = 14;
const HIGH_SPEED: u32 = 1 << 2;
const MANAGED: u32 = (0x1f << UP) | (0x1f << DOWN) | HIGH_SPEED;
const SLEW: u32 = 0xf << 28;
const DRIVER: u32 = 3 << 6;
const LOW_IMPEDANCE: u32 = 1 << 6;
const SCHMITT: u32 = 1 << 3;

#[derive(Clone, Copy)]
pub struct DriveProfile(u32);

impl DriveProfile {
    pub fn new(ohms: u32, high_speed: bool) -> Option<Self> {
        let (up, down) = match ohms {
            50 => (2, 1),
            33 => (7, 7),
            _ => return None,
        };
        let mode = if high_speed { HIGH_SPEED } else { 0 };
        Some(Self((up << UP) | (down << DOWN) | mode))
    }

    fn target(self, old: u32) -> Option<u32> {
        // Only borrow a low-impedance group with fastest slew and
        // Schmitt disabled. Keep pre-emphasis and reserved bits intact.
        (old & (SLEW | DRIVER | SCHMITT) == LOW_IMPEDANCE).then_some((old & !MANAGED) | self.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DriveStage {
    Apply,
    Restore,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DriveFault {
    pub stage: DriveStage,
    pub original: u32,
    pub expected: u32,
    pub observed: u32,
}

/// The adapter supplies a single register, never a full APB_MISC window.
pub struct DriveGroup<R> {
    register: R,
    saved: Cell<Option<u32>>,
    fault: Cell<Option<DriveFault>>,
}

impl<R: Registers> DriveGroup<R> {
    pub fn new(register: R) -> Self {
        Self {
            register,
            saved: Cell::new(None),
            fault: Cell::new(None),
        }
    }

    pub fn read(&self) -> u32 {
        self.register.read(CONTROL)
    }

    pub(super) fn failure(&self) -> Option<DriveFault> {
        self.fault.get()
    }

    fn program(&self, stage: DriveStage, original: u32, expected: u32) -> Result<(), Error> {
        self.register.write(CONTROL, expected);
        let observed = self.read();
        if observed != expected {
            self.fault.set(Some(DriveFault {
                stage,
                original,
                expected,
                observed,
            }));
            return Err(Error::Controller);
        }
        Ok(())
    }

    fn plan(&self, profile: DriveProfile, enabled: bool) -> Option<(u32, u32)> {
        let old = self.read();
        let target = profile.target(old)?;
        // An existing calibration must keep its original electrical profile.
        if self.fault.get().is_some() || (enabled && old != target) {
            return None;
        }
        Some((old, target))
    }

    pub(super) fn available(&self, profile: DriveProfile, enabled: bool) -> bool {
        self.plan(profile, enabled).is_some()
    }

    pub(super) fn prepare(&self, profile: DriveProfile, enabled: bool) -> Result<(), Error> {
        if self.saved.get().is_some() {
            return Err(Error::NotReady);
        }
        let (old, target) = self.plan(profile, enabled).ok_or(Error::NotReady)?;
        if old != target {
            self.saved.set(Some(old));
            self.program(DriveStage::Apply, old, target)?;
        }
        Ok(())
    }

    pub(super) fn restore(&self) -> Result<(), Error> {
        if let Some(old) = self.saved.get() {
            self.program(DriveStage::Restore, old, old)?;
            self.saved.set(None);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const INHERITED: u32 = 0x0010_8040; // 1413E094, passive probe 25091000
    const TARGET: u32 = 0x0020_4044;
    const PREEMPHASIS: u32 = 1;

    #[derive(Default)]
    struct Register {
        value: Cell<u32>,
        lost: Cell<bool>,
        writes: Cell<usize>,
    }

    impl Registers for Register {
        fn read(&self, reg: usize) -> u32 {
            assert_eq!(reg, CONTROL);
            self.value.get()
        }
        fn write(&self, reg: usize, value: u32) {
            assert_eq!(reg, CONTROL);
            self.writes.set(self.writes.get() + 1);
            if !self.lost.replace(false) {
                self.value.set(value);
            }
        }
    }

    #[test]
    fn only_a_compatible_idle_group_can_change() {
        let group = DriveGroup::new(Register::default());
        let profile = DriveProfile::new(50, true).unwrap();
        assert!(DriveProfile::new(0, true).is_none());
        for value in [0, u32::MAX, INHERITED | SLEW, INHERITED | SCHMITT] {
            group.register.value.set(value);
            assert!(group.prepare(profile, false).is_err());
        }
        group.register.value.set(INHERITED);
        assert!(group.prepare(profile, true).is_err());
        group.register.value.set(TARGET);
        group.prepare(profile, true).unwrap();
        group.restore().unwrap();
        assert_eq!(group.register.writes.get(), 0);

        group.register.value.set(INHERITED | PREEMPHASIS);
        group.prepare(profile, false).unwrap();
        assert_eq!(group.read(), TARGET | PREEMPHASIS);
        group.restore().unwrap();
        assert_eq!(group.read(), INHERITED | PREEMPHASIS);
        assert_eq!(group.register.writes.get(), 2);
    }

    #[test]
    fn lost_writes_preserve_recovery_and_prevent_reuse() {
        let profile = DriveProfile::new(50, true).unwrap();
        for entry in [true, false] {
            let group = DriveGroup::new(Register::default());
            group.register.value.set(INHERITED);
            group.register.lost.set(entry);
            assert_eq!(group.prepare(profile, false).is_err(), entry);
            if !entry {
                group.register.lost.set(true);
                assert_eq!(group.restore(), Err(Error::Controller));
            }
            assert_eq!(group.saved.get(), Some(INHERITED));
            group.restore().unwrap();
            assert_eq!(group.read(), INHERITED);
            let fault = if entry {
                DriveFault {
                    stage: DriveStage::Apply,
                    original: INHERITED,
                    expected: TARGET,
                    observed: INHERITED,
                }
            } else {
                DriveFault {
                    stage: DriveStage::Restore,
                    original: INHERITED,
                    expected: INHERITED,
                    observed: TARGET,
                }
            };
            assert_eq!(group.failure(), Some(fault));
            assert!(!group.available(profile, false));
        }
    }
}
