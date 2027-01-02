//! Generate a read-only Unicode mapping table from the same standard library
//! as the engine. Only public query compilation uses this code. Nothing in
//! the table or its layout depends on an operand.
use std::{collections::HashMap, sync::OnceLock};

pub(crate) struct Mapping {
    pub(crate) data: Vec<u128>,
    pub(crate) digest: [u8; 32],
}

pub(crate) fn mapping() -> &'static Mapping {
    static TABLE: OnceLock<Mapping> = OnceLock::new();
    TABLE.get_or_init(build)
}

// Store a replacement's UTF-8 bytes and length. Zero means copy the
// original sequence, including U+0000. Each half uses 51 bits.
fn replacement(c: char, mut mapped: impl Iterator<Item = char>) -> u128 {
    let first = mapped.next().unwrap();
    let mut mapped = mapped.peekable();
    if first == c && mapped.peek().is_none() {
        return 0;
    }
    let mut bytes = [0; 8];
    let mut len = 0;
    for ch in std::iter::once(first).chain(mapped) {
        len += ch.encode_utf8(&mut bytes[len..]).len();
    }
    assert!(len <= 6 && len <= 3 * c.len_utf8());
    u128::from(u64::from_le_bytes(bytes)) | ((len as u128) << 48)
}

// Final sigma is the context-sensitive mapping in str::to_lowercase.
// Probe the pinned library's exact Cased and Case_Ignorable transition
// after both possible left contexts. An ignorable character preserves it.
fn transition(c: char) -> u128 {
    let mut buf = [0; 8];
    buf[0] = b'A';
    let end = 1 + c.encode_utf8(&mut buf[1..]).len();
    'Σ'.encode_utf8(&mut buf[end..]);
    let probe = std::str::from_utf8(&buf[..end + 2]).unwrap();
    if probe[1..].to_lowercase().ends_with('ς') {
        1
    } else if probe.to_lowercase().ends_with('ς') {
        2
    } else {
        0
    }
}

fn entry(code: u32) -> u128 {
    let Some(c) = char::from_u32(code) else {
        return 0;
    };
    replacement(c, c.to_lowercase())
        | (replacement(c, c.to_uppercase()) << 51)
        | (transition(c) << 102)
}

fn build() -> Mapping {
    // A three-level radix tree with shared identical pages. Insertion order
    // is scalar order, independent of the hash map's iteration order.
    const ROOTS: usize = 0x110000 / 1024;
    let mut data = vec![0; ROOTS];
    let mut pages = HashMap::new();
    let mut intern = |page: [u128; 32], data: &mut Vec<u128>| {
        *pages.entry(page).or_insert_with(|| {
            let offset = data.len() as u128;
            data.extend(page);
            offset
        })
    };
    for root in 0..ROOTS {
        let branch = std::array::from_fn(|mid| {
            let leaf = std::array::from_fn(|low| entry((root * 1024 + mid * 32 + low) as u32));
            intern(leaf, &mut data)
        });
        data[root] = intern(branch, &mut data);
    }
    let mut digest = blake3::Hasher::new();
    for word in &data {
        digest.update(&word.to_le_bytes());
    }
    Mapping {
        data,
        digest: digest.finalize().into(),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn case_rom_matches_rust_for_every_scalar() {
        let data = &super::mapping().data;
        for c in char::MIN..=char::MAX {
            let code = c as usize;
            let page = data[code >> 10] as usize;
            let start = data[page + (code >> 5 & 31)] as usize;
            let word = data[start + (code & 31)];
            for (shift, expected) in [
                (0, c.to_lowercase().to_string()),
                (51, c.to_uppercase().to_string()),
            ] {
                let mapping: u128 = word >> shift;
                let len = (mapping >> 48 & 7) as usize;
                if len == 0 {
                    assert_eq!(c.to_string(), expected);
                } else {
                    assert_eq!(&mapping.to_le_bytes()[..len], expected.as_bytes());
                }
            }
        }
    }
}
