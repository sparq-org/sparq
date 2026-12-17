//! Shared SPARQL resolution for IRIREF, IRI() and URI().

use oxiri::{Iri, IriRef};

/// Resolve a SPARQL IRI reference against an absolute BASE. Absolute operands
/// preserve their spelling. Invalid references return `None`.
/// Relative paths follow RFC 3986 sections 5.2.2–5.2.4, including paths with
/// their own authority and dot segments inherited from the base directory.
pub fn resolve_iri_reference(base: &Iri<String>, raw: &str) -> Option<Iri<String>> {
    // With no dot segments to remove, oxiri validates and merges directly
    // into one output buffer. Check both paths before taking that shortcut.
    if !has_dot_segment(raw) && !has_dot_segment(base.path()) {
        return base.resolve(raw).ok();
    }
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
