//! RAM banks that the firmware passes to Linux as `mem=` arguments.
//! Other arguments can hold private values, so they never leave this module.
#[cfg(feature = "ram-info")]
use super::firmware::{BootArgsStatus, scan_chosen};
use crate::boot::banks::{Bank, Banks};

pub const MAX_BANKS: usize = 4;

/// The first reason why the list of banks is not complete.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    Tree,
    NoArguments,
    RepeatedArguments,
    /// Not UTF-8, data after the NUL or an open quote.
    Text,
    Cut,
    NoBanks,
    Format,
    TooMany,
}

#[derive(Debug, Default)]
pub struct MemoryArguments {
    banks: [Bank; MAX_BANKS],
    count: usize,
    fault: Option<Fault>,
}

impl MemoryArguments {
    /// Take the command line from the firmware tree. See `parse` for `buffer`.
    #[cfg(feature = "ram-info")]
    pub fn read(tree: &[u8], buffer: usize) -> Self {
        match bootargs(tree) {
            Ok(text) => Self::parse(text, buffer),
            Err(fault) => Self {
                fault: Some(fault),
                ..Self::default()
            },
        }
    }

    /// `buffer` is the size of the firmware's command line buffer with the NUL.
    /// A line that fills it can have lost its end.
    pub fn parse(text: &[u8], buffer: usize) -> Self {
        let mut found = Self::default();
        found.fault = found.collect(text, buffer).err();
        found
    }

    /// True for a complete list with exactly these banks in this order.
    pub fn matches(&self, banks: &Banks) -> bool {
        self.fault.is_none() && banks.matches(self.banks())
    }

    /// Banks in the order of the command line, up to the first fault.
    pub fn banks(&self) -> &[Bank] {
        &self.banks[..self.count]
    }

    pub fn fault(&self) -> Option<Fault> {
        self.fault
    }

    fn collect(&mut self, text: &[u8], buffer: usize) -> Result<(), Fault> {
        if text.len().saturating_add(1) >= buffer {
            return Err(Fault::Cut);
        }
        // Linux keeps spaces inside double quotes in one argument.
        let mut quoted = false;
        let arguments = text.split(|&byte| {
            quoted ^= byte == b'"';
            !quoted && byte.is_ascii_whitespace()
        });
        for argument in arguments {
            if argument == b"--" {
                break;
            }
            // Linux also accepts quotes around the whole argument. Such a bank
            // must not go unnoticed. Its closing quote fails the format check.
            let argument = argument.strip_prefix(b"\"").unwrap_or(argument);
            let mut parts = argument.splitn(2, |&byte| byte == b'=');
            if parts.next() != Some(b"mem".as_slice()) {
                continue;
            }
            let found = parts.next().and_then(bank).ok_or(Fault::Format)?;
            *self.banks.get_mut(self.count).ok_or(Fault::TooMany)? = found;
            self.count += 1;
        }
        if quoted {
            return Err(Fault::Text);
        }
        if self.count == 0 {
            return Err(Fault::NoBanks);
        }
        Ok(())
    }
}

fn bank(value: &[u8]) -> Option<Bank> {
    let at = value.iter().position(|&byte| byte == b'@')?;
    Some(Bank {
        size_mib: mebibytes(&value[..at])?,
        start_mib: mebibytes(&value[at + 1..])?,
    })
}

/// Only the firmware's own form, a decimal number with the suffix `M`. It has
/// no leading zero, so the printed number repeats the argument exactly.
fn mebibytes(text: &[u8]) -> Option<u32> {
    let digits = text.strip_suffix(b"M")?;
    if matches!(digits, [] | [b'0', ..]) {
        return None;
    }
    digits.iter().try_fold(0u32, |value, &byte| {
        let digit = char::from(byte).to_digit(10)?;
        value.checked_mul(10)?.checked_add(digit)
    })
}

#[cfg(feature = "ram-info")]
fn bootargs(tree: &[u8]) -> Result<&[u8], Fault> {
    let chosen = scan_chosen(tree, |_, _, _| Some(())).ok_or(Fault::Tree)?;
    match chosen.args_info.status {
        BootArgsStatus::Absent => return Err(Fault::NoArguments),
        BootArgsStatus::Duplicate => return Err(Fault::RepeatedArguments),
        BootArgsStatus::NonzeroPadding | BootArgsStatus::InvalidText => return Err(Fault::Text),
        BootArgsStatus::Valid => {}
    }
    let text = chosen.args.and_then(|range| tree.get(range));
    text.ok_or(Fault::Tree)
}
