//! Verify the numbered kernel release's latest.json. This deliberately accepts one
//! serialization only. The caller still has to check the entire ZIP against
//! the returned length and digest before using its contents.

use base64ct::{Base64, Encoding};
use ed25519_dalek::{Signature, VerifyingKey};

#[derive(Debug, PartialEq, Eq)]
pub struct Manifest {
    pub sequence: u32,
    pub size: u32,
    pub sha256: [u8; 32],
}

pub(super) fn identifier(value: &str) -> bool {
    value
        .as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphanumeric)
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

// The signed URL identifies the release. Firmware never follows it.
fn asset(url: &str, sequence: &str) -> Option<()> {
    let path = url
        .strip_prefix("https://")?
        .strip_suffix("/kernel.zip")?
        .strip_suffix(sequence)?
        .strip_suffix("/releases/download/kernel-")?;
    let (host, repository) = path.split_once('/')?;
    let (owner, name) = repository.split_once('/')?;
    let valid_host = host.split('.').all(|label| {
        identifier(label) && !label.contains('_') && !label.ends_with('-') && label.len() <= 63
    });
    (valid_host && identifier(owner) && identifier(name)).then_some(())
}

fn payload(
    text: &str,
    device: &str,
    system: &str,
    expected_version: Option<&str>,
) -> Option<Manifest> {
    if !identifier(device) || !identifier(system) {
        return None;
    }
    let (number, rest) = text
        .strip_prefix(r#"{"component":"kernel","device":""#)?
        .strip_prefix(device)?
        .strip_prefix(r#"","peer":"*","sequence":"#)?
        .split_once(r#","sha256":""#)?;
    if !matches!(number.as_bytes(), [b'1'..=b'9', ..]) {
        return None;
    }
    let sequence = number.parse::<u32>().ok()?;
    if sequence > i32::MAX as u32 {
        return None;
    }
    let (hash, rest) = rest.split_once(r#"","size":"#)?;
    let (size, rest) = rest.split_once(r#","system":""#)?;
    let (url, version) = rest
        .strip_prefix(system)?
        .strip_prefix(r#"","url":""#)?
        .split_once(r#"","version":""#)?;
    asset(url, number)?;
    let version = version.strip_suffix(r#""}"#)?;
    if !identifier(version)
        || expected_version.is_some_and(|expected| expected != version)
        || !matches!(size.as_bytes(), [b'1'..=b'9', ..])
    {
        return None;
    }
    let size = size.parse::<u32>().ok()?;
    if size > crate::boot::MAX_PAYLOAD
        || hash.len() != 64
        || hash
            .bytes()
            .any(|b| !matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return None;
    }
    let mut sha256 = [0; 32];
    for (out, pair) in sha256.iter_mut().zip(hash.as_bytes().as_chunks::<2>().0) {
        *out = u8::from_str_radix(core::str::from_utf8(pair).ok()?, 16).ok()?;
    }
    Some(Manifest {
        sequence,
        size,
        sha256,
    })
}

/// Check the exact signed bytes against the caller's trusted public key.
/// The legacy envelope is bounded to 1024 bytes including its final newline.
pub fn verify(
    envelope: &[u8],
    key: &[u8; 32],
    device: &str,
    system: &str,
    expected_version: Option<&str>,
) -> Option<Manifest> {
    if envelope.len() > 1024 {
        return None;
    }
    let body = envelope
        .strip_prefix(b"{\"payload\": \"")?
        .strip_suffix(b"\"}\n")?;
    // Exactly 88 padded Base64 characters encode a 64-byte signature.
    let (quoted, encoded) = body.split_at(body.len().checked_sub(88)?);
    let mut quoted = quoted.strip_suffix(b"\", \"signature\": \"")?;
    let mut signature = [0; 64];
    if Base64::decode(encoded, &mut signature).ok()?.len() != 64 {
        return None;
    }

    // Undo only the outer string's escaped quotes. Never reserialize the
    // signed JSON or normalize any byte before signature verification.
    let mut bytes = [0; 896];
    let mut len = 0;
    while let Some((&byte, rest)) = quoted.split_first() {
        quoted = rest;
        *bytes.get_mut(len)? = match byte {
            b'\\' => {
                quoted = quoted.strip_prefix(b"\"")?;
                b'"'
            }
            b'"' => return None,
            0x20..=0x7e => byte,
            _ => return None,
        };
        len += 1;
    }
    let message = &bytes[..len];
    let manifest = payload(
        core::str::from_utf8(message).ok()?,
        device,
        system,
        expected_version,
    )?;
    VerifyingKey::from_bytes(key)
        .ok()?
        .verify_strict(message, &Signature::from_bytes(&signature))
        .ok()?;
    Some(manifest)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Exercise the grammar independently of signature failures on edits.
    const SAMPLE: &str = concat!(
        r#"{"component":"kernel","device":"board","peer":"*","sequence":1,"#,
        r#""sha256":""#,
        "abababababababababababababababab",
        "abababababababababababababababab",
        r#"","#,
        r#""size":123,"system":"os-v1","#,
        r#""url":"https://host.example/team/project/releases/download/kernel-1/kernel.zip","#,
        r#""version":"7.3.9-test"}"#,
    );

    #[test]
    fn canonical_fields_and_size_limits() {
        for size in [1, 123, 20 * 1024 * 1024] {
            let text = SAMPLE.replace("123", &std::format!("{size}"));
            let manifest = payload(&text, "board", "os-v1", None).unwrap();
            assert_eq!(manifest.size, size);
            assert_eq!(manifest.sha256, [0xab; 32]);
        }
        for size in [
            "0",
            "0123",
            "+1",
            "-1",
            "1.0",
            "1e2",
            "20971521",
            "4294967296",
        ] {
            assert!(payload(&SAMPLE.replace("123", size), "board", "os-v1", None).is_none());
        }
    }

    #[test]
    fn requested_version_must_match_exactly() {
        for version in ["7.3.9", "7.3.9-test2", "7.3.9-TEST", ""] {
            assert!(payload(SAMPLE, "board", "os-v1", Some(version)).is_none());
        }
        assert!(payload(SAMPLE, "board", "os-v1", Some("7.3.9-test")).is_some());
    }

    #[test]
    fn numbered_tag_must_match_a_canonical_sequence() {
        for number in [
            "2",
            "137",
            "2147483647",
            "0",
            "01",
            "+1",
            "-2",
            "2147483648",
        ] {
            let text = SAMPLE
                .replace(r#""sequence":1"#, &std::format!(r#""sequence":{number}"#))
                .replace("kernel-1/", &std::format!("kernel-{number}/"));
            let parsed = payload(&text, "board", "os-v1", None);
            if matches!(number, "2" | "137" | "2147483647") {
                assert_eq!(parsed.unwrap().sequence, number.parse::<u32>().unwrap());
            } else {
                assert!(parsed.is_none());
            }
        }
    }

    #[test]
    fn reject_other_releases_and_noncanonical_payloads() {
        assert!(payload(SAMPLE, "other", "os-v1", None).is_none());
        assert!(payload(SAMPLE, "board", "os-v2", None).is_none());
        for (from, to) in [
            ("\"kernel\"", "\"system\""),
            ("\"*\"", "\"other\""),
            ("\"sequence\":1", "\"sequence\":2"),
            ("abab", "ABAB"),
            ("abab", "ab"),
            ("https://", "http://"),
            ("kernel-1/", "kernel-2/"),
            ("kernel.zip", "boot.img"),
            ("7.3.9-test", ""),
            ("7.3.9-test", "bad version"),
            ("{", "{\"changes\":{},"),
            ("}", ",\"tag\":\"kernel-1\"}"),
            ("123", "123,\"size\":123"),
            ("123", " 123"),
        ] {
            let text = SAMPLE.replace(from, to);
            assert!(payload(&text, "board", "os-v1", None).is_none(), "{text}");
        }
    }
}
