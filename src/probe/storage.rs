use super::Trace;
use crate::drivers::{
    Timer,
    mmc::{
        UserArea,
        tegra::{Controller, Port, Status},
    },
};
use crate::linux::PartitionProbe;
use crate::storage::{Block, ReadBlocks, gpt};

#[cfg(all(feature = "ext4", feature = "zip"))]
#[inline(never)]
fn read_member<D: ReadBlocks>(
    part: &mut D,
    path: &str,
    name: &str,
    out: &mut [u8],
) -> Result<usize, crate::fs::Error<D::Error>> {
    use crate::{fs, storage::ReadAt, zip};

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
    let mut source = fs::open(part, path, &mut scratch)?;
    let mut member = zip::open(&mut source, name).map_err(translate)?;
    let size = out.len().min(member.size() as usize);
    if size == 0 {
        return Err(fs::Error::TooLarge);
    }
    member.read_at(0, &mut out[..size]).map_err(translate)?;
    Ok(size)
}

#[cfg(feature = "ext4")]
fn read_file<D: ReadBlocks>(
    part: &mut gpt::Partition<'_, D>,
    file: crate::linux::FileProbe<'_>,
) -> Result<(), D::Error> {
    use crate::fs::{self, Error as FileError};
    let (word, data) = file.result.split_at_mut(4);
    let result = match file.member {
        None => fs::read_file(part, file.path, data),
        #[cfg(feature = "zip")]
        Some(name) => read_member(part, file.path, name, data),
        #[cfg(not(feature = "zip"))]
        Some(_) => Err(FileError::Unsupported),
    };
    if result.is_err() {
        data.fill(0);
    }
    let code = match result {
        Ok(size) => size as u32,
        Err(FileError::Io(gpt::Error::Io(e))) => return Err(e),
        Err(FileError::Io(_)) => 0x10001,
        Err(FileError::Format) => 0x10002,
        Err(FileError::Unsupported) => 0x10003,
        Err(FileError::Corrupt) => 0x10004,
        Err(FileError::Missing) => 0x10005,
        Err(FileError::TooLarge) => 0x10006,
        Err(FileError::InvalidPath) => 0x10007,
    };
    word.copy_from_slice(&code.to_le_bytes());
    Ok(())
}

/// Partition diagnostics work on any read-only sector provider.
pub fn read<D: ReadBlocks>(
    disk: &mut D,
    sector: Option<&mut Block>,
    partition: Option<PartitionProbe<'_>>,
    t: &mut Trace<'_>,
) -> Result<(), D::Error> {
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
                            read_file(&mut part, file)?;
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
    Ok(())
}

pub fn inspect<R: Port, T: Timer>(
    mut controller: Controller<'_, R, T>,
    clock_ready: bool,
    sector: Option<&mut Block>,
    partition: Option<PartitionProbe<'_>>,
    trace: &mut Trace<'_>,
) {
    trace.record_many(7, controller.snapshot());
    if !clock_ready || (sector.is_none() && partition.is_none()) {
        return;
    }
    trace.record(29, controller.timing());
    let mut status = Status::default();
    let mut sectors = 0;
    let result = controller.with_host(&mut status, |host| {
        let mut disk = UserArea::identify(host)?;
        sectors = disk.sectors();
        read(&mut disk, sector, partition, trace)
    });
    trace.record_many(
        21,
        [
            u32::from(result.is_ok()),
            status.command,
            status.irq,
            status.response,
            sectors,
        ],
    );
    trace.record_many(26, controller.final_state());
}
