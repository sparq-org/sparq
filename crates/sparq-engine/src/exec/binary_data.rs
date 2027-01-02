//! `xsd:hexBinary` and `xsd:base64Binary`: `=` and `<` compare the bytes, as XPath does.

use oxrdf::vocab::xsd;
use std::cmp::Ordering;

/// A well-formed literal of one of the two datatypes.
#[derive(Clone, Copy)]
pub(crate) enum Binary<'a> {
    Hex(&'a str),
    Base64(&'a str),
}

impl<'a> Binary<'a> {
    pub(crate) fn covers(datatype: &str) -> bool {
        datatype == xsd::HEX_BINARY.as_str() || datatype == xsd::BASE_64_BINARY.as_str()
    }

    pub(crate) fn of_lit(value: &'a str, datatype: &str) -> Option<Self> {
        if datatype == xsd::HEX_BINARY.as_str() {
            let valid = value.len().is_multiple_of(2) && value.bytes().all(|b| b.is_ascii_hexdigit());
            return valid.then_some(Self::Hex(value));
        }
        (datatype == xsd::BASE_64_BINARY.as_str() && is_base64(value)).then_some(Self::Base64(value))
    }

    /// `None` for one value of each datatype: XSD has no such comparison.
    pub(crate) fn compare(self, other: Self) -> Option<Ordering> {
        let comparable = std::mem::discriminant(&self) == std::mem::discriminant(&other);
        comparable.then(|| self.digits().cmp(other.digits()))
    }

    /// The bits, four or six at a time from the highest. They have the order of the bytes: a
    /// shorter value lacks digits at the end, and its last one is filled up with zeros.
    pub(crate) fn digits(self) -> impl Iterator<Item = u8> + 'a {
        let text = match self {
            Self::Hex(text) | Self::Base64(text) => text,
        };
        text.bytes().filter_map(move |b| match self {
            Self::Hex(_) => char::from(b).to_digit(16).map(|d| d as u8),
            Self::Base64(_) => sextet(b),
        })
    }
}

fn sextet(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

/// Groups of four characters, with one space at most between any two (XSD 1.1 §3.3.16.2).
fn is_base64(text: &str) -> bool {
    if text.starts_with(' ') || text.ends_with(' ') || text.contains("  ") {
        return false;
    }
    let characters = || text.bytes().filter(|b| *b != b' ');
    let digits = characters().take_while(|b| *b != b'=').count();
    let padding = characters().skip(digits).count();
    let last = || characters().take(digits).last().and_then(sextet);
    characters().take(digits).all(|b| sextet(b).is_some())
        && characters().skip(digits).all(|b| b == b'=')
        && match (digits % 4, padding) {
            (0, 0) => true,
            // The bits of the last digit that belong to no byte are zero.
            (3, 1) => last().is_some_and(|d| d % 4 == 0),
            (2, 2) => last().is_some_and(|d| d % 16 == 0),
            _ => false,
        }
}
