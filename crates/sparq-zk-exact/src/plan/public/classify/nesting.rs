//! Bound source nesting before PEG parsing. This pass only counts delimiters.
//! The parser still validates the tokens and the algebra has its own limit.
use super::{Result, DEPTH, NO};

// The production grammar decodes UCHAR inside strings and IRIREFs. Never
// rewrite a backslash, including the second half of an escaped backslash.
// Reject codepoint substitutions outside those tokens, even in comments.
fn codepoint(bytes: &[u8]) -> Option<usize> {
    let width = match bytes.get(1)? {
        b'u' => 4,
        b'U' => 8,
        _ => return None,
    };
    (bytes.first() == Some(&b'\\') && bytes.get(2..2 + width)?.iter().all(u8::is_ascii_hexdigit))
        .then_some(width + 2)
}

pub(super) fn check(text: &str) -> Result<()> {
    let mut bytes = text.as_bytes();
    let mut depth = 0usize;
    while let Some((&b, rest)) = bytes.split_first() {
        if b == b'\\' && codepoint(bytes).is_some() {
            return Err(NO);
        }
        bytes = rest;
        match b {
            b'#' => {
                let end = rest.iter().position(|b| matches!(b, b'\r' | b'\n'));
                let (comment, tail) = rest.split_at(end.unwrap_or(rest.len()));
                if (0..comment.len()).any(|i| codepoint(&comment[i..]).is_some()) {
                    return Err(NO);
                }
                bytes = tail;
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
    let mut i = 0;
    while let Some(&c) = bytes.get(i) {
        if c == b'\\' {
            i += codepoint(&bytes[i..])?;
            continue;
        }
        if c == b'>' {
            return Some(i + 1);
        }
        if c <= b' ' || b"<\"{}|^`\\".contains(&c) {
            return None;
        }
        i += 1;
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
