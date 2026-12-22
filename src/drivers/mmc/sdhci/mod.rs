//! SDHCI PIO transport for the firmware's powered, idle controller.
use super::{Command, Error, Host, emmc};
mod bus;
mod phy;
#[cfg(feature = "app-profile")]
pub mod profile;
use crate::drivers::{Registers, Timer};
use crate::storage::Block;
pub use bus::Slot;
pub use phy::{Phy, Sample, Tuning};

pub trait Port: Registers {
    fn phy(&self) -> impl Phy + '_ {
        phy::Fixed
    }
    /// Drain one ready block. Every word comes from the same buffer port.
    /// A block supplied by a filesystem need only be byte-aligned.
    fn read_fifo(&self, offset: usize, block: &mut Block) {
        for word in block.as_chunks_mut::<{ size_of::<u32>() }>().0 {
            *word = self.read(offset).to_le_bytes();
        }
    }

    fn write8(&self, offset: usize, value: u8);
    fn write16(&self, offset: usize, value: u16);
}

const INHIBIT: u32 = 3;
const CMD_INHIBIT: u32 = 1;
const COMMAND_COMPLETE: u32 = 1;
const TRANSFER_COMPLETE: u32 = 1 << 1;
const BUFFER_READY: u32 = 1 << 5;
const DATA_PRESENT: u32 = 1 << 21;
const READ_DIRECTION: u32 = 1 << 4;
const MULTIPLE: u32 = 1 << 5;
const COUNT_ENABLE: u32 = 1 << 1;
const ABORT_COMMAND: u32 = 3 << 22;
const BLOCK_BYTES: u32 = 512;
// Cap the duration and recovery cost of one PIO request independently of file size.
const MAX_BLOCKS: usize = 128;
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

const SESSION_US: u32 = 60_000_000;
const CLEANUP_US: u32 = 2_000_000;
const R1_ERRORS: u32 = 0xfff9_a080;
const R1: u32 = 0x1a;
const R1_BUSY: u32 = 0x1b;
const R2: u32 = 9;
const R3: u32 = 2;
const BUFFER_READ_ENABLE: u32 = 1 << 11;
const RESET_CMD_DATA: u8 = (1 << 1) | (1 << 2);
const RESET_BYTE: usize = CLOCK + 3;
const POWER_ON: u32 = 1 << 8;
const CLOCK_ENABLES: u32 = 7;
const INTERNAL_STABLE: u32 = 3;
const TRANSFER_SETTINGS: u32 = (1 << 1) | (1 << 2) | (3 << 3) | (1 << 5);
const UHS_TUNING_PRESET: u16 = 7 | (3 << 6) | (1 << 15);
const STANDARD_ERRORS: u32 = 0x3ff << 16;
const PIO_EVENTS: u32 = COMMAND_COMPLETE | TRANSFER_COMPLETE | BUFFER_READY | STANDARD_ERRORS;
const TIMEOUT_CONTROL: u32 = 0xff << 16;
const MAX_DATA_TIMEOUT: u32 = 0xe << 16;
const HOST_CONTROL_2_WORD: usize = TIMING - 2;

#[derive(Default, Clone, Copy)]
pub struct Status {
    #[cfg(feature = "app-profile")]
    pub profile: profile::Counters,
    #[cfg(feature = "app-profile")]
    measured: bool,
    pub command: u32,
    pub irq: u32,
    pub response: u32,
    /// Raw TRAN_SPEED for comparison with the card's CSD in Linux.
    pub csd_speed: u8,
    pub setting: Option<emmc::Setting>,
    pub rejected: Option<(emmc::Timing, emmc::Rejection)>,
    read_error: bool,
    pub multiple: u32,
    /// Last command actually issued while recovering the bus.
    pub cleanup_command: Option<u32>,
    /// The transfer clock was enabled after identification.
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
    sd_hz: Option<u32>,
    advanced: bool,
    source: u32,
    hs200_timeout: Option<u16>,
    slot: Slot,
    changed: bool,
    outstanding: bool,
    cleanup: bool,
}

