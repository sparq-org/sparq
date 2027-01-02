//! Character classes of the N3 grammar, on UTF-8 input.

pub(crate) const SPACE: u8 = 1;
/// Characters that can directly follow a name.
pub(crate) const DELIMITER: u8 = 2;
pub(crate) const PREFIX_START: u8 = 4;
pub(crate) const LOCAL_START: u8 = 8;
pub(crate) const NAME: u8 = 16;
pub(crate) const LOCAL: u8 = 32;
pub(crate) const ESCAPABLE: u8 = 64;
/// Characters that an IRI cannot contain.
pub(crate) const NOT_IN_IRI: u8 = 128;

const fn classes() -> [u8; 256] {
    const fn is_in(set: &[u8], c: u8) -> bool {
        let mut i = 0;
        while i < set.len() {
            if set[i] == c {
                return true;
            }
            i += 1;
        }
        false
    }
    let mut table = [0; 256];
    let mut i = 0;
    while i < 128 {
        let c = i as u8;
        let letter = c.is_ascii_alphabetic();
        let name = letter || c == b'_' || c == b'-' || c.is_ascii_digit();
        let space = is_in(b" \t\n\x0b\x0c\r", c);
        let mut class = 0;
        if space {
            class |= SPACE;
        }
        if space || is_in(b",;!^#()[]{}\"'<>", c) {
            class |= DELIMITER;
        }
        if letter {
            class |= PREFIX_START;
        }
        if name && c != b'-' || c == b':' {
            class |= LOCAL_START;
        }
        if name {
            class |= NAME;
        }
        if name || c == b':' {
            class |= LOCAL;
        }
        if is_in(b"_~.-!$&'()*+,;=/?#@%", c) {
            class |= ESCAPABLE;
        }
        if c <= 0x20 || is_in(b"<>\\\"{}|^`", c) {
            class |= NOT_IN_IRI;
        }
        table[i] = class;
        i += 1;
    }
    table
}

static CLASSES: [u8; 256] = classes();

pub(crate) fn class(byte: u8) -> u8 {
    CLASSES[byte as usize]
}

/// The code point at `at` and its length in bytes. The input is valid UTF-8; past its end,
/// the code point is `END`.
pub(crate) fn code_point(input: &[u8], at: usize) -> (u32, usize) {
    let byte = |i: usize| input.get(at + i).map_or(0, |b| u32::from(*b) & 0x3f);
    match input.get(at) {
        None => (END, 0),
        Some(&b) if b < 0x80 => (u32::from(b), 1),
        Some(&b) if b < 0xe0 => ((u32::from(b) & 0x1f) << 6 | byte(1), 2),
        Some(&b) if b < 0xf0 => ((u32::from(b) & 0xf) << 12 | byte(1) << 6 | byte(2), 3),
        Some(&b) => (
            (u32::from(b) & 7) << 18 | byte(1) << 12 | byte(2) << 6 | byte(3),
            4,
        ),
    }
}

pub(crate) const END: u32 = u32::MAX;

/// White space as `\s` of a regular expression has it.
pub(crate) fn is_space(c: u32) -> bool {
    match c {
        0..=0x7f => class(c as u8) & SPACE != 0,
        0xa0 | 0x1680 | 0x2000..=0x200a | 0x2028 | 0x2029 | 0x202f | 0x205f | 0x3000 | 0xfeff => {
            true
        }
        _ => false,
    }
}

pub(crate) fn is_delimiter(c: u32) -> bool {
    match c {
        0..=0x7f => class(c as u8) & DELIMITER != 0,
        _ => is_space(c),
    }
}

/// Whether a code point after ASCII is in a class of name characters.
fn is_wide_name(c: u32, class: u8) -> bool {
    if class >= NAME && matches!(c, 0xb7 | 0x300..=0x36f | 0x203f | 0x2040) {
        return true;
    }
    matches!(c, 0xc0..=0xd6 | 0xd8..=0xf6 | 0xf8..=0x2ff | 0x370..=0x37d | 0x37f..=0x1fff
        | 0x200c | 0x200d | 0x2070..=0x218f | 0x2c00..=0x2fef | 0x3001..=0xd7ff
        | 0xf900..=0xfdcf | 0xfdf0..=0xfffd | 0x10000..=0xeffff)
}

/// The length of the character at `at` if it is in the class, else 0.
pub(crate) fn name_length(input: &[u8], at: usize, wanted: u8) -> usize {
    match input.get(at) {
        None => 0,
        Some(&b) if b < 0x80 => usize::from(class(b) & wanted != 0),
        Some(_) => {
            let (c, length) = code_point(input, at);
            if is_wide_name(c, wanted) {
                length
            } else {
                0
            }
        }
    }
}

/// The length of UTF-8 text in UTF-16 code units, in which JavaScript counts.
pub(crate) fn utf16_length(text: &[u8]) -> usize {
    text.iter()
        .map(|&b| usize::from(b & 0xc0 != 0x80) + usize::from(b >= 0xf0))
        .sum()
}
