//! Copy one selected image into caller-owned memory. No execution decision.
use crate::{
    boot::buffers::Buffers,
    config::source::BootSource,
    formats::{android, zip},
    fs, linux,
    storage::{ReadAt, ReadBlocks, gpt},
};

pub(crate) const LIMIT: u32 = 20 * 1024 * 1024;

pub(super) fn copy<'a, R: ReadAt>(
    image: &mut R,
    reserve: impl FnOnce([u32; 3]) -> Option<Buffers<'a>>,
) -> Result<Option<Buffers<'a>>, R::Error> {
    if image.size() > LIMIT {
        return Ok(None);
    }
    let layout = match android::Layout::read(image) {
        Ok(layout) => layout,
        Err(android::Error::Io(e)) => return Err(e),
        Err(_) => return Ok(None),
    };
    let sections = [layout.kernel, layout.ramdisk, layout.tree];
    let Some(mut buffers) = reserve(sections.map(|s| s.size)) else {
        return Ok(None);
    };
    for (part, section) in buffers.parts.iter_mut().zip(sections) {
        let Some(dst) = part.get_mut(..section.size as usize) else {
            buffers.clear();
            return Ok(None);
        };
        if let Err(e) = image.read_at(section.offset, dst) {
            buffers.clear();
            return Err(e);
        }
    }
    if !valid(&buffers.parts, layout.tree.size) {
        buffers.clear();
        return Ok(None);
    }
    Ok(Some(buffers))
}

pub(super) fn valid(parts: &[&mut [u8]; 3], tree_size: u32) -> bool {
    let [kernel, ramdisk, tree] = parts;
    linux::valid_zimage(kernel)
        && ramdisk.starts_with(&[0x1f, 0x8b, 8])
        && linux::tree_size(tree, tree_size) == Ok(tree_size as usize)
}

/// Only transport errors reach the host's reset path. A rejected file
/// leaves the controller healthy and supplies no completed buffers.
pub fn read<'a, D: ReadBlocks>(
    disk: &mut D,
    source: &BootSource<'_>,
    reserve: impl FnOnce([u32; 3]) -> Option<Buffers<'a>>,
) -> Result<Option<Buffers<'a>>, D::Error> {
    let mut partition = match gpt::open(disk, source.partition()) {
        Ok(partition) => partition,
        Err(gpt::Error::Io(e)) => return Err(e),
        Err(_) => return Ok(None),
    };
    let mut scratch = [0; 512];
    let result = fs::open_with_budget(
        &mut partition,
        source.path(),
        &mut scratch,
        LIMIT / 512 + 256,
    )
    .and_then(|mut file| {
        if let Some(name) = source.member() {
            let result = zip::open(&mut file, name).and_then(|mut item| copy(&mut item, reserve));
            match result {
                Err(zip::Error::Io(e)) => Err(e),
                Err(_) => Ok(None),
                Ok(data) => Ok(data),
            }
        } else {
            copy(&mut file, reserve)
        }
    });
    match result {
        Err(fs::Error::Io(gpt::Error::Io(e))) => Err(e),
        Err(_) => Ok(None),
        Ok(data) => Ok(data),
    }
}

/// Accept only a legacy Android layout from an already authenticated
/// download. Reuse section placement, zImage, ramdisk and DT checks.
#[cfg(feature = "fastboot")]
pub fn downloaded<'a>(
    image: &[u8],
    reserve: impl FnOnce([u32; 3]) -> Option<Buffers<'a>>,
) -> Option<Buffers<'a>> {
    if image.len() > LIMIT as usize {
        return None;
    }
    copy(&mut crate::storage::Bytes(image), reserve).ok()?
}
