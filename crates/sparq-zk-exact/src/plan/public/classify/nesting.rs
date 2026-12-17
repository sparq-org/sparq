//! Bound source nesting before PEG parsing. This pass only counts delimiters.
//! The parser still validates the tokens and the algebra has its own limit.
use super::{Result, DEPTH, NO};
use std::borrow::Cow;

// SPARQL 1.1 codepoints are substituted before tokenization. A codepoint
// can open a group, end a comment or even spell a VERSION keyword. Decode
// once, independently of the linked parser's optional preprocessing pass.
pub(super) fn decode(source: &str) -> Result<Cow<'_, str>> {
    let mut rest = source;
    let mut decoded = String::new();
    while let Some(i) = rest
        .as_bytes()
        .windows(2)
        .position(|pair| matches!(pair, b"\\u" | b"\\U"))
    {
        decoded.push_str(&rest[..i]);
        let width = if rest.as_bytes()[i + 1] == b'u' { 4 } else { 8 };
        let end = i + 2 + width;
        let Some(hex) = rest
            .get(i + 2..end)
            .filter(|h| h.bytes().all(|b| b.is_ascii_hexdigit()))
        else {
            // Leave non-escapes to the grammar (comments, escaped
            // backslashes). Some parsers also accept a leading plus.
            if rest[i + 2..].starts_with('+') {
                return Err(NO);
            }
            decoded.push_str(&rest[i..i + 2]);
            rest = &rest[i + 2..];
            continue;
        };
        let value = u32::from_str_radix(hex, 16).map_err(|_| NO)?;
        decoded.push(char::from_u32(value).ok_or(NO)?);
        rest = &rest[end..];
    }
    if rest.len() == source.len() {
        return Ok(Cow::Borrowed(source));
    }
    decoded.push_str(rest);
    // Reject a newly synthesized escape before a linked parser can
    // substitute it again, including across a substitution boundary.
    for (i, _) in decoded.match_indices('\\') {
        let width = match decoded.as_bytes().get(i + 1) {
            Some(b'u') => 4,
            Some(b'U') => 8,
            _ => continue,
        };
        if decoded
            .get(i + 2..i + 2 + width)
            .is_some_and(|s| u32::from_str_radix(s, 16).is_ok())
        {
            return Err(NO);
        }
    }
    Ok(Cow::Owned(decoded))
}

pub(super) fn check(text: &str) -> Result<()> {
    let mut bytes = text.as_bytes();
    let mut depth = 0usize;
    while let Some((&b, rest)) = bytes.split_first() {
        bytes = rest;
        match b {
            b'#' => {
                let end = rest.iter().position(|b| matches!(b, b'\r' | b'\n'));
                bytes = &rest[end.unwrap_or(rest.len())..];
            }
            b'\'' | b'"' => bytes = quoted(rest, b)?,
            // PN_LOCAL_ESC can escape parentheses, apostrophes and '#'.
            b'\\' => bytes = rest.get(1..).ok_or(NO)?,
            b'<' if rest.starts_with(b"<") => {
                if let Some(end) = iri_end(&rest[1..]) {
                    // A comparison immediately followed by an IRIREF.
                    bytes = &rest[1 + end..];
                } else {
                    bytes = &rest[1..];
                    depth += 1;
                }
            }
            b'>' if rest.starts_with(b">") => {
                bytes = &rest[1..];
                depth = depth.checked_sub(1).ok_or(NO)?;
            }
            b'<' => {
                // A comparison has no IRIREF terminator before the first
                // disallowed character. Never swallow the next '<'.
                if let Some(end) = iri_end(rest) {
                    bytes = &rest[end..];
                }
            }
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.checked_sub(1).ok_or(NO)?,
            _ => (),
        }
        if depth > DEPTH {
            return Err(NO);
        }
    }
    (depth == 0).then_some(()).ok_or(NO)
}

fn iri_end(bytes: &[u8]) -> Option<usize> {
    for (i, &c) in bytes.iter().enumerate() {
        if c == b'>' {
            return Some(i + 1);
        }
        if c <= b' ' || b"<\"{}|^`\\".contains(&c) {
            return None;
        }
    }
    None
}

fn quoted(mut bytes: &[u8], quote: u8) -> Result<&[u8]> {
    let long = bytes.starts_with(&[quote; 2]);
    if long {
        bytes = &bytes[2..];
    }
    while let Some((&b, rest)) = bytes.split_first() {
        if b == quote {
            if !long {
                return Ok(rest);
            }
            if let Some(tail) = rest.strip_prefix(&[quote; 2]) {
                return Ok(tail);
            }
        }
        bytes = if b == b'\\' {
            rest.get(1..).ok_or(NO)?
        } else {
            rest
        };
    }
    Err(NO)
}
