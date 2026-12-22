//! Identify an eMMC, then negotiate its volatile bus settings.
use super::{Cleanup, Command, Error, Host, Protocol, UserArea};
use crate::storage::Block;
#[cfg(test)]
use crate::storage::ReadBlocks;
mod mode;
pub use mode::*;

const RCA: u32 = 1 << 16;
const EXT_CSD_REV: usize = 192;
const DEVICE_TYPE: usize = 196;
const HS_TIMING: usize = 185;
const POWER_CLASS: usize = 187;
const PARTITION_CONFIG: usize = 179;
const DATA_SECTOR_SIZE: usize = 61;
const SEC_COUNT: usize = 212;

pub(super) fn read(host: &mut impl Host, mut lba: u32, blocks: &mut [Block]) -> Result<(), Error> {
    // JESD84-B51 §6.6.7.1. A nonzero CMD23 count ends CMD18 at
    // the card. Do not send CMD12 after a completed counted read.
    let limit = host.max_blocks().clamp(1, u16::MAX as usize);
    for batch in blocks.chunks_mut(limit) {
        let count = batch.len() as u32;
        if count == 1 {
            host.command(Command::Read, lba, Some(&mut batch[0]))?;
        } else {
            host.command(Command::SetBlockCount, count, None)?;
            host.multiple(lba, batch)?;
            ready(host)?;
        }
        lba = lba.checked_add(count).ok_or(Error::OutOfRange)?;
    }
    Ok(())
}

/// Recover a possibly interrupted counted read. A last-block CRC can
/// arrive after the card returned to TRAN. CMD12 is only legal in DATA.
/// A missing status/stop response still gets one bounded CMD0 recovery.
pub fn restore(host: &mut impl EmmcHost, pending: bool) -> Result<(), Cleanup> {
    const STATE: u32 = 0xf << 9;
    const DATA: u32 = 5 << 9;
    let stopped = if pending {
        host.command(Command::Status, RCA, None).and_then(|r1| {
            if r1 & STATE == DATA {
                host.command(Command::Stop, 0, None)?;
                ready(host)?;
            }
            Ok(())
        })
    } else {
        Ok(())
    };
    let synchronized = stopped.and_then(|()| {
        if let Some(ms) = host.lower_hs200()? {
            Switch::HighSpeed.apply(host, ms)?;
        }
        Ok(())
    });
    // A host-side restore must succeed before the card can be addressed.
    // The same timeout can occur in either phase, so classify it here.
    if synchronized.is_err() {
        host.reset_transport().map_err(|_| Cleanup::Reset)?;
    }
    host.identification_bus().map_err(|_| Cleanup::Controller)?;
    select(host).map_err(|_| Cleanup::Card)?;
    // Verify the bus independently of which area the card exposes.
    identification_ext(host)
        .map(|_| ())
        .map_err(|_| Cleanup::Card)
}

pub(super) fn ready(host: &mut impl Host) -> Result<(), Error> {
    const READY_AND_STATE: u32 = 0x1f00;
    const TRAN_READY: u32 = 0x900;
    const SWITCH_ERROR: u32 = 1 << 7;
    let r1 = host.command(Command::Status, RCA, None)?;
    if r1 & (READY_AND_STATE | SWITCH_ERROR) != TRAN_READY {
        return Err(Error::NotReady);
    }
    Ok(())
}