impl<R: Port, T: Timer> Session<'_, R, T> {
    // Includes identification and all transfers. Individual waits also
    // have poll bounds in case the microsecond counter stops.
    fn check_deadline(&self) -> Result<(), Error> {
        if self.timer.now().wrapping_sub(self.start)
            >= if self.cleanup {
                CLEANUP_US
            } else {
                SESSION_US - CLEANUP_US
            }
        {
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

    fn switch_complete(&mut self, ms: u16) -> Result<(), Error> {
        // Poll R1b completion across bounded Timer::wait windows
        // before issuing CMD13 during a timing change.
        let mut windows = ms.div_ceil(crate::drivers::WAIT_WINDOW_MS).max(1);
        loop {
            match self.event(TRANSFER_COMPLETE) {
                Err(Error::Timeout) if windows > 1 => {
                    windows -= 1;
                    self.check_deadline()?;
                }
                result => {
                    return result;
                }
            }
        }
    }

    fn event(&mut self, bit: u32) -> Result<(), Error> {
        let event = || self.io.read(IRQ) & (ERRORS | bit) != 0;
        // Allow margin beyond the 100 ms SDHC read timeout. Each wait
        // has independent time and poll limits, even on a stopped timer.
        let ready = self.timer.wait(event)
            || (self.sd_hz.is_some() && bit == BUFFER_READY && self.timer.wait(event));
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

    fn command(&mut self, cmd: Command, arg: u32, data: Option<&mut Block>) -> Result<u32, Error> {
        self.issue(
            cmd,
            arg,
            data.map(core::slice::from_mut).unwrap_or_default(),
        )
    }

    fn window(&self) -> crate::storage::Window {
        let elapsed = self.timer.now().wrapping_sub(self.start);
        let bits_per_second = self
            .sd_hz
            .unwrap_or_else(|| self.status.setting.map_or(0, |mode| mode.bits_per_second()));
        crate::storage::Window {
            remaining_us: (SESSION_US - CLEANUP_US).saturating_sub(elapsed),
            bits_per_second,
        }
    }

    fn expired(&self) -> bool {
        self.check_deadline().is_err()
    }

    fn max_blocks(&self) -> usize {
        MAX_BLOCKS
    }

    fn multiple(&mut self, lba: u32, blocks: &mut [Block]) -> Result<(), Error> {
        if !(2..=MAX_BLOCKS).contains(&blocks.len()) {
            return Err(Error::OutOfRange);
        }
        self.issue(Command::ReadMultiple, lba, blocks).map(|_| ())
    }
}

impl<R: Port, T: Timer> Session<'_, R, T> {
    fn issue(&mut self, cmd: Command, arg: u32, data: &mut [Block]) -> Result<u32, Error> {
        let result = self.execute(cmd, arg, data);
        #[cfg(feature = "app-profile")]
        if result.is_err() && self.status.measured && !self.cleanup {
            self.status.profile.errors = self.status.profile.errors.saturating_add(1);
        }
        if result.is_err()
            && self.status.setting.is_some()
            && self.status.fast
            && matches!(
                cmd,
                Command::Read | Command::ReadMultiple | Command::SetBlockCount | Command::Status
            )
        {
            self.status.read_error = true;
        }
        result
    }

    fn execute(&mut self, cmd: Command, arg: u32, data: &mut [Block]) -> Result<u32, Error> {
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
            Switch(..) => 6,
            Select => 7,
            Stop => 12,
            ReadMultiple => 18,
            SetBlockCount => 23,
            ExtCsd => 8,
            Csd => 9,
            Status => 13,
            Read => 17,
            #[cfg(feature = "sd")]
            App => 55,
            #[cfg(feature = "sd")]
            SdOpCond => 41,
        };
        #[cfg(feature = "app-profile")]
        let start = (self.status.measured
            && matches!(cmd, Read | ReadMultiple | SetBlockCount | Status)
            && !self.cleanup)
            .then(|| self.timer.now());
        self.status.command = index;
        self.wait(
            PRESENT,
            if matches!(cmd, Stop | Status) {
                CMD_INHIBIT
            } else {
                INHIBIT
            },
            0,
        )?;
        self.io.write(IRQ, u32::MAX);
        let mode = match cmd {
            Idle => 0,
            OpCond => R3,
            #[cfg(feature = "sd")]
            SdOpCond => R3,
            #[cfg(feature = "sd")]
            App | SdIfCond | SdRca => R1,
            Cid | Csd => R2,
            Select | Switch(..) | Stop => R1_BUSY,
            SetRca | Status | ExtCsd | Read | ReadMultiple | SetBlockCount => R1,
        };
        let mut flags = (index << 24) | (mode << 16);
        if !data.is_empty() {
            self.io
                .write(BLOCK, ((data.len() as u32) << 16) | BLOCK_BYTES);
            flags |= DATA_PRESENT | READ_DIRECTION;
            if cmd == ReadMultiple {
                flags |= MULTIPLE | COUNT_ENABLE;
            }
        }
        if cmd == Stop {
            flags |= ABORT_COMMAND;
        }
        let argument = match cmd {
            Switch(field, _) => field.argument(),
            _ => arg,
        };
        self.io.write(ARG, argument);
        // Write the adjacent transfer and command fields atomically.
        self.check_deadline()?;
        if matches!(cmd, Read | ReadMultiple) {
            self.status.reads += data.len() as u32;
        }
        if cmd == ReadMultiple {
            self.status.multiple += 1;
            self.outstanding = true;
        }
        if matches!(cmd, Switch(..) | SetBlockCount) {
            self.changed = true;
        }
        if let Switch(emmc::Switch::Hs200, ms) = cmd {
            self.hs200_timeout = Some(ms);
        }
        if self.cleanup {
            self.status.cleanup_command = Some(index);
        }
        #[cfg(feature = "app-profile")]
        if start.is_some() {
            self.status.profile.issued(cmd, data.len());
        }
        self.io.write(COMMAND, flags);
        self.event(COMMAND_COMPLETE)?;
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
        let card_status = matches!(mode, R1 | R1_BUSY);
        #[cfg(feature = "sd")]
        let card_status = card_status && !matches!(cmd, SdRca | SdIfCond);
        if card_status && response & R1_ERRORS != 0 {
            return Err(Error::Card);
        }
        #[cfg(feature = "app-profile")]
        if let Some(start) = start {
            let elapsed = self.timer.now().wrapping_sub(start);
            if cmd == Status {
                self.status.profile.status_us += elapsed;
            } else if cmd == SetBlockCount {
                self.status.profile.count_us += elapsed;
            } else {
                self.status.profile.command_us += elapsed;
            }
        }
        if !data.is_empty() {
            #[cfg(feature = "app-profile")]
            let mut last = start.map(|_| self.timer.now());
            for block in data {
                self.event(BUFFER_READY)?;
                self.wait(PRESENT, BUFFER_READ_ENABLE, BUFFER_READ_ENABLE)?;
                self.check_deadline()?;
                #[cfg(feature = "app-profile")]
                if let Some(t) = &mut last {
                    let now = self.timer.now();
                    self.status.profile.wait_us += now.wrapping_sub(*t);
                    *t = now;
                }
                self.io.read_fifo(FIFO, block);
                #[cfg(feature = "app-profile")]
                if let Some(t) = &mut last {
                    let now = self.timer.now();
                    self.status.profile.fifo_us += now.wrapping_sub(*t);
                    *t = now;
                }
            }
            self.event(TRANSFER_COMPLETE)?;
            self.wait(PRESENT, INHIBIT, 0)?;
            #[cfg(feature = "app-profile")]
            if let Some(t) = last {
                self.status.profile.finish_us += self.timer.now().wrapping_sub(t);
            }
            self.outstanding = false;
        } else if matches!(cmd, Select | Switch(..) | Stop) {
            if let Switch(_, ms) = cmd {
                self.switch_complete(ms)?;
            } else if cmd == Stop {
                self.event(TRANSFER_COMPLETE)?;
            }
            self.wait(PRESENT, INHIBIT, 0)?;
            if cmd == Stop {
                self.outstanding = false;
            }
        }
        self.check_deadline()?;
        Ok(response)
    }
}

