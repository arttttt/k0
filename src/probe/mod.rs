#[cfg(feature = "verify")]
use crate::config::request::{CELL_BYTES, DIGEST_BYTES, VERIFY_BYTES};
use crate::config::request::{SLOT_BYTES, TRACE_BYTES};

#[cfg(feature = "display")]
pub mod display;
#[cfg(feature = "app-profile")]
pub mod profile;
#[cfg(feature = "ram-bench")]
pub mod ram;
#[cfg(feature = "stage")]
pub mod stage;
#[cfg(feature = "storage")]
pub mod storage;

#[cfg(feature = "verify")]
#[repr(u32)]
pub enum ReleaseStep {
    Requested = 1,
    Downloaded = 2,
    Verified = 3,
    TreeReady = 4,
}

/// Fixed-width diagnostic output shared with the USB test init.
pub struct Trace<'a>(&'a mut [u8; TRACE_BYTES]);

impl<'a> Trace<'a> {
    pub fn start(buffer: &'a mut [u8; TRACE_BYTES], clocks: [u32; 6], now: u32) -> Self {
        let mut trace = Self(buffer);
        trace.record_many(0, clocks);
        trace.record(6, now);
        trace
    }

    pub fn after_display(&mut self, now: u32) {
        self.record(20, now);
    }

    #[cfg(feature = "ext4")]
    pub fn stack_used(&mut self, bytes: u32) {
        if self.0[32 * SLOT_BYTES] != b'-' {
            self.record(33, bytes);
        }
    }

    #[cfg(feature = "stage")]
    pub fn after_hash(&mut self, now: u32) {
        self.record(34, now);
    }

    #[cfg(feature = "verify")]
    pub fn verified(
        &mut self,
        out: &mut [u8; VERIFY_BYTES],
        digest: &[u8; DIGEST_BYTES],
        tree: u32,
        length: u32,
        now: u32,
    ) {
        let (hash, location) = out.split_at_mut(DIGEST_BYTES);
        let (address, size) = location.split_at_mut(CELL_BYTES);
        hash.copy_from_slice(digest);
        address.copy_from_slice(&tree.to_be_bytes());
        size.copy_from_slice(&length.to_be_bytes());
        self.after_hash(now);
        self.release_progress(ReleaseStep::TreeReady);
    }

    #[cfg(feature = "verify")]
    pub fn release_progress(&mut self, phase: ReleaseStep) {
        self.record(39, phase as u32);
    }

    #[cfg(feature = "verify")]
    pub fn firmware_args(&mut self, args: crate::config::firmware::BootArgsInfo) {
        use crate::config::firmware::BootArgsStatus;
        let status = match args.status {
            BootArgsStatus::Absent => 0,
            BootArgsStatus::Valid => 1,
            BootArgsStatus::Duplicate => 2,
            // The original trace reserved 3 for a missing final NUL.
            BootArgsStatus::NonzeroPadding => 4,
            BootArgsStatus::InvalidText => 5,
        };
        self.record_many(35, [status, args.property_bytes, args.text_bytes]);
    }

    fn record_many<const N: usize>(&mut self, start: usize, values: [u32; N]) {
        for (i, value) in values.into_iter().enumerate() {
            self.record(start + i, value);
        }
    }

    fn record(&mut self, slot: usize, mut value: u32) {
        let p = &mut self.0[slot * SLOT_BYTES..][..SLOT_BYTES];
        for byte in &mut p[..SLOT_BYTES - 1] {
            let digit = (value >> 28) as u8;
            *byte = if digit < 10 {
                b'0' + digit
            } else {
                b'a' + (digit - 10)
            };
            value <<= 4;
        }
        p[SLOT_BYTES - 1] = b' ';
    }
}
