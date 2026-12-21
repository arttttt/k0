//! Standalone ARM zImage header and length checks.
const MAGIC: u32 = 0x016f_2818;
const MAGIC_OFFSET: usize = 0x24;
const START_OFFSET: usize = MAGIC_OFFSET + size_of::<u32>();
const END_OFFSET: usize = START_OFFSET + size_of::<u32>();
const HEADER_BYTES: usize = END_OFFSET + size_of::<u32>();

pub fn valid(image: &[u8]) -> bool {
    valid_header(image, image.len() as u32)
}

pub(crate) fn valid_header(image: &[u8], size: u32) -> bool {
    let Some(header) = image.get(..HEADER_BYTES) else {
        return false;
    };
    let word = |offset| {
        u32::from_le_bytes(
            header[offset..offset + size_of::<u32>()]
                .try_into()
                .unwrap(),
        )
    };
    word(MAGIC_OFFSET) == MAGIC && word(END_OFFSET).checked_sub(word(START_OFFSET)) == Some(size)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standalone_kernel_only() {
        let mut image = [0; 64];
        image[MAGIC_OFFSET..START_OFFSET].copy_from_slice(&MAGIC.to_le_bytes());
        image[END_OFFSET] = image.len() as u8;
        assert!(valid(&image));
        assert!(!valid(&image[..HEADER_BYTES - 1]));
        assert!(!valid(&image[..image.len() - 1]));
        image[START_OFFSET] = image[END_OFFSET] + 1;
        assert!(!valid(&image));
        image[START_OFFSET] = 0;
        image[MAGIC_OFFSET] = 0;
        assert!(!valid(&image));
    }
}
