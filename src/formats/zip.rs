//! Random access to stored members in a trusted, flat ZIP archive.
//! PKWARE APPNOTE sections 4.3.7, 4.3.12 and 4.3.16. Metadata checks
//! do not verify the contents of a member or authenticate the archive.
use crate::storage::ReadAt;

#[derive(Debug, PartialEq, Eq)]
pub enum Error<E> {
    Io(E),
    Format,
    Unsupported,
    Corrupt,
    Missing,
    Range,
}

pub struct Member<'a, R> {
    source: &'a mut R,
    start: u32,
    size: u32,
    pub crc32: u32,
}

#[cfg(feature = "verify")]
impl<R> Member<'_, R> {
    pub(crate) fn offset(&self) -> u32 {
        self.start
    }
}

impl<R: ReadAt> ReadAt for Member<'_, R> {
    type Error = Error<R::Error>;

    fn size(&self) -> u32 {
        self.size
    }

    fn read_at(&mut self, offset: u32, out: &mut [u8]) -> Result<(), Self::Error> {
        if offset > self.size || out.len() > (self.size - offset) as usize {
            return Err(Error::Range);
        }
        self.source
            .read_at(self.start + offset, out)
            .map_err(Error::Io)
    }
}

const MAX_ENTRIES: u16 = 16;
const END_SIGNATURE: &[u8] = b"PK\x05\x06";
const END_BYTES: usize = 22;
const END_DISK_NUMBERS: usize = 4;
const END_DISK_COUNT: usize = 8;
const END_TOTAL_COUNT: usize = 10;
const END_DIRECTORY_SIZE: usize = 12;
const END_DIRECTORY_OFFSET: usize = 16;
const END_COMMENT_LENGTH: usize = 20;

const CENTRAL_SIGNATURE: &[u8] = b"PK\x01\x02";
const CENTRAL_BYTES: usize = 46;
const CENTRAL_VERSION_NEEDED: usize = 6;
const CENTRAL_FLAGS_AND_METHOD: usize = 8;
const CENTRAL_CRC: usize = 16;
const CENTRAL_COMPRESSED_SIZE: usize = 20;
const CENTRAL_SIZE: usize = 24;
const CENTRAL_NAME_LENGTH: usize = 28;
const CENTRAL_EXTRA_LENGTH: usize = 30;
const CENTRAL_COMMENT_LENGTH: usize = 32;
const CENTRAL_INTERNAL_ATTRIBUTES: usize = 36;
const CENTRAL_LOCAL_OFFSET: usize = 42;

const LOCAL_SIGNATURE: &[u8] = b"PK\x03\x04";
const LOCAL_BYTES: usize = 30;
const MAX_NAME: usize = 64;

pub fn valid_name(name: &[u8]) -> bool {
    (1..=MAX_NAME).contains(&name.len())
        && !matches!(name, b"." | b"..")
        && name
            .iter()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(c))
}

fn short(buf: &[u8], i: usize) -> u16 {
    u16::from_le_bytes(buf[i..i + size_of::<u16>()].try_into().unwrap())
}

fn word(buf: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(buf[i..i + size_of::<u32>()].try_into().unwrap())
}

fn take<E>(pos: &mut u32, len: u32, end: u32) -> Result<u32, Error<E>> {
    let start = *pos;
    *pos = start
        .checked_add(len)
        .filter(|&n| n <= end)
        .ok_or(Error::Corrupt)?;
    Ok(start)
}

