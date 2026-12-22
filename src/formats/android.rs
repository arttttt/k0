//! Legacy Android boot images with a separate DTB and no second stage.
//! File ranges are independent of any physical addresses in the header.
use crate::storage::ReadAt;

const MAGIC: &[u8] = b"ANDROID!";
const LAYOUT_BYTES: usize = 48;
const PAGE_SIZES: [u32; 4] = [2048, 4096, 8192, 16384];
const MIN_DTB_BYTES: u32 = super::fdt::wire::HEADER_BYTES as u32;
const KERNEL_SIZE: usize = 8;
const RAMDISK_SIZE: usize = 16;
const SECOND_SIZE: usize = 24;
const PAGE_SIZE: usize = 36;
const DT_SIZE: usize = 40;
const UNUSED: usize = 44;

// Legacy boot_img_hdr.cmdline follows the 16-byte product name.
const CMDLINE_OFFSET: usize = 64;
const CMDLINE_SIZE: usize = 512;

/// Borrow the primary command line from a bounded legacy image.
/// This checks only the field. Layout validation is separate.
pub fn command_line(image: &[u8]) -> Option<&str> {
    let field = image.get(CMDLINE_OFFSET..CMDLINE_OFFSET + CMDLINE_SIZE)?;
    let end = field.iter().position(|&b| b == 0)?;
    if field[end..].iter().any(|&b| b != 0) {
        return None;
    }
    core::str::from_utf8(&field[..end]).ok()
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error<E> {
    Io(E),
    Format,
    Unsupported,
    Layout,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Section {
    pub offset: u32,
    pub size: u32,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Layout {
    pub kernel: Section,
    pub ramdisk: Section,
    pub tree: Section,
}

impl Layout {
    pub fn read<R: ReadAt>(image: &mut R) -> Result<Self, Error<R::Error>> {
        let mut header = [0; LAYOUT_BYTES];
        let length = image.size();
        if length < header.len() as u32 {
            return Err(Error::Layout);
        }
        image.read_at(0, &mut header).map_err(Error::Io)?;
        if !header.starts_with(MAGIC) {
            return Err(Error::Format);
        }
        let word =
            |i: usize| u32::from_le_bytes(header[i..i + size_of::<u32>()].try_into().unwrap());
        let page = word(PAGE_SIZE);
        // Only the legacy --dt layout uses offset 40 as a DTB size.
        if !PAGE_SIZES.contains(&page)
            || word(SECOND_SIZE) != 0
            || word(DT_SIZE) < MIN_DTB_BYTES
            || word(UNUSED) != 0
        {
            return Err(Error::Unsupported);
        }
        let mut offset = page;
        let mut take = |size: u32| {
            let section = Section { offset, size };
            offset = offset
                .checked_add(size)
                .and_then(|end| end.checked_next_multiple_of(page))
                .filter(|&end| size > 0 && end <= length)
                .ok_or(Error::Layout)?;
            Ok(section)
        };
        let layout = Self {
            kernel: take(word(KERNEL_SIZE))?,
            ramdisk: take(word(RAMDISK_SIZE))?,
            tree: take(word(DT_SIZE))?,
        };
        if offset != length {
            return Err(Error::Layout);
        }
        Ok(layout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_line_borrows_only_the_primary_field() {
        let mut image = [0; CMDLINE_OFFSET + CMDLINE_SIZE + 1];
        image[CMDLINE_OFFSET - 1] = 0xff;
        image[CMDLINE_OFFSET + CMDLINE_SIZE] = 0xff;
        assert_eq!(command_line(&image), Some(""));
        let args = b"console=tty0 quiet";
        image[CMDLINE_OFFSET..][..args.len()].copy_from_slice(args);
        assert_eq!(command_line(&image), Some("console=tty0 quiet"));

        image[CMDLINE_OFFSET..][..CMDLINE_SIZE - 1].fill(b'x');
        assert_eq!(command_line(&image).unwrap().len(), CMDLINE_SIZE - 1);
    }

    #[test]
    fn reject_incomplete_or_malformed_command_lines() {
        let mut image = [0; CMDLINE_OFFSET + CMDLINE_SIZE];
        assert_eq!(command_line(&image[..image.len() - 1]), None);
        let last = image.len() - 1;
        image[last] = b'x';
        assert_eq!(command_line(&image), None); // Nonzero padding after NUL.
        image[CMDLINE_OFFSET..].fill(b'x');
        assert_eq!(command_line(&image), None); // No terminator.
        image[CMDLINE_OFFSET] = 0xff;
        image[last] = 0;
        assert_eq!(command_line(&image), None); // Invalid UTF-8.
    }

    struct Image {
        header: [u8; 48],
        length: u32,
        failed: bool,
    }

    impl ReadAt for Image {
        type Error = ();

        fn size(&self) -> u32 {
            self.length
        }

        fn read_at(&mut self, offset: u32, out: &mut [u8]) -> Result<(), ()> {
            assert_eq!(offset, 0);
            assert!(out.len() <= self.length as usize);
            if self.failed {
                return Err(());
            }
            out.copy_from_slice(&self.header);
            Ok(())
        }
    }

    fn image() -> Image {
        let mut header = [0; 48];
        header[..8].copy_from_slice(b"ANDROID!");
        for (i, n) in [(8, 2049u32), (16, 2048), (36, 2048), (40, 80)] {
            header[i..i + 4].copy_from_slice(&n.to_le_bytes());
        }
        Image {
            header,
            length: 5 * 2048,
            failed: false,
        }
    }

    #[test]
    fn only_file_offsets_control_the_layout() {
        let mut input = image();
        input.header[12..16].fill(0xff);
        let layout = Layout::read(&mut input).unwrap();
        assert_eq!(
            layout.kernel,
            Section {
                offset: 2048,
                size: 2049
            }
        );
        assert_eq!(
            layout.ramdisk,
            Section {
                offset: 6144,
                size: 2048
            }
        );
        assert_eq!(
            layout.tree,
            Section {
                offset: 8192,
                size: 80
            }
        );
        input.failed = true;
        assert_eq!(Layout::read(&mut input), Err(Error::Io(())));
    }

    #[test]
    fn reject_unsupported_layouts_and_wrapping_ranges() {
        for length in [0, 47, 10239, 10241] {
            let mut input = image();
            input.length = length;
            assert_eq!(Layout::read(&mut input), Err(Error::Layout));
        }
        for (pos, value) in [
            (0, 0u32),
            (8, 0),
            (16, 0),
            (24, 1),
            (36, 0),
            (36, 3072),
            (40, 0),
            (40, 2),
            (44, 1),
            (8, u32::MAX),
            (8, u32::MAX - 2048),
            (16, u32::MAX),
            (40, u32::MAX),
        ] {
            let mut input = image();
            input.header[pos..pos + 4].copy_from_slice(&value.to_le_bytes());
            assert!(Layout::read(&mut input).is_err());
        }
    }
}
