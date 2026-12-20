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
            0x98 if core::mem::take(&mut self.bad_rom) => 0,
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
        assert_eq!(device.brightness, 0);
        assert!(gpio.high.borrow().is_empty());
        assert!(!bus.ldo2_on);
    }
}
