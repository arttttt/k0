pub mod chosen;
mod fdt;

#[cfg(feature = "ext4")]
pub use fdt::FileProbe;
pub use fdt::{
    DisplayRequest, Handoff, Node, PartitionProbe, Probe, Verification, mark_handoff, tree_size,
    visit_nodes,
};

pub fn valid_zimage(image: &[u8]) -> bool {
    zimage_header(image, image.len() as u32)
}

pub(crate) fn zimage_header(image: &[u8], size: u32) -> bool {
    let Some(header) = image.get(36..48) else {
        return false;
    };
    let word = |offset| u32::from_le_bytes(header[offset..offset + 4].try_into().unwrap());
    word(0) == 0x016f_2818 && word(8).checked_sub(word(4)) == Some(size)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standalone_kernel_only() {
        let mut image = [0; 64];
        image[36..40].copy_from_slice(&0x016f_2818u32.to_le_bytes());
        image[44] = 64;
        assert!(valid_zimage(&image));
        assert!(!valid_zimage(&image[..47]));
        assert!(!valid_zimage(&image[..63]));
        image[40] = 65;
        assert!(!valid_zimage(&image));
        image[40] = 0;
        image[36] = 0;
        assert!(!valid_zimage(&image));
    }
}
