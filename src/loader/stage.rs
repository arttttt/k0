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

/// Sections and the primary command line of one legacy image. The kit
/// path and a USB download share section placement, zImage, ramdisk and
/// DT checks. `image` holds the same bytes as `source`.
pub(super) fn sections<'a, 'i, R: ReadAt>(
    image: &'i [u8],
    source: &mut R,
    reserve: impl FnOnce([u32; 3]) -> Option<Buffers<'a>>,
) -> Result<Option<(Buffers<'a>, &'i str)>, R::Error> {
    let Some(command) = android::command_line(image) else {
        return Ok(None);
    };
    let Some(buffers) = copy(source, reserve)? else {
        return Ok(None);
    };
    Ok(Some((buffers, command)))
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

/// A staged legacy image with an owned copy of its command line. The
/// copy exists because the download buffer is cleared right after staging.
#[cfg(feature = "fastboot")]
pub struct Staged<'a> {
    pub buffers: Buffers<'a>,
    pub command: android::Command,
}

/// Stage a legacy Android layout from an already authenticated download.
/// The checks are those of the kit path. The port decides in its own
/// callback whether the device tree and command line suit the board.
#[cfg(feature = "fastboot")]
pub fn downloaded<'a>(
    image: &[u8],
    reserve: impl FnOnce([u32; 3]) -> Option<Buffers<'a>>,
) -> Option<Staged<'a>> {
    if image.len() > LIMIT as usize {
        return None;
    }
    let (buffers, command) = sections(image, &mut crate::storage::Bytes(image), reserve).ok()??;
    Some(Staged {
        buffers,
        command: android::Command::copy(command)?,
    })
}
