//! LP8556 register model, independent Mocha DTS expectations.
use super::*;
use k0::drivers::{Registers, display::tegra::cold, i2c::Bus};

const DC_INT_STATUS: usize = 4 * 0x037;
const FRAME_END: u32 = 1 << 1;
const UNDERFLOW: u32 = 1 << 8;

#[derive(Default)]
pub struct FrameEvents {
    pub timeline: Timeline,
    polls: Cell<usize>,
    stale: bool,
    fault: bool,
}

impl Registers for FrameEvents {
    fn read(&self, reg: usize) -> u32 {
        assert_eq!(reg, DC_INT_STATUS);
        let poll = self.polls.get();
        self.polls.set(poll + 1);
        if poll == 0 && !self.stale {
            return 0;
        }
        if poll == 1 {
            self.timeline.push(Event::FrameEnd);
        }
        if self.fault {
            FRAME_END | UNDERFLOW
        } else {
            FRAME_END
        }
    }
    fn write(&self, reg: usize, value: u32) {
        assert_eq!((reg, value), (DC_INT_STATUS, FRAME_END));
        self.polls.set(0);
    }
}

const ADDRESS: u8 = 0x2c;
const BRT: u8 = 0;
const CONTROL: u8 = 1;
const STATUS: u8 = 2;
const READY: u8 = (1 << 5) | (1 << 4);
const PWM_AND_REGISTER: u8 = 0x83;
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

pub struct Device {
    pub brightness: u8,
    events: Timeline,
    pub stuck: bool,
    pub nack: Option<Failure>,
    bad_rom: bool,
}

impl Device {
    pub fn new(events: Timeline) -> Self {
        Self {
            brightness: 0,
            events,
            stuck: false,
            nack: None,
            bad_rom: false,
        }
    }
}

impl Bus for Device {
    type Error = ();
    fn read(&mut self, device: u8, reg: u8) -> Result<u8, ()> {
        assert_eq!(device, ADDRESS);
        Ok(match reg {
            BRT => self.brightness,
            0x98 if self.bad_rom => 0,
            CONTROL => PWM_AND_REGISTER,
            STATUS => READY,
            _ => {
                ROM.iter()
                    .find(|r| r.0 == reg)
                    .expect("unknown ROM address")
                    .1
            }
        })
    }
    fn write(&mut self, device: u8, reg: u8, value: u8) -> Result<(), ()> {
        assert_eq!((device, reg), (ADDRESS, BRT));
        self.events.push(Event::Brightness(value));
        if value == 0 && core::mem::take(&mut self.stuck) {
            return Err(());
        }
        if let Some(failure) = self.nack.take() {
            if failure == Failure::LoseAck {
                self.brightness = value;
            }
            return Err(());
        }
        self.brightness = value;
        Ok(())
    }
}

#[test]
fn retry_every_light_failure_before_panel_shutdown() {
    use k0::drivers::backlight::lp8556;
    use panel::backlight::Fault as Bl;
    #[derive(PartialEq, Eq, Clone, Copy)]
    enum FailurePoint {
        GateOn,
        Settle,
        Rom,
        Blank,
        GateOff,
        Hold,
    }
    use FailurePoint::*;
    for point in [GateOn, Settle, Rom, Blank, GateOff, Hold] {
        let mut bus = Supplies::default();
        let mut gpio = Gpio::default();
        gpio.drop_light.set(match point {
            GateOn => Some(High),
            GateOff => Some(Low),
            _ => None,
        });
        let clock = Clock::default();
        let access = bus.grants();
        let mut pmic = Palmas::new(&mut bus, &clock, access.requirements());
        let mut power = panel::Power::from_idle(&mut gpio, &Mux::Driven, &mut pmic, MODEL).unwrap();
        let (mut lines, gate) = power.split();
        let panel = lq079l1sx01::power_on(&mut lines, &clock).unwrap();
        let mut device = Device::new(Timeline::default());
        device.bad_rom = point == Rom;
        device.stuck = point == Blank;
        let mut session = gate.bind(&mut device, &clock);
        for (stale, fault) in [(true, false), (false, true)] {
            let dc = FrameEvents {
                stale,
                fault,
                ..FrameEvents::default()
            };
            assert!(matches!(
                cold::after_frame(&dc, &clock, |frame| session.on_frame(
                    frame,
                    Pwm::HeldHigh,
                    || panic!()
                )),
                Err(cold::Error::Frame)
            ));
        }
        let dc = FrameEvents::default();
        assert!(matches!(
            cold::after_frame(&dc, &clock, |frame| session.on_frame(
                frame,
                Pwm::Unknown,
                || panic!()
            ))
            .unwrap(),
            Light::FailedOff
        ));
        assert_eq!(session.failure, Some(Bl::Pwm));
        if point == Settle {
            clock.fail_delay.set(Some(2000));
        }
        let result = cold::after_frame(&dc, &clock, |frame| {
            session.on_frame(frame, Pwm::HeldHigh, || point != Hold)
        })
        .unwrap();
        assert_eq!(
            session.failure,
            Some(match point {
                GateOff | GateOn => Bl::Gate,
                Settle => Bl::Settle,
                Blank => Bl::Blank(lp8556::Fault::Bus(())),
                Hold => Bl::Hold,
                Rom => Bl::Enable(lp8556::StartError {
                    failed: lp8556::Fault::Configuration,
                    cleanup: lp8556::Cleanup::Untouched
                }),
            })
        );
        if point == Hold {
            assert!(matches!(result, Light::FailedOff));
            panel.power_off_after_video_stop().unwrap();
        } else {
            assert!(matches!(result, Light::Unknown));
            // Even a caller ignoring Unknown cannot cut the bias rails.
            let pending = panel.power_off_after_video_stop().unwrap_err();
            assert_eq!(pending.failed, Fault::Backlight);
            session.retry_off().unwrap();
            pending.retry().unwrap();
        }
        if point == Rom {
            assert!(device.bad_rom);
            device.events.expect(&[]);
        }
        assert_eq!(device.brightness, 0);
        assert!(gpio.high.borrow().is_empty());
        assert!(!bus.ldo2_on);
    }
}

