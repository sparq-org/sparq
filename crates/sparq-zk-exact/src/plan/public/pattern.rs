//! Portable subset for the native evaluator of a closed SELECT. The name
//! scan has a separate, narrower language that it can prove with byte tests.
use super::{
    text::{plain, portable_fold},
    Function, E,
};
use sparq_merkle_suite::columns::WIDE_TEXT_BYTES;

pub(super) fn accepts(f: &Function, args: &[E]) -> bool {
    let (pattern, flags) = match (f, args) {
        (Function::Regex, [_, pattern, flags @ ..]) => (pattern, flags),
        (Function::Replace, [_, pattern, replacement, flags @ ..])
            if plain(replacement).is_some_and(|s| !s.contains(['$', '\\'])) =>
        {
            (pattern, flags)
        }
        _ => return false,
    };
    let fold = match flags {
        [] => false,
        [flag] => match plain(flag) {
            Some("") => false,
            Some("i") => true,
            _ => return false,
        },
        _ => return false,
    };
    // XPath REPLACE disallows a match on the empty string, even when the
    // actual input is nonempty. REGEX has no such restriction.
    plain(pattern)
        .and_then(|s| requires_input(s, fold))
        .is_some_and(|required| required || matches!(f, Function::Regex))
}

// Concatenation of atoms, each with at most one quantifier. No alternation,
// nested expressions, inline flags, escapes or engine-specific assertions.
fn requires_input(pattern: &str, fold: bool) -> Option<bool> {
    if fold && !pattern.bytes().all(portable_fold) {
        return None;
    }
    let body = pattern.strip_prefix('^').unwrap_or(pattern);
    let mut rest = body.strip_suffix('$').unwrap_or(body);
    let mut required = false;
    while !rest.is_empty() {
        let mut chars = rest.chars();
        let atom = chars.next()?;
        rest = chars.as_str();
        match atom {
            '[' => {
                let (class, tail) = rest.split_once(']')?;
                if !valid_class(class.as_bytes(), fold) {
                    return None;
                }
                rest = tail;
            }
            '(' => {
                let (group, tail) = rest.split_once(')')?;
                if group.is_empty() || !group.bytes().all(|b| b.is_ascii_alphanumeric()) {
                    return None;
                }
                rest = tail;
            }
            '\\' | '^' | '$' | '|' | '?' | '*' | '+' | ')' | ']' | '{' | '}' => return None,
            _ => {} // A literal scalar or the wildcard dot.
        }
        match rest.as_bytes().first() {
            Some(b'?' | b'*') => rest = &rest[1..],
            Some(b'+') => {
                required = true;
                rest = &rest[1..];
            }
            Some(b'{') => {
                let (bounds, tail) = rest[1..].split_once('}')?;
                let (min, max) = bounds.split_once(',').unwrap_or((bounds, ""));
                let min = count(min)?;
                if !max.is_empty() && count(max)? < min {
                    return None;
                }
                required |= min != 0;
                rest = tail;
            }
            _ => required = true,
        }
    }
    Some(required)
}

fn count(s: &str) -> Option<usize> {
    // Bound expansion at regex compilation, including for a repeated group.
    if !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok().filter(|&n| n <= WIDE_TEXT_BYTES)
}

fn valid_class(mut bytes: &[u8], fold: bool) -> bool {
    if bytes.is_empty() {
        return false;
    }
    while !bytes.is_empty() {
        bytes = match bytes {
            [lo, b'-', hi, tail @ ..]
                if lo <= hi
                    && (*lo..=*hi)
                        .all(|b| b.is_ascii_alphanumeric() && (!fold || portable_fold(b))) =>
            {
                tail
            }
            [b, tail @ ..] if b.is_ascii_alphanumeric() => tail,
            _ => return false,
        }
    }
    true
}
