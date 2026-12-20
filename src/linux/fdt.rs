//! Walk a trusted firmware tree, then change the marker only after validation.
use crate::boot::Error;
use crate::config::source::BootSource;
use core::ops::Range;

#[cfg(feature = "ext4")]
pub struct FileProbe<'a> {
    pub path: &'a str,
    pub sections: bool,
    pub stream: bool,
    pub member: Option<&'a str>,
    pub result: &'a mut [u8; 4100],
}

pub struct PartitionProbe<'a> {
    pub name: &'a str,
    pub block: &'a mut [u8; 512],
    #[cfg(feature = "ext4")]
    pub file: Option<FileProbe<'a>>,
}

pub struct Verification<'a> {
    pub handoff: bool,
    pub manifest: &'a str,
    pub archive_sha256: Option<[u8; 32]>,
    pub kit_sha256: Option<[u8; 32]>,
    pub bootargs: Option<&'a str>,
    pub args_info: [u32; 3],
    pub marker: &'a str,
    pub result: &'a mut [u8; 40],
}

pub struct Handoff<'a> {
    pub verification: Option<Verification<'a>>,
    pub initrd: Option<Range<u32>>,
    pub source: Option<BootSource<'a>>,
    pub probe: Probe<'a>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum DisplayRequest {
    #[default]
    Off,
    Colors,
    Inspect,
    Logo,
    PanelState,
}

impl DisplayRequest {
    pub fn standalone(self) -> bool {
        matches!(self, Self::Inspect | Self::Logo | Self::PanelState)
    }
}

pub struct Probe<'a> {
    pub plan: Option<&'a mut [u8; 24]>,
    pub stage: Option<&'a mut [u8; 120]>,
    pub entry_map: Option<&'a mut [u8; 20]>,
    pub trace: Option<&'a mut [u8; 360]>,
    pub sector: Option<&'a mut [u8; 512]>,
    pub partition: Option<PartitionProbe<'a>>,
    pub display: DisplayRequest,
}

fn word(data: &[u8], offset: usize) -> Option<usize> {
    let bytes = data.get(offset..)?.first_chunk::<4>()?;
    Some(u32::from_be_bytes(*bytes) as usize)
}

pub fn tree_size(prefix: &[u8], available: u32) -> Result<usize, Error> {
    let size = word(prefix, 4).ok_or(Error::Tree)?;
    if word(prefix, 0) != Some(0xd00d_feed)
        || !(40..=2 * 1024 * 1024).contains(&size)
        || size > available as usize
    {
        return Err(Error::Tree);
    }
    Ok(size)
}

fn cstr(data: &[u8]) -> Option<&[u8]> {
    let len = data.iter().position(|&b| b == 0)?;
    Some(&data[..len])
}

#[derive(Default)]
struct Fields {
    marker: Option<usize>,
    handoff: bool,
    verify: Option<Range<usize>>,
    manifest: Option<Range<usize>>,
    archive_sha256: Option<[u8; 32]>,
    kit_sha256: Option<[u8; 32]>,
    args: Option<Range<usize>>,
    args_info: [u32; 3],
    initrd_start: Option<u32>,
    initrd_end: Option<u32>,
    invalid_initrd: bool,
    plan: Option<Range<usize>>,
    stage: Option<Range<usize>>,
    entry_map: Option<Range<usize>>,
    source: Option<Range<usize>>,
    storage_probe: bool,
    trace: Option<Range<usize>>,
    sector: Option<Range<usize>>,
    app: Option<Range<usize>>,
    label: Option<Range<usize>>,
    path: Option<Range<usize>>,
    member: Option<Range<usize>>,
    result: Option<Range<usize>>,
    sections: bool,
    stream: bool,
    display: DisplayRequest,
}

