#![cfg(feature = "panel")]
#![forbid(unsafe_code)]

use core::cell::{Cell, RefCell};
use k0::drivers::{
    Timer,
    display::{
        panel::sharp::lq079l1sx01::{self, Fault, Line},
        tegra::{Mode, command::Commands, prepare, video},
    },
    pmic::palmas::{Grant, Palmas, Rail},
};

#[path = "mocha_panel/dsi.rs"]
mod dsi;
#[path = "mocha_panel/gpio.rs"]
mod gpio;
#[path = "../src/board/mocha/panel.rs"]
mod panel;
#[path = "../src/board/mocha/pins.rs"]
mod pins;
#[path = "mocha_panel/prepare.rs"]
mod preparation;
#[path = "mocha_panel/supplies.rs"]
mod supplies;

use dsi::{DsiHost, MipiCalibration};
use gpio::{Gpio, Level::*, Mux, Pad::*};
use std::rc::Rc;
use supplies::{Failure, FaultBus, Supplies, Write::*};

#[derive(Debug, PartialEq, Eq)]
enum Event {
    Pin(gpio::Pad, gpio::Level),
    Supply(supplies::Write),
    Packet(u32),
    DelayUs(u32),
}

#[derive(Default, Clone)]
struct Timeline(Rc<RefCell<Vec<Event>>>);

impl Timeline {
    fn push(&self, event: Event) {
        self.0.borrow_mut().push(event);
    }

    fn expect(&self, expected: &[Event]) {
        assert_eq!(self.0.take(), expected);
    }
}

#[derive(Default)]
struct Clock {
    elapsed_us: Cell<u32>,
    events: Timeline,
}

impl Timer for Clock {
    fn now(&self) -> u32 {
        self.elapsed_us.get()
    }

    fn delay(&self, us: u32) -> bool {
        self.elapsed_us.set(self.now() + us);
        self.events.push(Event::DelayUs(us));
        true
    }
}

// LQ079L1SX01 mode from the SmokeMainline panel driver. The DSI byte
// rate uses the published pixel clock, not the rounded refresh rate.
const MODE: Mode = Mode {
    width: 1536,
    height: 2048,
    hfront: 136,
    hsync: 28,
    hback: 28,
    vfront: 14,
    vsync: 8,
    vback: 2,
};

// R24.1 PR_TO default for the model only. Hardware validation is pending.
const MODEL_RESET_TIMEOUT_TICKS: u16 = 0x2000;
// 214.824 MHz × 3 RGB bytes / 8 lanes, bit rate rounded up to whole MHz.
const TIMING: prepare::TimingConfig = prepare::TimingConfig {
    bytes_per_second: 80_559_000,
    bits_per_second: 645_000_000,
    refresh_hz: 60,
    reset_timeout_ticks: MODEL_RESET_TIMEOUT_TICKS,
};

const CALIBRATION_US: u32 = 75;
const HOST_SETTLE_US: u32 = 5_000;
const HOST_RESET_US: u32 = 300;

