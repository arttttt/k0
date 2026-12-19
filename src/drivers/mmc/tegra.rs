//! SDMMC4 PIO transport for the firmware's powered, idle controller.
use crate::soc::tegra124::{Sdmmc4, Timer};
use k0::mmc::{Command, Error, Host, UserArea};
use k0::storage::{Block, ReadBlocks};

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
    pub sectors: u32,
}

pub(crate) struct Session<'a> {
    io: &'a Sdmmc4,
    timer: &'a Timer,
    status: &'a mut Status,
    control: u32,
    clock: u16,
    timing: u16,
    complete: bool,
}

impl Session<'_> {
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

impl Host for Session<'_> {
    fn delay(&self, us: u32) -> Result<(), Error> {
        self.timer.delay(us).then_some(()).ok_or(Error::Timeout)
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
        self.io.write(COMMAND, flags);
        self.event(1)?;
        let response = self.io.read(RESPONSE);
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
        Ok(response)
    }
}

impl Drop for Session<'_> {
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

pub fn with_card(
    io: &Sdmmc4,
    timer: &Timer,
    status: &mut Status,
    read: impl FnOnce(&mut UserArea<'_, Session<'_>>) -> Result<(), Error>,
) -> Result<(), Error> {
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
    let mut card = UserArea::identify(&mut session)?;
    let sectors = card.sectors();
    let result = read(&mut card);
    session.status.sectors = sectors;
    session.complete = result.is_ok();
    result
}
