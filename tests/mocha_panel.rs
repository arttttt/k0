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
use supplies::{Supplies, Write::*};

#[derive(Default)]
struct Clock {
    elapsed_us: Cell<u32>,
    delays_us: RefCell<Vec<u32>>,
}

impl Timer for Clock {
    fn now(&self) -> u32 {
        self.elapsed_us.get()
    }

    fn delay(&self, us: u32) -> bool {
        self.elapsed_us.set(self.now() + us);
        self.delays_us.borrow_mut().push(us);
        true
    }
}

impl Clock {
    fn expect_delays(&self, expected_us: &[u32]) {
        assert_eq!(self.delays_us.take(), expected_us);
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

const PIXEL_HZ: u32 = 214_824_000;
const RGB888_BYTES: u32 = 3;
const DATA_LANES: u32 = 2 * 4; // Two four-lane links.
const LANE_BYTES_PER_SECOND: u32 = PIXEL_HZ * RGB888_BYTES / DATA_LANES;
const MHZ: u32 = 1_000_000;
// R24.1 PR_TO default for the model only. Hardware validation is pending.
const MODEL_RESET_TIMEOUT_TICKS: u16 = 0x2000;
const TIMING: prepare::TimingConfig = prepare::TimingConfig {
    bytes_per_second: LANE_BYTES_PER_SECOND,
    bits_per_second: (LANE_BYTES_PER_SECOND * 8).div_ceil(MHZ) * MHZ,
    refresh_hz: 60,
    reset_timeout_ticks: MODEL_RESET_TIMEOUT_TICKS,
};

const CALIBRATION_US: u32 = 75;
const HOST_SETTLE_US: u32 = 5_000;
const HOST_RESET_US: u32 = 300;

#[test]
fn command_cycle_releases_only_the_panel_supplies() {
    let mut bus = Supplies::default();
    let access = bus.grants();
    let mut gpio = Gpio::default();
    let clock = Clock::default();
    let mut pmic = Palmas::new(&mut bus, &clock, access);
    let mut lines = panel::Power::from_idle(&mut gpio, &Mux::Driven, &mut pmic).unwrap();
    let mut calibration = MipiCalibration::default();
    let mut left = DsiHost::reset();
    let mut right = DsiHost::reset();
    let timing = prepare::Timing::new(TIMING).unwrap();
    let mut lp = prepare::commands(&mut calibration, &mut left, &mut right, &clock, timing).unwrap();
    clock.expect_delays(&[CALIBRATION_US, CALIBRATION_US, HOST_SETTLE_US, HOST_SETTLE_US]);

    let mut panel = lq079l1sx01::power_on(&mut lines, &clock).unwrap();
    // LDO2, IOVCC, VSP, VSN, then the three phases of the reset pulse.
    clock.expect_delays(&[500, 12_000, 12_000, 20_000, 10_000, 10_000, 32_000]);
    panel.wake(&mut lp).unwrap();
    clock.expect_delays(&[120_000, 150_000]); // Sleep out, display on.

    video::start(&mut left, &mut right, &clock, MODE).unwrap();
    assert_eq!(left.first_column(), 0);
    assert_eq!(right.first_column(), u32::from(MODE.width) / 2);
    // DC stays stopped here. The DC model covers frame-end and shutdown.
    video::stop(&mut left, &mut right, &clock, MODE).unwrap();
    clock.expect_delays(&[HOST_RESET_US, HOST_SETTLE_US, HOST_RESET_US, HOST_SETTLE_US]);
    let mut lp = Commands::new(&mut left, &mut right, &clock).unwrap();
    panel.sleep(&mut lp).unwrap();
    clock.expect_delays(&[100_000, 150_000]); // Display off, sleep in.
    panel.power_off_after_video_stop().unwrap();
    clock.expect_delays(&[10_000; 3]); // VSN, VSP, IOVCC.

    for host in [left, right] {
        assert_eq!(*host.packets.borrow(), dsi::PANEL_CYCLE);
    }
    assert_eq!(
        *gpio.writes.borrow(),
        [
            (Pi4, High),
            (Ps2, High),
            (Ph3, High),
            (Ph3, Low),
            (Ph3, High),
            (Ph3, Low),
            (Ps2, Low),
            (Pi4, Low),
        ]
    );
    assert!(gpio.high.borrow().is_empty());
    assert!(!bus.ldo2_on && !bus.gpio4_high);
    assert_eq!(bus.writes, [EnableLdo2, SetGpio4, ClearGpio4, DisableLdo2]);
}

#[test]
fn no_power_changes_on_live_or_indeterminate_entry() {
    enum Entry {
        HighPad(gpio::Pad),
        Tristate,
        UnknownGrant(Rail),
    }
    use Entry::*;
    for entry in [
        HighPad(Ph3),
        HighPad(Pi4),
        HighPad(Ps2),
        HighPad(Pbb4),
        Tristate,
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
            Tristate => mux = Mux::Tristate,
            UnknownGrant(Rail::Ldo5) => access.ldo5 = Grant::Unknown,
            UnknownGrant(Rail::Ldo2) => access.ldo2 = Grant::Unknown,
            UnknownGrant(Rail::Gpio4) => access.gpio4 = Grant::Unknown,
        }
        let mut pmic = Palmas::new(&mut bus, &clock, access);
        let power = panel::Power::from_idle(&mut gpio, &mux, &mut pmic);
        if matches!(entry, UnknownGrant(Rail::Ldo2 | Rail::Gpio4)) {
            let error = lq079l1sx01::power_on(&mut power.unwrap(), &clock).err().unwrap();
            assert_eq!(error.failed, Fault::Unavailable(Line::Iovcc));
        } else {
            assert!(power.is_none());
        }
        assert!(gpio.writes.borrow().is_empty());
        assert!(bus.writes.is_empty());
    }
}

#[test]
fn shared_io_sources_are_preserved_individually() {
    // Ownership cases for the two-control model. This does not establish
    // which components are populated on a particular board revision.
    for shared in [&[Rail::Ldo2][..], &[Rail::Gpio4], &[Rail::Ldo2, Rail::Gpio4]] {
        let mut bus = Supplies {
            ldo2_on: shared.contains(&Rail::Ldo2),
            gpio4_high: shared.contains(&Rail::Gpio4),
            ..Supplies::default()
        };
        let access = bus.grants();
        let mut gpio = Gpio::default();
        let clock = Clock::default();
        let mut pmic = Palmas::new(&mut bus, &clock, access);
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

fn failed_enable(bus: &mut Supplies) -> Option<Fault> {
    let access = bus.grants();
    let mut gpio = Gpio::default();
    let clock = Clock::default();
    let mut pmic = Palmas::new(bus, &clock, access);
    let mut power = panel::Power::from_idle(&mut gpio, &Mux::Driven, &mut pmic).unwrap();
    let error = lq079l1sx01::power_on(&mut power, &clock).err().unwrap();
    assert_eq!(error.failed, Fault::Enable(Line::Iovcc));
    assert!(gpio.writes.borrow().is_empty());
    error.rollback
}

#[test]
fn uncertain_io_write_unwinds_only_acquired_sources_in_reverse() {
    for operation in [EnableLdo2, SetGpio4] {
        let mut bus = Supplies {
            lose_ack_on: Some(operation),
            ..Supplies::default()
        };
        assert_eq!(failed_enable(&mut bus), None);
        assert!(!bus.ldo2_on && !bus.gpio4_high);
        if operation == EnableLdo2 {
            assert_eq!(bus.writes, [EnableLdo2, DisableLdo2]);
        } else {
            assert_eq!(bus.writes, [EnableLdo2, SetGpio4, ClearGpio4, DisableLdo2]);
        }
    }
}

#[test]
fn retain_ldo2_when_gpio4_cannot_be_cleared() {
    let mut bus = Supplies {
        lose_ack_on: Some(SetGpio4),
        gpio4_stuck_high: true,
        ..Supplies::default()
    };
    assert_eq!(failed_enable(&mut bus), Some(Fault::Release(Line::Iovcc)));
    assert!(bus.ldo2_on && bus.gpio4_high);
    assert_eq!(bus.writes, [EnableLdo2, SetGpio4, ClearGpio4]);
}
