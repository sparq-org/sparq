use std::cell::Cell;

thread_local! {
    static STATE: Cell<u64> = Cell::new(seed());
}

/// Fresh per-thread entropy for the splitmix64 state.
#[cfg(not(target_arch = "wasm32"))]
fn seed() -> u64 {
    u64::from_le_bytes(uuid::Uuid::new_v4().as_bytes()[..8].try_into().expect("8 bytes"))
}

/// Fresh entropy from `crypto.getRandomValues`. RAND() has no cryptographic
/// requirement, so a host without Web Crypto falls back to the clock rather
/// than aborting the module.
#[cfg(target_arch = "wasm32")]
fn seed() -> u64 {
    let mut bytes = [0u8; 8];
    match getrandom::fill(&mut bytes) {
        Ok(()) => u64::from_le_bytes(bytes),
        Err(_) => js_sys::Date::now().to_bits(),
    }
}

/// The next value in `[0, 1)` — splitmix64 output through the same 53-bit
/// mantissa construction the old per-row OS draw used.
pub(super) fn next() -> f64 {
    STATE.with(|s| {
        let seed = s.get().wrapping_add(0x9E37_79B9_7F4A_7C15);
        s.set(seed);
        let mut z = seed;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        (z >> 11) as f64 / (1u64 << 53) as f64
    })
}

/// A fresh version-4 UUID, hyphenated and lower-case, for UUID()/STRUUID().
/// `None` when the platform entropy source fails (a per-row error).
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn uuid_v4() -> Option<String> {
    Some(uuid::Uuid::new_v4().to_string())
}

/// A fresh version-4 UUID from `crypto.getRandomValues`. Unlike RAND(), a UUID
/// promises uniqueness, so a failed entropy read is an error, never a clock guess.
#[cfg(target_arch = "wasm32")]
pub(super) fn uuid_v4() -> Option<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).ok()?;
    Some(format_v4(bytes))
}

/// RFC 9562 §5.4: sets the version (4) and variant (10xx) bits of 16 random
/// bytes and formats them as `8-4-4-4-12` lower-case hex.
#[cfg(any(test, target_arch = "wasm32"))]
fn format_v4(mut b: [u8; 16]) -> String {
    use std::fmt::Write;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let mut out = String::with_capacity(36);
    for (i, byte) in b.iter().enumerate() {
        if matches!(i, 4 | 6 | 8 | 10) {
            out.push('-');
        }
        let _ = write!(out, "{byte:02x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::format_v4;

    /// The wasm formatter agrees with the uuid crate the native build uses.
    #[test]
    fn format_v4_matches_uuid_crate() {
        for bytes in [[0u8; 16], [0xff; 16], *uuid::Uuid::new_v4().as_bytes(), core::array::from_fn(|i| i as u8 * 17)] {
            let mut versioned = bytes;
            versioned[6] = (versioned[6] & 0x0f) | 0x40;
            versioned[8] = (versioned[8] & 0x3f) | 0x80;
            let expected = uuid::Uuid::from_bytes(versioned);
            assert_eq!(expected.get_version_num(), 4);
            assert_eq!(expected.get_variant(), uuid::Variant::RFC4122);
            assert_eq!(format_v4(bytes), expected.to_string());
        }
    }
}
