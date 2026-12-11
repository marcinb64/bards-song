//! A tiny, deterministic hash for content-derived ids.

/// FNV-1a 64-bit: stable across runs and platforms (unlike `std`'s
/// randomised hasher), so ids derived from it can be persisted.
pub(crate) fn fnv1a(bytes: &[u8]) -> u64 {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0100_0000_01b3;
    bytes.iter().fold(OFFSET, |hash, &byte| {
        (hash ^ u64::from(byte)).wrapping_mul(PRIME)
    })
}
