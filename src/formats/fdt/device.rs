//! Resolve one root phandle against the complete path of an enabled device.
use super::visit_nodes;

/// Compile the port's identity into the lookup. A static pair of string
/// pointers would need absolute relocations in a position-independent image.
pub trait Device {
    const PATH: &'static str;
    const COMPATIBLE: &'static str;
}

/// Reject ambiguous handles, incompatible devices and disabled ancestors.
pub fn resolve<D: Device>(tree: &[u8], property: &[u8]) -> Option<u32> {
    let path = D::PATH.strip_prefix('/')?;
    let depth = path.split('/').count();
    let mut matched = 0;
    let mut requested = None;
    let mut found = false;
    visit_nodes(tree, |node| {
        if node.depth == 0 {
            let [value] = node.properties([property])?;
            let id = u32::from_be_bytes(value?.try_into().ok()?);
            if matches!(id, 0 | u32::MAX) {
                return None;
            }
            requested = Some(id);
        }
        let [handle, alias, status, compat] =
            node.properties([b"phandle", b"linux,phandle", b"status", b"compatible"])?;
        matched = matched.min(node.depth.saturating_sub(1));
        if matched < depth
            && node.depth == matched + 1
            && path.split('/').nth(matched)?.as_bytes() == node.name
        {
            if !matches!(status, None | Some(b"ok\0" | b"okay\0")) {
                return None;
            }
            matched += 1;
        }
        let id = requested?.to_be_bytes();
        if matched == depth && node.depth == depth {
            if found
                || handle != Some(&id)
                || alias.is_some_and(|v| v != id)
                || !compat?
                    .strip_suffix(&[0])?
                    .split(|b| *b == 0)
                    .any(|s| s == D::COMPATIBLE.as_bytes())
            {
                return None;
            }
            found = true;
        } else if handle == Some(&id) || alias == Some(&id) {
            return None;
        }
        Some(())
    })?;
    requested.filter(|_| found)
}
