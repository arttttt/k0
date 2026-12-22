//! SHA-256 of loaded sections with a replaceable compression step.
use sha2::{Digest, Sha256};

/// The next bytes of one digest together with its state. Both are private, so
/// an engine chooses when and how much to hash but not what.
pub struct Step<'a> {
    hash: Sha256,
    bytes: &'a [u8],
}

/// Proof that a step ran. Only [`Step::run`] creates one.
pub struct Done {
    hash: Sha256,
    bytes: usize,
}

impl<'a> Step<'a> {
    /// Leave everything beyond `bytes` to later steps.
    pub fn limited(self, bytes: usize) -> Self {
        Self {
            hash: self.hash,
            bytes: &self.bytes[..self.bytes.len().min(bytes)],
        }
    }

    /// The memory that [`Self::run`] reads besides the step itself.
    pub fn bytes(&self) -> &'a [u8] {
        self.bytes
    }

    pub fn run(mut self) -> Done {
        self.hash.update(self.bytes);
        Done {
            hash: self.hash,
            bytes: self.bytes.len(),
        }
    }
}

/// May prepare the CPU around a step. The caller checks its deadline after
/// each one, so an engine bounds the size.
pub trait HashEngine {
    fn absorb(&mut self, step: Step<'_>) -> Done;
}

/// Uses the CPU as the firmware left it.
pub struct Portable;

impl Portable {
    /// Bounds the time between deadline checks with the caches off.
    const STEP_BYTES: usize = 4096;
}

impl HashEngine for Portable {
    fn absorb(&mut self, step: Step<'_>) -> Done {
        step.limited(Self::STEP_BYTES).run()
    }
}

/// Every byte is hashed once. An engine without progress is a failure.
pub(super) fn digest(
    mut bytes: &[u8],
    engine: &mut impl HashEngine,
    expired: impl Fn() -> bool,
) -> Option<[u8; 32]> {
    let mut hash = Sha256::new();
    while !bytes.is_empty() {
        let done = engine.absorb(Step { hash, bytes });
        bytes = bytes.get(done.bytes..).filter(|_| done.bytes != 0)?;
        hash = done.hash;
        if expired() {
            return None;
        }
    }
    Some(hash.finalize().into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;
    use std::vec::Vec;

    /// Takes the listed steps, then falls back for the rest.
    struct Steps<'a>(&'a [usize]);

    impl HashEngine for Steps<'_> {
        fn absorb(&mut self, step: Step<'_>) -> Done {
            let Some((&bytes, later)) = self.0.split_first() else {
                return Portable.absorb(step);
            };
            self.0 = later;
            step.limited(bytes).run()
        }
    }

    #[test]
    fn the_digest_does_not_depend_on_the_steps() {
        let bytes: Vec<u8> = (0..20_000_u32).map(|n| n as u8).collect();
        let expected: [u8; 32] = Sha256::digest(&bytes).into();
        for steps in [&[][..], &[20_000][..], &[1, 63, 64, 5000][..], &[8192][..]] {
            assert_eq!(
                digest(&bytes, &mut Steps(steps), || false),
                Some(expected),
                "{steps:?}"
            );
        }
        let empty: [u8; 32] = Sha256::digest(b"").into();
        assert_eq!(digest(&[], &mut Portable, || true), Some(empty));
    }

    #[test]
    fn the_deadline_is_checked_after_every_step_including_the_last() {
        for (steps, checks) in [(&[8192][..], 1), (&[4096][..], 2), (&[][..], 2)] {
            let calls = Cell::new(0);
            let result = digest(&[0; 8192], &mut Steps(steps), || {
                calls.set(calls.get() + 1);
                calls.get() == checks
            });
            assert_eq!((result, calls.get()), (None, checks));
        }
    }

    #[test]
    fn an_engine_without_progress_is_rejected() {
        assert_eq!(digest(&[1; 64], &mut Steps(&[0]), || false), None);
    }
}