// Minimal DC model with independent active and assembly banks. The
// register tests in cold.rs cover the individual latch failures.
#[derive(Default)]
struct Head {
    active: RefCell<std::collections::BTreeMap<usize, u32>>,
    shadow: RefCell<std::collections::BTreeMap<usize, u32>>,
    frames: FrameEvents,
    watching: Cell<bool>,
    running: Rc<Cell<bool>>,
}

const DC_STATE_ACCESS: usize = 4 * 0x040;
const DC_STATE_CONTROL: usize = 4 * 0x041;
const DC_DISPLAY_COMMAND: usize = 4 * 0x032;
const DC_INT_ENABLE: usize = 4 * 0x039;
const UPDATE_BITS: u32 = 0xff00;

impl Registers for Head {
    fn read(&self, reg: usize) -> u32 {
        if reg == DC_INT_STATUS && self.watching.get() {
            return self.frames.read(reg);
        }
        let s = self.shadow.borrow();
        if s.get(&DC_STATE_ACCESS) == Some(&1) {
            self.active.borrow().get(&reg).copied().unwrap_or_default()
        } else {
            s.get(&reg).copied().unwrap_or_default()
        }
    }
    fn write(&self, reg: usize, value: u32) {
        if reg == DC_INT_STATUS {
            self.watching.set(value == FRAME_END);
            if self.watching.get() {
                self.frames.write(reg, value);
            }
            return;
        }
        let mut s = self.shadow.borrow_mut();
        if reg == DC_STATE_CONTROL && value & UPDATE_BITS == 0 {
            assert_eq!(s.get(&reg), Some(&(value << 8)));
            s.insert(reg, 0);
            self.running.set(s[&DC_DISPLAY_COMMAND] != 0);
            self.active.replace(s.clone());
        } else {
            s.insert(reg, value);
        }
    }
}

