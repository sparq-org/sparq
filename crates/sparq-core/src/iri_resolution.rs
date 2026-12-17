//! Resolution of string operands of the SPARQL IRI and URI functions.

use oxiri::{Iri, IriRef};

/// Resolve a SPARQL string operand against an absolute BASE. Absolute operands
/// preserve their spelling. Invalid references yield an expression error.
/// Relative paths follow RFC 3986 sections 5.2.2–5.2.4, including paths with
/// their own authority and dot segments inherited from the base directory.
pub fn resolve_iri_reference(base: &Iri<String>, raw: &str) -> Option<Iri<String>> {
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
    fn normal_and_abnormal_references() {
        // RFC 3986 section 5.4, strict resolution.
        let base = Iri::parse("http://a/b/c/d;p?q".to_owned()).unwrap();
        for (raw, expected) in [
            ("g:h", "g:h"),
            ("g", "http://a/b/c/g"),
            ("./g", "http://a/b/c/g"),
            ("g/", "http://a/b/c/g/"),
            ("/g", "http://a/g"),
            ("//g", "http://g"),
            ("?y", "http://a/b/c/d;p?y"),
            ("g?y", "http://a/b/c/g?y"),
            ("#s", "http://a/b/c/d;p?q#s"),
            ("g#s", "http://a/b/c/g#s"),
            ("g?y#s", "http://a/b/c/g?y#s"),
            (";x", "http://a/b/c/;x"),
            ("g;x", "http://a/b/c/g;x"),
            ("g;x?y#s", "http://a/b/c/g;x?y#s"),
            ("", "http://a/b/c/d;p?q"),
            (".", "http://a/b/c/"),
            ("./", "http://a/b/c/"),
            ("..", "http://a/b/"),
            ("../", "http://a/b/"),
            ("../g", "http://a/b/g"),
            ("../..", "http://a/"),
            ("../../", "http://a/"),
            ("../../g", "http://a/g"),
            ("../../../g", "http://a/g"),
            ("../../../../g", "http://a/g"),
            ("/./g", "http://a/g"),
            ("/../g", "http://a/g"),
            ("g.", "http://a/b/c/g."),
            (".g", "http://a/b/c/.g"),
            ("g..", "http://a/b/c/g.."),
            ("..g", "http://a/b/c/..g"),
            ("./../g", "http://a/b/g"),
            ("./g/.", "http://a/b/c/g/"),
            ("g/./h", "http://a/b/c/g/h"),
            ("g/../h", "http://a/b/c/h"),
            ("g;x=1/./y", "http://a/b/c/g;x=1/y"),
            ("g;x=1/../y", "http://a/b/c/y"),
            ("g?y/./x", "http://a/b/c/g?y/./x"),
            ("g?y/../x", "http://a/b/c/g?y/../x"),
            ("g#s/./x", "http://a/b/c/g#s/./x"),
            ("g#s/../x", "http://a/b/c/g#s/../x"),
            ("http:g", "http:g"),
        ] {
            assert_eq!(
                resolve_iri_reference(&base, raw).unwrap().as_str(),
                expected,
                "{raw}"
            );
        }
    }

    #[test]
    fn inherited_and_replaced_authorities() {
        let base = Iri::parse("https://h/a/../b/./c?q#f".to_owned()).unwrap();
        for (raw, expected) in [
            ("//other/a/../b", "https://other/b"),
            ("//other/b", "https://other/b"),
            ("//o/a//./../b?x/../y#z/.", "https://o/a/b?x/../y#z/."),
            ("https://other/a/../b", "https://other/a/../b"),
            ("d", "https://h/b/d"),
            ("../d", "https://h/d"),
            ("%2e%2E/δ", "https://h/b/%2e%2E/δ"),
            ("#new", "https://h/a/../b/./c?q#new"),
            ("?new", "https://h/a/../b/./c?new"),
            ("//other", "https://other"),
        ] {
            assert_eq!(
                resolve_iri_reference(&base, raw).unwrap().as_str(),
                expected,
                "{raw}"
            );
        }
        for invalid in ["bad iri", "bad%xx/..", "1:a", "//[", "#a#b"] {
            assert!(resolve_iri_reference(&base, invalid).is_none(), "{invalid}");
        }
    }
}
