use super::{SLOT_BYTES, Trace};
use crate::config::request::PartitionProbe;
use crate::drivers::mmc::{sdhci::Observation, tegra};
use crate::storage::{Block, ReadBlocks, gpt};

#[cfg(feature = "ext4")]
enum Report {
    Bytes(usize),
    #[cfg(feature = "android")]
    Sections {
        bytes: u32,
        sizes: [u32; 3],
    },
}

#[cfg(all(feature = "ext4", feature = "android"))]
fn sample_sections<R: crate::storage::ReadAt, E>(
    image: &mut R,
    out: &mut [u8],
    map: impl Fn(R::Error) -> crate::fs::Error<E>,
) -> Result<Report, crate::fs::Error<E>> {
    use crate::{
        formats::{GZIP_DEFLATE, android, fdt, zimage},
        fs::Error,
    };

    let layout = android::Layout::read(image).map_err(|error| match error {
        android::Error::Io(e) => map(e),
        android::Error::Format => Error::Format,
        android::Error::Unsupported => Error::Unsupported,
        android::Error::Layout => Error::Corrupt,
    })?;
    // Each section contributes one (offset, size) pair and one prefix.
    const SAMPLE_BYTES: usize = 64;
    const PAIR_BYTES: usize = 2 * size_of::<u32>();
    let sections = [layout.kernel, layout.ramdisk, layout.tree];
    let bytes = sections.len() * (PAIR_BYTES + SAMPLE_BYTES);
    let record = out.get_mut(..bytes).ok_or(Error::TooLarge)?;
    let (ranges, samples) = record.split_at_mut(sections.len() * PAIR_BYTES);
    let pairs = ranges.as_chunks_mut::<PAIR_BYTES>().0;
    let prefixes = samples.as_chunks_mut::<SAMPLE_BYTES>().0;
    let slots = pairs.iter_mut().zip(prefixes);
    for (section, (pair, sample)) in sections.into_iter().zip(slots) {
        if section.size < SAMPLE_BYTES as u32 {
            return Err(Error::Unsupported);
        }
        let (offset, size) = pair.split_at_mut(size_of::<u32>());
        offset.copy_from_slice(&section.offset.to_le_bytes());
        size.copy_from_slice(&section.size.to_le_bytes());
        image.read_at(section.offset, sample).map_err(&map)?;
    }
    let (kernel, rest) = samples.split_at(SAMPLE_BYTES);
    let (ramdisk, tree) = rest.split_at(SAMPLE_BYTES);
    if !zimage::valid_header(kernel, layout.kernel.size)
        || !ramdisk.starts_with(GZIP_DEFLATE)
        || fdt::tree_size(tree, layout.tree.size) != Ok(layout.tree.size as usize)
    {
        return Err(Error::Format);
    }
    Ok(Report::Sections {
        bytes: bytes as u32,
        sizes: sections.map(|section| section.size),
    })
}

#[cfg(all(feature = "ext4", feature = "zip"))]
#[inline(never)]
fn read_member<D: ReadBlocks>(
    part: &mut D,
    path: &str,
    name: &str,
    sections: bool,
    stream: bool,
    out: &mut [u8],
) -> Result<Report, crate::fs::Error<D::Error>> {
    use crate::{formats::zip, fs, storage::ReadAt};

    fn translate<E>(error: zip::Error<fs::Error<E>>) -> fs::Error<E> {
        match error {
            zip::Error::Io(e) => e,
            zip::Error::Range | zip::Error::Corrupt => fs::Error::Corrupt,
            zip::Error::Missing => fs::Error::Missing,
            zip::Error::Unsupported => fs::Error::Unsupported,
            zip::Error::Format => fs::Error::Format,
        }
    }

    let mut scratch = [0; 512];
    use crate::boot::MAX_PAYLOAD;
    if stream {
        // At most 16 pairs of local and central records, then a single
        // forward pass. An unaligned member can touch one extra sector.
        let mut source =
            fs::open_with_budget(part, path, &mut scratch, 256 + MAX_PAYLOAD / 512 + 1)?;
        let mut member = zip::open(&mut source, name).map_err(translate)?;
        let size = member.size();
        if !(1..=MAX_PAYLOAD).contains(&size) || out.len() < 8 {
            return Err(fs::Error::TooLarge);
        }
        let mut offset = 0;
        let mut crc = !0;
        while offset < size {
            let count = out.len().min((size - offset) as usize);
            let chunk = &mut out[..count];
            member.read_at(offset, chunk).map_err(translate)?;
            crc = crate::storage::crc32(crc, chunk);
            offset += count as u32;
        }
        if !crc != member.crc32 {
            return Err(fs::Error::Corrupt);
        }
        out.fill(0);
        out[..4].copy_from_slice(&size.to_le_bytes());
        out[4..8].copy_from_slice(&(!crc).to_le_bytes());
        return Ok(Report::Bytes(8));
    }
    let mut source = fs::open(part, path, &mut scratch)?;
    let mut member = zip::open(&mut source, name).map_err(translate)?;
    if sections {
        #[cfg(feature = "android")]
        return sample_sections(&mut member, out, translate);
        #[cfg(not(feature = "android"))]
        return Err(fs::Error::Unsupported);
    }
    let size = out.len().min(member.size() as usize);
    if size == 0 {
        return Err(fs::Error::TooLarge);
    }
    member.read_at(0, &mut out[..size]).map_err(translate)?;
    Ok(Report::Bytes(size))
}

