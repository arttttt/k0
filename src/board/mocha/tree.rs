//! Validate the memory and CPU contract of the first supported release.
use k0::{
    formats::fdt::{self, Item},
    linux::chosen,
};

pub fn compatible(tree: &[u8], stdout: Option<&core::ffi::CStr>) -> bool {
    const TWO: &[u8] = &[0, 0, 0, 2];
    let mut seen = 0u32;
    if !fdt::empty_reservations(tree) {
        return false;
    }
    let mut policy = chosen::Policy::new(stdout);
    let valid = fdt::visit_packed(tree, |path, item| {
        policy.observe(path, item);
        if matches!(item, Item::Nop) {
            return true;
        }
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
    valid.is_some() && policy.finish().is_ok() && seen == (1 << 14) - 1
}
