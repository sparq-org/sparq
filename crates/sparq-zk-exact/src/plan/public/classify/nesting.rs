//! Bound source nesting before PEG parsing. This pass only counts delimiters.
//! The parser still validates the tokens and the algebra has its own limit.
use super::{Result, DEPTH, NO};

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
                bytes = &rest[1..];
                depth += 1;
            }
            b'>' if rest.starts_with(b">") => {
                bytes = &rest[1..];
                depth = depth.checked_sub(1).ok_or(NO)?;
            }
            b'<' => {
                // A comparison has no IRIREF terminator before the first
                // disallowed character. Never swallow the next '<'.
                for (i, &c) in rest.iter().enumerate() {
                    if c == b'>' {
                        bytes = &rest[i + 1..];
                        break;
                    }
                    if c <= b' ' || b"<\"{}|^`\\".contains(&c) {
                        break;
                    }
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