#[cfg(feature = "ext4")]
fn read_file<D: ReadBlocks>(
    part: &mut gpt::Partition<'_, D>,
    file: crate::config::request::FileProbe<'_>,
) -> Result<Option<[u32; 3]>, D::Error> {
    use crate::fs::{self, Error as FileError};
    let (word, data) = file.result.split_at_mut(4);
    let result = match file.member {
        None if !file.sections => fs::read_file(part, file.path, data).map(Report::Bytes),
        #[cfg(feature = "android")]
        None => {
            let mut scratch = [0; 512];
            fs::open(part, file.path, &mut scratch)
                .and_then(|mut source| sample_sections(&mut source, data, core::convert::identity))
        }
        #[cfg(not(feature = "android"))]
        None => Err(FileError::Unsupported),
        #[cfg(feature = "zip")]
        Some(name) => read_member(part, file.path, name, file.sections, file.stream, data),
        #[cfg(not(feature = "zip"))]
        Some(_) => Err(FileError::Unsupported),
    };
    if result.is_err() {
        data.fill(0);
    }
    let code = match result {
        Ok(Report::Bytes(size)) => size as u32,
        #[cfg(feature = "android")]
        Ok(Report::Sections { bytes, sizes }) => {
            word.copy_from_slice(&bytes.to_le_bytes());
            return Ok(Some(sizes));
        }
        Err(FileError::Io(gpt::Error::Io(e))) => return Err(e),
        Err(FileError::Io(_)) => 0x10001,
        Err(FileError::Format) => 0x10002,
        Err(FileError::Unsupported) => 0x10003,
        Err(FileError::Corrupt) => 0x10004,
        Err(FileError::Missing) => 0x10005,
        Err(FileError::TooLarge) => 0x10006,
        Err(FileError::InvalidPath) => 0x10007,
        Err(FileError::NeedsRecovery) => 0x10008,
    };
    word.copy_from_slice(&code.to_le_bytes());
    Ok(None)
}

/// Partition diagnostics work on any read-only sector provider.
pub fn read<D: ReadBlocks>(
    disk: &mut D,
    sector: Option<&mut Block>,
    partition: Option<PartitionProbe<'_>>,
    t: &mut Trace<'_>,
) -> Result<Option<[u32; 3]>, D::Error> {
    if let Some(header) = sector {
        disk.read(1, header)?;
    }
    if let Some(partition) = partition {
        let block = partition.block;
        use gpt::Error::*;
        t.record(35, 0);
        match gpt::open(disk, partition.name) {
            Ok(mut part) => {
                t.record(36, part.start());
                t.record(37, part.sectors());
                match part.read(2, block) {
                    Ok(()) => {
                        t.record(35, 1);
                        t.record(38, 0);
                        t.record(39, u16::from_le_bytes([block[56], block[57]]) as u32);
                        #[cfg(feature = "ext4")]
                        if let Some(file) = partition.file {
                            return read_file(&mut part, file);
                        }
                    }
                    Err(Io(e)) => return Err(e),
                    Err(_) => t.record(38, 5),
                }
            }
            Err(error) => t.record(
                38,
                match error {
                    Io(e) => return Err(e),
                    Header => 1,
                    HeaderCrc => 2,
                    Geometry => 3,
                    TableCrc => 4,
                    Range => 5,
                    Overlap => 6,
                    Duplicate => 7,
                    Missing => 8,
                    Mismatch => 9,
                },
            ),
        }
    }
    Ok(None)
}

