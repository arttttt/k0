use crate::drivers::{Timer, mmc::{UserArea, tegra::{Controller, Port, Status}}};
// Partition diagnostics work on any read-only sector provider.
use super::Trace;
use crate::linux::PartitionProbe;
use crate::storage::{Block, ReadBlocks, gpt};

pub fn read<D: ReadBlocks>(
    disk: &mut D,
    sector: Option<&mut Block>,
    partition: Option<PartitionProbe<'_>>,
    t: &mut Trace<'_>,
) -> Result<(), D::Error> {
            if let Some(header) = sector {
                disk.read(1, header)?;
            }
            if let Some(PartitionProbe {name, block}) = partition {
                use gpt::Error::*;
                t.record(35, 0);
                match gpt::open(disk, name) {
                    Ok(mut part) => {
                        t.record(36, part.start());
                        t.record(37, part.sectors());
                        match part.read(2, block) {
                            Ok(()) => {
                                t.record(35, 1);
                                t.record(38, 0);
                                t.record(39, u16::from_le_bytes([block[56], block[57]]) as u32);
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
    trace.record_many(21, [u32::from(result.is_ok()), status.command, status.irq, status.response, sectors]);
    trace.record_many(26, controller.final_state());
}