impl Fields {
    fn property(&mut self, name: &[u8], offset: usize, data: &[u8]) -> Option<()> {
        // Detect conflicts even if the corresponding probe was compiled out.
        self.storage_probe |= matches!(
            name,
            b"k0,partition"
                | b"k0,app"
                | b"k0,sector"
                | b"k0,file"
                | b"k0,member"
                | b"k0,sections"
                | b"k0,stream"
                | b"k0,plan"
                | b"k0,file-data"
        );
        match name {
            b"linux,initrd-start" | b"linux,initrd-end" => {
                let field = if name == b"linux,initrd-start" {
                    &mut self.initrd_start
                } else {
                    &mut self.initrd_end
                };
                let value = match data {
                    [_, _, _, _] => word(data, 0),
                    [0, 0, 0, 0, _, _, _, _] => word(data, 4),
                    _ => None,
                };
                self.invalid_initrd |= field.is_some() || value.is_none();
                *field = value.map(|addr| addr as u32);
            }
            #[cfg(feature = "ext4")]
            b"k0,plan" => {
                if self.plan.is_some() || data != [0; 24] {
                    return None;
                }
                self.plan = Some(offset..offset + data.len());
            }
            #[cfg(feature = "verify")]
            b"bootargs" => {
                // The embedded kernel owns the original firmware arguments.
                // A field we cannot import disables only the external path.
                // Mocha EBT can omit the NUL. The property length bounds
                // the text in either case, excluding FDT alignment bytes.
                let text = cstr(data).unwrap_or(data);
                let status = if self.args.is_some() {
                    2
                } else if data[text.len()..].iter().any(|&b| b != 0) {
                    4
                } else if text.is_empty() || core::str::from_utf8(text).is_err() {
                    5
                } else {
                    1
                };
                self.args_info = [status, data.len() as u32, text.len() as u32];
                self.args = Some(offset..offset + text.len());
            }
            b"k0,handoff" => {
                if !cfg!(feature = "handoff") || self.handoff || data != [0, 0, 0, 1] {
                    return None;
                }
                self.handoff = true;
            }
            b"k0,verify" => {
                if !cfg!(feature = "verify") || self.verify.is_some() || data != [0; 40] {
                    return None;
                }
                self.verify = Some(offset..offset + data.len());
            }
            b"k0,archive-sha256" => {
                if !cfg!(feature = "verify") || self.archive_sha256.is_some() {
                    return None;
                }
                self.archive_sha256 = Some(data.try_into().ok()?);
            }
            b"k0,kit-sha256" => {
                if !cfg!(feature = "split") || self.kit_sha256.is_some() {
                    return None;
                }
                self.kit_sha256 = Some(data.try_into().ok()?);
            }
            b"k0,manifest" => {
                if !cfg!(feature = "verify") || self.manifest.is_some() {
                    return None;
                }
                let path = data.strip_suffix(&[0])?;
                #[cfg(feature = "verify")]
                if !crate::fs::valid_path(core::str::from_utf8(path).ok()?) {
                    return None;
                }
                self.manifest = Some(offset..offset + path.len());
            }
            b"k0,stage" => {
                if !cfg!(feature = "stage") || self.stage.is_some() || data != [0; 120] {
                    return None;
                }
                self.stage = Some(offset..offset + data.len());
            }
            b"k0,entry-map" => {
                if self.entry_map.is_some() || data != [0; 20] {
                    return None;
                }
                self.entry_map = Some(offset..offset + data.len());
            }
            b"k0,boot-source" => {
                if self.source.is_some() || data.is_empty() || data.len() > 358 {
                    return None;
                }
                self.source = Some(offset..offset + data.len());
            }
            b"k0,probe" => {
                let [b'0', b'-', nonce @ .., 0] = data else {
                    return None;
                };
                if self.marker.is_some()
                    || nonce.len() != 8
                    || !nonce
                        .iter()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b))
                {
                    return None;
                }
                self.marker = Some(offset);
            }
            #[cfg(any(feature = "storage", feature = "display"))]
            b"k0,trace" => {
                if self.trace.is_some() || data.len() != 361 || data[360] != 0 {
                    return None;
                }
                self.trace = Some(offset..offset + 360);
            }
            #[cfg(feature = "storage")]
            b"k0,sector" => {
                if self.sector.is_some() || data.len() != 512 {
                    return None;
                }
                self.sector = Some(offset..offset + 512);
            }
            #[cfg(feature = "storage")]
            b"k0,partition" => {
                let name = data.strip_suffix(&[0])?;
                if self.label.is_some() || !crate::config::source::valid_label(name) {
                    return None;
                }
                self.label = Some(offset..offset + name.len());
            }
            #[cfg(feature = "storage")]
            b"k0,app" => {
                if self.app.is_some() || data.len() != 512 {
                    return None;
                }
                self.app = Some(offset..offset + 512);
            }
            #[cfg(feature = "ext4")]
            b"k0,file" => {
                let path = core::str::from_utf8(data.strip_suffix(&[0])?).ok()?;
                if self.path.is_some() || !crate::fs::valid_path(path) {
                    return None;
                }
                self.path = Some(offset..offset + path.len());
            }
            #[cfg(feature = "ext4")]
            b"k0,member" => {
                let name = data.strip_suffix(&[0])?;
                if self.member.is_some() || name.is_empty() || name.contains(&0) {
                    return None;
                }
                self.member = Some(offset..offset + name.len());
            }
            #[cfg(feature = "ext4")]
            b"k0,stream" => {
                if self.stream || data != [0, 0, 0, 1] {
                    return None;
                }
                self.stream = true;
            }
            #[cfg(feature = "ext4")]
            b"k0,sections" => {
                if self.sections || data != [0, 0, 0, 1] {
                    return None;
                }
                self.sections = true;
            }
            #[cfg(feature = "ext4")]
            b"k0,file-data" => {
                if self.result.is_some() || data.len() != 4100 || data.iter().any(|&v| v != 0) {
                    return None;
                }
                self.result = Some(offset..offset + data.len());
            }
            #[cfg(feature = "display")]
            b"k0,display" => {
                if self.display != DisplayRequest::Off {
                    return None;
                }
                self.display = match data {
                    [0, 0, 0, 1] => DisplayRequest::Colors,
                    [0, 0, 0, 2] => DisplayRequest::Inspect,
                    [0, 0, 0, 3] if cfg!(feature = "logo") => DisplayRequest::Logo,
                    [0, 0, 0, 4] => DisplayRequest::PanelState,
                    _ => return None,
                };
            }
            _ => {}
        }
        Some(())
    }
}