/// Require a single disk, no extras or comments, and consecutive local
/// records in directory order. Scan the entire index before returning.
pub fn open<'a, R: ReadAt>(
    source: &'a mut R,
    name: &str,
) -> Result<Member<'a, R>, Error<R::Error>> {
    use Error::*;
    if !valid_name(name.as_bytes()) {
        return Err(Unsupported);
    }
    let end = source.size().checked_sub(END_BYTES as u32).ok_or(Format)?;
    let mut tail = [0; END_BYTES];
    source.read_at(end, &mut tail).map_err(Io)?;
    if !tail.starts_with(END_SIGNATURE) {
        return Err(Format);
    }
    let count = short(&tail, END_TOTAL_COUNT);
    if word(&tail, END_DISK_NUMBERS) != 0
        || count != short(&tail, END_DISK_COUNT)
        || !(1..=MAX_ENTRIES).contains(&count)
        || short(&tail, END_COMMENT_LENGTH) != 0
    {
        return Err(Unsupported);
    }
    let directory = word(&tail, END_DIRECTORY_OFFSET);
    if directory.checked_add(word(&tail, END_DIRECTORY_SIZE)) != Some(end) {
        return Err(Corrupt);
    }
    let mut index = directory;
    let mut local = 0;
    let mut found = None;
    for _ in 0..count {
        let mut entry = [0; CENTRAL_BYTES];
        source
            .read_at(take(&mut index, CENTRAL_BYTES as u32, end)?, &mut entry)
            .map_err(Io)?;
        if !entry.starts_with(CENTRAL_SIGNATURE) || word(&entry, CENTRAL_LOCAL_OFFSET) != local {
            return Err(Corrupt);
        }
        let len = short(&entry, CENTRAL_NAME_LENGTH);
        // No flags, compression, extra fields, comments or split volumes.
        let supported = (1..=MAX_NAME).contains(&usize::from(len));
        if word(&entry, CENTRAL_FLAGS_AND_METHOD) != 0
            || entry[CENTRAL_EXTRA_LENGTH..CENTRAL_INTERNAL_ATTRIBUTES]
                .iter()
                .any(|&v| v != 0)
            || !supported
        {
            return Err(Unsupported);
        }
        let size = word(&entry, CENTRAL_SIZE);
        if word(&entry, CENTRAL_COMPRESSED_SIZE) != size {
            return Err(Corrupt);
        }
        let mut header = [0; LOCAL_BYTES];
        source
            .read_at(
                take(&mut local, LOCAL_BYTES as u32, directory)?,
                &mut header,
            )
            .map_err(Io)?;
        if !header.starts_with(LOCAL_SIGNATURE)
            || header[LOCAL_SIGNATURE.len()..]
                != entry[CENTRAL_VERSION_NEEDED..CENTRAL_COMMENT_LENGTH]
        {
            return Err(Corrupt);
        }
        let mut central_name = [0; MAX_NAME];
        let mut local_name = [0; MAX_NAME];
        let central_name = &mut central_name[..len as usize];
        let local_name = &mut local_name[..len as usize];
        source
            .read_at(take(&mut index, len.into(), end)?, central_name)
            .map_err(Io)?;
        source
            .read_at(take(&mut local, len.into(), directory)?, local_name)
            .map_err(Io)?;
        if central_name != local_name || !valid_name(central_name) {
            return Err(Corrupt);
        }
        let start = take(&mut local, size, directory)?;
        if central_name == name.as_bytes()
            && found
                .replace((start, size, word(&entry, CENTRAL_CRC)))
                .is_some()
        {
            return Err(Corrupt);
        }
    }
    if index != end || local != directory {
        return Err(Corrupt);
    }
    let (start, size, crc32) = found.ok_or(Missing)?;
    Ok(Member {
        source,
        start,
        size,
        crc32,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    struct Bytes(Vec<u8>);

    impl ReadAt for Bytes {
        type Error = ();

        fn size(&self) -> u32 {
            self.0.len() as u32
        }

        fn read_at(&mut self, offset: u32, out: &mut [u8]) -> Result<(), ()> {
            let start = offset as usize;
            out.copy_from_slice(&self.0[start..start + out.len()]);
            Ok(())
        }
    }

    fn archive(names: &[u8]) -> Bytes {
        let mut data = Vec::new();
        let mut index = Vec::new();
        for &name in names {
            let offset = data.len() as u32;
            let mut local = [0; 30];
            local[..4].copy_from_slice(b"PK\x03\x04");
            local[18] = 3;
            local[22] = 3;
            local[26] = 1;
            data.extend(local);
            data.extend([name, name, 1, 2]);
            index.extend(*b"PK\x01\x02\0\0");
            index.extend(&local[4..]);
            index.extend([0; 10]);
            index.extend(offset.to_le_bytes());
            index.push(name);
        }
        let offset = data.len() as u32;
        let size = index.len() as u32;
        let n = names.len() as u8;
        data.extend(index);
        data.extend(*b"PK\x05\x06\0\0\0\0");
        data.extend([n, 0, n, 0]);
        data.extend(size.to_le_bytes());
        data.extend(offset.to_le_bytes());
        data.extend([0; 2]);
        Bytes(data)
    }

    #[test]
    fn member_is_relative_and_bounded() {
        let mut disk = archive(b"AB");
        let mut file = open(&mut disk, "B").unwrap();
        assert_eq!(file.size(), 3);
        let mut bytes = [0; 2];
        file.read_at(0, &mut bytes).unwrap();
        assert_eq!(bytes, [b'B', 1]);
        file.read_at(1, &mut bytes).unwrap();
        assert_eq!(bytes, [1, 2]);
        for offset in [2, u32::MAX] {
            assert_eq!(file.read_at(offset, &mut bytes), Err(Error::Range));
        }
    }

    #[test]
    fn reject_ambiguity_truncation_and_header_disagreement() {
        assert!(matches!(
            open(&mut archive(b"AA"), "A"),
            Err(Error::Corrupt)
        ));
        assert!(matches!(
            open(&mut archive(b"AB"), "C"),
            Err(Error::Missing)
        ));
        for size in 0..archive(b"AB").size() {
            let mut disk = archive(b"AB");
            disk.0.truncate(size as usize);
            assert!(open(&mut disk, "A").is_err());
        }
        for i in [
            0, 6, 8, 14, 18, 30, 34, 68, 76, 78, 96, 110, 115, 157, 170, 174, 178,
        ] {
            let mut disk = archive(b"AB");
            disk.0[i] ^= 0xff;
            assert!(open(&mut disk, "A").is_err(), "offset {i}");
        }
    }
}
