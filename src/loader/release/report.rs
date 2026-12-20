//! Identity fields come from the authenticated plan. V2 records the requested
//! storage location independently of the payload actually entered.
use crate::{
    config::{request::Profile, source::BootSource},
    formats::k0br::{self, Medium, V1_SIZE, V2_SIZE},
};
use sha2::{Digest, Sha256};

type Hash = [u8; 32];

pub struct Bytes([u8; V2_SIZE]);
impl core::ops::Deref for Bytes {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        if self.0[4] == 1 {
            &self.0[..V1_SIZE]
        } else {
            &self.0
        }
    }
}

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

#[derive(Clone)]
pub struct Report {
    bytes: [u8; V2_SIZE],
    enabled: bool,
}

impl Report {
    pub fn disabled(profile: Profile) -> Self {
        let mut bytes = [0; V2_SIZE];
        bytes[..5].copy_from_slice(b"K0BR\x01");
        bytes[7] = Reason::Media as u8;
        bytes[82] = profile as u8;
        Self {
            bytes,
            enabled: false,
        }
    }

    /// The firmware reserves exactly one supported wire size. No truncation
    /// or implicit downgrade is allowed for unrepresentable v1 locations.
    pub fn for_source(
        profile: Profile,
        size: usize,
        medium: Medium,
        source: &BootSource<'_>,
    ) -> Option<Self> {
        let mut report = Self::disabled(profile);
        match size {
            V1_SIZE if k0br::legacy_source(medium, source.partition()) => {}
            V2_SIZE => {
                let name = source.partition().as_bytes();
                report.bytes[4] = 2;
                report.bytes[V1_SIZE] = medium as u8;
                report.bytes[V1_SIZE + 1] = name.len() as u8;
                report.bytes[V1_SIZE + 2..][..name.len()].copy_from_slice(name);
            }
            _ => return None,
        }
        report.enabled = true;
        Some(report)
    }

    pub(super) fn accepts(&self, partition: &str) -> bool {
        if !self.enabled {
            return true;
        }
        if self.bytes[4] == 1 {
            return k0br::legacy_source(Medium::Emmc, partition);
        }
        let len = self.bytes[V1_SIZE + 1] as usize;
        self.bytes[V1_SIZE + 2..][..len] == *partition.as_bytes()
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
        Bytes(out)
    }

    pub fn embedded(&self, kernel: &[u8]) -> Bytes {
        self.encode(
            k0br::EMBEDDED,
            Role::Embedded,
            Sha256::digest(kernel).into(),
        )
    }

    pub(super) fn pending(&self, hash: Hash, watchdog_ms: u32) -> Option<Bytes> {
        let mut bytes = self.kit(Role::Trial, hash)?;
        bytes.0[80] = 1;
        bytes.0[84..88].copy_from_slice(&watchdog_ms.to_be_bytes());
        Some(bytes)
    }

    pub(super) fn kit(&self, role: Role, hash: Hash) -> Option<Bytes> {
        self.enabled.then(|| self.encode(k0br::DISK, role, hash))
    }
}
