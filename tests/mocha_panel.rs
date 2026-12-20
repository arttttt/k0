#![cfg(feature = "panel")]
#![forbid(unsafe_code)]

use core::cell::{Cell, RefCell};
use k0::drivers::{
    Timer,
    backlight::lp8556::Pwm,
    display::{
        panel::sharp::lq079l1sx01::{self, Fault, Line},
        tegra::{Mode, cold::Light, command::Commands, prepare, video},
    },
    pmic::palmas::{Grant, Palmas, Rail},
};

#[path = "mocha_panel/dsi.rs"]
mod dsi;
#[path = "mocha_panel/gpio.rs"]
mod gpio;
#[path = "../src/board/mocha/panel/mod.rs"]
mod panel;
#[path = "../src/board/mocha/pins.rs"]
mod pins;
#[path = "mocha_panel/prepare.rs"]
mod preparation;
#[path = "mocha_panel/startup.rs"]
mod startup;
#[path = "mocha_panel/supplies.rs"]
mod supplies;

#[path = "mocha_panel/backlight.rs"]
mod backlight;
#[path = "mocha_panel/controller.rs"]
mod controller;
use dsi::{DsiHost, MipiCalibration};
use gpio::{Gpio, Level::*, Mux, Pad::*};
use panel::IoSource;
use std::rc::Rc;
use supplies::{Failure, FaultBus, Supplies, Write::*};

#[derive(Debug, PartialEq, Eq)]
enum Event {
    Pin(gpio::Pad, gpio::Level),
    Supply(supplies::Write),
    Packet(u32),
    DelayUs(u32),
    FrameEnd,
    Brightness(u8),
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
    fail_delay: Cell<Option<u32>>,
    events: Timeline,
}

impl Timer for Clock {
    fn now(&self) -> u32 {
        self.elapsed_us.get()
    }

