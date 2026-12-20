//! Elapsed time is measured from the initial trial, including suspend.
//! Once a deadline is missed, a live feeder cannot extend the budget.
pub struct Deadline {
    start: u32,
    limit_us: u32,
    stopped: bool,
}

impl Deadline {
    pub fn new(start: u32, limit_us: u32) -> Option<Self> {
        (1..=i32::MAX as u32).contains(&limit_us).then_some(Self {
            start,
            limit_us,
            stopped: false,
        })
    }

    pub fn may_service(&mut self, now: u32, suspended: bool) -> bool {
        self.stopped |= suspended || now.wrapping_sub(self.start) >= self.limit_us;
        !self.stopped
    }
}
#[cfg(feature = "wdt-probe")]
pub mod tegra124;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stall_suspend_and_wrap_do_not_renew_a_lease() {
        let mut d = Deadline::new(u32::MAX - 4, 10).unwrap();
        assert!(d.may_service(4, false));
        assert!(!d.may_service(5, false));
        assert!(!d.may_service(0, false));
        let mut d = Deadline::new(0, 100).unwrap();
        assert!(!d.may_service(1, true));
        assert!(!d.may_service(2, false));
    }
}
