//! Tegra packet register model with a persistent downstream TPS65913.
use super::*;
use k0::drivers::{
    Registers,
    i2c::{
        Bus,
        tegra::{Controller, Error},
    },
    pmic::palmas,
};

const CONFIG: usize = 0x00;
const SLAVE: usize = 0x20;
const TX: usize = 0x50;
const RX: usize = 0x54;
const FIFO_STATUS: usize = 0x60;
const INTERRUPT: usize = 0x68;
const LOAD: usize = 0x8c;
const EMPTY: u32 = 8 << 4;
const COMPLETE: u32 = 1 << 6;
const NO_ACK: u32 = 1 << 3;
const RESTART: u32 = 1 << 16;
const NOTIFY: u32 = 1 << 17;
const READ: u32 = 1 << 19;
const PMU_ID: u8 = 4;
const HEADER: u32 = (1 << 16) | ((PMU_ID as u32) << 12) | (1 << 4);

struct PacketBank {
    regs: [Cell<u32>; LOAD / 4 + 1],
    words: RefCell<Vec<u32>>,
}

impl Default for PacketBank {
    fn default() -> Self {
        Self {
            regs: core::array::from_fn(|_| Cell::new(0)),
            words: RefCell::default(),
        }
    }
}

struct Port<D> {
    bank: PacketBank,
    chip: RefCell<D>,
    inject: Rc<Cell<Option<Preflight>>>,
    reads_since_reset: Cell<usize>,
    resets: usize,
    deny_first_reset: bool,
}

impl<D: Bus<Error = ()>> Registers for Port<D> {
    fn read(&self, offset: usize) -> u32 {
        // idle() reads INT_MASK once in preflight and once after each transfer.
        const INT_MASK: usize = 0x64;
        if offset == INT_MASK
            && let Some(mut pending) = self.inject.take()
        {
            if pending.skip == 0 {
                self.set(pending.register, pending.value);
            } else {
                pending.skip -= 1;
                self.inject.set(Some(pending));
            }
        }
        if offset == RX {
            self.set(FIFO_STATUS, EMPTY);
        }
        self.bank.regs[offset / 4].get()
    }
    fn write(&self, offset: usize, value: u32) {
        match offset {
            TX => self.queue(value),
            CONFIG | SLAVE => self.set(offset, value),
            INTERRUPT => self.set(offset, self.read(offset) & !value),
            LOAD => assert_eq!(value, 1),
            _ => panic!("unexpected controller register"),
        }
    }
}

impl<D: Bus<Error = ()>> Port<D> {
    fn set(&self, offset: usize, value: u32) {
        self.bank.regs[offset / 4].set(value)
    }
    fn restore(&mut self, _: &Clock) -> Result<(), Error> {
        self.resets += 1;
        if self.deny_first_reset && self.resets == 1 {
            return Err(Error::Timeout);
        }
        self.bank = PacketBank::default();
        self.set(FIFO_STATUS, EMPTY);
        self.reads_since_reset.set(0);
        Ok(())
    }
    fn queue(&self, value: u32) {
        let mut words = self.bank.words.borrow_mut();
        words.push(value);
        if words.len() < 4 {
            return;
        }
        assert_eq!(words[0], HEADER);
        let device = (words[2] as u8) >> 1;
        let address = u32::from(device) << 1;
        let register = words[3] as u8;
        if words[2] & RESTART != 0 {
            if words.len() < 7 {
                return;
            }
            assert_eq!(
                words[..],
                [
                    HEADER,
                    0,
                    address | RESTART,
                    u32::from(register),
                    HEADER,
                    0,
                    address | READ | NOTIFY
                ]
            );
            self.reads_since_reset.set(self.reads_since_reset.get() + 1);
            let value = self.chip.borrow_mut().read(device, register).unwrap();
            self.set(RX, u32::from(value));
            self.set(FIFO_STATUS, EMPTY | 1);
            self.set(INTERRUPT, COMPLETE);
        } else {
            assert_eq!(words[..3], [HEADER, 1, address | NOTIFY]);
            assert!(
                self.reads_since_reset.get() > 0,
                "write without a fresh read"
            );
            let result = self
                .chip
                .borrow_mut()
                .write(device, register, (words[3] >> 8) as u8);
            self.set(INTERRUPT, if result.is_err() { NO_ACK } else { COMPLETE });
        }
        words.clear();
    }
}