impl Trace<'_> {
    pub fn calibration(&mut self, sample: tegra::Adjustment) {
        use tegra::{Adjustment, CalibrationStage, DriveStage};
        let words = match sample {
            Adjustment::Pads(p) => {
                let stage = match p.stage {
                    CalibrationStage::Power => 1,
                    CalibrationStage::Start => 2,
                    CalibrationStage::Busy => 3,
                    CalibrationStage::Codes => 4,
                    CalibrationStage::Readback => 5,
                    CalibrationStage::Ready => 6,
                };
                [stage, p.control, p.config, p.status, p.elapsed_us]
            }
            Adjustment::Drive(d) => {
                let stage = match d.stage {
                    DriveStage::Apply => 7,
                    DriveStage::Restore => 8,
                };
                [stage, d.original, d.expected, d.observed, 0]
            }
        };
        self.record_many(35, words);
    }

    pub fn emmc_signals(&mut self, pins: crate::drivers::mmc::tegra::Signals) {
        self.record_many(29, [pins.drive, pins.clock, pins.command]);
        self.record_many(32, pins.data);
    }

    pub fn storage(
        &mut self,
        observation: Observation,
        platform: tegra::Diagnostics,
        sectors: u32,
    ) {
        if let Some(initial) = observation.initial {
            self.record_many(
                7,
                [initial.present, initial.control, initial.clock, initial.irq],
            );
            if let Some(clock) = platform.clock {
                self.record(11, clock);
            }
        }
        // A storage-only probe can use the unused display sample slots.
        let available = self.0[12 * SLOT_BYTES..20 * SLOT_BYTES]
            .as_chunks::<SLOT_BYTES>()
            .0
            .iter()
            .all(|s| s[0] == b'-');
        let Some(transfer) = observation.transfer else {
            if available && let Some(p) = platform.passive {
                self.record_many(12, [p.misc, p.control, p.config, p.interval, p.status]);
            }
            return;
        };
        let status = transfer.status;
        if available {
            use crate::drivers::mmc::{
                emmc::{Timing, Width},
                sdhci::Cleanup,
            };
            let code = |timing| match timing {
                Timing::Legacy => 0,
                Timing::HighSpeed => 1,
                Timing::Ddr52 => 2,
                Timing::Hs200 => 3,
            };
            if let Some((timing, why)) = status.rejected {
                self.record_many(18, [code(timing), why as u32]);
            }
            if let Some(setting) = status.setting {
                let lanes = match setting.width {
                    Width::One => 1,
                    Width::Four => 4,
                    Width::Eight => 8,
                };
                self.record_many(
                    12,
                    [lanes, code(setting.timing), setting.hz, status.multiple],
                );
            }
            if let Err(error) = transfer.result
                && let Some(cleanup) = error.cleanup
            {
                let cause = match cleanup {
                    Cleanup::Reset => 1,
                    Cleanup::Card => 2,
                    Cleanup::Controller => 3,
                };
                self.record(16, cause);
                if let Some(command) = status.cleanup_command {
                    self.record(17, command);
                }
            }
        }
        self.record(29, transfer.timing);
        self.record_many(
            21,
            [
                match transfer.result {
                    Ok(()) => 1,
                    Err(error) if error.cleanup.is_some() => 2,
                    Err(_) => 0,
                },
                status.command,
                status.irq,
                status.response,
                sectors,
            ],
        );
        let restored = transfer.restored;
        self.record_many(26, [restored.present, restored.clock, restored.at_us]);
        // An active color test owns slots 30–34. Preserve its measurements.
        if self.0[30 * SLOT_BYTES] == b'-' {
            self.record_many(
                30,
                [status.csd_speed.into(), status.fast.into(), status.reads],
            );
        }
    }
}
