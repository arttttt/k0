//! Split one contiguous RAM window into the banks that Linux receives.
//! Sizes and addresses are in MiB, so a bank above 4 GiB also fits in 32 bits.
use core::iter::once;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Bank {
    pub size_mib: u32,
    pub start_mib: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Banks {
    pub low: Bank,
    pub high: Option<Bank>,
}

impl Banks {
    /// Compare the number, the order and the values.
    pub fn matches(&self, found: &[Bank]) -> bool {
        found.iter().copied().eq(once(self.low).chain(self.high))
    }
}

pub struct Geometry {
    pub window: Bank,
    /// RAM from this address on forms the high bank.
    pub boundary_mib: u32,
    /// Size of the area that the firmware keeps at the top of the low bank.
    pub reserved_mib: u32,
}

impl Geometry {
    /// None if the low bank would be empty or an address does not fit.
    pub fn banks(&self) -> Option<Banks> {
        let Bank {
            size_mib,
            start_mib,
        } = self.window;
        let end = start_mib.checked_add(size_mib)?;
        let low_end = end.min(self.boundary_mib);
        let low = low_end
            .checked_sub(start_mib)?
            .checked_sub(self.reserved_mib)
            .filter(|&size| size != 0)?;
        let high = end - low_end;
        Some(Banks {
            low: Bank {
                size_mib: low,
                start_mib,
            },
            high: (high != 0).then_some(Bank {
                size_mib: high,
                start_mib: low_end,
            }),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bank(size_mib: u32, start_mib: u32) -> Bank {
        Bank {
            size_mib,
            start_mib,
        }
    }

    fn split(size_mib: u32, start_mib: u32) -> Option<Banks> {
        let geometry = Geometry {
            window: bank(size_mib, start_mib),
            boundary_mib: 100,
            reserved_mib: 10,
        };
        geometry.banks()
    }

    #[test]
    fn splits_a_window_at_the_boundary() {
        let one = |size| Some((bank(size, 60), None));
        let two = |high| Some((bank(30, 60), Some(bank(high, 100))));
        for (size, expected) in [
            (0, None),
            (10, None),
            (11, one(1)),
            (40, one(30)),
            (41, two(1)),
            (u32::MAX - 60, two(u32::MAX - 100)),
            (u32::MAX - 59, None),
        ] {
            let found = split(size, 60).map(|banks| (banks.low, banks.high));
            assert_eq!(found, expected, "{size}");
        }
        assert_eq!(split(50, 100), None);
        assert_eq!(split(50, 101), None);
    }

    #[test]
    fn matches_only_the_complete_ordered_list() {
        let (low, high) = (bank(30, 60), bank(5, 100));
        let one = split(40, 60).unwrap();
        let two = split(45, 60).unwrap();
        assert!(one.matches(&[low]) && two.matches(&[low, high]));
        for list in [
            &[][..],
            &[high],
            &[high, low],
            &[low, low],
            &[low, high, high],
        ] {
            assert!(!one.matches(list) && !two.matches(list), "{list:?}");
        }
        assert!(!one.matches(&[low, high]) && !two.matches(&[low]));
        assert!(!two.matches(&[low, bank(6, 100)]) && !two.matches(&[low, bank(5, 101)]));
    }
}
