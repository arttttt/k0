//! Staging diagnostics. Only complete reports are published.
use crate::boot::buffers::Buffers;
use sha2::{Digest, Sha256};

/// The report describes the bytes in RAM, excluding padding and edit space.
/// Publish it only after the controller session has closed.
pub fn report(mut buffers: Buffers<'_>, out: &mut [u8; 120], expired: impl Fn() -> bool) {
    let mut result = [0; 120];
    for (i, part) in buffers.parts.iter().enumerate() {
        let start = buffers.starts[i];
        let Some(end) = start.checked_add(part.len() as u32) else {
            buffers.clear();
            return;
        };
        result[i * 8..i * 8 + 4].copy_from_slice(&start.to_be_bytes());
        result[i * 8 + 4..i * 8 + 8].copy_from_slice(&end.to_be_bytes());
        let mut hash = Sha256::new();
        for chunk in part.chunks(4096) {
            hash.update(chunk);
            if expired() {
                buffers.clear();
                return;
            }
        }
        result[24 + i * 32..56 + i * 32].copy_from_slice(&hash.finalize());
    }
    *out = result;
}
