//! SDHCI PIO transport for the firmware's powered, idle controller.
use super::{Command, Error, Host};
use crate::drivers::{Registers, Timer};
use crate::storage::Block;

pub trait Port: Registers {
    fn write8(&self, offset: usize, value: u8);
    fn write16(&self, offset: usize, value: u16);
}

const BLOCK: usize = 0x04;
const ARG: usize = 0x08;
const COMMAND: usize = 0x0c;
const RESPONSE: usize = 0x10;
const FIFO: usize = 0x20;
const PRESENT: usize = 0x24;
const CONTROL: usize = 0x28;
const CLOCK: usize = 0x2c;
const IRQ: usize = 0x30;
const ENABLE: usize = 0x34;
const SIGNAL: usize = 0x38;
const TIMING: usize = 0x3e;
const ERRORS: u32 = 0xffff_8000;

#[derive(Default)]
pub struct Status {
    pub command: u32,
    pub irq: u32,
    pub response: u32,
    /// Raw TRAN_SPEED for comparison with the card's CSD in Linux.
    pub csd_speed: u8,
    /// The /8 divider was confirmed during this session.
    pub fast: bool,
    pub reads: u32,
}

pub struct Session<'a, R: Port, T: Timer> {
    io: &'a R,
    timer: &'a T,
    status: &'a mut Status,
    control: u32,
    clock: u16,
    timing: u16,
    start: u32,
    sd_transfer: bool,
}

impl<R: Port, T: Timer> Session<'_, R, T> {
    // Includes identification and all transfers. Individual waits also
    // have poll bounds in case the microsecond counter stops.
    fn check_deadline(&self) -> Result<(), Error> {
        if self.timer.now().wrapping_sub(self.start) >= 60_000_000 {
            return Err(Error::Timeout);
        }
        Ok(())
    }

    fn wait(&self, reg: usize, mask: u32, expected: u32) -> Result<(), Error> {
        if self.timer.wait(|| self.io.read(reg) & mask == expected) {
            Ok(())
        } else {
            Err(Error::Timeout)
        }
    }

    fn event(&mut self, bit: u32) -> Result<(), Error> {
        let event = || self.io.read(IRQ) & (ERRORS | bit) != 0;
        // Allow margin beyond the 100 ms SDHC read timeout. Each wait
        // has independent time and poll limits, even on a stopped timer.
        let ready =
            self.timer.wait(event) || (self.sd_transfer && bit == 1 << 5 && self.timer.wait(event));
        self.status.irq = self.io.read(IRQ);
        if self.status.irq & ERRORS != 0 {
            return Err(Error::Controller);
        }
        if !ready {
            return Err(Error::Timeout);
        }
        self.io.write(IRQ, bit);
        Ok(())
    }
}

#[cfg(any(feature = "fast-emmc", feature = "sd"))]
impl<R: Port, T: Timer> Session<'_, R, T> {
    fn divide_read_clock(&mut self, max_hz: u32) -> Result<(), Error> {
        // The SoC adapter checks the inherited 51 MHz source. Keep the
        // card in one-bit legacy SDR and change only the host divider.
        if max_hz < crate::drivers::clock::tegra124::SDMMC_SOURCE_HZ / 8 {
            return Ok(());
        }
        self.wait(PRESENT, 3, 0)?;
        self.io.write16(CLOCK, 0);
        self.io.write16(CLOCK, 0x0401); // Divider field 4 encodes /8.
        self.wait(CLOCK, 0xffc7, 0x0403)?;
        self.io.write16(CLOCK, 0x0405);
        self.wait(CLOCK, 0xffc7, 0x0407)?;
        self.status.fast = true;
        Ok(())
    }
}

