use super::*;

const START: u64 = 0x8100_0000;
const READY: u32 = IOC | ACTIVE;
struct Memory {
    base: u64,
    allowed: Range<u64>,
    isolated: bool,
    cpu: [u8; PAGE],
    device: [u8; PAGE],
}
impl Default for Memory {
    fn default() -> Self {
        Self {
            base: START,
            allowed: START..START + PAGE as u64,
            isolated: false,
            cpu: [0; PAGE],
            device: [0; PAGE],
        }
    }
}
impl Page for Memory {
    fn address(&self) -> u64 {
        self.base
    }
    fn aperture(&self) -> Range<u64> {
        self.allowed.clone()
    }
    fn connected(&self) -> bool {
        !self.isolated
    }
    fn write(&mut self, offset: usize, data: &[u8]) {
        self.cpu[offset..offset + data.len()].copy_from_slice(data);
    }
    fn read(&self, offset: usize, data: &mut [u8]) {
        data.copy_from_slice(&self.cpu[offset..offset + data.len()]);
    }
    fn publish(&mut self, bytes: Range<usize>) {
        self.device[bytes.clone()].copy_from_slice(&self.cpu[bytes]);
    }
    fn acquire(&mut self, bytes: Range<usize>) {
        self.cpu[bytes.clone()].copy_from_slice(&self.device[bytes]);
    }
    fn quarantine(&mut self) {
        self.isolated = true;
    }
}
impl Memory {
    fn word(&self, offset: usize) -> u32 {
        u32::from_le_bytes(self.device[offset..offset + 4].try_into().unwrap())
    }
    fn relative(&self, offset: usize) -> usize {
        (u64::from(self.word(offset)) - self.base) as usize
    }
}

#[test]
fn rejects_bad_grants_before_writing() {
    for base in [
        0,
        START + 1,
        START - PAGE as u64,
        START + PAGE as u64,
        1 << 32,
    ] {
        let mut page = Memory {
            base,
            ..Memory::default()
        };
        if base == 0 || base > u32::MAX as u64 {
            page.allowed = base..base + PAGE as u64;
        }
        assert!(Ring::new(&mut page, MAX_PACKET).is_none());
        assert_eq!(page.device, [0; PAGE]);
    }
    let mut page = Memory::default();
    page.allowed.end -= 1;
    assert!(Ring::new(&mut page, MAX_PACKET).is_none());
}

#[test]
fn descriptors_are_disjoint_and_visible_to_both_owners() {
    for packet in [CONTROL_PACKET, MAX_PACKET] {
        let mut page = Memory::default();
        let mut ring = Ring::new(&mut page, packet).unwrap();
        assert_eq!(u64::from(ring.list_address()), START);
        let mut occupied = [false; PAGE];
        occupied[..DESC_BASE].fill(true);
        for ep in [Endpoint::Control, Endpoint::Bulk] {
            for dir in [Direction::Out, Direction::In] {
                let lane = ep.index(dir);
                let size = ring.size(ep);
                let data = [lane as u8; MAX_PACKET];
                let payload = if dir == Direction::In {
                    &data[..size]
                } else {
                    &[]
                };
                let token = READY | ((size as u32) << 16);
                assert!(ring.enqueue(ep, dir, token, payload));
                assert!(!ring.enqueue(ep, dir, token, payload));
                let desc = ring.page.relative(lane * LINE + HEAD_NEXT);
                let buf = ring.page.relative(desc + BUFFER);
                assert_eq!(desc % LINE, 0);
                assert_eq!(ring.page.word(desc), TERMINATE);
                assert_eq!(ring.page.word(desc + TOKEN), token);
                for region in [desc..desc + LINE, buf..buf + size] {
                    assert!(!occupied[region.clone()].contains(&true));
                    occupied[region].fill(true);
                }
                if dir == Direction::In {
                    assert_eq!(&ring.page.device[buf..buf + size], payload);
                } else {
                    ring.page.device[buf..buf + size].fill(42);
                }
                ring.page.device[desc + TOKEN..desc + TOKEN + 4].fill(0);
                assert_eq!(ring.finish(ep, dir), 0);
            }
        }
        let mut out = [0; CONTROL_PACKET];
        assert!(ring.copy_out(&mut out));
        assert_eq!(out, [42; CONTROL_PACKET]);
        // A buffer longer than the received packet yields zeros, not success.
        let mut long = [7; CONTROL_PACKET + 1];
        assert!(!ring.copy_out(&mut long));
        assert_eq!(long, [0; CONTROL_PACKET + 1]);
        ring.page.device[SETUP..SETUP + 8].fill(7);
        assert_eq!(ring.setup_packet(), Some([7; 8]));
        drop(ring);
        assert!(!page.isolated);
    }
}
#[test]
fn only_confirmed_flush_allows_reuse() {
    let mut page = Memory::default();
    let mut ring = Ring::new(&mut page, CONTROL_PACKET).unwrap();
    let token = READY | (1 << 16);
    assert!(!ring.submit(Direction::In, token, &[]));
    assert!(ring.submit(Direction::In, token, b"x"));
    ring.flushed(Direction::In);
    assert!(ring.submit(Direction::In, token, b"y"));
    drop(ring);
    assert!(page.isolated);
    assert!(Ring::new(&mut page, CONTROL_PACKET).is_none());
}
