//! Durable trial protocol. Only a test device implements StateIo. No
//! physical card or filesystem acquires write access through this module.
use super::{Policy, plan};
use crate::storage::{Block, ReadBlocks, crc32, gpt};

pub mod app;

/// A single write to a sector selected by the validated state protocol.
/// The media adapter cannot construct an operation or change its destination.
pub struct Write<'a> {
    sector: u32,
    bytes: &'a Block,
}

impl Write<'_> {
    pub fn sector(&self) -> u32 {
        self.sector
    }
    pub fn bytes(&self) -> &Block {
        self.bytes
    }
}

pub trait StateIo: ReadBlocks {
    fn write_record(&mut self, op: Write<'_>) -> Result<(), Self::Error>;
    /// Complete all media writes, including the volatile device cache.
    fn flush(&mut self) -> Result<(), Self::Error>;
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error<E> {
    Partition(gpt::Error<E>),
    Geometry,
    Read(E),
    Write(E),
    Flush(E),
    Readback,
    Stale,
    Arm,
}

type Digest = [u8; 32];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Kit {
    pub archive: Digest,
    pub descriptor: Digest,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Binding {
    generation: u64,
    limit: u8,
    plan: Digest,
    trial: Kit,
}
impl Binding {
    pub fn from_plan(
        bytes: &[u8; plan::SIZE],
        policy: &Policy<'_>,
        partition: &str,
    ) -> Option<Self> {
        Self::verified(&plan::verify(bytes, policy, partition)?)
    }

    fn verified(plan: &plan::Plan<'_>) -> Option<Self> {
        let (archive, descriptor) = plan.automatic()?;
        Some(Self {
            generation: plan.generation(),
            limit: plan.limit(),
            plan: plan.digest(),
            trial: Kit {
                archive,
                descriptor,
            },
        })
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Record {
    binding: Binding,
    spent: u8,
    confirmed: bool,
}
mod field {
    use core::ops::{Range, RangeFrom, RangeTo};
    pub const SPENT: usize = 17;
    pub const CONFIRMED: usize = 18;
    pub const MAGIC: RangeTo<usize> = ..8;
    pub const GENERATION: Range<usize> = 8..16;
    pub const STATE: Range<usize> = 16..19;
    pub const PLAN: Range<usize> = 24..56;
    pub const ARCHIVE: Range<usize> = 56..88;
    pub const MANIFEST: Range<usize> = 88..120;
    pub const SEQUENCE: Range<usize> = 120..128;
    pub const PAYLOAD: RangeTo<usize> = ..508;
    pub const CRC: RangeFrom<usize> = 508..;
}
impl Record {
    fn encode(self) -> Block {
        self.encode_layout(b"K0TRY\x01\0\0", 0)
    }
    fn encode_layout(self, magic: &[u8; 8], sequence: u64) -> Block {
        let mut bytes = [0; 512];
        bytes[field::MAGIC].copy_from_slice(magic);
        bytes[field::GENERATION].copy_from_slice(&self.binding.generation.to_le_bytes());
        bytes[field::STATE].copy_from_slice(&[
            self.binding.limit,
            self.spent,
            u8::from(self.confirmed),
        ]);
        bytes[field::PLAN].copy_from_slice(&self.binding.plan);
        bytes[field::ARCHIVE].copy_from_slice(&self.binding.trial.archive);
        bytes[field::MANIFEST].copy_from_slice(&self.binding.trial.descriptor);
        bytes[field::SEQUENCE].copy_from_slice(&sequence.to_le_bytes());
        let crc = !crc32(!0, &bytes[field::PAYLOAD]);
        bytes[field::CRC].copy_from_slice(&crc.to_le_bytes());
        bytes
    }
    fn decode(bytes: &Block, binding: Binding) -> Option<Self> {
        let record = Self {
            binding,
            spent: bytes[field::SPENT],
            confirmed: bytes[field::CONFIRMED] == 1,
        };
        (record.spent <= binding.limit
            && (!record.confirmed || record.spent > 0)
            && record.encode() == *bytes)
            .then_some(record)
    }
}
#[derive(Debug, PartialEq, Eq)]
pub enum Choice {
    Working,
    Trial(Ticket),
    Confirmed,
}
#[derive(Debug, PartialEq, Eq)]
pub struct Ticket(Record);
impl Ticket {
    /// This property is emitted only for an unconfirmed trial.
    pub fn chosen(&self) -> [u8; 41] {
        let mut bytes = [0; 41];
        bytes[..32].copy_from_slice(&self.0.binding.plan);
        bytes[32..40].copy_from_slice(&self.0.binding.generation.to_be_bytes());
        bytes[40] = self.0.spent;
        bytes
    }
}

/// Implement only on a disk with an exclusive raw state partition.
/// Its label is fixed by the disk model, never by a boot request.
pub trait DedicatedState: StateIo {
    const STATE_LABEL: &'static str;
}

pub struct Store<'a, D> {
    disk: &'a mut D,
    sectors: [u32; 2],
    binding: Binding,
}
impl<'a, D: DedicatedState> Store<'a, D> {
    /// The model supplies a dedicated partition outside the kit filesystem.
    pub fn open(disk: &'a mut D, binding: Binding) -> Result<Self, Error<D::Error>> {
        let part = gpt::open(disk, D::STATE_LABEL).map_err(Error::Partition)?;
        if part.sectors() < 2 {
            return Err(Error::Geometry);
        }
        let start = part.start();
        let end = start
            .checked_add(part.sectors() - 1)
            .ok_or(Error::Geometry)?;
        Ok(Self {
            disk,
            sectors: [start, end],
            binding,
        })
    }
    fn load(&mut self) -> Result<Option<Record>, Error<D::Error>> {
        let mut copies = [[0; 512]; 2];
        for (lba, data) in self.sectors.into_iter().zip(&mut copies) {
            self.disk.read(lba, data).map_err(Error::Read)?;
        }
        Ok(if copies[0] == copies[1] {
            Record::decode(&copies[0], self.binding)
        } else {
            None
        })
    }
    fn commit(&mut self, record: Record) -> Result<(), Error<D::Error>> {
        let data = record.encode();
        for lba in self.sectors {
            self.disk
                .write_record(Write {
                    sector: lba,
                    bytes: &data,
                })
                .map_err(Error::Write)?;
            self.disk.flush().map_err(Error::Flush)?;
        }
        if self.load()? != Some(record) {
            return Err(Error::Readback);
        }
        Ok(())
    }
    /// Installer only. A boot never creates or repairs missing state.
    pub fn initialize_new_generation(&mut self) -> Result<(), Error<D::Error>> {
        let mut bytes = [0; 512];
        for lba in self.sectors {
            self.disk.read(lba, &mut bytes).map_err(Error::Read)?;
            if bytes != [0; 512] {
                return Err(Error::Stale);
            }
        }
        self.commit(Record {
            binding: self.binding,
            spent: 0,
            confirmed: false,
        })
    }

    /// The caller supplies digests only after a full verification. Any
    /// error requires independent recovery, never a repeated debit loop.
    pub fn select(
        &mut self,
        verified: Option<Kit>,
        watchdog_ready: bool,
        arm: impl FnOnce() -> bool,
    ) -> Result<Choice, Error<D::Error>> {
        if verified != Some(self.binding.trial) {
            return Ok(Choice::Working);
        }
        let Some(mut record) = self.load()? else {
            return Ok(Choice::Working);
        };
        if record.confirmed {
            return Ok(Choice::Confirmed);
        }
        if !watchdog_ready || record.spent >= self.binding.limit {
            return Ok(Choice::Working);
        }
        record.spent += 1;
        self.commit(record)?;
        if !arm() {
            return Err(Error::Arm);
        }
        Ok(Choice::Trial(Ticket(record)))
    }

    pub fn confirm(
        &mut self,
        chosen: &[u8],
        running: Kit,
        healthy_before_deadline: bool,
    ) -> Result<(), Error<D::Error>> {
        let Some(mut record) = self.load()? else {
            return Err(Error::Stale);
        };
        if !healthy_before_deadline
            || record.confirmed
            || record.spent == 0
            || running != self.binding.trial
            || chosen != Ticket(record).chosen()
        {
            return Err(Error::Stale);
        }
        record.confirmed = true;
        self.commit(record)
    }
}
#[cfg(test)]
mod tests;
