//! SDMMC4 PIO transport for the firmware's powered, idle controller.
use super::{Command, Error, Host, UserArea};
use crate::drivers::{Registers, Timer};
use crate::storage::{Block, ReadBlocks};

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
    complete: bool,
    start: u32,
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
        let ready = self.timer.wait(|| self.io.read(IRQ) & (ERRORS | bit) != 0);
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

impl<R: Port, T: Timer> Host for Session<'_, R, T> {
    fn delay(&self, us: u32) -> Result<(), Error> {
        self.timer.delay(us).then_some(()).ok_or(Error::Timeout)
    }

    #[cfg(feature = "fast-emmc")]
    fn set_read_clock(&mut self, max_hz: u32) -> Result<(), Error> {
        // The SoC adapter checks the inherited 51 MHz source. Keep the
        // card in one-bit legacy SDR and change only the host divider.
        if max_hz < 51_000_000 / 8 {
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

    fn command(&mut self, cmd: Command, arg: u32, data: Option<&mut Block>) -> Result<u32, Error> {
        use Command::*;
        self.status.command = cmd as u32;
        self.wait(PRESENT, 3, 0)?;
        self.io.write(IRQ, u32::MAX);
        let mode = match cmd {
            Idle => 0,
            OpCond => 2,
            Cid | Csd => 9,
            Select => 0x1b,
            SetRca | Status | ExtCsd | Read => 0x1a,
        };
        let mut flags = ((cmd as u32) << 24) | (mode << 16);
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
        if matches!(mode, 0x1a | 0x1b) && response & 0xfff9_a080 != 0 {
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

impl<R: Port, T: Timer> Drop for Session<'_, R, T> {
    fn drop(&mut self) {
        if !self.complete {
            self.io.write8(CLOCK + 3, 6);
            let _ = self.wait(CLOCK, 6 << 24, 0);
        }
        self.io.write16(CLOCK, 0);
        self.io.write(IRQ, u32::MAX);
        self.io.write(ENABLE, 0);
        self.io.write(CONTROL, self.control);
        self.io.write16(TIMING, self.timing);
        self.io.write16(CLOCK, self.clock & 0xffc1);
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
    pub sectors: u32,
    pub completed: bool,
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

    /// Identify the card and lend its user area for exactly one session.
    /// Drop restores the controller before we sample it or return the result.
    pub fn with_disk<O>(
        mut self,
        active: bool,
        mut observer: Option<&mut Observation>,
        run: impl FnOnce(&mut UserArea<'_, Session<'_, R, T>>) -> Result<O, Error>,
    ) -> Result<O, Error> {
        if let Some(out) = observer.as_deref_mut() {
            out.initial = Some(self.snapshot());
            out.transfer = None;
        }
        if !active {
            return Err(Error::NotReady);
        }
        let timing = observer.as_ref().map(|_| self.timing());
        let mut status = Status::default();
        let mut sectors = 0;
        let result = self.with_host(&mut status, |host| {
            let mut disk = UserArea::identify(host)?;
            sectors = disk.sectors();
            run(&mut disk)
        });
        if let (Some(out), Some(timing)) = (observer, timing) {
            out.transfer = Some(Transfer {
                timing,
                status,
                sectors,
                completed: result.is_ok(),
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

    fn with_host<O>(
        &mut self,
        status: &mut Status,
        run: impl FnOnce(&mut Session<'_, R, T>) -> Result<O, Error>,
    ) -> Result<O, Error> {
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
            return Err(Error::NotReady);
        }
        let timing = (io.read(0x3c) >> 16) as u16;
        let mut session = Session {
            io,
            timer,
            status,
            control,
            clock: clock as u16,
            timing,
            complete: false,
            start: timer.now(),
        };
        io.write(SIGNAL, 0);
        io.write(ENABLE, 0x03ff_0023);
        io.write(CONTROL, control & !0x3e);
        io.write16(CLOCK, 0);
        // CMD0 returns the card to SDR. Firmware may have left the host in DDR50.
        io.write16(TIMING, timing & !0x80c7);
        io.write16(CLOCK, 0x4001); // 51 MHz / 128
        session.wait(CLOCK, 2, 2)?;
        io.write16(CLOCK, 0x4005);
        session.delay(1000)?;
        let result = run(&mut session);
        session.complete = result.is_ok();
        result
    }
}