/// A node's immediate properties, excluding all children. Depth zero is the root.
pub struct Node<'a> {
    pub depth: usize,
    pub name: &'a [u8],
    data: &'a [u8],
    strings: &'a [u8],
    offset: usize,
}

impl<'a> Node<'a> {
    fn each(&self, mut visit: impl FnMut(&[u8], usize, &'a [u8]) -> Option<()>) -> Option<()> {
        let mut pos = 0;
        while pos < self.data.len() {
            if word(self.data, pos)? == 4 {
                pos += 4;
                continue;
            }
            let len = word(self.data, pos + 4)?;
            let key = word(self.data, pos + 8)?;
            let name = cstr(self.strings.get(key..)?)?;
            pos += 12;
            visit(name, self.offset + pos, self.data.get(pos..)?.get(..len)?)?;
            pos += len.next_multiple_of(4);
        }
        Some(())
    }

    /// Missing keys are distinct from empty booleans. Reject repeated keys.
    pub fn properties<const N: usize>(&self, keys: [&[u8]; N]) -> Option<[Option<&'a [u8]>; N]> {
        let mut values = [None; N];
        self.each(|name, _, value| {
            if let Some(i) = keys.iter().position(|&key| key == name)
                && values[i].replace(value).is_some()
            {
                return None;
            }
            Some(())
        })?;
        Some(values)
    }
}

/// Read the firmware tree without requiring a packed layout or an empty /chosen.
pub fn visit_nodes<'a>(
    blob: &'a [u8],
    mut visit: impl FnMut(Node<'a>) -> Option<()>,
) -> Option<()> {
    let blob = blob.get(..tree_size(blob, u32::MAX).ok()?)?;
    let start = word(blob, 8)?;
    let names = word(blob, 12)?;
    if word(blob, 20)? != 17 || start < 40 || start & 3 != 0 {
        return None;
    }
    let strings = blob.get(names..)?.get(..word(blob, 32)?)?;
    let structure = blob.get(start..names)?.get(..word(blob, 36)?)?;
    let (mut depth, mut root) = (0usize, false);
    let mut pos = 0;
    loop {
        let token = word(structure, pos)?;
        pos += 4;
        match token {
            1 => {
                let name = cstr(&structure[pos..])?;
                if depth == 0 {
                    if root || !name.is_empty() {
                        return None;
                    }
                    root = true;
                }
                pos += (name.len() + 1).next_multiple_of(4);
                let first = pos;
                loop {
                    match word(structure, pos)? {
                        3 => {
                            let len = word(structure, pos + 4)?;
                            if len > structure.len() - pos {
                                return None;
                            }
                            pos += 12 + len.next_multiple_of(4);
                        }
                        4 => pos += 4,
                        _ => break,
                    }
                }
                visit(Node {
                    depth,
                    name,
                    data: &structure[first..pos],
                    strings,
                    offset: start + first,
                })?;
                depth += 1;
            }
            2 => depth = depth.checked_sub(1)?,
            4 => {}
            9 if root && depth == 0 => return Some(()),
            _ => return None,
        }
    }
}

fn scan(blob: &[u8]) -> Option<Fields> {
    let mut fields = Fields::default();
    visit_nodes(blob, |node| {
        if node.depth == 1 && node.name == b"chosen" {
            node.each(|key, offset, data| fields.property(key, offset, data))?;
        }
        Some(())
    })?;
    Some(fields)
}

fn boot_source(data: &[u8]) -> Option<BootSource<'_>> {
    #[cfg(feature = "ext4")]
    {
        let list = core::str::from_utf8(data.strip_suffix(&[0])?).ok()?;
        let mut fields = list.split('\0');
        let source = BootSource::new(fields.next()?, fields.next()?, fields.next())?;
        fields.next().is_none().then_some(source)
    }
    #[cfg(not(feature = "ext4"))]
    {
        let _ = data;
        None
    }
}