impl<R: Port, T: Timer> Host for Session<'_, R, T> {
    fn delay(&self, us: u32) -> Result<(), Error> {
        self.timer.delay(us).then_some(()).ok_or(Error::Timeout)
    }

    #[cfg(feature = "fast-emmc")]
    fn set_read_clock(&mut self, max_hz: u32) -> Result<(), Error> {
        self.divide_read_clock(max_hz)
    }

    fn command(&mut self, cmd: Command, arg: u32, data: Option<&mut Block>) -> Result<u32, Error> {
        use Command::*;
        let index = match cmd {
            #[cfg(feature = "sd")]
            SdIfCond => 8,
            #[cfg(feature = "sd")]
            SdRca => 3,
            Idle => 0,
            OpCond => 1,
            Cid => 2,
            SetRca => 3,
            Select => 7,
            ExtCsd => 8,
            Csd => 9,
            Status => 13,
            Read => 17,
            #[cfg(feature = "sd")]
            App => 55,
            #[cfg(feature = "sd")]
            SdOpCond => 41,
        };
        self.status.command = index;
        self.wait(PRESENT, 3, 0)?;
        self.io.write(IRQ, u32::MAX);
        let mode = match cmd {
            Idle => 0,
            OpCond => 2,
            #[cfg(feature = "sd")]
            SdOpCond => 2,
            #[cfg(feature = "sd")]
            App | SdIfCond | SdRca => 0x1a,
            Cid | Csd => 9,
            Select => 0x1b,
            SetRca | Status | ExtCsd | Read => 0x1a,
        };
        let mut flags = (index << 24) | (mode << 16);
        if data.is_some() {
            self.io.write(BLOCK, (1 << 16) | 512);
            flags |= (1 << 21) | (1 << 4);
        }
        self.io.write(ARG, arg);
        // Tegra consumes transfer mode and command in a single transaction.
        self.check_deadline()?;
        if cmd == Read {
            self.status.reads += 1;
        }
        self.io.write(COMMAND, flags);
        self.event(1)?;
        let response = if cmd == Csd {
            // SDHCI strips R2's CRC byte. RESPONSE3 holds CSD[127:104]
            // and the top byte of RESPONSE2 holds CSD[103:96].
            let speed = self.io.read(RESPONSE + 8) >> 24;
            self.status.csd_speed = speed as u8;
            (self.io.read(RESPONSE + 12) << 8) | speed
        } else {
            self.io.read(RESPONSE)
        };
        self.status.response = response;
        let card_status = matches!(mode, 0x1a | 0x1b);
        #[cfg(feature = "sd")]
        let card_status = card_status && !matches!(cmd, SdRca | SdIfCond);
        if card_status && response & 0xfff9_a080 != 0 {
            return Err(Error::Card);
        }
        if let Some(block) = data {
            self.event(1 << 5)?;
            self.wait(PRESENT, 1 << 11, 1 << 11)?;
            for word in block.as_chunks_mut::<4>().0 {
                *word = self.io.read(FIFO).to_le_bytes();
            }
            self.event(2)?;
            self.wait(PRESENT, 3, 0)?;
        } else if cmd == Select {
            self.wait(PRESENT, 2, 0)?;
        }
        self.check_deadline()?;
        Ok(response)
    }
}

/// Keep the original operation error even if the host cannot be reset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionError {
    pub cause: Error,
    pub reset_unconfirmed: bool,
}

impl From<Error> for SessionError {
    fn from(cause: Error) -> Self {
        Self {
            cause,
            reset_unconfirmed: false,
        }
    }
}

impl<R: Port, T: Timer> Session<'_, R, T> {
    fn restore<O>(self, result: Result<O, Error>) -> Result<O, SessionError> {
        const RESET_CMD_DATA: u8 = (1 << 1) | (1 << 2);
        const RESET_BYTE: usize = CLOCK + 3;
        let result = result.map_err(|cause| {
            self.io.write8(RESET_BYTE, RESET_CMD_DATA);
            let reset_unconfirmed = self
                .wait(CLOCK, u32::from(RESET_CMD_DATA) << 24, 0)
                .is_err();
            SessionError {
                cause,
                reset_unconfirmed,
            }
        });
        self.io.write16(CLOCK, 0);
        self.io.write(IRQ, u32::MAX);
        self.io.write(ENABLE, 0);
        self.io.write(CONTROL, self.control);
        self.io.write16(TIMING, self.timing);
        self.io.write16(CLOCK, self.clock & 0xffc1);
        result
    }
}

