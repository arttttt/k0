//! LP8556 register brightness only. The port guarantees exclusive ownership,
//! stable supplies and an asserted, settled EN/VDDIO throughout the borrow.
use crate::drivers::{Timer, i2c::Bus};

const BRIGHTNESS: u8 = 0;
const CONTROL: u8 = 1;
const STATUS: u8 = 2;
const CFG5: u8 = 0xa5;
const PWM_DIRECT: u8 = 1 << 7;
const READY: u8 = (1 << 5) | (1 << 4); // VREF_OK and VBOOST_OK

pub struct Config<'a> {
    pub device: u8,
    pub control: u8,
    pub brightness: u8,
    /// Expected register values from the board. Never programmed here.
    pub rom: &'a [(u8, u8)],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pwm {
    Unknown,
    /// The board guarantees a constant high input for the entire borrow.
    HeldHigh,
}

impl Config<'_> {
    fn valid(&self, pwm: Pwm) -> bool {
        // TI SNVS871M, Table 2 and §8.6.1.2. With FAST and BL_CTL set,
        // 0x83 multiplies register brightness by PWM. 0x85 uses BRT alone.
        if !(0x08..=0x77).contains(&self.device)
            || self.brightness == 0
            || !(self.control == 0x85 || (self.control == 0x83 && pwm == Pwm::HeldHigh))
        {
            return false;
        }
        let mut seen = 0u32;
        for &(reg, value) in self.rom {
            if !matches!(reg, 0x98 | 0x9e | 0xa0..=0xaa | 0xae) {
                return false;
            }
            let bit = 1 << (reg - 0x98);
            if seen & bit != 0 || (reg == CFG5 && value & PWM_DIRECT != 0) {
                return false;
            }
            seen |= bit;
        }
        seen & (1 << (CFG5 - 0x98)) != 0
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Fault<E> {
    Configuration,
    NoFrame,
    AlreadyLit,
    Bus(E),
    Status(u8),
    Timeout,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Cleanup<E> {
    Untouched,
    ConfirmedZero,
    Unconfirmed(Fault<E>),
}

#[derive(Debug, PartialEq, Eq)]
pub struct StartError<E> {
    pub failed: Fault<E>,
    pub cleanup: Cleanup<E>,
}

#[must_use = "disable and verify zero brightness before stopping video"]
pub struct Lit<'a, B, T> {
    bus: &'a mut B,
    timer: &'a T,
    device: u8,
    control: u8,
}

/// The callback must observe a completed frame on the active display.
/// A pre-existing nonzero brightness is never adopted or blanked.
pub fn enable<'a, B: Bus, T: Timer>(
    bus: &'a mut B,
    timer: &'a T,
    config: Config<'_>,
    pwm: Pwm,
    first_frame: impl FnMut() -> bool,
) -> Result<Lit<'a, B, T>, StartError<B::Error>> {
    let refused = |failed| StartError {
        failed,
        cleanup: Cleanup::Untouched,
    };
    if !config.valid(pwm) {
        return Err(refused(Fault::Configuration));
    }
    if !timer.wait(first_frame) {
        return Err(refused(Fault::NoFrame));
    }
    let mut light = Lit {
        bus,
        timer,
        device: config.device,
        control: config.control,
    };
    light.check(config.rom).map_err(refused)?;
    // Even a failed write may have reached the device. From this point
    // onward the caller must know whether rollback was confirmed.
    if let Err(failed) = light.set(config.brightness) {
        let cleanup = match light.disable() {
            Ok(()) => Cleanup::ConfirmedZero,
            Err(error) => Cleanup::Unconfirmed(error),
        };
        return Err(StartError { failed, cleanup });
    }
    Ok(light)
}