pub fn mark_handoff(blob: &mut [u8]) -> Result<Handoff<'_>, Error> {
    let size = tree_size(blob, blob.len() as u32)?;
    let blob = &mut blob[..size];
    let fields = scan(blob).ok_or(Error::Tree)?;
    let marker = fields.marker.ok_or(Error::Tree)?;
    let display = fields.display != DisplayRequest::Off;
    if (fields.display.standalone()
        && (fields.trace.is_none() || fields.storage_probe || fields.source.is_some()))
        || (fields.source.is_some() && fields.storage_probe)
        || (fields.stage.is_some()
            && (fields.source.is_none() || fields.trace.is_none() || display))
        || (fields.plan.is_some() && !fields.sections)
        || (fields.stream && (fields.member.is_none() || fields.sections))
        || ((fields.handoff || fields.archive_sha256.is_some()) && fields.verify.is_none())
        || fields.verify.is_some() != fields.manifest.is_some()
        || (fields.verify.is_some()
            && (fields.stage.is_some()
                || fields.source.is_none()
                || fields.trace.is_none()
                || display))
        || fields.path.is_some() != fields.result.is_some()
        || ((fields.member.is_some() || fields.sections) && fields.path.is_none())
        || (fields.path.is_some() && (fields.label.is_none() || fields.trace.is_none()))
    {
        return Err(Error::Tree);
    }
    let [
        flag,
        verify,
        manifest,
        args,
        stage,
        plan,
        entry_map,
        trace,
        sector,
        app,
        label,
        _path,
        _member,
        _result,
        source,
    ] = blob
        .get_disjoint_mut([
            marker..marker + 10,
            fields.verify.unwrap_or(0..0),
            fields.manifest.unwrap_or(0..0),
            fields.args.unwrap_or(0..0),
            fields.stage.unwrap_or(0..0),
            fields.plan.unwrap_or(0..0),
            fields.entry_map.unwrap_or(0..0),
            fields.trace.unwrap_or(0..0),
            fields.sector.unwrap_or(0..0),
            fields.app.unwrap_or(0..0),
            fields.label.unwrap_or(0..0),
            fields.path.unwrap_or(0..0),
            fields.member.unwrap_or(0..0),
            fields.result.unwrap_or(0..0),
            fields.source.unwrap_or(0..0),
        ])
        .map_err(|_| Error::Tree)?;
    let source = if source.is_empty() {
        None
    } else {
        Some(boot_source(source).ok_or(Error::Tree)?)
    };
    // A verified standalone source requires both pins. Archive requests
    // and ordinary file probes cannot consume a kit.bin digest.
    let split = !verify.is_empty() && source.as_ref().is_some_and(|s| s.member().is_none());
    if split != fields.kit_sha256.is_some() || (split && fields.archive_sha256.is_none()) {
        return Err(Error::Tree);
    }
    // Older trees may carry only the output buffer. Leave it untouched.
    let partition = if label.is_empty() {
        None
    } else {
        Some(PartitionProbe {
            name: core::str::from_utf8(label).map_err(|_| Error::Tree)?,
            block: app.try_into().map_err(|_| Error::Tree)?,
            #[cfg(feature = "ext4")]
            file: if _path.is_empty() {
                None
            } else {
                Some(FileProbe {
                    sections: fields.sections,
                    stream: fields.stream,
                    path: core::str::from_utf8(_path).map_err(|_| Error::Tree)?,
                    member: if _member.is_empty() {
                        None
                    } else {
                        Some(core::str::from_utf8(_member).map_err(|_| Error::Tree)?)
                    },
                    result: _result.try_into().map_err(|_| Error::Tree)?,
                })
            },
        })
    };
    let manifest = core::str::from_utf8(manifest).map_err(|_| Error::Tree)?;
    let bootargs = core::str::from_utf8(args)
        .ok()
        .filter(|_| fields.args_info[0] == 1);
    flag[0] = b'1';
    let verification = if verify.is_empty() {
        None
    } else {
        Some(Verification {
            handoff: fields.handoff,
            archive_sha256: fields.archive_sha256,
            kit_sha256: fields.kit_sha256,
            manifest,
            bootargs,
            args_info: fields.args_info,
            marker: core::str::from_utf8(flag).map_err(|_| Error::Tree)?,
            result: verify.try_into().map_err(|_| Error::Tree)?,
        })
    };
    let initrd = match (fields.initrd_start, fields.initrd_end) {
        (Some(start), Some(end)) if !fields.invalid_initrd && start < end => Some(start..end),
        _ => None,
    };
    Ok(Handoff {
        verification,
        initrd,
        source,
        probe: Probe {
            plan: plan.try_into().ok(),
            stage: stage.try_into().ok(),
            entry_map: entry_map.try_into().ok(),
            trace: trace.try_into().ok(),
            sector: sector.try_into().ok(),
            partition,
            display: fields.display,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "storage")]
    #[test]
    fn bounded_partition_selection() {
        let mut too_long = [b'x'; 38];
        too_long[37] = 0;
        for bad in [
            b"\0".as_slice(),
            b"no-terminator",
            b"a/b\0",
            b"a\0b\0",
            &too_long,
        ] {
            assert!(
                Fields::default()
                    .property(b"k0,partition", 0, bad)
                    .is_none()
            );
        }
        let mut f = Fields::default();
        assert!(f.property(b"k0,partition", 4, b"boot-A.1\0").is_some());
        assert_eq!(f.label, Some(4..12));
        assert!(f.property(b"k0,partition", 14, b"other\0").is_none());
    }

    #[test]
    fn one_zeroed_entry_map_only() {
        let mut f = Fields::default();
        for bad in [&[0; 19][..], &[0; 21], &[1; 20]] {
            assert!(f.property(b"k0,entry-map", 4, bad).is_none());
        }
        assert!(f.property(b"k0,entry-map", 4, &[0; 20]).is_some());
        assert_eq!(f.entry_map, Some(4..24));
        assert!(f.property(b"k0,entry-map", 40, &[0; 20]).is_none());
    }

    fn tree() -> [u8; 121] {
        let mut b = [0; 121];
        for (off, value) in [
            (0, 0xd00d_feedu32),
            (4, 121),
            (8, 56),
            (12, 112),
            (16, 40),
            (20, 17),
            (24, 16),
            (32, 9),
            (36, 56),
            (56, 1),
            (64, 1),
            (76, 3),
            (80, 11),
            (100, 2),
            (104, 2),
            (108, 9),
        ] {
            b[off..off + 4].copy_from_slice(&value.to_be_bytes());
        }
        b[68..74].copy_from_slice(b"chosen");
        b[88..98].copy_from_slice(b"0-0123abcd");
        b[112..120].copy_from_slice(b"k0,probe");
        b
    }

    #[test]
    fn change_exactly_one_byte_once() {
        let mut blob = tree();
        let mut expected = blob;
        expected[88] = b'1';
        let handoff = mark_handoff(&mut blob).unwrap();
        assert!(handoff.source.is_none());
        let fields = handoff.probe;
        assert!(
            fields.trace.is_none()
                && fields.sector.is_none()
                && fields.display == DisplayRequest::Off
        );
        assert_eq!(blob, expected);
        assert!(mark_handoff(&mut blob).is_err());
    }

    #[test]
    fn reject_truncation_or_corruption_before_mutation() {
        for end in 0..121 {
            assert!(mark_handoff(&mut tree()[..end]).is_err());
        }
        for pos in [0, 8, 11, 15, 23, 39, 68, 80, 83, 87, 88, 97, 98, 111, 112] {
            let mut blob = tree();
            blob[pos] = 255;
            let before = blob;
            assert!(mark_handoff(&mut blob).is_err());
            assert_eq!(blob, before);
        }
    }
}