/// CSD TRAN_SPEED is a four-bit multiplier times a three-bit unit.
/// Reserved encodings rule out this timing.
fn transfer_hz(speed: u8) -> u32 {
    const TENTHS: [u32; 16] = [
        0, 10, 12, 13, 15, 20, 25, 30, 35, 40, 45, 50, 55, 60, 70, 80,
    ];
    const UNIT: [u32; 8] = [10_000, 100_000, 1_000_000, 10_000_000, 0, 0, 0, 0];
    if speed & 0x80 != 0 {
        return 0;
    }
    TENTHS[(speed >> 3) as usize] * UNIT[(speed & 7) as usize]
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Identity {
    sectors: u32,
    legacy_hz: u32,
    revision: u8,
    structure: u8,
    device_type: u8,
    erase_group: u8,
    switch_ms: u16,
    power: [u8; 4],
    hs200_power: [u8; 2],
    ddr_power: [u8; 2],
}

fn read_ext(host: &mut impl Host, timing: Timing) -> Result<Block, Error> {
    let mut ext = [0; 512];
    host.command(Command::ExtCsd, 0, Some(&mut ext))?;
    if ext[EXT_CSD_REV] < 2 || ext[HS_TIMING] & 0xf != timing.hs_timing() {
        return Err(Error::Card);
    }
    Ok(ext)
}

fn switch_timeout(ext: &Block) -> u16 {
    const GENERIC_CMD6_TIME: usize = 248;
    const DEFAULT_SWITCH_MS: u16 = 500;
    if ext[EXT_CSD_REV] >= 6 && ext[GENERIC_CMD6_TIME] != 0 {
        u16::from(ext[GENERIC_CMD6_TIME]) * 10
    } else {
        DEFAULT_SWITCH_MS
    }
}

// Only normalize after CMD0 and re-selection, on one line at identification
// speed. A failed transition may have left an unknown width or timing.
fn identification_ext(host: &mut impl Host) -> Result<Block, Error> {
    let mut ext = read_ext(host, Timing::Legacy)?;
    if ext[POWER_CLASS] != 0 {
        if ext[POWER_CLASS] > 15 {
            return Err(Error::Card);
        }
        Switch::Power(PowerClass(0)).apply(host, switch_timeout(&ext))?;
        ext = read_ext(host, Timing::Legacy)?;
        if ext[POWER_CLASS] != 0 {
            return Err(Error::Card);
        }
    }
    Ok(ext)
}

impl Identity {
    fn parse(ext: &Block, legacy_hz: u32, class: PowerClass) -> Result<Self, Error> {
        const STRUCTURE: usize = 194;
        const POWER_52_LOW: usize = 200;
        const POWER_26_LOW: usize = 201;
        const POWER_52_HIGH: usize = 202;
        const POWER_26_HIGH: usize = 203;
        const POWER_200_LOW: usize = 236;
        const POWER_200_HIGH: usize = 237;
        const POWER_DDR_LOW: usize = 238;
        const POWER_DDR_HIGH: usize = 239;
        const HC_ERASE_GRP_SIZE: usize = 224;
        if ext[POWER_CLASS] != class.0 {
            return Err(Error::Card);
        }
        if ext[PARTITION_CONFIG] & 7 != 0 || ext[DATA_SECTOR_SIZE] != 0 {
            return Err(Error::UnsupportedArea);
        }
        let sectors = u32::from_le_bytes(ext[SEC_COUNT..SEC_COUNT + 4].try_into().unwrap());
        if sectors == 0 {
            return Err(Error::Card);
        }
        Ok(Self {
            sectors,
            legacy_hz,
            revision: ext[EXT_CSD_REV],
            structure: ext[STRUCTURE],
            device_type: ext[DEVICE_TYPE],
            erase_group: ext[HC_ERASE_GRP_SIZE],
            switch_ms: switch_timeout(ext),
            hs200_power: [ext[POWER_200_LOW], ext[POWER_200_HIGH]],
            ddr_power: [ext[POWER_DDR_LOW], ext[POWER_DDR_HIGH]],
            power: [
                ext[POWER_26_LOW],
                ext[POWER_26_HIGH],
                ext[POWER_52_LOW],
                ext[POWER_52_HIGH],
            ],
        })
    }

    fn max_hz(self, timing: Timing) -> u32 {
        const HS_26: u8 = 1;
        const HS_52: u8 = 2;
        const DDR_18V: u8 = 1 << 2;
        const HS200_18V: u8 = 1 << 4;
        const MMC_4_4: u8 = 5;
        const MMC_4_5: u8 = 6;
        match timing {
            Timing::Ddr52
                if self.revision >= MMC_4_4
                    && self.device_type & (DDR_18V | HS_52) == (DDR_18V | HS_52) =>
            {
                DDR52.max_hz
            }
            Timing::Hs200
                if self.revision >= MMC_4_5
                    && self.device_type & (HS200_18V | HS_52) == (HS200_18V | HS_52) =>
            {
                HS200.max_hz
            }
            Timing::Ddr52 | Timing::Hs200 => 0,
            Timing::Legacy => self.legacy_hz,
            Timing::HighSpeed if self.device_type & HS_52 != 0 => 52_000_000,
            Timing::HighSpeed if self.device_type & HS_26 != 0 => 26_000_000,
            Timing::HighSpeed => 0,
        }
    }

    // SDR uses only class zero. An unqualified supply must satisfy both tables.
    fn power_allowed(self, width: Width, hz: u32, vcc: Option<Supply>) -> bool {
        let mask = match width {
            Width::One => return true,
            Width::Four => 0x0f,
            Width::Eight => 0xf0,
        };
        let [low, high, fast_low, fast_high] = self.power;
        let (low, high) = if hz <= LEGACY.max_hz {
            (low, high)
        } else {
            (fast_low, fast_high)
        };
        let required = match vcc {
            Some(Supply::High) => high,
            Some(Supply::Low) => low,
            None => low | high,
        };
        required & mask == 0
    }

    // Use the card’s requested class only within the port budget. The power class
    // table is indexed by the NAND supply (VCC), not the I/O rail.
    fn fast_power(self, bus: FastBus, timing: Timing, width: Width) -> Option<PowerClass> {
        let classes = match timing {
            Timing::Hs200 => self.hs200_power,
            Timing::Ddr52 => self.ddr_power,
            _ => return None,
        };
        let byte = match bus.vcc {
            Supply::Low => classes[0],
            Supply::High => classes[1],
        };
        let required = match width {
            Width::Four => byte & 0x0f,
            Width::Eight => byte >> 4,
            Width::One => return None,
        };
        (required <= bus.max_power_class).then_some(PowerClass(required))
    }

    fn configure(self, host: &mut impl EmmcHost, modes: &[Mode]) -> Result<Setting, Error> {
        let limits = host.limits();
        for mode in modes {
            if mode.timing == Timing::HighSpeed && !limits.high_speed {
                continue;
            }
            let ceiling = mode.max_hz.min(self.max_hz(mode.timing));
            if ceiling == 0 {
                if mode.timing.advanced() {
                    host.rejected(mode.timing, Rejection::Card);
                }
                continue;
            }
            let (hz, wired, bus) = if mode.timing.advanced() {
                let b = match host.fast_bus(mode.timing, ceiling) {
                    Ok(bus) if bus.width != Width::One => bus,
                    result => {
                        host.rejected(mode.timing, result.err().unwrap_or(Rejection::Wiring));
                        continue;
                    }
                };
                if b.hz < mode.min_hz {
                    // A lower point is a separate choice, with its own lane order.
                    continue;
                }
                if b.hz == 0
                    || b.hz > ceiling
                    || (mode.timing == Timing::Hs200 && b.hz <= HS_SDR.max_hz)
                {
                    host.rejected(mode.timing, Rejection::Clock);
                    continue;
                }
                (b.hz, b.width, Some(b))
            } else {
                let ceiling = ceiling.min(limits.max_hz);
                let Some(hz) = host.rate(ceiling).filter(|hz| *hz != 0 && *hz <= ceiling) else {
                    continue;
                };
                (hz, limits.width, None)
            };
            for width in mode.widths.into_iter().flatten() {
                if width > wired {
                    continue;
                }
                let class = match bus {
                    Some(b) => self.fast_power(b, mode.timing, width),
                    None => self
                        .power_allowed(width, hz, limits.vcc)
                        .then_some(PowerClass(0)),
                };
                let Some(class) = class else {
                    if bus.is_some() {
                        host.rejected(mode.timing, Rejection::Power);
                    }
                    continue;
                };
                let candidate = Setting {
                    width,
                    timing: mode.timing,
                    hz,
                };
                let mut phase = Rejection::Transition;
                let result = candidate.apply(host, self, class).and_then(|_| {
                    phase = Rejection::Verify;
                    let check =
                        Self::parse(&read_ext(host, candidate.timing)?, self.legacy_hz, class)?;
                    if check != self {
                        return Err(Error::Card);
                    }
                    Ok(candidate)
                });
                if result.is_ok() {
                    return result;
                }
                if bus.is_some() {
                    host.rejected(mode.timing, phase);
                }
                // A failed switch can leave the host and card on different
                // widths. Never try the next mode in that state.
                host.reset_transport()?;
                host.identification_bus()?;
                if initialize(host)? != self {
                    return Err(Error::Card);
                }
            }
        }
        Err(Error::NotReady)
    }
}

fn initialize(host: &mut impl Host) -> Result<Identity, Error> {
    let speed = select(host)?;
    Identity::parse(&identification_ext(host)?, speed, PowerClass(0))
}

fn select(host: &mut impl Host) -> Result<u32, Error> {
    use Command::*;
    host.command(Idle, 0, None)?;
    host.delay(2000)?;
    let mut tries = 100;
    loop {
        const SECTOR_MODE_VOLTAGES: u32 = 0x40ff_8080;
        let ocr = host.command(OpCond, SECTOR_MODE_VOLTAGES, None)?;
        if ocr & (1 << 31) != 0 {
            if (ocr >> 29) & 3 != 2 {
                return Err(Error::Addressing);
            }
            break;
        }
        tries -= 1;
        if tries == 0 {
            return Err(Error::Timeout);
        }
        host.delay(10000)?;
    }
    host.command(Cid, 0, None)?;
    host.command(SetRca, RCA, None)?;
    let csd = host.command(Csd, RCA, None)?;
    host.command(Select, RCA, None)?;

    ready(host)?;
    Ok(transfer_hz(csd as u8))
}

impl<'a, H: EmmcHost> UserArea<'a, H> {
    pub fn identify(host: &'a mut H, modes: &[Mode]) -> Result<Self, Error> {
        let card = initialize(host)?;
        card.configure(host, modes)?;
        Ok(Self {
            host,
            sectors: card.sectors,
            protocol: Protocol::Emmc,
            failed: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    #[derive(Default)]
    struct Card {
        commands: Vec<Command>,
        fault: u8,
        clock_limit: Option<u32>,
        limits: Option<Limits>,
        device_type: u8,
        width: Option<Width>,
        hs: bool,
        bad_lane: Option<Width>,
        stuck: bool,
        reset_stuck: bool,
        resets: usize,
        read_failure: Option<Error>,
        sending: bool,
        lost_stop: bool,
        fail_clock: bool,
        retained_class: u8,
        ignore_power: bool,
        hs200_timeout: Option<u16>,
    }

    impl Host for Card {
        fn command(
            &mut self,
            cmd: Command,
            arg: u32,
            data: Option<&mut Block>,
        ) -> Result<u32, Error> {
            use Command::*;
            self.commands.push(cmd);
            assert_eq!(data.is_some(), matches!(cmd, ExtCsd | Read));
            match cmd {
                OpCond if self.commands.len() == 2 || self.fault == 6 => Ok(0),
                OpCond if self.fault == 1 => Ok(0x8000_0000),
                OpCond => Ok(0xc000_0000),
                Csd => Ok(0x9012_0032),
                Status if self.sending => Ok(5 << 9),
                Stop if self.lost_stop => Err(Error::Timeout),
                Stop => {
                    self.sending = false;
                    Ok(0x900)
                }
                Status if self.fault == 2 => Ok(0x800),
                Status => Ok(0x900),
                ExtCsd => {
                    let ext = data.unwrap();
                    ext[EXT_CSD_REV] = 7;
                    ext[POWER_CLASS] = self.retained_class;
                    ext[HS_TIMING] = u8::from(self.hs);
                    ext[DEVICE_TYPE] = self.device_type;
                    if self.width.is_some() && self.width == self.bad_lane {
                        ext[DEVICE_TYPE] ^= 1;
                    }
                    ext[179] = u8::from(self.fault == 3);
                    ext[61] = u8::from(self.fault == 4);
                    ext[212] = if self.fault == 5 { 1 } else { 2 };
                    Ok(0)
                }
                Switch(super::Switch::Power(class), _) => {
                    if !self.ignore_power {
                        self.retained_class = class.0;
                    }
                    Ok(0)
                }
                Switch(super::Switch::HighSpeed, _) => {
                    self.hs = true;
                    Ok(0)
                }
                Switch(super::Switch::Width(width), _) => {
                    self.width = Some(width);
                    Ok(0)
                }
                Read => {
                    assert_eq!(arg, 1);
                    data.unwrap()[0] = 42;
                    Ok(0)
                }
                _ => Ok(0),
            }
        }

        fn max_blocks(&self) -> usize {
            3
        }
        fn multiple(&mut self, lba: u32, blocks: &mut [Block]) -> Result<(), Error> {
            assert_eq!(self.commands.last(), Some(&Command::SetBlockCount));
            self.commands.push(Command::ReadMultiple);
            assert_eq!((lba, blocks.len()), (0, 3));
            blocks[0].fill(42);
            if let Some(error) = self.read_failure {
                return Err(error);
            }
            Ok(())
        }

        fn delay(&self, us: u32) -> Result<(), Error> {
            assert!(matches!(us, 2000 | 10000));
            Ok(())
        }
    }
    impl EmmcHost for Card {
        fn lower_hs200(&mut self) -> Result<Option<u16>, Error> {
            Ok(self.hs200_timeout.take())
        }

        fn limits(&self) -> Limits {
            self.limits.unwrap_or(Limits {
                vcc: None,
                width: Width::One,
                max_hz: 26_000_000,
                high_speed: false,
            })
        }
        fn rate(&self, hz: u32) -> Option<u32> {
            Some(hz)
        }
        fn reset_transport(&mut self) -> Result<(), Error> {
            self.resets += 1;
            if self.reset_stuck {
                return Err(Error::Timeout);
            }
            Ok(())
        }
        fn identification_bus(&mut self) -> Result<(), Error> {
            if self.stuck {
                return Err(Error::Timeout);
            }
            self.width = None;
            self.sending = false;
            self.hs = false;
            Ok(())
        }
        fn width(&mut self, width: Width) -> Result<(), Error> {
            assert_eq!(self.width, Some(width));
            Ok(())
        }
        fn clock(&mut self, setting: Setting) -> Result<(), Error> {
            if core::mem::take(&mut self.fail_clock) {
                return Err(Error::Timeout);
            }
            let max_hz = setting.hz;
            assert_eq!(self.width.unwrap_or(Width::One), setting.width);
            assert_eq!(self.hs, setting.timing == Timing::HighSpeed);
            assert!(self.clock_limit.replace(max_hz).is_none());
            Ok(())
        }
    }

    #[test]
    fn normalize_only_legal_retained_classes_and_require_readback() {
        const RETAINED: u8 = 13;
        const RESERVED_BITS: u8 = 0x10;
        for (value, ignore, clears, ok) in [
            (0, false, 0, true),
            (RETAINED, false, 1, true),
            (RETAINED, true, 1, false),
            (RESERVED_BITS, false, 0, false),
        ] {
            let mut h = Card {
                retained_class: value,
                ignore_power: ignore,
                ..Card::default()
            };
            assert_eq!(identification_ext(&mut h).is_ok(), ok);
            assert_eq!(
                h.commands
                    .iter()
                    .filter(|cmd| matches!(cmd, Command::Switch(Switch::Power(PowerClass(0)), _)))
                    .count(),
                clears
            );
            assert_eq!(
                h.commands
                    .iter()
                    .filter(|cmd| **cmd == Command::ExtCsd)
                    .count(),
                1 + clears
            );
        }
    }

    #[test]
    fn select_power_by_mode_supply_and_lane_count() {
        let mut h = Card::default();
        let mut card = initialize(&mut h).unwrap();
        // Bytes are indexed by VCC, nibbles by bus width.
        card.hs200_power = [0x12, 0xd4];
        card.ddr_power = [0x56, 0x78];
        let mut bus = FastBus {
            width: Width::Eight,
            hz: HS200.max_hz,
            vcc: Supply::High,
            max_power_class: 13,
        };
        assert_eq!(
            card.fast_power(bus, Timing::Hs200, Width::Eight),
            Some(PowerClass(13))
        );
        assert_eq!(
            card.fast_power(bus, Timing::Hs200, Width::Four),
            Some(PowerClass(4))
        );
        bus.max_power_class -= 1;
        assert_eq!(card.fast_power(bus, Timing::Hs200, Width::Eight), None);
        bus.vcc = Supply::Low;
        assert_eq!(
            card.fast_power(bus, Timing::Hs200, Width::Eight),
            Some(PowerClass(1))
        );
        bus.hz = DDR52.max_hz;
        assert_eq!(
            card.fast_power(bus, Timing::Ddr52, Width::Four),
            Some(PowerClass(6))
        );
        bus.vcc = Supply::High;
        assert_eq!(
            card.fast_power(bus, Timing::Ddr52, Width::Eight),
            Some(PowerClass(7))
        );
        assert_eq!(card.fast_power(bus, Timing::Ddr52, Width::One), None);
    }

    #[test]
    fn synchronized_downgrade_classifies_host_and_card_failures_separately() {
        const SWITCH_MS: u16 = 250;
        for (stuck, fault, result) in [
            (false, 0, Ok(())),
            (true, 0, Err(Cleanup::Controller)),
            (false, 6, Err(Cleanup::Card)),
        ] {
            let mut h = Card {
                hs200_timeout: Some(SWITCH_MS),
                stuck,
                fault,
                ..Card::default()
            };
            assert_eq!(restore(&mut h, false), result);
            assert_eq!(
                &h.commands[..2],
                &[
                    Command::Switch(Switch::HighSpeed, SWITCH_MS),
                    Command::Status
                ]
            );
            assert_eq!(h.commands.contains(&Command::Idle), !stuck);
            assert_eq!(h.resets, 0);
        }
    }

    #[test]
    fn lost_stop_and_failed_transport_reset_prevent_reselection() {
        let mut h = Card {
            sending: true,
            lost_stop: true,
            reset_stuck: true,
            ..Card::default()
        };
        assert_eq!(restore(&mut h, true), Err(Cleanup::Reset));
        assert_eq!(h.commands, [Command::Status, Command::Stop]);
    }

    #[test]
    fn require_default_power_on_both_possible_supplies() {
        let mut h = host(Width::Eight, true, 3);
        let mut card = initialize(&mut h).unwrap();
        card.power = [0x10, 0, 0, 1];
        assert!(card.power_allowed(Width::Eight, 25_500_000, Some(Supply::High)));
        assert!(!card.power_allowed(Width::Eight, 25_500_000, Some(Supply::Low)));
        assert!(!card.power_allowed(Width::Eight, 25_500_000, None));
        assert!(card.power_allowed(Width::Four, 25_500_000, None));
        assert!(!card.power_allowed(Width::Four, 52_000_000, None));
        assert!(card.power_allowed(Width::One, 52_000_000, None));
    }

    #[test]
    fn counted_read_invalidates_the_lease_on_error() {
        for failure in [None, Some(Error::Controller), Some(Error::Timeout)] {
            let mut h = Card {
                read_failure: failure,
                ..Card::default()
            };
            let mut disk = UserArea {
                host: &mut h,
                sectors: 3,
                protocol: Protocol::Emmc,
                failed: None,
            };
            let mut blocks = [[0; 512]; 3];
            assert_eq!(disk.read_blocks(1, &mut blocks), Err(Error::OutOfRange));
            assert_eq!(disk.read_blocks(0, &mut blocks).err(), failure);
            if let Some(error) = failure {
                assert_eq!(disk.read(1, &mut blocks[1]), Err(error));
            }
            let events = if failure.is_some() { 2 } else { 3 };
            assert_eq!(
                h.commands,
                [
                    Command::SetBlockCount,
                    Command::ReadMultiple,
                    Command::Status
                ][..events]
            );
        }
    }

    #[test]
    fn abort_only_an_active_transfer_and_reidentify_even_after_lost_stop() {
        for (sending, lost_stop) in [(false, false), (true, false), (true, true)] {
            let mut h = Card {
                sending,
                lost_stop,
                ..Card::default()
            };
            restore(&mut h, true).unwrap();
            assert_eq!(h.commands[0], Command::Status);
            assert_eq!(h.commands.contains(&Command::Stop), sending);
            assert!(h.commands.contains(&Command::Idle));
            assert_eq!(h.commands.last(), Some(&Command::ExtCsd));
        }
    }

    #[test]
    fn failed_high_speed_clock_restarts_before_using_four_lines() {
        let mut h = host(Width::Eight, true, 3);
        h.fail_clock = true;
        UserArea::identify(&mut h, &[HS_SDR, LEGACY]).unwrap();
        assert_eq!(h.resets, 1);
        assert_eq!(h.width, Some(Width::Four));
    }

    fn host(width: Width, high_speed: bool, device_type: u8) -> Card {
        Card {
            limits: Some(Limits {
                vcc: None,
                width,
                max_hz: 32_000_000,
                high_speed,
            }),
            device_type,
            ..Card::default()
        }
    }

    #[test]
    fn intersect_controller_wiring_and_card_before_switching() {
        for width in [Width::One, Width::Four, Width::Eight] {
            for (capable, kind, hz) in [
                (false, 3, 25_000_000),
                (true, 0, 25_000_000),
                (true, 1, 26_000_000),
                (true, 3, 32_000_000),
            ] {
                let mut h = host(width, capable, kind);
                UserArea::identify(&mut h, &[HS_SDR, LEGACY]).unwrap();
                assert_eq!(h.width.unwrap_or(Width::One), width);
                assert_eq!(h.hs, capable && kind != 0);
                assert_eq!(h.clock_limit, Some(hz));
                assert_eq!(h.resets, 0);
            }
        }
    }

    #[test]
    fn verify_width_before_timing_and_reidentify_before_retry() {
        for stuck in [false, true] {
            let mut h = host(Width::Eight, true, 3);
            h.bad_lane = Some(Width::Eight);
            h.stuck = stuck;
            assert_eq!(
                UserArea::identify(&mut h, &[HS_SDR, LEGACY]).is_err(),
                stuck
            );
            assert_eq!(h.resets, 1);
            let retry = h
                .commands
                .iter()
                .rposition(|c| *c == Command::Idle)
                .unwrap();
            assert_eq!(retry == 0, stuck);
            assert!(!h.commands[..retry].contains(&Command::Switch(Switch::HighSpeed, 500)));
            if stuck {
                assert!(!h.hs && h.clock_limit.is_none());
            } else {
                assert_eq!(h.width, Some(Width::Four));
                assert!(h.hs);
            }
        }
    }

    #[test]
    fn decode_legacy_speed_or_keep_identification_clock() {
        assert_eq!(transfer_hz(0x32), 25_000_000);
        assert_eq!(transfer_hz(0x69), 6_000_000);
        assert_eq!(transfer_hz(0x71), 7_000_000);
        for invalid in [0, 2, 0x34, 0x37, 0xb2, 0xff] {
            assert_eq!(transfer_hz(invalid), 0);
        }
    }

    #[test]
    fn read_only_after_selection() {
        use Command::*;
        let mut host = Card::default();
        let mut block = [0; 512];
        let mut card = UserArea::identify(&mut host, &[LEGACY]).unwrap();
        assert_eq!(card.sectors(), 2);
        card.read(1, &mut block).unwrap();
        assert_eq!(block[0], 42);
        assert_eq!(host.clock_limit, Some(25_000_000));
        assert_eq!(
            host.commands,
            [
                Idle, OpCond, OpCond, Cid, SetRca, Csd, Select, Status, ExtCsd, ExtCsd, Read
            ]
        );
    }

    #[test]
    fn reject_invalid_area_state_or_address_before_reading() {
        for fault in 1..=6 {
            let mut host = Card {
                fault,
                ..Card::default()
            };
            let mut block = [0; 512];
            let result = UserArea::identify(&mut host, &[LEGACY])
                .and_then(|mut card| card.read(1, &mut block));
            assert!(result.is_err());
            assert!(!host.commands.contains(&Command::Read));
            assert_eq!(host.clock_limit.is_some(), fault == 5);
            assert_eq!(block, [0; 512]);
            if fault == 6 {
                assert_eq!(host.commands.len(), 101);
            }
        }
    }
}
