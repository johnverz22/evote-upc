//! Shared receipt-code parsing for the operator's verify endpoint.
//!
//! The check itself lives in `api/verify.rs`; it reads `ballots.db` only,
//! writes nothing and logs nothing about the submitted value.

/// Exactly `N` bytes of hex, after trimming whitespace and lowercasing.
pub(crate) fn parse_hex<const N: usize>(raw: &str) -> Option<[u8; N]> {
    let raw = raw.trim().to_lowercase();
    if raw.len() != N * 2 || !raw.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = [0_u8; N];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&raw[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(out)
}
