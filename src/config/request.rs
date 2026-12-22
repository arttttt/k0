//! Decode k0 requests after walking the firmware tree, before any device access.
use super::{
    firmware::{BootArgsInfo, BootArgsStatus, scan_chosen},
    source::BootSource,
};
use crate::boot::Error;
use crate::formats::fdt::tree_size;
use core::{ffi::CStr, ops::Range};

pub const MARKER: &CStr = c"k0,probe";

// Byte lengths of the diagnostic properties in the firmware tree.
// Trace has a trailing NUL outside the writable slots. Boot source is
// a variable-length string list validated by BootSource.
pub(crate) const CELL_BYTES: usize = size_of::<u32>();
const SECTION_COUNT: usize = 3;
pub(crate) const RANGE_BYTES: usize = 2 * CELL_BYTES;
pub(crate) const PLAN_BYTES: usize = SECTION_COUNT * RANGE_BYTES;
pub(crate) const DIGEST_BYTES: usize = 32;
pub(crate) const VERIFY_BYTES: usize = DIGEST_BYTES + 2 * CELL_BYTES;
pub(crate) const STAGE_BYTES: usize = PLAN_BYTES + SECTION_COUNT * DIGEST_BYTES;
const ENTRY_MAP_CELLS: usize = 5;
const ENTRY_MAP_BYTES: usize = ENTRY_MAP_CELLS * CELL_BYTES;
const TRACE_SLOTS: usize = 40;
pub(crate) const SLOT_BYTES: usize = 9;
pub(crate) const TRACE_BYTES: usize = TRACE_SLOTS * SLOT_BYTES;
const SECTOR_BYTES: usize = 512;
#[cfg(feature = "ext4")]
const FILE_SAMPLE_BYTES: usize = 4096;
#[cfg(feature = "ext4")]
const FILE_DATA_BYTES: usize = CELL_BYTES + FILE_SAMPLE_BYTES;

#[cfg(feature = "ext4")]
pub struct FileProbe<'a> {
    pub path: &'a str,
    pub sections: bool,
    pub stream: bool,
    pub member: Option<&'a str>,
    pub result: &'a mut [u8; FILE_DATA_BYTES],
}

pub struct PartitionProbe<'a> {
    pub name: &'a str,
    pub block: &'a mut [u8; SECTOR_BYTES],
    #[cfg(feature = "ext4")]
    pub file: Option<FileProbe<'a>>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ReleaseMode {
    #[default]
    Inspect,
    UsbControl,
    Kit,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TrialState {
    AppTailV1,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Profile {
    #[default]
    Public = 0,
    Dev = 1,
}

#[non_exhaustive]
pub struct Verification<'a> {
    pub mode: ReleaseMode,
    pub kernel_version: Option<&'a str>,
    pub signed_plan: bool,
    pub profile: Profile,
    pub trial_state: Option<TrialState>,
    pub manifest: &'a str,
    pub archive_sha256: Option<[u8; 32]>,
    pub kit_sha256: Option<[u8; 32]>,
    pub bootargs: Option<&'a str>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum BootDevice {
    #[default]
    Emmc,
    #[cfg(feature = "sd")]
    Sd,
}

pub struct Handoff<'a> {
    pub verification: Option<Verification<'a>>,
    pub boot_result: Option<&'a mut [u8; crate::formats::k0br::SIZE]>,
    pub initrd: Option<Range<u32>>,
    pub source: Option<BootSource<'a>>,
    pub device: BootDevice,
    pub recovery: bool,
    pub display: DisplayRequest,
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
    pub args_info: BootArgsInfo,
    pub marker: Option<&'a str>,
    pub verification: Option<&'a mut [u8; VERIFY_BYTES]>,
    pub plan: Option<&'a mut [u8; PLAN_BYTES]>,
    pub stage: Option<&'a mut [u8; STAGE_BYTES]>,
    pub entry_map: Option<&'a mut [u8; ENTRY_MAP_BYTES]>,
    pub trace: Option<&'a mut [u8; TRACE_BYTES]>,
    pub sector: Option<&'a mut [u8; SECTOR_BYTES]>,
    pub partition: Option<PartitionProbe<'a>>,
}

