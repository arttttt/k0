//! Identity fields come from the authenticated plan. V2 records the requested
//! storage location independently of the payload actually entered.
use crate::{
    config::{request::Profile, source::BootSource},
    formats::k0br::{self, Medium, V1_SIZE, V2_SIZE, field},
};
use sha2::{Digest, Sha256};

type Hash = [u8; 32];

pub struct Bytes([u8; V2_SIZE]);
impl core::ops::Deref for Bytes {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        if self.0[field::VERSION] == 1 {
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
    NeedsRecovery = 10,
}

#[derive(Clone)]
pub struct Report {
    bytes: [u8; V2_SIZE],
    enabled: bool,
}

impl Report {
    pub fn disabled(profile: Profile) -> Self {
        let mut bytes = [0; V2_SIZE];
        bytes[field::HEADER].copy_from_slice(b"K0BR\x01");
        bytes[field::REASON] = Reason::Media as u8;
        bytes[field::PROFILE] = profile as u8;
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
                report.bytes[field::VERSION] = 2;
                report.bytes[field::MEDIUM] = medium as u8;
                report.bytes[field::LABEL_SIZE] = name.len() as u8;
                report.bytes[field::LABEL..][..name.len()].copy_from_slice(name);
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
        if self.bytes[field::VERSION] == 1 {
            return k0br::legacy_source(Medium::Emmc, partition);
        }
        let len = self.bytes[field::LABEL_SIZE] as usize;
        self.bytes[field::LABEL..][..len] == *partition.as_bytes()
    }

    pub(super) fn requested(
        &mut self,
        generation: u64,
        digest: Hash,
        role: Role,
        kit: Hash,
        limit: u8,
    ) {
        self.bytes[field::GENERATION].copy_from_slice(&generation.to_be_bytes());
        self.bytes[field::PLAN].copy_from_slice(&digest);
        self.bytes[field::LIMIT] = limit;
        self.bytes[field::REQUESTED] = role as u8;
        self.bytes[field::REQUESTED_HASH].copy_from_slice(&kit);
    }
    pub fn transport_error(&mut self) {
        if self.bytes[field::REASON] != Reason::Commit as u8 {
            self.reason(Reason::Media);
        }
    }

    pub fn reason(&mut self, reason: Reason) {
        // Legacy readers only understand the original plan-unavailable code.
        self.bytes[field::REASON] = match (self.bytes[field::VERSION], reason) {
            (1, Reason::NeedsRecovery) => Reason::Plan,
            _ => reason,
        } as u8;
    }

    fn encode(&self, source: u8, role: Role, digest: Hash) -> Bytes {
        let mut out = self.bytes;
        out[field::SOURCE] = source;
        out[field::ROLE] = role as u8;
        out[field::ACTUAL].copy_from_slice(&digest);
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
        bytes.0[field::ATTEMPT] = 1;
        bytes.0[field::WATCHDOG_MS].copy_from_slice(&watchdog_ms.to_be_bytes());
        Some(bytes)
    }

    pub(super) fn kit(&self, role: Role, hash: Hash) -> Option<Bytes> {
        self.enabled.then(|| self.encode(k0br::DISK, role, hash))
    }
}