/// Optional observations, separate from the result of reading the disk.
#[derive(Default)]
pub struct Observation {
    pub initial: Option<[u32; 5]>,
    pub transfer: Option<Transfer>,
}

pub struct Transfer {
    pub timing: u32,
    pub status: Status,
    pub result: Result<(), SessionError>,
    pub restored: [u32; 3],
}

pub struct Controller<'a, R, T> {
    io: &'a mut R,
    timer: &'a T,
}

impl<'a, R: Port, T: Timer> Controller<'a, R, T> {
    pub fn new(io: &'a mut R, timer: &'a T) -> Self {
        Self { io, timer }
    }

    /// Lend the controller for exactly one host session.
    /// Restore the controller before sampling it, even on initialization errors.
    pub fn with_host<O>(
        mut self,
        active: bool,
        mut observer: Option<&mut Observation>,
        run: impl FnOnce(&mut Session<'_, R, T>) -> Result<O, Error>,
    ) -> Result<O, SessionError> {
        if let Some(out) = observer.as_deref_mut() {
            out.initial = Some(self.snapshot());
            out.transfer = None;
        }
        if !active {
            return Err(Error::NotReady.into());
        }
        let timing = observer.as_ref().map(|_| self.timing());
        let mut status = Status::default();
        let result = self.transfer(&mut status, run);
        if let (Some(out), Some(timing)) = (observer, timing) {
            out.transfer = Some(Transfer {
                timing,
                status,
                result: result.as_ref().map(|_| ()).map_err(|e| *e),
                restored: self.final_state(),
            });
        }
        result
    }

    fn snapshot(&self) -> [u32; 5] {
        [PRESENT, CONTROL, CLOCK, IRQ, 0x100].map(|reg| self.io.read(reg))
    }

    fn timing(&self) -> u32 {
        self.io.read(0x3c)
    }

    fn final_state(&self) -> [u32; 3] {
        [self.io.read(PRESENT), self.io.read(CLOCK), self.timer.now()]
    }

    fn transfer<O>(
        &mut self,
        status: &mut Status,
        run: impl FnOnce(&mut Session<'_, R, T>) -> Result<O, Error>,
    ) -> Result<O, SessionError> {
        *status = Status::default();
        let io = &*self.io;
        let timer = self.timer;
        let control = io.read(CONTROL);
        let clock = io.read(CLOCK);
        if io.read(PRESENT) & 3 != 0
            || control & 0x100 == 0
            || clock & 7 != 3
            || clock >> 24 != 0
            || io.read(IRQ) != 0
            || !timer.delay(10)
        {
            return Err(Error::NotReady.into());
        }
        let timing = (io.read(0x3c) >> 16) as u16;
        let mut session = Session {
            io,
            timer,
            status,
            control,
            clock: clock as u16,
            timing,
            start: timer.now(),
            sd_transfer: false,
        };
        io.write(SIGNAL, 0);
        io.write(ENABLE, 0x03ff_0023);
        io.write(CONTROL, control & !0x3e);
        io.write16(CLOCK, 0);
        // CMD0 returns the card to SDR. Firmware may have left the host in DDR50.
        io.write16(TIMING, timing & !0x80c7);
        io.write16(CLOCK, 0x4001); // 51 MHz / 128
        let result = (|| {
            session.wait(CLOCK, 2, 2)?;
            io.write16(CLOCK, 0x4005);
            session.delay(1000)?;
            run(&mut session)
        })();
        session.restore(result)
    }
}

#[cfg(feature = "sd")]
impl<R: Port, T: Timer> super::sd::SdHost for Session<'_, R, T> {
    fn transfer_clock(&mut self, max_hz: u32) -> Result<(), Error> {
        self.divide_read_clock(max_hz)?;
        self.sd_transfer = true;
        Ok(())
    }
    fn capacity_field(&self) -> u32 {
        // SDHCI exposes CSD[39:8] in RESPONSE0. C_SIZE fits in RESPONSE1.
        (self.io.read(RESPONSE + 4) >> 8) & 0x3f_ffff
    }
}

#[cfg(feature = "sd")]
pub fn sd_ready(io: &impl Registers) -> bool {
    const INSERTED_AND_STABLE: u32 = 3 << 16;
    const POWER_33V: u32 = 0x0f << 8;
    const SIGNAL_18V: u32 = 1 << 19;
    // Only admit the longest defined SDHCI data timeout (2^27 ticks).
    const TIMEOUT_CONTROL: u32 = 0xff << 16;
    const MAX_DATA_TIMEOUT: u32 = 0xe << 16;
    let present = io.read(PRESENT);
    present != u32::MAX
        && io.read(CLOCK) & TIMEOUT_CONTROL == MAX_DATA_TIMEOUT
        && present & INSERTED_AND_STABLE == INSERTED_AND_STABLE
        && io.read(CONTROL) & POWER_33V == POWER_33V
        && io.read(0x3c) & SIGNAL_18V == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;

    struct Clock;
    impl Timer for Clock {
        fn now(&self) -> u32 {
            0
        }
        fn delay(&self, _: u32) -> bool {
            true
        }
        fn wait(&self, mut ready: impl FnMut() -> bool) -> bool {
            ready()
        }
    }

    struct Bank {
        words: [Cell<u32>; 65],
        unstable: bool,
        stuck: bool,
    }

    impl Registers for Bank {
        fn read(&self, offset: usize) -> u32 {
            self.words[offset / 4].get()
        }
        fn write(&self, offset: usize, value: u32) {
            let word = &self.words[offset / 4];
            word.set(if offset == IRQ {
                word.get() & !value
            } else {
                value
            });
        }
    }

    impl Port for Bank {
        fn write8(&self, offset: usize, value: u8) {
            assert_eq!(offset, 0x2f);
            assert_eq!(value, 6);
            if self.stuck {
                self.write(CLOCK, self.read(CLOCK) | 6 << 24);
            }
        }
        fn write16(&self, offset: usize, value: u16) {
            let word = offset & !3;
            let shift = (offset & 3) * 8;
            let stable = u32::from(offset == CLOCK && value & 1 != 0 && !self.unstable) << 1;
            self.write(
                word,
                (self.read(word) & !(0xffff << shift)) | (u32::from(value) << shift) | stable,
            );
        }
    }

    #[test]
    fn reset_outcome_is_independent_of_card_or_clock_failure() {
        for unstable in [false, true] {
            for stuck in [false, true] {
                let mut bank = Bank {
                    words: core::array::from_fn(|_| Cell::new(0)),
                    unstable,
                    stuck,
                };
                bank.write(CONTROL, 0x13e);
                bank.write(CLOCK, 0x103);
                bank.write(0x3c, 0x8007_0000);
                let mut observer = Observation::default();
                let result = Controller::new(&mut bank, &Clock).with_host(
                    true,
                    Some(&mut observer),
                    |session| {
                        assert!(!unstable);
                        session.io.write(ENABLE, 1);
                        Err::<(), _>(Error::Card)
                    },
                );
                let cause = if unstable {
                    Error::Timeout
                } else {
                    Error::Card
                };
                assert_eq!(
                    result,
                    Err(SessionError {
                        cause,
                        reset_unconfirmed: stuck
                    })
                );
                assert_eq!(observer.transfer.unwrap().result, result);
                assert_eq!(bank.read(CLOCK) & 0xfffd, 0x101);
                assert_eq!(bank.read(CONTROL), 0x13e);
                assert_eq!(bank.read(0x3c), 0x8007_0000);
                assert_eq!(bank.read(IRQ) | bank.read(ENABLE), 0);
            }
        }
    }
}