pub use super::Cleanup;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionError {
    pub cause: Error,
    pub cleanup: Option<Cleanup>,
    /// Failed data path, independent of whether diagnostics were requested.
    pub failed_read: Option<emmc::Timing>,
}

impl From<Error> for SessionError {
    fn from(cause: Error) -> Self {
        Self {
            cause,
            cleanup: None,
            failed_read: None,
        }
    }
}

impl<R: Port, T: Timer> Session<'_, R, T> {
    fn reset_lines(&self) -> Result<(), Error> {
        self.io.write8(RESET_BYTE, RESET_CMD_DATA);
        self.wait(CLOCK, u32::from(RESET_CMD_DATA) << 24, 0)
    }

    fn finish_card(
        &mut self,
        failed: bool,
        finish: impl FnOnce(&mut Self, bool) -> Result<(), Cleanup>,
    ) -> Result<(), Cleanup> {
        if failed {
            self.reset_lines().map_err(|_| Cleanup::Reset)?;
            self.io.write(IRQ, u32::MAX);
        }
        if failed || self.changed || self.outstanding {
            finish(self, self.outstanding)?;
        }
        self.wait(PRESENT, INHIBIT, 0)
            .map_err(|_| Cleanup::Controller)?;
        self.check_deadline().map_err(|_| Cleanup::Controller)
    }

    fn restore<O>(
        mut self,
        result: Result<O, Error>,
        finish: impl FnOnce(&mut Self, bool) -> Result<(), Cleanup>,
    ) -> Result<O, SessionError> {
        let result = result.and_then(|out| self.check_deadline().map(|_| out));
        let original = *self.status;
        self.cleanup = true;
        self.start = self.timer.now();
        let card = self.finish_card(result.is_err(), finish);
        *self.status = Status {
            cleanup_command: self.status.cleanup_command,
            ..original
        };
        let platform = self.restore_phy();
        let busy = self.io.phy().busy();
        if !busy {
            self.io.write16(CLOCK, 0);
        }
        self.io.write(IRQ, u32::MAX);
        self.io.write(ENABLE, 0);
        self.io.write(CONTROL, self.control);
        self.io.write16(TIMING, self.timing);
        let idle = bus::idle_clock(self.clock);
        if !busy {
            self.io.write16(CLOCK, idle);
        }
        let restored = !busy
            && platform.is_ok()
            && self.io.read(CONTROL) == self.control
            && (self.io.read(HOST_CONTROL_2_WORD) >> 16) as u16 == self.timing
            && self.io.read(IRQ) == 0
            && self.io.read(ENABLE) == 0
            && self.io.read(SIGNAL) == 0
            && self
                .wait(CLOCK, u16::MAX.into(), u32::from(idle | bus::STABLE))
                .is_ok()
            && self.check_deadline().is_ok();
        let cleanup = card
            .err()
            .or_else(|| (!restored).then_some(Cleanup::Controller));
        match (result, cleanup) {
            (Ok(out), None) => Ok(out),
            (res, cleanup) => Err(SessionError {
                failed_read: original
                    .setting
                    .filter(|_| original.read_error)
                    .map(|s| s.timing),
                cause: res.err().unwrap_or(Error::Controller),
                cleanup,
            }),
        }
    }
}

