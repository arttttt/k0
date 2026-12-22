//! Staging diagnostics. Only complete reports are published.
use crate::boot::buffers::Buffers;
use crate::config::request::{CELL_BYTES, DIGEST_BYTES, PLAN_BYTES, RANGE_BYTES, STAGE_BYTES};
use sha2::{Digest, Sha256};

/// The report describes the bytes in RAM, excluding padding and edit space.
/// Publish it only after the controller session has closed.
pub fn report(mut buffers: Buffers<'_>, out: &mut [u8; STAGE_BYTES], expired: impl Fn() -> bool) {
    let mut result = [0; STAGE_BYTES];
    let (plan, hashes) = result.split_at_mut(PLAN_BYTES);
    let ranges = plan.as_chunks_mut::<RANGE_BYTES>().0;
    let digests = hashes.as_chunks_mut::<DIGEST_BYTES>().0;
    const HASH_CHUNK_BYTES: usize = 4096;
    for (i, part) in buffers.parts.iter().enumerate() {
        let start = buffers.starts[i];
        let Some(end) = start.checked_add(part.len() as u32) else {
            buffers.clear();
            return;
        };
        ranges[i][..CELL_BYTES].copy_from_slice(&start.to_be_bytes());
        ranges[i][CELL_BYTES..].copy_from_slice(&end.to_be_bytes());
        let mut hash = Sha256::new();
        for chunk in part.chunks(HASH_CHUNK_BYTES) {
            hash.update(chunk);
            if expired() {
                buffers.clear();
                return;
            }
        }
        digests[i].copy_from_slice(&hash.finalize());
    }
    *out = result;
}