#[test]
fn command_cycle_releases_only_the_panel_supplies() {
    use Event::*;
    let events = Timeline::default();
    let mut bus = Supplies {
        events: events.clone(),
        ..Supplies::default()
    };
    let access = bus.grants();
    let mut gpio = Gpio {
        events: events.clone(),
        ..Gpio::default()
    };
    let clock = Clock {
        events: events.clone(),
        ..Clock::default()
    };
    let mut pmic = Palmas::new(&mut bus, &clock, access.requirements());
    let mut lines = panel::Power::from_idle(&mut gpio, &Mux::Driven, &mut pmic).unwrap();
    let mut calibration = MipiCalibration::default();
    let mut left = DsiHost::reset();
    let mut right = DsiHost::reset();
    left.events = events.clone();
    right.events = events.clone();
    let timing = prepare::Timing::new(TIMING).unwrap();
    let mut lp =
        prepare::commands(&mut calibration, &mut left, &mut right, &clock, timing).unwrap();
    events.expect(&[
        DelayUs(CALIBRATION_US),
        DelayUs(CALIBRATION_US),
        DelayUs(HOST_SETTLE_US),
        DelayUs(HOST_SETTLE_US),
    ]);

    let mut panel = lq079l1sx01::power_on(&mut lines, &clock).unwrap();
    // Palmas settling time and the Mocha margins over Sharp's power table.
    events.expect(&[
        Supply(EnableLdo2),
        DelayUs(500),
        Supply(SetGpio4),
        DelayUs(12_000),
        Pin(Pi4, High),
        DelayUs(12_000),
        Pin(Ps2, High),
        DelayUs(20_000),
        Pin(Ph3, High),
        DelayUs(10_000),
        Pin(Ph3, Low),
        DelayUs(10_000),
        Pin(Ph3, High),
        DelayUs(32_000),
    ]);
    panel.wake(&mut lp, panel::CABC).unwrap();
    // Each opcode goes to both links before its settling interval.
    events.expect(&[
        Packet(dsi::EXIT_SLEEP),
        Packet(dsi::EXIT_SLEEP),
        DelayUs(120_000),
        Packet(dsi::FULL_BRIGHTNESS),
        Packet(dsi::FULL_BRIGHTNESS),
        Packet(dsi::CABC_UI),
        Packet(dsi::CABC_UI),
        Packet(dsi::DISPLAY_CONTROL),
        Packet(dsi::DISPLAY_CONTROL),
        Packet(dsi::DISPLAY_ON),
        Packet(dsi::DISPLAY_ON),
        DelayUs(150_000),
    ]);

    left.allow_video();
    right.allow_video();
    video::start(&mut left, &mut right, &clock, MODE).unwrap();
    assert_eq!(left.first_column(), 0);
    assert_eq!(right.first_column(), u32::from(MODE.width) / 2);
    // DC stays stopped here. The DC model covers frame-end and shutdown.
    video::stop(&mut left, &mut right, &clock, MODE).unwrap();
    events.expect(&[
        DelayUs(HOST_RESET_US),
        DelayUs(HOST_SETTLE_US),
        DelayUs(HOST_RESET_US),
        DelayUs(HOST_SETTLE_US),
    ]);
    let mut lp = Commands::new(&mut left, &mut right, &clock).unwrap();
    panel.sleep(&mut lp).unwrap();
    events.expect(&[
        Packet(dsi::DISPLAY_OFF),
        Packet(dsi::DISPLAY_OFF),
        DelayUs(100_000),
        Packet(dsi::ENTER_SLEEP),
        Packet(dsi::ENTER_SLEEP),
        DelayUs(150_000),
    ]);
    panel.power_off_after_video_stop().unwrap();
    events.expect(&[
        Pin(Ph3, Low),
        DelayUs(10_000),
        Pin(Ps2, Low),
        DelayUs(10_000),
        Pin(Pi4, Low),
        DelayUs(10_000),
        Supply(ClearGpio4),
        Supply(DisableLdo2),
    ]);
    assert_eq!(calibration.starts.get(), 2);
    for host in [left, right] {
        host.expect_packets(&dsi::PANEL_CYCLE);
    }
    assert!(gpio.high.borrow().is_empty());
    assert!(!bus.ldo2_on && !bus.gpio4_high);
    assert_eq!(bus.writes, [EnableLdo2, SetGpio4, ClearGpio4, DisableLdo2]);
}

#[test]
fn still_picture_profile_reaches_both_hosts() {
    let clock = Clock::default();
    let mut bus = Supplies::default();
    let mut gpio = Gpio::default();
    let requirements = bus.grants().requirements();
    let mut pmic = Palmas::new(&mut bus, &clock, requirements);
    let mut lines = panel::Power::from_idle(&mut gpio, &Mux::Driven, &mut pmic).unwrap();
    let mut left = DsiHost::reset();
    let mut right = DsiHost::reset();
    let mut calibration = MipiCalibration::default();
    let mut lp = prepare::commands(
        &mut calibration,
        &mut left,
        &mut right,
        &clock,
        prepare::Timing::new(TIMING).unwrap(),
    )
    .unwrap();
    let mut panel = lq079l1sx01::power_on(&mut lines, &clock).unwrap();
    panel
        .wake(&mut lp, lq079l1sx01::commands::Cabc::Still)
        .unwrap();
    panel.sleep(&mut lp).unwrap();
    panel.power_off_after_video_stop().unwrap();
    for host in [left, right] {
        host.expect_packets(&[
            dsi::EXIT_SLEEP,
            dsi::FULL_BRIGHTNESS,
            dsi::CABC_STILL,
            dsi::DISPLAY_CONTROL,
            dsi::DISPLAY_ON,
            dsi::DISPLAY_OFF,
            dsi::ENTER_SLEEP,
        ]);
    }
}

#[test]
fn no_power_changes_on_live_or_indeterminate_entry() {
    enum Entry {
        HighPad(gpio::Pad),
        Tristate(gpio::Pad),
        UnknownGrant(Rail),
    }
    use Entry::*;
    for entry in [
        HighPad(Ph3),
        HighPad(Pi4),
        HighPad(Ps2),
        HighPad(Pbb4),
        Tristate(Ph3),
        Tristate(Pi4),
        Tristate(Ps2),
        Tristate(Pbb4),
        UnknownGrant(Rail::Ldo5),
        UnknownGrant(Rail::Ldo2),
        UnknownGrant(Rail::Gpio4),
    ] {
        let mut bus = Supplies::default();
        let mut gpio = Gpio::default();
        let clock = Clock::default();
        let mut access = bus.grants();
        let mut mux = Mux::Driven;
        match entry {
            HighPad(pad) => {
                gpio.high.borrow_mut().insert(pad);
            }
            Tristate(pad) => mux = Mux::Tristate(pad),
            UnknownGrant(Rail::Ldo5) => access.ldo5 = Grant::Unknown,
            UnknownGrant(Rail::Ldo2) => access.ldo2 = Grant::Unknown,
            UnknownGrant(Rail::Gpio4) => access.gpio4 = Grant::Unknown,
        }
        let mut pmic = Palmas::new(&mut bus, &clock, access.requirements());
        let power = panel::Power::from_idle(&mut gpio, &mux, &mut pmic);
        if matches!(entry, UnknownGrant(Rail::Ldo2 | Rail::Gpio4)) {
            let error = lq079l1sx01::power_on(&mut power.unwrap(), &clock)
                .err()
                .unwrap();
            assert_eq!(error.failed, Fault::Unavailable(Line::Iovcc));
            assert_eq!(error.rollback, None);
        } else {
            assert!(power.is_none());
        }
        gpio.events.expect(&[]);
        assert!(bus.writes.is_empty());
    }
}

