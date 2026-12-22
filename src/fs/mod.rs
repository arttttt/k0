//! Bounded file reads over an already selected partition.
use crate::storage::{Block, ReadAt, ReadBlocks};

mod ext4;
#[cfg(feature = "trial-model")]
pub(crate) use ext4::fits_before;

#[derive(Debug, PartialEq, Eq)]
pub enum Error<E> {
    Io(E),
    Format,
    Unsupported,
    NeedsRecovery,
    Corrupt,
    Missing,
    TooLarge,
    InvalidPath,
}

pub(crate) const MAX_PATH: usize = 255;
pub(crate) const MAX_DEPTH: usize = 8;

pub fn valid_path(path: &str) -> bool {
    let Some(relative) = path.strip_prefix('/') else {
        return false;
    };
    path.len() <= MAX_PATH
        && relative.split('/').count() <= MAX_DEPTH
        && relative.split('/').all(|part| {
            !matches!(part, "" | "." | "..")
                && part
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        })
}

fn relative<E>(path: &str) -> Result<&str, Error<E>> {
    if !valid_path(path) {
        return Err(Error::InvalidPath);
    }
    Ok(&path[1..])
}

/// Path lookup and all file reads share a budget of 256 sector reads.
pub fn open<'a, D: ReadBlocks>(
    disk: &'a mut D,
    path: &str,
    scratch: &'a mut Block,
) -> Result<impl ReadAt<Error = Error<D::Error>> + use<'a, D>, Error<D::Error>> {
    ext4::open(disk, relative(path)?, scratch, None)
}

/// Allow up to 256 sector reads for path lookup, then a separate budget
/// for the lifetime of the file. Count each attempted sector read, including
/// archive metadata and failed transfers. Cache hits cost nothing.
pub fn open_with_budget<'a, D: ReadBlocks>(
    disk: &'a mut D,
    path: &str,
    scratch: &'a mut Block,
    data_sectors: u32,
) -> Result<impl ReadAt<Error = Error<D::Error>> + use<'a, D>, Error<D::Error>> {
    ext4::open(disk, relative(path)?, scratch, Some(data_sectors))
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