impl<B: Bus, T: Timer> Lit<'_, B, T> {
    fn read(&mut self, reg: u8) -> Result<u8, Fault<B::Error>> {
        self.bus.read(self.device, reg).map_err(Fault::Bus)
    }

    fn status(&mut self) -> Result<u8, Fault<B::Error>> {
        let value = self.read(STATUS)?;
        if value & !READY != 0 {
            return Err(Fault::Status(value));
        }
        Ok(value)
    }

    fn check(&mut self, rom: &[(u8, u8)]) -> Result<(), Fault<B::Error>> {
        if self.read(CONTROL)? != self.control {
            return Err(Fault::Configuration);
        }
        for &(reg, value) in rom {
            if self.read(reg)? != value {
                return Err(Fault::Configuration);
            }
        }
        self.status()?;
        if self.read(BRIGHTNESS)? != 0 {
            return Err(Fault::AlreadyLit);
        }
        Ok(())
    }

    fn confirmed(&mut self, brightness: u8) -> Result<bool, Fault<B::Error>> {
        if self.read(CONTROL)? != self.control || self.read(CFG5)? & PWM_DIRECT != 0 {
            return Err(Fault::Configuration);
        }
        let actual = self.read(BRIGHTNESS)?;
        // A persistent LED fault must not prevent shutdown once register
        // brightness is confirmed zero. Require a healthy boost to light.
        if brightness == 0 {
            return Ok(actual == 0);
        }
        Ok(actual == brightness && self.status()? == READY)
    }

    fn set(&mut self, brightness: u8) -> Result<(), Fault<B::Error>> {
        self.bus
            .write(self.device, BRIGHTNESS, brightness)
            .map_err(Fault::Bus)?;
        let timer = self.timer;
        let mut result = Err(Fault::Timeout);
        timer.wait(|| {
            result = match self.confirmed(brightness) {
                Ok(false) => return false,
                Ok(true) => Ok(()),
                Err(error) => Err(error),
            };
            true
        });
        result
    }

    /// Confirm the zero register setting. The port retains the supplies
    /// and video on error. This cannot measure light at the panel.
    pub fn disable(mut self) -> Result<(), Fault<B::Error>> {
        // A NACK may mean either outcome. The fresh read also permits an
        // exclusive controller to recover before accepting another write.
        let brightness = self.read(BRIGHTNESS)?;
        if brightness == 0 {
            return if self.confirmed(0)? {
                Ok(())
            } else {
                Err(Fault::AlreadyLit)
            };
        }
        self.set(0)
    }
}