    fn delay(&self, us: u32) -> bool {
        self.elapsed_us.set(self.now() + us);
        self.events.push(Event::DelayUs(us));
        if self.fail_delay.get() == Some(us) {
            self.fail_delay.set(None);
            return false;
        }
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

// Distinct positive bounds exercise timing ownership in the model only.
const MODEL: panel::Profile = panel::Profile {
    source: IoSource::R1103Only,
    io_rise_us: 50,
    vsp_rise_us: 100,
    vsn_rise_us: 150,
    io_fall_us: 60,
    vsp_fall_us: 110,
    vsn_fall_us: 160,
};
const SWITCH: panel::Profile = panel::Profile {
    source: IoSource::S1100Only,
    ..MODEL
};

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
    let mut power = panel::Power::from_idle(&mut gpio, &Mux::Driven, &mut pmic, MODEL).unwrap();
    let (mut lines, gate) = power.split();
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
        DelayUs(MODEL.io_rise_us),
        DelayUs(12_000),
        Pin(Pi4, High),
        DelayUs(MODEL.vsp_rise_us),
        DelayUs(12_000),
        Pin(Ps2, High),
        DelayUs(MODEL.vsn_rise_us),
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
        Packet(dsi::CABC_ON),
        Packet(dsi::CABC_ON),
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
    // The DC model separately checks that only a new frame-end invokes this callback.
    let mut device = backlight::Device::new(events.clone());
    let mut session = gate.bind(&mut device, &clock);
    let mut dc = backlight::FrameEvents::default();
    dc.timeline = events.clone();
    assert!(matches!(
        k0::drivers::display::tegra::cold::after_frame(&dc, &clock, |frame| session.on_frame(
            frame,
            Pwm::HeldHigh,
            || true
        ))
        .unwrap(),
        Light::Off
    ));
    assert_eq!(device.brightness, 0);
    video::stop(&mut left, &mut right, &clock, MODE).unwrap();
    events.expect(&[
        FrameEnd,
        Pin(Pbb4, High),
        DelayUs(2000),
        Brightness(31),
        Brightness(0),
        Pin(Pbb4, Low),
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
        DelayUs(MODEL.vsn_fall_us),
        DelayUs(10_000),
        Pin(Pi4, Low),
        DelayUs(MODEL.vsp_fall_us),
        DelayUs(10_000),
        Supply(DisableLdo2),
        DelayUs(MODEL.io_fall_us),
    ]);
    assert_eq!(calibration.starts.get(), 2);
    for host in [left, right] {
        host.expect_packets(&dsi::PANEL_CYCLE);
    }
    assert!(gpio.high.borrow().is_empty());
    assert!(!bus.ldo2_on && !bus.gpio4_high);
    assert_eq!(bus.writes, [EnableLdo2, DisableLdo2]);
}

#[test]
fn cabc_off_profile_reaches_both_hosts() {
    let clock = Clock::default();
    let mut bus = Supplies::default();
    let mut gpio = Gpio::default();
    let requirements = bus.grants().requirements();
    let mut pmic = Palmas::new(&mut bus, &clock, requirements);
    let mut power = panel::Power::from_idle(&mut gpio, &Mux::Driven, &mut pmic, MODEL).unwrap();
    let (mut lines, _) = power.split();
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
        .wake(&mut lp, lq079l1sx01::commands::Cabc::Off)
        .unwrap();
    panel.sleep(&mut lp).unwrap();
    panel.power_off_after_video_stop().unwrap();
    for host in [left, right] {
        host.expect_packets(&[
            dsi::EXIT_SLEEP,
            dsi::FULL_BRIGHTNESS,
            dsi::CABC_OFF,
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
        DsiOff(Grant),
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
        DsiOff(Grant::SharedActiveHigh),
        DsiOff(Grant::ExclusiveActiveHigh),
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
            DsiOff(grant) => {
                bus.ldo5_off = true;
                access.ldo5 = grant;
            }
            Tristate(pad) => mux = Mux::Tristate(pad),
            UnknownGrant(Rail::Ldo5) => access.ldo5 = Grant::Unknown,
            UnknownGrant(Rail::Ldo2) => access.ldo2 = Grant::Unknown,
            UnknownGrant(Rail::Gpio4) => access.gpio4 = Grant::Unknown,
        }
        let mut pmic = Palmas::new(&mut bus, &clock, access.requirements());
        let profile = if matches!(entry, UnknownGrant(Rail::Gpio4)) {
            SWITCH
        } else {
            MODEL
        };
        let power = panel::Power::from_idle(&mut gpio, &mux, &mut pmic, profile);
        if let UnknownGrant(rail @ (Rail::Ldo2 | Rail::Gpio4)) = entry {
            let mut power = power.unwrap();
            let (mut lines, _) = power.split();
            let error = lq079l1sx01::power_on(&mut lines, &clock).err().unwrap();
            assert_eq!(
                error.failed,
                Fault::Read(
                    Line::Iovcc,
                    panel::Error::Pmic(rail, k0::drivers::pmic::palmas::Error::Grant)
                )
            );
            assert!(error.rollback.is_none());
        } else {
            use panel::{Error, Signal};
            let signal = |pad| match pad {
                Ph3 => Signal::Reset,
                Pi4 => Signal::Vsp,
                Ps2 => Signal::Vsn,
                Pbb4 => Signal::Backlight,
            };
            let expected = match entry {
                DsiOff(_) => Error::DsiSupplyOff,
                HighPad(pin) => Error::Initial(signal(pin), Some(pin != Ph3)),
                Tristate(pin) => Error::Initial(signal(pin), None),
                UnknownGrant(rail) => Error::Pmic(rail, k0::drivers::pmic::palmas::Error::Grant),
            };
            assert_eq!(power.err(), Some(expected));
        }
        gpio.events.expect(&[]);
        assert!(bus.writes.is_empty());
    }
}

#[test]
fn require_verified_population_and_timing_bounds() {
    for profile in [
        panel::Profile {
            io_fall_us: 0,
            ..MODEL
        },
        panel::Profile {
            vsp_fall_us: 0,
            ..MODEL
        },
        panel::Profile {
            vsn_fall_us: 0,
            ..MODEL
        },
        panel::Profile {
            source: IoSource::Unverified,
            ..MODEL
        },
        panel::Profile {
            io_rise_us: 0,
            ..SWITCH
        },
        panel::Profile {
            vsp_rise_us: 0,
            ..MODEL
        },
        panel::Profile {
            vsn_rise_us: 0,
            ..MODEL
        },
    ] {
        let mut bus = Supplies::default();
        let clock = Clock::default();
        let mut gpio = Gpio::default();
        let requirements = bus.grants().requirements();
        let mut pmic = Palmas::new(&mut bus, &clock, requirements);
        assert!(panel::Power::from_idle(&mut gpio, &Mux::Driven, &mut pmic, profile).is_err());
        assert!(bus.writes.is_empty());
        gpio.events.expect(&[]);
    }
}

#[test]
fn each_assembly_preserves_shared_sources_and_never_switches_the_other_path() {
    for (profile, rail, on, off) in [
        (MODEL, Rail::Ldo2, EnableLdo2, DisableLdo2),
        (SWITCH, Rail::Gpio4, SetGpio4, ClearGpio4),
    ] {
        for shared in [true, false] {
            let mut bus = Supplies {
                ldo2_on: shared && rail == Rail::Ldo2,
                gpio4_high: shared && rail == Rail::Gpio4,
                ..Supplies::default()
            };
            let clock = Clock::default();
            let mut gpio = Gpio::default();
            let mut access = bus.grants();
            if rail == Rail::Ldo2 {
                access.gpio4 = Grant::Unknown;
            } else {
                access.ldo2 = Grant::Unknown;
            }
            let mut pmic = Palmas::new(&mut bus, &clock, access.requirements());
            let mut power =
                panel::Power::from_idle(&mut gpio, &Mux::Driven, &mut pmic, profile).unwrap();
            let (mut lines, _) = power.split();
            let panel = lq079l1sx01::power_on(&mut lines, &clock).unwrap();
            panel.power_off_after_video_stop().unwrap();
            if shared {
                assert!(bus.writes.is_empty());
            } else {
                assert_eq!(bus.writes, [on, off]);
            }
            assert_eq!(bus.ldo2_on, shared && rail == Rail::Ldo2);
            assert_eq!(bus.gpio4_high, shared && rail == Rail::Gpio4);
        }
    }
}

#[test]
fn uncertain_write_only_unwinds_the_selected_path_after_readback() {
    use k0::drivers::pmic::palmas::Error as Cause;
    for (profile, rail, on, off) in [
        (MODEL, Rail::Ldo2, EnableLdo2, DisableLdo2),
        (SWITCH, Rail::Gpio4, SetGpio4, ClearGpio4),
    ] {
        for failure in [
            Failure::RejectWrite,
            Failure::LoseAck,
            Failure::LoseAckAndStop,
        ] {
            let mut bus = FaultBus::new(on, failure);
            let mut gpio = Gpio::default();
            let clock = Clock::default();
            let access = bus.chip.grants();
            let mut pmic = Palmas::new(&mut bus, &clock, access.requirements());
            let mut power =
                panel::Power::from_idle(&mut gpio, &Mux::Driven, &mut pmic, profile).unwrap();
            let (mut lines, _) = power.split();
            let error = lq079l1sx01::power_on(&mut lines, &clock).err().unwrap();
            let cause = panel::Error::Pmic(rail, Cause::Bus(()));
            assert_eq!(error.failed, Fault::Enable(Line::Iovcc, cause));
            if failure == Failure::LoseAckAndStop {
                assert_eq!(
                    error.rollback.unwrap().failed,
                    Fault::Release(Line::Iovcc, panel::Error::Pmic(rail, Cause::Bus(())))
                );
                assert_eq!(bus.chip.writes, [on]);
            } else {
                assert!(error.rollback.is_none());
                if failure == Failure::LoseAck {
                    assert_eq!(bus.chip.writes, [on, off]);
                } else {
                    assert_eq!(bus.attempts, [on]);
                    assert!(bus.chip.writes.is_empty());
                }
            }
            gpio.events.expect(&[]);
        }
    }
}

#[test]
fn stuck_switch_retains_pending_shutdown() {
    let mut bus = FaultBus::new(SetGpio4, Failure::LoseAck);
    bus.chip.gpio4_stuck_high = true;
    let mut gpio = Gpio::default();
    let clock = Clock::default();
    let access = bus.chip.grants();
    let mut pmic = Palmas::new(&mut bus, &clock, access.requirements());
    let mut power = panel::Power::from_idle(&mut gpio, &Mux::Driven, &mut pmic, SWITCH).unwrap();
    let (mut lines, _) = power.split();
    let error = lq079l1sx01::power_on(&mut lines, &clock).err().unwrap();
    assert_eq!(
        error.rollback.unwrap().failed,
        Fault::Release(
            Line::Iovcc,
            panel::Error::Pmic(Rail::Gpio4, k0::drivers::pmic::palmas::Error::Readback)
        )
    );
    assert_eq!(bus.chip.writes, [SetGpio4, ClearGpio4]);
}

#[test]
fn interrupted_discharge_wait_is_repeated_before_removing_the_next_supply() {
    for (us, line) in [
        (MODEL.vsn_fall_us, Line::Vsn),
        (MODEL.vsp_fall_us, Line::Vsp),
        (MODEL.io_fall_us, Line::Iovcc),
    ] {
        let mut bus = Supplies::default();
        let mut gpio = Gpio::default();
        let clock = Clock::default();
        let access = bus.grants();
        let mut pmic = Palmas::new(&mut bus, &clock, access.requirements());
        let mut power = panel::Power::from_idle(&mut gpio, &Mux::Driven, &mut pmic, MODEL).unwrap();
        let (mut lines, _) = power.split();
        let panel = lq079l1sx01::power_on(&mut lines, &clock).unwrap();
        clock.fail_delay.set(Some(us));
        let pending = panel.power_off_after_video_stop().unwrap_err();
        assert_eq!(pending.failed, Fault::Release(line, panel::Error::FallTime));
        pending.retry().unwrap();
        assert_eq!(
            clock
                .events
                .0
                .borrow()
                .iter()
                .filter(|e| **e == Event::DelayUs(us))
                .count(),
            2
        );
        assert_eq!(bus.writes, [EnableLdo2, DisableLdo2]);
        assert!(gpio.high.borrow().is_empty());
    }
}