#[derive(Default)]
struct Fields {
    marker: Option<usize>,
    mode: ReleaseMode,
    kernel_version: Option<Range<usize>>,
    verify: Option<Range<usize>>,
    signed_plan: bool,
    profile: Option<Profile>,
    trial_state: Option<TrialState>,
    boot_result: Option<Range<usize>>,
    manifest: Option<Range<usize>>,
    archive_sha256: Option<[u8; 32]>,
    kit_sha256: Option<[u8; 32]>,
    plan: Option<Range<usize>>,
    stage: Option<Range<usize>>,
    entry_map: Option<Range<usize>>,
    source: Option<Range<usize>>,
    device: Option<BootDevice>,
    recovery: bool,
    storage_probe: bool,
    diagnostic: bool,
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
        self.diagnostic |= self.storage_probe
            || matches!(
                name,
                b"k0,entry-map" | b"k0,stage" | b"k0,trace" | b"k0,verify"
            );
        match name {
            #[cfg(feature = "ext4")]
            b"k0,plan" => {
                if self.plan.is_some() || data != [0; PLAN_BYTES] {
                    return None;
                }
                self.plan = Some(offset..offset + data.len());
            }
            b"k0,handoff" => {
                if !cfg!(feature = "handoff") || self.mode != ReleaseMode::Inspect {
                    return None;
                }
                self.mode = match data {
                    [0, 0, 0, 1] => ReleaseMode::UsbControl,
                    [0, 0, 0, 2] => ReleaseMode::Kit,
                    _ => return None,
                };
            }
            b"k0,kernel-version" => {
                let version = data.strip_suffix(&[0])?;
                // Match the common version field of both release formats.
                if self.kernel_version.is_some()
                    || version.len() > 63
                    || !version.first()?.is_ascii_alphanumeric()
                    || !version
                        .iter()
                        .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(c))
                {
                    return None;
                }
                self.kernel_version = Some(offset..offset + version.len());
            }
            b"k0,verify" => {
                if !cfg!(feature = "verify") || self.verify.is_some() || data != [0; VERIFY_BYTES] {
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
            b"k0,trial-state" => {
                if self.trial_state.is_some() || data != b"app-tail-v1\0" {
                    return None;
                }
                self.trial_state = Some(TrialState::AppTailV1);
            }
            b"k0,profile" => {
                if self.profile.is_some() {
                    return None;
                }
                self.profile = Some(match data {
                    b"dev\0" => Profile::Dev,
                    b"public\0" => Profile::Public,
                    _ => return None,
                });
            }
            name if name == crate::formats::k0br::PROPERTY.to_bytes() => {
                if self.boot_result.is_some()
                    || data.len() != crate::formats::k0br::SIZE
                    || data.iter().any(|&v| v != 0)
                {
                    return None;
                }
                self.boot_result = Some(offset..offset + data.len());
            }
            b"k0,signed-plan" => {
                if !cfg!(feature = "split") || self.signed_plan || !data.is_empty() {
                    return None;
                }
                self.signed_plan = true;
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
                if !cfg!(feature = "stage") || self.stage.is_some() || data != [0; STAGE_BYTES] {
                    return None;
                }
                self.stage = Some(offset..offset + data.len());
            }
            b"k0,entry-map" => {
                if self.entry_map.is_some() || data != [0; ENTRY_MAP_BYTES] {
                    return None;
                }
                self.entry_map = Some(offset..offset + data.len());
            }
            b"k0,wdt-probe" => return None,
            b"k0,on-failure" => {
                if !cfg!(feature = "handoff") || self.recovery || data != b"bootloader\0" {
                    return None;
                }
                self.recovery = true;
            }
            b"k0,boot-device" => {
                let device = match data {
                    b"emmc\0" => BootDevice::Emmc,
                    #[cfg(feature = "sd")]
                    b"sd\0" => BootDevice::Sd,
                    _ => return None,
                };
                if self.device.replace(device).is_some() {
                    return None;
                }
            }
            b"k0,boot-source" => {
                if self.source.is_some() || data.is_empty() {
                    return None;
                }
                self.source = Some(offset..offset + data.len());
            }
            key if key == MARKER.to_bytes() => {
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
            b"k0,trace" => {
                if self.trace.is_some() || data.len() != TRACE_BYTES + 1 || data[TRACE_BYTES] != 0 {
                    return None;
                }
                self.trace = Some(offset..offset + TRACE_BYTES);
            }
            #[cfg(feature = "storage")]
            b"k0,sector" => {
                if self.sector.is_some() || data.len() != SECTOR_BYTES {
                    return None;
                }
                self.sector = Some(offset..offset + SECTOR_BYTES);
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
                if self.app.is_some() || data.len() != SECTOR_BYTES {
                    return None;
                }
                self.app = Some(offset..offset + SECTOR_BYTES);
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
                // An unsupported diagnostic member is reported by the probe.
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
                if self.result.is_some()
                    || data.len() != FILE_DATA_BYTES
                    || data.iter().any(|&v| v != 0)
                {
                    return None;
                }
                self.result = Some(offset..offset + data.len());
            }
            b"k0,display" => {
                if self.display != DisplayRequest::Off {
                    return None;
                }
                self.display = match data {
                    [0, 0, 0, 1] => DisplayRequest::Colors,
                    [0, 0, 0, 2] if cfg!(feature = "display") => DisplayRequest::Inspect,
                    [0, 0, 0, 3] if cfg!(feature = "logo") => DisplayRequest::Logo,
                    [0, 0, 0, 4] if cfg!(feature = "display") => DisplayRequest::PanelState,
                    _ => return None,
                };
            }
            _ => {}
        }
        Some(())
    }

    fn validate(&self) -> Result<(), Error> {
        if self.diagnostic && self.marker.is_none() {
            return Err(Error::Tree);
        }
        let kit = self.mode == ReleaseMode::Kit;
        if self.recovery && (!kit || self.marker.is_some()) {
            return Err(Error::Tree);
        }
        if self.trial_state.is_some() && self.boot_result.is_none() {
            return Err(Error::Tree);
        }
        if (self.profile.is_some() || self.boot_result.is_some()) && !self.signed_plan {
            return Err(Error::Tree);
        }
        if self.boot_result.is_some() && self.recovery {
            return Err(Error::Tree);
        }
        if self.signed_plan {
            if !kit
                || self.manifest.is_some()
                || self.kernel_version.is_some()
                || self.archive_sha256.is_some()
                || self.kit_sha256.is_some()
                || self.marker.is_some()
                || self.source.is_none()
                || !matches!(self.display, DisplayRequest::Off | DisplayRequest::Logo)
            {
                return Err(Error::Tree);
            }
            return self.validate_storage();
        }
        if kit != self.kernel_version.is_some() || (kit && self.archive_sha256.is_none()) {
            return Err(Error::Tree);
        }
        if self.manifest.is_some() {
            self.validate_release()?;
        } else if self.mode != ReleaseMode::Inspect
            || self.archive_sha256.is_some()
            || self.verify.is_some()
        {
            return Err(Error::Tree);
        }

        let boot_logo = self.mode != ReleaseMode::Inspect && self.display == DisplayRequest::Logo;
        if self.display != DisplayRequest::Off && !boot_logo {
            if self.trace.is_none() || self.manifest.is_some() || self.stage.is_some() {
                return Err(Error::Tree);
            }
            if self.display.standalone() && (self.storage_probe || self.source.is_some()) {
                return Err(Error::Tree);
            }
        }
        self.validate_storage()
    }

    fn validate_release(&self) -> Result<(), Error> {
        if self.source.is_none() || self.stage.is_some() {
            return Err(Error::Tree);
        }
        // An ordinary request must explicitly select handoff. A diagnostic
        // request always has both outputs, even if it also selects handoff.
        match self.marker {
            None if self.mode != ReleaseMode::Inspect => Ok(()),
            Some(_) if self.verify.is_some() && self.trace.is_some() => Ok(()),
            _ => Err(Error::Tree),
        }
    }

    fn validate_storage(&self) -> Result<(), Error> {
        if (self.device.is_some() && self.source.is_none())
            || (self.source.is_some() && self.storage_probe)
            || (self.stage.is_some() && (self.source.is_none() || self.trace.is_none()))
            || (self.plan.is_some() && !self.sections)
            || (self.stream && (self.member.is_none() || self.sections))
            || self.path.is_some() != self.result.is_some()
            || ((self.member.is_some() || self.sections) && self.path.is_none())
            || (self.path.is_some() && (self.label.is_none() || self.trace.is_none()))
        {
            return Err(Error::Tree);
        }
        Ok(())
    }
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

fn output<const N: usize>(bytes: &mut [u8]) -> Result<Option<&mut [u8; N]>, Error> {
    if bytes.is_empty() {
        Ok(None)
    } else {
        bytes.try_into().map(Some).map_err(|_| Error::Tree)
    }
}

pub fn parse(blob: &mut [u8]) -> Result<Handoff<'_>, Error> {
    let size = tree_size(blob, blob.len() as u32)?;
    let blob = &mut blob[..size];
    let mut fields = Fields::default();
    let chosen = scan_chosen(blob, |key, offset, data| fields.property(key, offset, data))
        .ok_or(Error::Tree)?;
    fields.validate()?;
    let initrd = chosen.initrd();
    let [
        flag,
        verify,
        manifest,
        version,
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
        boot_result,
        source,
    ] = blob
        .get_disjoint_mut([
            fields.marker.map_or(0..0, |pos| pos..pos + 10),
            fields.verify.unwrap_or(0..0),
            fields.manifest.unwrap_or(0..0),
            fields.kernel_version.unwrap_or(0..0),
            chosen.args.unwrap_or(0..0),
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
            fields.boot_result.unwrap_or(0..0),
            fields.source.unwrap_or(0..0),
        ])
        .map_err(|_| Error::Tree)?;
    let source = if source.is_empty() {
        None
    } else {
        Some(boot_source(source).ok_or(Error::Tree)?)
    };
    // A verified standalone source requires both pins. Archive requests
    // and ordinary file probes cannot consume a kernel-manifest.bin digest.
    #[cfg(feature = "split")]
    if fields.signed_plan
        && source.as_ref().is_none_or(|s| {
            s.member().is_some()
                || s.path().len() > crate::fs::MAX_PATH - super::source::WORKING_SUFFIX.len()
        })
    {
        return Err(Error::Tree);
    }
    let split = !manifest.is_empty() && source.as_ref().is_some_and(|s| s.member().is_none());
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
        .filter(|_| chosen.args_info.status == BootArgsStatus::Valid);
    let verification = if manifest.is_empty() && !fields.signed_plan {
        None
    } else {
        Some(Verification {
            mode: fields.mode,
            signed_plan: fields.signed_plan,
            profile: fields.profile.unwrap_or_default(),
            trial_state: fields.trial_state,
            kernel_version: match fields.mode {
                ReleaseMode::Kit if fields.signed_plan => None,
                ReleaseMode::Kit => Some(core::str::from_utf8(version).map_err(|_| Error::Tree)?),
                ReleaseMode::Inspect | ReleaseMode::UsbControl => None,
            },
            archive_sha256: fields.archive_sha256,
            kit_sha256: fields.kit_sha256,
            manifest,
            bootargs,
        })
    };
    let boot_result = output(boot_result)?;
    let mut probe = Probe {
        args_info: chosen.args_info,
        marker: None,
        verification: output(verify)?,
        plan: output(plan)?,
        stage: output(stage)?,
        entry_map: output(entry_map)?,
        trace: output(trace)?,
        sector: output(sector)?,
        partition,
    };
    // Only an explicit, fully validated diagnostic request changes the input.
    if !flag.is_empty() {
        flag[0] = b'1';
        probe.marker = Some(core::str::from_utf8(flag).map_err(|_| Error::Tree)?);
    }
    Ok(Handoff {
        device: fields.device.unwrap_or_default(),
        recovery: fields.recovery,
        boot_result,
        verification,
        initrd,
        source,
        display: fields.display,
        probe,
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
        let handoff = parse(&mut blob).unwrap();
        assert!(handoff.source.is_none());
        let fields = handoff.probe;
        assert!(
            fields.trace.is_none()
                && fields.sector.is_none()
                && handoff.display == DisplayRequest::Off
        );
        assert_eq!(blob, expected);
        assert!(parse(&mut blob).is_err());
    }

    #[test]
    fn reject_truncation_or_corruption_before_mutation() {
        for end in 0..121 {
            assert!(parse(&mut tree()[..end]).is_err());
        }
        for pos in [0, 8, 11, 15, 23, 39, 68, 80, 83, 87, 88, 97, 98, 111, 112] {
            let mut blob = tree();
            blob[pos] = 255;
            let before = blob;
            assert!(parse(&mut blob).is_err());
            assert_eq!(blob, before);
        }
    }
}
