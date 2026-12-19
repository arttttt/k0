//! Exercise DSI preparation against the same register models as the panel cycle.
use super::{CALIBRATION_US, Clock, Event::DelayUs, HOST_SETTLE_US, TIMING, dsi::*};
use k0::drivers::{
    Registers,
    display::tegra::{
        command::Link,
        prepare::{Error, Timing, TimingConfig, commands},
    },
};

#[test]
fn both_calibrated_hosts_can_send_a_command() {
    let mut mipi = MipiCalibration::default();
    let mut left = DsiHost::reset();
    let mut right = DsiHost::reset();
    let clock = Clock::default();
    let timing = Timing::new(TIMING).unwrap();
    let mut pair = commands(&mut mipi, &mut left, &mut right, &clock, timing).unwrap();
    const SLEEP_OUT: u8 = 0x11;
    pair.write(SLEEP_OUT, None).unwrap();
    clock.events.expect(&[
        DelayUs(CALIBRATION_US),
        DelayUs(CALIBRATION_US),
        DelayUs(HOST_SETTLE_US),
        DelayUs(HOST_SETTLE_US),
    ]);
    assert_eq!(mipi.starts.get(), 2);

    // Golden register words for the nominal 60 Hz mode and R24.1 PR_TO.
    for host in [left, right] {
        assert_eq!(host.read(PHY_TIMING_0), 0x0706_0704);
        assert_eq!(host.read(PHY_TIMING_1), 0x040a_0f03);
        assert_eq!(host.read(PHY_TIMING_2), 0x0003_00ff);
        assert_eq!(host.read(BTA_TIMING), 0x0012_070e);
        assert_eq!(host.read(TIMEOUT_0), 0x2000_0a3e);
        assert_eq!(host.read(TIMEOUT_1), 0x2000_2000);
        assert_eq!(host.read(WR_DATA), EXIT_SLEEP);
        host.expect_packets(&[EXIT_SLEEP]);
    }
}

#[test]
fn invalid_timing_is_rejected_before_hardware_access() {
    assert!(Timing::new(TIMING).is_some());
    for invalid in [
        // Fewer than 512 byte clocks per frame, and a period rounded to zero.
        TimingConfig {
            bytes_per_second: 1,
            ..TIMING
        },
        TimingConfig {
            bits_per_second: 3_000_000_000,
            ..TIMING
        },
        TimingConfig {
            bytes_per_second: 0,
            ..TIMING
        },
        TimingConfig {
            bytes_per_second: u32::MAX,
            ..TIMING
        },
        TimingConfig {
            bits_per_second: TIMING.bytes_per_second * 8 - 1,
            ..TIMING
        },
        TimingConfig {
            refresh_hz: 0,
            ..TIMING
        },
        TimingConfig {
            refresh_hz: 1,
            ..TIMING
        }, // Frame timeout overflows.
        TimingConfig {
            reset_timeout_ticks: 0,
            ..TIMING
        },
        // Four-nanosecond bit period cannot encode CLKPRE.
        TimingConfig {
            bytes_per_second: 30_000_000,
            bits_per_second: 240_000_000,
            ..TIMING
        },
    ] {
        assert!(Timing::new(invalid).is_none(), "{invalid:?}");
    }
}

#[test]
fn active_second_host_prevents_even_calibration() {
    let mut mipi = MipiCalibration::default();
    let mut left = DsiHost::default();
    let mut right = DsiHost::streaming();
    let clock = Clock::default();
    let timing = Timing::new(TIMING).unwrap();
    let err = commands(&mut mipi, &mut left, &mut right, &clock, timing).err();
    assert_eq!(err, Some(Error::Active(Link::B)));
    assert_eq!(
        mipi.writes.get() + left.writes.get() + right.writes.get(),
        0
    );
}

#[test]
fn partial_failures_never_publish_the_pair_or_send_packets() {
    use HostFault::{Busy, DropWrite};
    for (fault, expected) in [
        (DropWrite(PHY_TIMING_2), Error::Timing(Link::B)),
        (DropWrite(POWER), Error::Power(Link::B)),
        (DropWrite(HOST_CONTROL), Error::Control(Link::B)),
        (DropWrite(CONTROL), Error::Control(Link::B)),
        (Busy, Error::Idle(Link::B)),
    ] {
        let mut mipi = MipiCalibration::default();
        let mut left = DsiHost::default();
        let mut right = DsiHost::faulty(fault);
        let clock = Clock::default();
        let timing = Timing::new(TIMING).unwrap();
        let err = commands(&mut mipi, &mut left, &mut right, &clock, timing).err();
        assert_eq!(err, Some(expected));
        if fault == DropWrite(PHY_TIMING_2) {
            assert_eq!(left.read(POWER), 0);
        }
        for host in [left, right] {
            assert_eq!(host.read(WR_DATA), 0);
            host.expect_packets(&[]);
        }
    }
}