/// Standard SDHCI state. The adapter may compose another observer around
/// this one to capture platform-specific fields at the same boundaries.
/// Observers must only read the port, including on an inactive host.
pub trait Observer<R> {
    #[cfg(feature = "app-profile")]
    fn measure_pio(&self) -> bool {
        false
    }
    fn initial(&mut self, port: &R, state: Initial, active: bool);
    fn completed(&mut self, port: &R, transfer: Transfer);
}

#[derive(Default)]
pub struct Observation {
    pub initial: Option<Initial>,
    pub transfer: Option<Transfer>,
}

impl<R> Observer<R> for Observation {
    fn initial(&mut self, _: &R, state: Initial, _: bool) {
        self.initial = Some(state);
        self.transfer = None;
    }
    fn completed(&mut self, _: &R, transfer: Transfer) {
        self.transfer = Some(transfer);
    }
}

pub struct Initial {
    pub present: u32,
    pub control: u32,
    pub clock: u32,
    pub irq: u32,
}

pub struct Restored {
    pub present: u32,
    pub clock: u32,
    pub at_us: u32,
}

pub struct Transfer {
    pub timing: u32,
    pub status: Status,
    pub result: Result<(), SessionError>,
    pub restored: Restored,
}

pub struct Controller<'a, R, T> {
    io: &'a mut R,
    timer: &'a T,
    slot: Slot,
    started: Option<u32>,
}

impl<'a, R: Port, T: Timer> Controller<'a, R, T> {
    pub fn new(io: &'a mut R, timer: &'a T, slot: Slot) -> Self {
        Self {
            io,
            timer,
            slot,
            started: None,
        }
    }

