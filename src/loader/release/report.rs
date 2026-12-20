//! K0BR v1. Only authenticated plan fields may identify a requested kit.
use crate::config::request::{Profile, RESULT_SIZE};
use sha2::{Digest, Sha256};

type Hash = [u8; 32];
pub type Bytes = [u8; RESULT_SIZE];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Role {
    Embedded = 0,
    Working = 1,
    Trial = 2,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Reason {
    Normal = 0,
    Override = 1,
    Plan = 2,
    Media = 3,
    InvalidTrial = 4,
    InvalidWorking = 5,
    Unavailable = 6,
    Exhausted = 7,
    Watchdog = 8,
    Commit = 9,
}

/// The port must establish this mapping before requesting a v1 report.
#[derive(Clone, Copy)]
#[repr(u8)]
pub enum KitSource {
    EmmcApp = 1,
}

pub struct Report {
    bytes: Bytes,
    source: Option<KitSource>,
}
impl Report {
    pub fn new(profile: Profile, source: Option<KitSource>) -> Self {
        let mut bytes = [0; RESULT_SIZE];
        bytes[..5].copy_from_slice(b"K0BR\x01");
        bytes[7] = Reason::Media as u8;
        bytes[82] = profile as u8;
        Self { bytes, source }
    }

    pub(super) fn requested(&mut self, plan: &[u8; super::plan::SIZE], role: Role, kit: Hash) {
        self.bytes[8..16].copy_from_slice(&plan[8..16]);
        self.bytes[8..16].reverse();
        self.bytes[48..80].copy_from_slice(&Sha256::digest(plan));
        self.bytes[81] = plan[17];
        self.bytes[83] = role as u8;
        self.bytes[88..120].copy_from_slice(&kit);
    }
    pub fn transport_error(&mut self) {
        if self.bytes[7] != Reason::Commit as u8 {
            self.reason(Reason::Media);
        }
    }

    pub fn reason(&mut self, reason: Reason) {
        self.bytes[7] = reason as u8;
    }

    fn encode(&self, source: u8, role: Role, digest: Hash) -> Bytes {
        let mut out = self.bytes;
        out[5] = source;
        out[6] = role as u8;
        out[16..48].copy_from_slice(&digest);
        out
    }

    pub fn embedded(&self, kernel: &[u8]) -> Bytes {
        const EMBEDDED_LNX: u8 = 2;
        self.encode(EMBEDDED_LNX, Role::Embedded, Sha256::digest(kernel).into())
    }

    pub(super) fn pending(&self, hash: Hash, watchdog_ms: u32) -> Option<Bytes> {
        let mut bytes = self.kit(Role::Trial, hash)?;
        bytes[80] = 1;
        bytes[84..88].copy_from_slice(&watchdog_ms.to_be_bytes());
        Some(bytes)
    }

    pub(super) fn kit(&self, role: Role, hash: Hash) -> Option<Bytes> {
        self.source
            .map(|source| self.encode(source as u8, role, hash))
    }
}
