//! Validate the memory and CPU contract of the first supported release.
use k0::linux::chosen::{self, Item};

pub fn compatible(tree: &[u8], stdout: Option<&core::ffi::CStr>) -> bool {
    const TWO: &[u8] = &[0, 0, 0, 2];
    let mut seen = 0u32;
    if tree.get(16..20) != Some(&40u32.to_be_bytes()) || tree.get(40..56) != Some(&[0; 16]) {
        return false;
    }
    let valid = chosen::inspect_with_stdout(tree, stdout, |path, item| {
        let Item::Property(key, value) = item else {
            return match path {
                [node] if *node == b"memory" || node.starts_with(b"memory@") => {
                    *node == b"memory@80000000"
                }
                [b"reserved-memory", child] => {
                    matches!(*child, b"ramoops@fd400000" | b"reserved@fd4c0000")
                }
                _ => true,
            };
        };
        let (index, expected): (u32, &[u8]) = match (path, key) {
            ([], b"compatible") => (0, b"xiaomi,mocha\0nvidia,tegra124\0"),
            ([], b"#address-cells") => (1, TWO),
            ([], b"#size-cells") => (2, TWO),
            ([b"memory@80000000"], b"device_type") => (3, b"memory\0"),
            ([b"memory@80000000"], b"reg") => (4, &0x80000000_0000000080000000u128.to_be_bytes()),
            ([b"psci"], b"compatible") => (5, b"arm,psci-0.2\0"),
            ([b"psci"], b"method") => (6, b"smc\0"),
            ([b"reserved-memory"], b"#address-cells") => (7, TWO),
            ([b"reserved-memory"], b"#size-cells") => (8, TWO),
            ([b"reserved-memory"], b"ranges") => (9, &[]),
            ([b"reserved-memory", b"ramoops@fd400000"], b"reg") => {
                (10, &0xfd400000_00000000000c0000u128.to_be_bytes())
            }
            ([b"reserved-memory", b"reserved@fd4c0000"], b"reg") => {
                (11, &0xfd4c0000_0000000000140000u128.to_be_bytes())
            }
            ([b"reserved-memory", b"ramoops@fd400000"], b"no-map") => (12, &[]),
            ([b"reserved-memory", b"reserved@fd4c0000"], b"no-map") => (13, &[]),
            (_, b"device_type") if value == b"memory\0" => return false,
            _ => return true,
        };
        let mask = 1 << index;
        let matched = seen & mask == 0 && value == expected;
        seen |= mask;
        matched
    });
    valid.is_ok() && seen == (1 << 14) - 1
}

#[cfg(all(feature = "logo", feature = "split"))]
pub(super) fn display(tree: &[u8], stdout: Option<&core::ffi::CStr>) -> Option<u32> {
    const DC0: &[&[u8]] = &[b"host1x@50000000", b"dc@54200000"];
    let mut requested = None;
    let mut handle = None;
    let mut controller = false;
    let mut compatible = false;
    let mut enabled = None;
    let valid = chosen::inspect_with_stdout(tree, stdout, |path, item| {
        let Item::Property(name, value) = item else {
            if path == DC0 {
                return !core::mem::replace(&mut controller, true);
            }
            return true;
        };
        match (path, name) {
            ([], b"k0,framebuffer-handoff-v1") => {
                if value.len() != 4 || requested.is_some() {
                    return false;
                }
                requested = Some(u32::from_be_bytes(value.try_into().unwrap()));
            }
            (_, b"compatible") if value.split(|b| *b == 0).any(|s| s == b"simple-framebuffer") => {
                return false;
            }
            (DC0, b"compatible") => {
                if compatible || value != b"nvidia,tegra124-dc\0" {
                    return false;
                }
                compatible = true;
            }
            (DC0, b"status") => {
                if enabled
                    .replace(matches!(value, b"okay\0" | b"ok\0"))
                    .is_some()
                {
                    return false;
                }
            }
            (DC0, b"phandle") => {
                if value.len() != 4 || handle.is_some() {
                    return false;
                }
                handle = Some(u32::from_be_bytes(value.try_into().unwrap()));
            }
            (_, b"phandle" | b"linux,phandle")
                if requested.is_some_and(|id| value == id.to_be_bytes()) =>
            {
                return false;
            }
            _ => {}
        }
        true
    });
    let display = requested?;
    (valid.is_ok()
        && controller
        && compatible
        && enabled.unwrap_or(true)
        && !matches!(display, 0 | u32::MAX)
        && handle == Some(display))
    .then_some(display)
}
