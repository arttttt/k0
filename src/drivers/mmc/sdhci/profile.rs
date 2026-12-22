//! Per-session PIO counters. No register samples or per-word timestamps.
use super::Command;

const BATCH_4K: usize = 8;
const BATCH_16K: usize = 32;

#[derive(Clone, Copy, Default)]
pub struct Counters {
    pub single: u32,
    pub multi: u32,
    pub sectors: u32,
    /// Exact 8, 32, 128 and all other multi-block sizes.
    pub batches: [u32; 4],
    pub errors: u8,
    pub status_us: u32,
    pub command_us: u32,
    pub count_us: u32,
    pub wait_us: u32,
    pub fifo_us: u32,
    pub finish_us: u32,
    pub tuning: u32,
}

impl Counters {
    pub(super) fn issued(&mut self, cmd: Command, blocks: usize) {
        match cmd {
            Command::Read => self.single += 1,
            Command::ReadMultiple => {
                self.multi += 1;
                self.sectors += blocks as u32;
                let group = match blocks {
                    BATCH_4K => 0,
                    BATCH_16K => 1,
                    super::MAX_BLOCKS => 2,
                    _ => 3,
                };
                self.batches[group] += 1;
            }
            _ => {}
        }
    }

    pub fn accumulate(&mut self, other: Self) {
        self.single += other.single;
        self.multi += other.multi;
        self.sectors += other.sectors;
        for (sum, n) in self.batches.iter_mut().zip(other.batches) {
            *sum += n;
        }
        self.errors = self.errors.saturating_add(other.errors);
        self.status_us += other.status_us;
        self.command_us += other.command_us;
        self.count_us += other.count_us;
        self.wait_us += other.wait_us;
        self.fifo_us += other.fifo_us;
        self.finish_us += other.finish_us;
        self.tuning += other.tuning;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn issued_sizes_survive_retries() {
        let mut a = Counters::default();
        a.issued(Command::Read, 1);
        a.issued(Command::ExtCsd, 1);
        let mut b = Counters::default();
        for n in [8, 32, 128, 7] {
            b.issued(Command::ReadMultiple, n);
        }
        a.accumulate(b);
        assert_eq!((a.single, a.multi, a.sectors), (1, 4, 175));
        assert_eq!(a.batches, [1; 4]);
    }
}
