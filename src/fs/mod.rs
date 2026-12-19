//! Bounded file reads over an already selected partition.
use crate::storage::{Block, ReadAt, ReadBlocks};

mod ext4;

#[derive(Debug, PartialEq, Eq)]
pub enum Error<E> {
    Io(E),
    Format,
    Unsupported,
    Corrupt,
    Missing,
    TooLarge,
    InvalidPath,
}

pub fn valid_path(path: &str) -> bool {
    let Some(relative) = path.strip_prefix('/') else {
        return false;
    };
    path.len() <= 255
        && relative.split('/').count() <= 8
        && relative.split('/').all(|part| {
            !matches!(part, "" | "." | "..")
                && part
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        })
}

/// The metadata walk and all reads share the caller's single-sector cache
/// and one I/O budget. Borrowing the cache avoids copying it on return.
pub fn open<'a, D: ReadBlocks>(
    disk: &'a mut D,
    path: &str,
    scratch: &'a mut Block,
) -> Result<impl ReadAt<Error = Error<D::Error>> + use<'a, D>, Error<D::Error>> {
    if !valid_path(path) {
        return Err(Error::InvalidPath);
    }
    ext4::open(disk, &path[1..], scratch)
}

/// The output is valid only on success, up to the returned byte count.
#[inline(never)]
pub fn read_file<D: ReadBlocks>(
    disk: &mut D,
    path: &str,
    output: &mut [u8],
) -> Result<usize, Error<D::Error>> {
    let mut scratch = [0; 512];
    let mut file = open(disk, path, &mut scratch)?;
    let size = file.size() as usize;
    if size == 0 || size > output.len() {
        return Err(Error::TooLarge);
    }
    file.read_at(0, &mut output[..size])?;
    Ok(size)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_are_absolute_bounded_and_unambiguous() {
        for bad in [
            "",
            "/",
            "a",
            "/a/",
            "/../b",
            "/a/./b",
            "/a//b",
            "/a\0b",
            "/a/b/c/d/e/f/g/h/i",
        ] {
            assert!(!valid_path(bad));
        }
        assert!(valid_path("/kernels/kernel-1/latest.json"));
    }
}
