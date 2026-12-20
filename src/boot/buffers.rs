//! Exclusive destinations for the kernel, ramdisk and device tree.
pub struct Buffers<'a> {
    pub starts: [u32; 3],
    pub parts: [&'a mut [u8]; 3],
}

impl Buffers<'_> {
    pub fn clear(&mut self) {
        for part in &mut self.parts {
            part.fill(0);
        }
    }
}