#[test]
fn shared_io_sources_are_preserved_individually() {
    // Ownership cases for the two-control model. This does not establish
    // which components are populated on a particular board revision.
    for shared in [
        &[Rail::Ldo2][..],
        &[Rail::Gpio4],
        &[Rail::Ldo2, Rail::Gpio4],
    ] {
        let mut bus = Supplies {
            ldo2_on: shared.contains(&Rail::Ldo2),
            gpio4_high: shared.contains(&Rail::Gpio4),
            ..Supplies::default()
        };
        let access = bus.grants();
        let mut gpio = Gpio::default();
        let clock = Clock::default();
        let mut pmic = Palmas::new(&mut bus, &clock, access.requirements());
        let mut power = panel::Power::from_idle(&mut gpio, &Mux::Driven, &mut pmic).unwrap();
        let panel = lq079l1sx01::power_on(&mut power, &clock).unwrap();
        panel.power_off_after_video_stop().unwrap();
        assert_eq!(bus.ldo2_on, shared.contains(&Rail::Ldo2));
        assert_eq!(bus.gpio4_high, shared.contains(&Rail::Gpio4));
        match shared {
            [Rail::Ldo2] => assert_eq!(bus.writes, [SetGpio4, ClearGpio4]),
            [Rail::Gpio4] => assert_eq!(bus.writes, [EnableLdo2, DisableLdo2]),
            _ => assert!(bus.writes.is_empty()),
        }
    }
}

fn failed_enable(bus: &mut FaultBus) -> Option<Fault> {
    let access = bus.chip.grants();
    let mut gpio = Gpio::default();
    let clock = Clock::default();
    let mut pmic = Palmas::new(bus, &clock, access.requirements());
    let mut power = panel::Power::from_idle(&mut gpio, &Mux::Driven, &mut pmic).unwrap();
    let error = lq079l1sx01::power_on(&mut power, &clock).err().unwrap();
    assert_eq!(error.failed, Fault::Enable(Line::Iovcc));
    gpio.events.expect(&[]);
    assert!(bus.pending.is_none(), "requested bus fault never fired");
    error.rollback
}

#[test]
fn uncertain_io_write_unwinds_only_acquired_sources_in_reverse() {
    for operation in [EnableLdo2, SetGpio4] {
        let mut bus = FaultBus::new(operation, Failure::LoseAck);
        assert_eq!(failed_enable(&mut bus), None);
        let chip = bus.chip;
        assert!(!chip.ldo2_on && !chip.gpio4_high);
        if operation == EnableLdo2 {
            assert_eq!(chip.writes, [EnableLdo2, DisableLdo2]);
        } else {
            assert_eq!(chip.writes, [EnableLdo2, SetGpio4, ClearGpio4, DisableLdo2]);
        }
    }
}

#[test]
fn rejected_write_never_triggers_a_blind_disable() {
    let mut ldo = FaultBus::new(EnableLdo2, Failure::RejectWrite);
    assert_eq!(failed_enable(&mut ldo), None);
    assert_eq!(ldo.attempts, [EnableLdo2]);
    assert!(ldo.chip.writes.is_empty());
    assert!(!ldo.chip.ldo2_on && !ldo.chip.gpio4_high);

    let mut gpio = FaultBus::new(SetGpio4, Failure::RejectWrite);
    assert_eq!(failed_enable(&mut gpio), None);
    assert_eq!(gpio.attempts, [EnableLdo2, SetGpio4, DisableLdo2]);
    assert_eq!(gpio.chip.writes, [EnableLdo2, DisableLdo2]);
    assert!(!gpio.chip.ldo2_on && !gpio.chip.gpio4_high);
}

#[test]
fn report_unresolved_power_when_the_bus_stays_unavailable() {
    let mut bus = FaultBus::new(EnableLdo2, Failure::LoseAckAndStop);
    assert_eq!(failed_enable(&mut bus), Some(Fault::Release(Line::Iovcc)));
    assert!(bus.chip.ldo2_on && !bus.chip.gpio4_high);
    assert_eq!(bus.chip.writes, [EnableLdo2]);
}

#[test]
fn retain_ldo2_when_gpio4_cannot_be_cleared() {
    let mut bus = FaultBus::new(SetGpio4, Failure::LoseAck);
    bus.chip.gpio4_stuck_high = true;
    assert_eq!(failed_enable(&mut bus), Some(Fault::Release(Line::Iovcc)));
    assert!(bus.chip.ldo2_on && bus.chip.gpio4_high);
    assert_eq!(bus.chip.writes, [EnableLdo2, SetGpio4, ClearGpio4]);
}