/// Resume cleanup only while the board holds the original EN and bus
/// grants and has already issued a brightness request on a dark device.
pub fn recover_dark<B: Bus, T: Timer>(
    bus: &mut B,
    timer: &T,
    config: Config<'_>,
    pwm: Pwm,
) -> Result<(), Fault<B::Error>> {
    if !config.valid(pwm) {
        return Err(Fault::Configuration);
    }
    Lit {
        bus,
        timer,
        device: config.device,
        control: config.control,
    }
    .disable()
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;
    use std::vec::Vec;

    // tegra124-xiaomi-mocha.dts, backlight@2c.
    const ROM: &[(u8, u8)] = &[
        (0x98, 0x80),
        (0x9e, 0x21),
        (0xa0, 0xff),
        (0xa1, 0x3f),
        (0xa2, 0x20),
        (0xa3, 0),
        (0xa4, 0x72),
        (0xa5, 0x24),
        (0xa6, 0x80),
        (0xa7, 0xf5),
        (0xa8, 0x24),
        (0xa9, 0xb2),
        (0xaa, 0x8f),
        (0xae, 0x0f),
    ];

    fn config(control: u8) -> Config<'static> {
        Config {
            device: 0x2c,
            control,
            brightness: 0x1f,
            rom: ROM,
        }
    }

    #[derive(Default)]
    struct Clock(Cell<u32>);

    impl Timer for Clock {
        fn now(&self) -> u32 {
            let now = self.0.get();
            self.0.set(now.wrapping_add(20_000));
            now
        }
    }

    struct Device {
        regs: [u8; 256],
        writes: Vec<u8>,
        reads: usize,
        startup: u8,
        sticky_status: u8,
        settling: u8,
        lost_ack: bool,
        ignore: Option<u8>,
    }

    impl Device {
        fn new(control: u8) -> Self {
            let mut regs = [0; 256];
            regs[1] = control;
            for &(reg, value) in ROM {
                regs[usize::from(reg)] = value;
            }
            Self {
                regs,
                writes: Vec::new(),
                reads: 0,
                startup: READY,
                sticky_status: 0,
                settling: 0,
                lost_ack: false,
                ignore: None,
            }
        }
    }

    impl Bus for Device {
        type Error = ();

        fn read(&mut self, device: u8, register: u8) -> Result<u8, ()> {
            assert_eq!(device, 0x2c);
            self.reads += 1;
            if register == STATUS && self.regs[0] != 0 && self.settling != 0 {
                self.settling -= 1;
                return Ok(0);
            }
            if register == STATUS {
                return Ok(self.regs[2] | self.sticky_status);
            }
            Ok(self.regs[usize::from(register)])
        }

        fn write(&mut self, device: u8, register: u8, value: u8) -> Result<(), ()> {
            assert_eq!((device, register), (0x2c, 0));
            self.writes.push(value);
            if self.ignore != Some(value) {
                self.regs[0] = value;
                self.regs[2] = if value == 0 { 0 } else { self.startup };
            }
            if self.lost_ack && value != 0 {
                return Err(());
            }
            Ok(())
        }
    }

    #[test]
    fn waits_for_frame_and_boost_in_both_supported_modes() {
        for (control, pwm) in [(0x83, Pwm::HeldHigh), (0x85, Pwm::Unknown)] {
            let mut io = Device::new(control);
            io.settling = 2;
            let timer = Clock::default();
            let mut polls = 0;
            let light = enable(&mut io, &timer, config(control), pwm, || {
                polls += 1;
                polls == 3
            })
            .unwrap();
            assert_eq!(polls, 3);
            assert_eq!(light.bus.settling, 0);
            assert_eq!(light.bus.regs[0], 0x1f);
            light.disable().unwrap();
            assert_eq!(io.writes, [0x1f, 0]);
            assert_eq!(io.regs[0], 0);
        }
    }

    #[test]
    fn no_frame_or_unproven_pwm_never_touches_the_chip() {
        let timer = Clock::default();
        let mut io = Device::new(0x83);
        let result = enable(&mut io, &timer, config(0x83), Pwm::Unknown, || true);
        assert_eq!(result.err().unwrap().failed, Fault::Configuration);
        let result = enable(&mut io, &timer, config(0x83), Pwm::HeldHigh, || false);
        assert_eq!(result.err().unwrap().failed, Fault::NoFrame);
        assert_eq!(io.reads, 0);
        assert!(io.writes.is_empty());
    }

    #[test]
    fn reject_unverifiable_settings() {
        const INVALID: [&[(u8, u8)]; 4] = [
            &[(0x98, 0x80)],
            &[(CFG5, 0xa4)],
            &[(CFG5, 0), (CFG5, 0)],
            &[(CFG5, 0), (BRIGHTNESS, 0)],
        ];
        let mut spec = config(0x85);
        for rom in INVALID {
            spec.rom = rom;
            assert!(!spec.valid(Pwm::Unknown));
        }
        assert!(!config(0x81).valid(Pwm::HeldHigh));
        let mut spec = config(0x85);
        spec.brightness = 0;
        assert!(!spec.valid(Pwm::Unknown));
        spec.brightness = 1;
        spec.device = 0x80;
        assert!(!spec.valid(Pwm::Unknown));
    }

    #[test]
    fn inherited_light_faults_and_mismatches_are_untouched() {
        let timer = Clock::default();
        for (reg, value) in [(0, 1), (1, 0x83), (2, 1), (0xa5, 0xa4), (0xae, 0)] {
            let mut io = Device::new(0x85);
            io.regs[reg] = value;
            let result = enable(&mut io, &timer, config(0x85), Pwm::Unknown, || true);
            assert_eq!(result.err().unwrap().cleanup, Cleanup::Untouched);
            assert!(io.writes.is_empty());
        }
    }

    #[test]
    fn ambiguous_enable_and_readback_failures_roll_back() {
        let timer = Clock::default();
        for (startup, ignore, lost_ack, failed) in [
            (READY, None, true, Fault::Bus(())),
            (READY, Some(0x1f), false, Fault::Timeout),
            (0x20, None, false, Fault::Timeout),
            (0x38, None, false, Fault::Status(0x38)),
        ] {
            let mut io = Device::new(0x85);
            io.startup = startup;
            io.ignore = ignore;
            io.lost_ack = lost_ack;
            let result = enable(&mut io, &timer, config(0x85), Pwm::Unknown, || true);
            let error = result.err().unwrap();
            assert_eq!(error.failed, failed);
            assert_eq!(error.cleanup, Cleanup::ConfirmedZero);
            if ignore.is_some() {
                assert_eq!(io.writes, [0x1f]);
            } else {
                assert_eq!(io.writes, [0x1f, 0]);
            }
        }
    }

    #[test]
    fn persistent_status_fault_does_not_prevent_verified_zero() {
        let mut io = Device::new(0x85);
        let timer = Clock::default();
        let light = enable(&mut io, &timer, config(0x85), Pwm::Unknown, || true).unwrap();
        const LED_OPEN: u8 = 1 << 7; // TI SNVS871M §8.6.1.3, OPEN
        light.bus.sticky_status = LED_OPEN;
        light.disable().unwrap();
        assert_eq!(io.regs[0], 0);
        assert_eq!(io.read(0x2c, STATUS), Ok(LED_OPEN));
    }

    #[test]
    fn unconfirmed_zero_is_reported_alongside_the_original_error() {
        let timer = Clock::default();
        let mut io = Device::new(0x85);
        io.lost_ack = true;
        io.ignore = Some(0);
        let result = enable(&mut io, &timer, config(0x85), Pwm::Unknown, || true);
        let error = result.err().unwrap();
        assert_eq!(error.failed, Fault::Bus(()));
        assert_eq!(error.cleanup, Cleanup::Unconfirmed(Fault::Timeout));
        assert_eq!(io.regs[0], 0x1f);
    }
}