#[test]
#[ignore = "run with RUSTFLAGS=-Crelocation-model=static so the frame fits the ARM32 DMA aperture"]
fn retry_light_then_stop_head_links_and_panel() {
    use k0::drivers::display::Frame;
    use std::sync::Mutex;
    #[repr(align(256))]
    struct Surface([u32; 16]);
    static PIXELS: Mutex<Surface> = Mutex::new(Surface([0; 16]));
    let mut surface = PIXELS.lock().unwrap();
    let frame = Frame::decode(16, 1, &[16, 0, 64, 128, 255, 255], &mut surface.0).unwrap();
    let clock = Clock::default();
    let mut gpio = Gpio::default();
    let mut bus = Supplies::default();
    let access = bus.grants();
    let mut pmic = Palmas::new(&mut bus, &clock, access.requirements());
    let mut power = panel::Power::from_idle(&mut gpio, &Mux::Driven, &mut pmic, MODEL).unwrap();
    let (mut lines, gate) = power.split();
    let mut calibration = MipiCalibration::default();
    let mut left = DsiHost::reset();
    let mut right = DsiHost::reset();
    let timing = prepare::Timing::new(TIMING).unwrap();
    let mut lp =
        prepare::commands(&mut calibration, &mut left, &mut right, &clock, timing).unwrap();
    let mut panel = lq079l1sx01::power_on(&mut lines, &clock).unwrap();
    panel.wake(&mut lp, panel::CABC).unwrap();
    left.allow_video();
    right.allow_video();
    video::start(&mut left, &mut right, &clock, MODE).unwrap();
    let mut device = Device::new(Timeline::default());
    device.stuck = true;
    let mut session = gate.bind(&mut device, &clock);
    let mut dc = Head::default();
    dc.write(DC_INT_ENABLE, 1);
    let running = dc.running.clone();
    const SHIFT_DIVIDER: u8 = 1;
    let Err(cold::Failure::Pending(stop)) =
        cold::present(&mut dc, &clock, MODE, SHIFT_DIVIDER, &frame, |event| {
            assert!(running.get());
            session.on_frame(event, Pwm::HeldHigh, || true)
        })
    else {
        panic!("expected a retained scanout after failed blank")
    };
    assert_eq!(stop.cause, cold::Error::LightUnconfirmed);
    let stop = stop.retry(&clock, || false).err().unwrap();
    assert!(running.get());
    assert_eq!(
        stop.retry(&clock, || session.retry_off().is_ok()).ok(),
        Some(Some(cold::Error::LightUnconfirmed))
    );
    assert!(!running.get());
    assert!(cold::idle(&dc));
    assert_eq!(dc.read(DC_INT_ENABLE), 1);
    video::stop(&mut left, &mut right, &clock, MODE).unwrap();
    let mut lp = Commands::new(&mut left, &mut right, &clock).unwrap();
    panel.sleep(&mut lp).unwrap();
    panel.power_off_after_video_stop().unwrap();
    assert!(gpio.high.borrow().is_empty());
    assert!(!bus.ldo2_on);
    assert_eq!(device.brightness, 0);
}

#[test]
#[ignore = "the ARM32 display head requires a low static address"]
fn cold_pair_shows_a_pattern_and_releases_it_only_after_darkness() {
    use k0::drivers::display::tegra::{pattern, startup::Resources};
    use panel::first_frame::{Display, Error};
    use std::sync::Mutex;
    const PIXELS: usize = 512 * 256;
    #[repr(align(256))]
    struct Surface([u32; PIXELS]);
    static PIXEL_RAM: Mutex<Surface> = Mutex::new(Surface([0; PIXELS]));
    let mut surface = PIXEL_RAM.lock().unwrap();
    for stuck in [false, true] {
        let timer = Clock::default();
        let mut car = startup::Bank::cold();
        let mut pads = startup::Bank::default();
        let mut owner = startup::Owner(true);
        let mut resources = Resources {
            clocks: &mut car,
            misc: &mut pads,
            owner: &mut owner,
        };
        let mut gpio = Gpio::default();
        let mut bus = Supplies::default();
        let grants = bus.grants();
        let mut pmic = Palmas::new(&mut bus, &timer, grants.requirements());
        let mut power = panel::Power::from_idle(&mut gpio, &Mux::Driven, &mut pmic, MODEL).unwrap();
        let (mut lines, gate) = power.split();
        let mut head = Head::default();
        let mut left = DsiHost::reset();
        let mut right = DsiHost::reset();
        left.allow_video();
        right.allow_video();
        let ready = resources
            .prepare(&head, &left, &right, &timer, 214_824_000, TIMING)
            .unwrap();
        let mut calibration = MipiCalibration::default();
        let display = Display {
            head: &mut head,
            left: &mut left,
            right: &mut right,
            calibration: &mut calibration,
            timer: &timer,
            mode: MODE,
            ready,
        };
        let frame = pattern(&mut surface.0).unwrap();
        let mut device = Device::new(Timeline::default());
        device.stuck = stuck;
        let mut light = gate.bind(&mut device, &timer);
        let seen = Cell::new(false);
        let outcome = display.exercise(
            &mut lines,
            &mut light,
            Pwm::HeldHigh,
            &frame,
            || {
                seen.set(true);
                true
            },
            |e| panic!("unresolved hardware {e:?}"),
        );
        assert!(seen.get());
        assert_eq!(
            outcome,
            if stuck {
                Err(Error::Frame(cold::Error::LightUnconfirmed))
            } else {
                Ok(())
            }
        );
        assert_eq!(calibration.starts.get(), 2); // Independent groups A and B.
        for host in [&left, &right] {
            host.expect_packets(&dsi::PANEL_CYCLE);
        }
        assert!(cold::idle(&head));
        assert_eq!(device.brightness, 0);
        assert!(gpio.high.borrow().is_empty());
        assert!(!bus.ldo2_on);
        surface.0.fill(0);
    }
}
