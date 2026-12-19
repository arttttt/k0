use crate::soc::tegra124::{Car, DisplayA, Pmc, Sdmmc4, Timer};
use super::{display, sdmmc};
use k0::linux::Probe;
use k0::storage::{ReadBlocks, gpt};

const HOST1X: u32 = 1 << 28;
const DISP1: u32 = 1 << 27;
const SDMMC4: u32 = 1 << 15;

struct Trace<'a>(&'a mut [u8; 360]);

impl Trace<'_> {
    fn record(&mut self, slot: usize, mut value: u32) {
        let p = &mut self.0[slot * 9..][..9];
        for byte in &mut p[..8] {
            let digit = (value >> 28) as u8;
            *byte = if digit < 10 {
                b'0' + digit
            } else {
                b'a' + (digit - 10)
            };
            value <<= 4;
        }
        p[8] = b' ';
    }
}

/// Caller owns the on-chip peripherals until control passes to Linux.
pub(super) unsafe fn run(fields: Probe<'_>) {
    let Some(buffer) = fields.trace else { return };
    let mut t = Trace(buffer);
    // SAFETY: always-on clock, power and timer registers on this board.
    let (car, pmc, timer) = unsafe { (Car::take(), Pmc::take(), Timer::take()) };
    let gates = car.read(0x10);
    let reset = car.read(0x04);
    let powered = pmc.read(0x38);
    let live = gates & !reset;
    t.record(0, gates);
    t.record(1, reset);
    t.record(2, car.read(0x14));
    t.record(3, car.read(0x18));
    t.record(4, powered);
    t.record(5, car.read(0x164));
    t.record(6, timer.now());

    // SAFETY: only create a handle when SDMMC4 is clocked and out of reset.
    let mmc = (live & SDMMC4 != 0).then(|| unsafe { Sdmmc4::take() });
    if let Some(io) = &mmc {
        t.record(7, io.read(0x24));
        t.record(8, io.read(0x28));
        t.record(9, io.read(0x2c));
        t.record(10, io.read(0x30));
        t.record(11, io.read(0x100));
    }

    if live & DISP1 != 0 && reset & HOST1X == 0 && powered & (1 << 18) != 0 {
        let gated = gates & HOST1X == 0;
        if gated {
            car.write(0x320, HOST1X);
        }
        if !gated || (car.read(0x10) & HOST1X != 0 && timer.delay(10)) {
            // SAFETY: the display domain and its clocks are live for this scope.
            let dc = unsafe { DisplayA::take() };
            t.record(12, dc.read(4 * 0x032));
            t.record(13, dc.read(4 * 0x036));
            t.record(14, dc.read(4 * 0x040));
            t.record(15, dc.read(4 * 0x041));
            t.record(16, dc.read(4 * 0x042));
            t.record(17, dc.read(4 * 0x402));
            t.record(18, dc.read(4 * 0x409));
            t.record(19, dc.read(4 * 0x4e4));
            if fields.display && car.read(0x14) & (1 << 16) != 0 && car.read(0x18) & (1 << 18) != 0
            {
                let r = display::show_colors(&dc, &timer);
                t.record(30, r.windows);
                t.record(31, r.first);
                t.record(32, r.second);
                t.record(33, u32::from(r.restored));
                t.record(34, r.stage);
            }
        }
        if gated {
            car.write(0x324, HOST1X);
        }
    }
    t.record(20, timer.now());
    if let Some(io) = mmc.filter(|_| fields.sector.is_some() || fields.app.is_some()) {
        if car.read(0x164) != 14 {
            return;
        }
        t.record(29, io.read(0x3c));
        let mut status = sdmmc::Status::default();
        let ok = sdmmc::with_card(&io, &timer, &mut status, |disk| {
            if let Some(header) = fields.sector {
                disk.read(1, header)?;
            }
            if let Some(block) = fields.app {
                use gpt::Error::*;
                t.record(35, 0);
                match gpt::open(disk, "APP") {
                    Ok(mut app) => {
                        t.record(36, app.start());
                        t.record(37, app.sectors());
                        match app.read(2, block) {
                            Ok(()) => {
                                t.record(35, 1);
                                t.record(38, 0);
                                t.record(39, u16::from_le_bytes([block[56], block[57]]) as u32);
                            }
                            Err(Io(e)) => return Err(e),
                            Err(_) => t.record(38, 5),
                        }
                    }
                    Err(error) => t.record(
                        38,
                        match error {
                            Io(e) => return Err(e),
                            Header => 1,
                            HeaderCrc => 2,
                            Geometry => 3,
                            TableCrc => 4,
                            Range => 5,
                            Overlap => 6,
                            Duplicate => 7,
                            Missing => 8,
                            Mismatch => 9,
                        },
                    ),
                }
            }
            Ok(())
        })
        .is_ok();
        t.record(21, u32::from(ok));
        t.record(22, status.command);
        t.record(23, status.irq);
        t.record(24, status.response);
        t.record(25, status.sectors);
        t.record(26, io.read(0x24));
        t.record(27, io.read(0x2c));
        t.record(28, timer.now());
    }
}