#[test]
fn nack_retains_the_same_pmic_owner_across_controller_reset() {
    for (profile, rail, on, off) in [
        (MODEL, Rail::Ldo2, EnableLdo2, DisableLdo2),
        (SWITCH, Rail::Gpio4, SetGpio4, ClearGpio4),
    ] {
        for failure in [Failure::RejectWrite, Failure::LoseAck] {
            for operation in [on, off] {
                for deny_first_reset in [false, true] {
                    let clock = Clock::default();
                    let mut gpio = Gpio::default();
                    let mut port = Port {
                        inject: Rc::default(),
                        bank: PacketBank::default(),
                        chip: RefCell::new(FaultBus::new(operation, failure)),
                        reads_since_reset: Cell::new(0),
                        resets: 0,
                        deny_first_reset,
                    };
                    port.set(FIFO_STATUS, EMPTY);
                    let access = port.chip.borrow().chip.grants();
                    let mut controller = Controller::prepare(&mut port, &clock, PMU_ID)
                        .unwrap()
                        .with_recovery(Port::restore);
                    let mut pmic = Palmas::new(&mut controller, &clock, access.requirements());
                    let mut supplies =
                        panel::Power::from_idle(&mut gpio, &Mux::Driven, &mut pmic, profile)
                            .unwrap();
                    let (mut lines, _) = supplies.split();
                    let cause =
                        panel::Error::Pmic(rail, palmas::Error::Bus(Error::Transfer(NO_ACK)));
                    let pending = match lq079l1sx01::power_on(&mut lines, &clock) {
                        Ok(panel) => {
                            assert_eq!(operation, off);
                            let error = panel.power_off_after_video_stop().unwrap_err();
                            assert_eq!(error.failed, Fault::Release(Line::Iovcc, cause));
                            Some(error)
                        }
                        Err(error) => {
                            assert_eq!(operation, on);
                            assert_eq!(error.failed, Fault::Enable(Line::Iovcc, cause));
                            assert_eq!(error.rollback.is_some(), deny_first_reset);
                            error.rollback
                        }
                    };
                    if let Some(mut pending) = pending {
                        if operation == off && deny_first_reset {
                            pending = pending.retry().unwrap_err();
                        }
                        if deny_first_reset {
                            assert_eq!(
                                pending.failed,
                                Fault::Release(
                                    Line::Iovcc,
                                    panel::Error::Pmic(rail, palmas::Error::Bus(Error::Timeout))
                                )
                            );
                        }
                        pending.retry().unwrap();
                    }
                    assert_eq!(port.resets, 1 + usize::from(deny_first_reset));
                    let chip = port.chip.into_inner();
                    assert!(chip.pending.is_none());
                    assert!(!chip.chip.ldo2_on && !chip.chip.gpio4_high);
                    if failure == Failure::RejectWrite && operation == on {
                        assert!(chip.chip.writes.is_empty());
                    } else {
                        assert_eq!(chip.chip.writes, [on, off]);
                    }
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Preflight {
    skip: usize,
    register: usize,
    value: u32,
}

fn port<D: Bus<Error = ()>>(device: D) -> Port<D> {
    let port = Port {
        bank: PacketBank::default(),
        chip: RefCell::new(device),
        reads_since_reset: Cell::new(0),
        resets: 0,
        deny_first_reset: false,
        inject: Rc::default(),
    };
    port.set(FIFO_STATUS, EMPTY);
    port
}

#[test]
fn recover_preflight_faults_before_read_or_write_without_losing_ldo2() {
    const STATUS: usize = 0x1c;
    const BUSY: u32 = 1 << 8;
    // The state and drive checks each read VSEL, three assignments and CTRL.
    const BEFORE_WRITE: usize = 2 * 2 * 5;
    for (register, value) in [
        (STATUS, BUSY),
        (INTERRUPT, NO_ACK),
        (FIFO_STATUS, EMPTY | 1),
    ] {
        for skip in [0, BEFORE_WRITE] {
            let clock = Clock::default();
            let mut gpio = Gpio::default();
            let chip = Supplies::default();
            let access = chip.grants();
            let mut port = port(chip);
            let fault = port.inject.clone();
            let mut controller = Controller::prepare(&mut port, &clock, PMU_ID)
                .unwrap()
                .with_recovery(Port::restore);
            let mut pmic = Palmas::new(&mut controller, &clock, access.requirements());
            let mut power =
                panel::Power::from_idle(&mut gpio, &Mux::Driven, &mut pmic, MODEL).unwrap();
            let (mut lines, _) = power.split();
            let panel = lq079l1sx01::power_on(&mut lines, &clock).unwrap();
            fault.set(Some(Preflight {
                skip,
                register,
                value,
            }));
            let pending = panel.power_off_after_video_stop().unwrap_err();
            assert_eq!(
                pending.failed,
                Fault::Release(
                    Line::Iovcc,
                    panel::Error::Pmic(Rail::Ldo2, palmas::Error::Bus(Error::NotReady))
                )
            );
            pending.retry().unwrap();
            assert_eq!(port.resets, 1);
            assert_eq!(port.chip.into_inner().writes, [EnableLdo2, DisableLdo2]);
        }
    }
}

#[test]
fn failed_brightness_write_uses_a_fresh_read_before_blank() {
    use k0::drivers::{backlight::lp8556, display::tegra::cold};
    for failure in [Failure::RejectWrite, Failure::LoseAck] {
        let clock = Clock::default();
        let mut gpio = Gpio::default();
        let mut chip = Supplies::default();
        let access = chip.grants();
        let mut pmic = Palmas::new(&mut chip, &clock, access.requirements());
        let mut power = panel::Power::from_idle(&mut gpio, &Mux::Driven, &mut pmic, MODEL).unwrap();
        let (mut lines, gate) = power.split();
        let panel = lq079l1sx01::power_on(&mut lines, &clock).unwrap();
        let log = Timeline::default();
        let mut device = backlight::Device::new(log.clone());
        device.nack = Some(failure);
        let mut port = port(device);
        let mut controller = Controller::prepare(&mut port, &clock, PMU_ID)
            .unwrap()
            .with_recovery(Port::restore);
        let mut session = gate.bind(&mut controller, &clock);
        let dc = backlight::FrameEvents::default();
        let result = cold::after_frame(&dc, &clock, |frame| {
            session.on_frame(frame, Pwm::HeldHigh, || panic!())
        })
        .unwrap();
        assert!(matches!(result, Light::Unknown));
        assert_eq!(
            session.failure,
            Some(panel::backlight::Fault::Enable(lp8556::StartError {
                failed: lp8556::Fault::Bus(Error::Transfer(NO_ACK)),
                cleanup: lp8556::Cleanup::ConfirmedZero
            }))
        );
        session.retry_off().unwrap();
        panel.power_off_after_video_stop().unwrap();
        assert_eq!(port.resets, 1);
        assert_eq!(port.chip.into_inner().brightness, 0);
        if failure == Failure::LoseAck {
            log.expect(&[Event::Brightness(31), Event::Brightness(0)]);
        } else {
            log.expect(&[Event::Brightness(31)]);
        }
    }
}
