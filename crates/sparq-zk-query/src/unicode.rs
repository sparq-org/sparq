//! Generate a read-only Unicode mapping table from the same standard library
//! as the engine. Only public query compilation uses this code. Nothing in
//! the table or its layout depends on an operand.
use std::{collections::HashMap, sync::OnceLock};

/// The tables of LCASE and UCASE, which a program holds only if it uses them.
pub(crate) struct Mapping {
    pub(crate) lower: Vec<u64>,
    pub(crate) upper: Vec<u64>,
    pub(crate) digest: [u8; 32],
}

pub(crate) fn mapping() -> &'static Mapping {
    static TABLE: OnceLock<Mapping> = OnceLock::new();
    TABLE.get_or_init(build)
}

// Store a replacement's UTF-8 bytes and length. Zero means copy the
// original sequence, including U+0000. An entry has 51 bits.
fn replacement(c: char, mut mapped: impl Iterator<Item = char>) -> u64 {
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
    u64::from_le_bytes(bytes) | ((len as u64) << 48)
}

// Final sigma is the context-sensitive mapping in str::to_lowercase.
// Probe the pinned library's exact Cased and Case_Ignorable transition
// after both possible left contexts. An ignorable character preserves it.
fn transition(c: char) -> u64 {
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

// Every scalar value with a case or a transition lies below the first bound or
// in one block of plane 14.
const PLANES: u32 = 0x20000;
const FORMATS: u32 = 0xe0000;
const BLOCK: usize = 512;

/// A radix tree with shared identical pages: one root for each block below
/// `PLANES`, one for the block at `FORMATS` and one for all others.
fn table(entry: impl Fn(char) -> u64) -> Vec<u64> {
    const ROOTS: usize = PLANES as usize / BLOCK;
    let entry = |code: usize| char::from_u32(code as u32).map_or(0, &entry);
    let mut data = vec![0; ROOTS + 2];
    // Insertion order is scalar order, independent of the hash map's order.
    let mut pages = HashMap::new();
    let mut intern = |page: Vec<u64>, data: &mut Vec<u64>| {
        *pages.entry(page).or_insert_with_key(|page| {
            let offset = data.len() as u64;
            data.extend(page);
            offset
        })
    };
    for root in 0..ROOTS + 2 {
        let block = match root {
            ROOTS => FORMATS as usize,
            root if root > ROOTS => PLANES as usize,
            root => root * BLOCK,
        };
        let branch = (0..BLOCK / 16)
            .map(|middle| {
                let leaf = (0..16).map(|low| entry(block + middle * 16 + low));
                intern(leaf.collect(), &mut data)
            })
            .collect();
        data[root] = intern(branch, &mut data);
    }
    data
}

fn build() -> Mapping {
    let lower = table(|c| replacement(c, c.to_lowercase()) | (transition(c) << 51));
    let upper = table(|c| replacement(c, c.to_uppercase()));
    let mut digest = blake3::Hasher::new();
    for word in lower.iter().chain(&upper) {
        digest.update(&word.to_le_bytes());
    }
    Mapping {
        lower,
        upper,
        digest: digest.finalize().into(),
    }
}

#[cfg(test)]
mod tests {
    use super::{mapping, transition, FORMATS, PLANES};

    #[test]
    fn case_tables_match_rust_for_every_scalar() {
        let tables = mapping();
        for c in char::MIN..=char::MAX {
            let code = c as u32;
            let root = match code {
                code if code < PLANES => code / 512,
                code if code / 512 == FORMATS / 512 => PLANES / 512,
                _ => PLANES / 512 + 1,
            };
            let find = |data: &[u64]| {
                let page = data[root as usize] + u64::from(code / 16 % 32);
                data[(data[page as usize] + u64::from(code % 16)) as usize]
            };
            let (lower, upper) = (find(&tables.lower), find(&tables.upper));
            assert_eq!(lower >> 51, transition(c), "{code:x}");
            for (word, expected) in [
                (lower, c.to_lowercase().to_string()),
                (upper, c.to_uppercase().to_string()),
            ] {
                let len = (word >> 48 & 7) as usize;
                if len == 0 {
                    assert_eq!(c.to_string(), expected);
                } else {
                    assert_eq!(&word.to_le_bytes()[..len], expected.as_bytes());
                }
            }
        }
    }
}
