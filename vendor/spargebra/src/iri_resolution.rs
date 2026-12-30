//! Shared SPARQL resolution for IRIREF, IRI() and URI().

use oxiri::{Iri, IriRef};

/// Resolve a SPARQL IRI reference against an absolute BASE. Absolute operands
/// preserve their spelling. Invalid references return `None`.
/// Relative paths follow RFC 3986 sections 5.2.2–5.2.4, including paths with
/// their own authority and dot segments inherited from the base directory.
/// A path starting with `//` after merging without an authority is rejected
/// because serializing it would introduce an authority.
pub fn resolve_iri_reference(base: &Iri<String>, raw: &str) -> Option<Iri<String>> {
    // The buffer has room for the base and the reference, however short the result is.
    let mut iri = resolve(base, raw)?.into_inner();
    iri.shrink_to_fit();
    Some(Iri::parse_unchecked(iri))
}

fn resolve(base: &Iri<String>, raw: &str) -> Option<Iri<String>> {
    // A colon in the first segment requires a scheme (RFC 3986 section 4.2).
    // Validate the entire operand before consulting or reserving for BASE.
    if has_scheme(raw) {
        return Iri::parse(raw.to_owned()).ok();
    }
    // With no dot segments to remove, oxiri validates and merges directly
    // into one output buffer. Check both paths before taking that shortcut.
    if !has_dot_segment(raw) && !has_dot_segment(base.path()) {
        return base.resolve(raw).ok();
    }
    resolve_full(base, raw)
}

/// Whether `raw` can only be an absolute IRI, so that BASE is not read.
pub(crate) fn has_scheme(raw: &str) -> bool {
    raw.split_once(':')
        .is_some_and(|(head, _)| !head.contains(['/', '?', '#']))
}

fn resolve_full(base: &Iri<String>, raw: &str) -> Option<Iri<String>> {
    let reference = IriRef::parse(raw).ok()?;
    if reference.is_absolute() {
        return Iri::parse(raw.to_owned()).ok();
    }
    let path = reference.path();
    if reference.authority().is_none() && path.is_empty() {
        // An empty path inherits the base path verbatim, including dot segments.
        return base.resolve(raw).ok();
    }
    let authority = reference.authority().or_else(|| base.authority());
    let mut result = String::with_capacity(base.as_str().len() + raw.len() + 1);
    result.push_str(base.scheme());
    result.push(':');
    if let Some(host) = authority {
        result.push_str("//");
        result.push_str(host);
    }
    let mut merged = String::new();
    if reference.authority().is_none() && !path.starts_with('/') {
        if let Some(end) = base.path().rfind('/') {
            merged.push_str(&base.path()[..=end]);
        } else if authority.is_some() {
            merged.push('/');
        }
    }
    merged.push_str(path);
    let start = result.len();
    remove_dot_segments(&merged, &mut result);
    if authority.is_none() && result[start..].starts_with("//") {
        return None;
    }
    if let Some(query) = reference.query() {
        result.push('?');
        result.push_str(query);
    }
    if let Some(fragment) = reference.fragment() {
        result.push('#');
        result.push_str(fragment);
    }
    Iri::parse(result).ok()
}

// A dot segment can end immediately before a query or fragment. A match
// outside the path is harmless and just selects the full parser.
fn has_dot_segment(s: &str) -> bool {
    s.contains('.')
        && s.split(['/', '?', '#'])
            .any(|part| matches!(part, "." | ".."))
}

// Operate on the path alone. Empty segments and percent escapes are significant.
fn remove_dot_segments(mut input: &str, out: &mut String) {
    let start = out.len();
    while !input.is_empty() {
        if let Some(rest) = input
            .strip_prefix("../")
            .or_else(|| input.strip_prefix("./"))
        {
            input = rest;
        } else if input.starts_with("/./") {
            input = &input[2..];
        } else if input == "/." {
            out.push('/');
            break;
        } else if input.starts_with("/../") || input == "/.." {
            out.truncate(start + out[start..].rfind('/').unwrap_or(0));
            if input == "/.." {
                out.push('/');
                break;
            }
            input = &input[3..];
        } else if matches!(input, "." | "..") {
            break;
        } else {
            let skip = usize::from(input.starts_with('/'));
            let end = input[skip..].find('/').map_or(input.len(), |n| n + skip);
            out.push_str(&input[..end]);
            input = &input[end..];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merging_cannot_introduce_an_authority() {
        let base = Iri::parse("urn:/x".to_owned()).unwrap();
        for raw in [".//y", "a/..//y", "/.//y?x#f"] {
            assert!(resolve_iri_reference(&base, raw).is_none(), "{raw}");
        }
        for raw in ["//y", "urn://y"] {
            let iri = resolve_iri_reference(&base, raw).unwrap();
            assert_eq!(iri.authority(), Some("y"));
            assert_eq!(iri.as_str(), "urn://y");
        }
        let base = Iri::parse("https://h/x".to_owned()).unwrap();
        let iri = resolve_iri_reference(&base, ".//y").unwrap();
        assert_eq!(iri.authority(), Some("h"));
        assert_eq!(iri.path(), "//y");
    }

    #[test]
    fn shortcuts_match_full_resolution() {
        for origin in [
            "urn:/x",
            "urn:opaque/x",
            "https://h",
            "https://user@h:443/a.b/c?q#f",
            "https://h/x/../b/",
        ] {
            let base = Iri::parse(origin.to_owned()).unwrap();
            for prefix in [
                "",
                "x",
                "a:b",
                "/",
                "./",
                "../",
                "x/",
                "//h:80/",
                "//[::1]/",
                "https://other/a/../",
                "a+b.c-d:",
                "?q",
                "#f",
                "1:",
                "bad iri",
            ] {
                for suffix in [
                    "", "δ", ":x", "/a:b", "?k:v", "#k:v", "%2e", "%zz", ".", "..", "/..//x",
                ] {
                    let raw = format!("{prefix}{suffix}");
                    let fast = resolve_iri_reference(&base, &raw);
                    let full = resolve_full(&base, &raw);
                    assert_eq!(fast, full, "{origin} + {raw}");
                    if let (Some(a), Some(b)) = (fast, full) {
                        assert_eq!(a.scheme(), b.scheme());
                        assert_eq!(a.authority(), b.authority());
                        assert_eq!(a.path(), b.path());
                        assert_eq!(a.query(), b.query());
                        assert_eq!(a.fragment(), b.fragment());
                    }
                }
            }
        }
    }
}