    /// A new session is possible only after the previous loan has ended.
    pub fn lend(&mut self) -> Controller<'_, R, T> {
        // The entire job shares one deadline, including an SDR retry.
        let start = *self.started.get_or_insert_with(|| self.timer.now());
        Controller {
            io: self.io,
            timer: self.timer,
            slot: self.slot,
            started: Some(start),
        }
    }

    /// Lend the controller for exactly one host session.
    /// Restore the controller before sampling it, even on initialization errors.
    pub fn with_host<O>(
        mut self,
        active: bool,
        mut observer: Option<&mut impl Observer<R>>,
        finish: impl FnOnce(&mut Session<'_, R, T>, bool) -> Result<(), Cleanup>,
        run: impl FnOnce(&mut Session<'_, R, T>) -> Result<O, Error>,
    ) -> Result<O, SessionError> {
        if let Some(out) = observer.as_deref_mut() {
            out.initial(self.io, self.snapshot(), active);
        }
        if !active {
            return Err(Error::NotReady.into());
        }
        if self
            .started
            .is_some_and(|start| self.timer.now().wrapping_sub(start) >= SESSION_US - CLEANUP_US)
        {
            return Err(Error::Timeout.into());
        }
        let timing = observer.as_ref().map(|_| self.timing());
        let mut status = Status {
            #[cfg(feature = "app-profile")]
            measured: observer.as_deref().is_some_and(|o| o.measure_pio()),
            ..Status::default()
        };
        let result = self.transfer(&mut status, finish, run);
        if let (Some(out), Some(timing)) = (observer, timing) {
            out.completed(
                self.io,
                Transfer {
                    timing,
                    status,
                    result: result.as_ref().map(|_| ()).map_err(|e| *e),
                    restored: self.final_state(),
                },
            );
        }
        result
    }

    fn snapshot(&self) -> Initial {
        Initial {
            present: self.io.read(PRESENT),
            control: self.io.read(CONTROL),
            clock: self.io.read(CLOCK),
            irq: self.io.read(IRQ),
        }
    }

    fn timing(&self) -> u32 {
        self.io.read(HOST_CONTROL_2_WORD)
    }

    fn final_state(&self) -> Restored {
        Restored {
            present: self.io.read(PRESENT),
            clock: self.io.read(CLOCK),
            at_us: self.timer.now(),
        }
    }

    fn transfer<O>(
        &mut self,
        status: &mut Status,
        finish: impl FnOnce(&mut Session<'_, R, T>, bool) -> Result<(), Cleanup>,
        run: impl FnOnce(&mut Session<'_, R, T>) -> Result<O, Error>,
    ) -> Result<O, SessionError> {
        let io = &*self.io;
        let timer = self.timer;
        let control = io.read(CONTROL);
        let clock = io.read(CLOCK);
        if io.read(PRESENT) & INHIBIT != 0
            || control & POWER_ON == 0
            || clock & CLOCK_ENABLES != INTERNAL_STABLE
            || clock >> 24 != 0
            || io.read(IRQ) != 0
            || !timer.delay(10)
        {
            return Err(Error::NotReady.into());
        }
        let timing = (io.read(HOST_CONTROL_2_WORD) >> 16) as u16;
        let mut session = Session {
            io,
            timer,
            status,
            control,
            clock: clock as u16,
            timing,
            start: self.started.unwrap_or_else(|| timer.now()),
            sd_hz: None,
            advanced: false,
            source: self.slot.source_hz,
            hs200_timeout: None,
            slot: self.slot,
            changed: false,
            outstanding: false,
            cleanup: false,
        };
        io.write(SIGNAL, 0);
        io.write(ENABLE, PIO_EVENTS);
        io.write(CONTROL, control & !TRANSFER_SETTINGS);
        // CMD0 returns the card to SDR. Firmware may have left the host in DDR50.
        io.write16(TIMING, timing & !UHS_TUNING_PRESET);
        let result = (|| {
            session.identification_clock()?;
            session.delay(1000)?;
            run(&mut session)
        })();
        session.restore(result, finish)
    }
}

#[cfg(feature = "sd")]
impl<R: Port, T: Timer> super::sd::SdHost for Session<'_, R, T> {
    fn transfer_clock(&mut self, max_hz: u32) -> Result<(), Error> {
        self.sd_clock(max_hz)
    }
    fn capacity_field(&self) -> u32 {
        // SDHCI exposes CSD[39:8] in RESPONSE0. C_SIZE fits in RESPONSE1.
        (self.io.read(RESPONSE + 4) >> 8) & 0x3f_ffff
    }
}

pub(super) fn long_timeout(io: &impl Registers) -> bool {
    io.read(CLOCK) & TIMEOUT_CONTROL == MAX_DATA_TIMEOUT
}

#[cfg(feature = "sd")]
pub fn sd_ready(io: &impl Registers) -> bool {
    const INSERTED_AND_STABLE: u32 = 3 << 16;
    const POWER_33V: u32 = 0x0f << 8;
    const SIGNAL_18V: u32 = 1 << 19;
    // Only admit the longest defined SDHCI data timeout (2^27 ticks).

    let present = io.read(PRESENT);
    present != u32::MAX
        && long_timeout(io)
        && present & INSERTED_AND_STABLE == INSERTED_AND_STABLE
        && io.read(CONTROL) & POWER_33V == POWER_33V
        && io.read(HOST_CONTROL_2_WORD) & SIGNAL_18V == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;

    mod automatic;

    #[test]
    fn fifo_drains_one_sector_from_a_fixed_address_in_order() {
        struct Queue(Cell<u32>);
        impl Registers for Queue {
            fn read(&self, offset: usize) -> u32 {
                assert_eq!(offset, FIFO);
                let index = self.0.get();
                self.0.set(index + 1);
                0x1234_5600 | index
            }
            fn write(&self, _: usize, _: u32) {
                panic!()
            }
        }
        impl Port for Queue {
            fn write8(&self, _: usize, _: u8) {
                panic!()
            }
            fn write16(&self, _: usize, _: u16) {
                panic!()
            }
        }
        const BYTES: usize = size_of::<Block>();
        const WORD: usize = size_of::<u32>();
        const GUARD: u8 = 0xa5;
        for start in 1..=WORD {
            let fifo = Queue(Cell::new(0));
            let mut storage = [GUARD; BYTES + WORD + 1];
            let out: &mut Block = (&mut storage[start..start + BYTES]).try_into().unwrap();
            fifo.read_fifo(FIFO, out);
            assert_eq!(fifo.0.get() as usize, BYTES / WORD);
            for (i, bytes) in out.as_chunks::<WORD>().0.iter().enumerate() {
                assert_eq!(*bytes, [i as u8, 0x56, 0x34, 0x12]);
            }
            assert_eq!(storage[start - 1], GUARD);
            assert_eq!(storage[start + BYTES], GUARD);
        }
    }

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
    fn plain_port_observes_only_standard_fields_and_can_skip_sampling() {
        #[derive(Default)]
        struct Passive(Cell<usize>);
        const FIELDS: [usize; 4] = [PRESENT, CONTROL, CLOCK, IRQ];
        impl Registers for Passive {
            fn read(&self, reg: usize) -> u32 {
                let i = self.0.get();
                assert_eq!(reg, FIELDS[i]);
                self.0.set(i + 1);
                0
            }
            fn write(&self, _: usize, _: u32) {
                panic!("passive write")
            }
        }
        impl Port for Passive {
            fn write8(&self, _: usize, _: u8) {
                panic!("passive write")
            }
            fn write16(&self, _: usize, _: u16) {
                panic!("passive write")
            }
        }
        const RATE: u32 = 50_000_000;
        let slot = Slot {
            wired: emmc::Width::One,
            max_hz: RATE,
            source_hz: RATE,
            use_high_speed_bit: true,
            high_speed: false,
        };
        for observe in [false, true] {
            let mut io = Passive::default();
            let mut observation = Observation::default();
            let result = Controller::new(&mut io, &Clock, slot).with_host(
                false,
                observe.then_some(&mut observation),
                |_, _| panic!("cleanup"),
                |_| panic!("transfer"),
            );
            assert_eq!(result, Err::<(), _>(Error::NotReady.into()));
            assert_eq!(observation.initial.is_some(), observe);
            assert!(observation.transfer.is_none());
            assert_eq!(io.0.get(), if observe { FIELDS.len() } else { 0 });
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
                let result = Controller::new(
                    &mut bank,
                    &Clock,
                    Slot {
                        wired: emmc::Width::One,
                        max_hz: 25_000_000,
                        source_hz: 50_000_000,
                        use_high_speed_bit: true,
                        high_speed: false,
                    },
                )
                .with_host(
                    true,
                    Some(&mut observer),
                    |_, _| Ok(()),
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
                        failed_read: None,
                        cleanup: if stuck {
                            Some(Cleanup::Reset)
                        } else {
                            unstable.then_some(Cleanup::Controller)
                        }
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
