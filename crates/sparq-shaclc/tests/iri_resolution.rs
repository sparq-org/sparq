//! The parsers resolve IRI references as RFC 3986 says. The reference here is written from
//! the RFC and shares no code with the generated parsers.

use sparq_shaclc::{parse, Profile, DEFAULT_BASE};

/// What the parser makes of `IMPORTS <reference>`.
fn resolved(base: &str, reference: &str, profile: Profile) -> String {
    let doc = format!("IMPORTS <{reference}>");
    let (graph, _) = parse(&doc, base, profile).unwrap_or_else(|e| panic!("<{base}> {doc}: {e}"));
    let imports: Vec<_> = graph
        .iter()
        .filter(|t| t.predicate.as_str() == "http://www.w3.org/2002/07/owl#imports")
        .collect();
    let [triple] = imports[..] else {
        panic!("{imports:?}")
    };
    let oxrdf::Term::NamedNode(iri) = &triple.object else {
        panic!("{triple}")
    };
    iri.as_str().to_string()
}

/// Every example of RFC 3986 section 5.4, and bases without a path.
#[test]
fn resolves_the_examples_of_rfc_3986() {
    const BASE: &str = "http://a/b/c/d;p?q";
    for (base, reference, expected) in [
        (BASE, "g:h", "g:h"),
        (BASE, "g", "http://a/b/c/g"),
        (BASE, "./g", "http://a/b/c/g"),
        (BASE, "g/", "http://a/b/c/g/"),
        (BASE, "/g", "http://a/g"),
        (BASE, "//g", "http://g"),
        (BASE, "?y", "http://a/b/c/d;p?y"),
        (BASE, "g?y", "http://a/b/c/g?y"),
        (BASE, "#s", "http://a/b/c/d;p?q#s"),
        (BASE, "g#s", "http://a/b/c/g#s"),
        (BASE, "g?y#s", "http://a/b/c/g?y#s"),
        (BASE, ";x", "http://a/b/c/;x"),
        (BASE, "g;x", "http://a/b/c/g;x"),
        (BASE, "g;x?y#s", "http://a/b/c/g;x?y#s"),
        (BASE, "", "http://a/b/c/d;p?q"),
        (BASE, ".", "http://a/b/c/"),
        (BASE, "./", "http://a/b/c/"),
        (BASE, "..", "http://a/b/"),
        (BASE, "../", "http://a/b/"),
        (BASE, "../g", "http://a/b/g"),
        (BASE, "../..", "http://a/"),
        (BASE, "../../", "http://a/"),
        (BASE, "../../g", "http://a/g"),
        (BASE, "../../../g", "http://a/g"),
        (BASE, "../../../../g", "http://a/g"),
        (BASE, "/./g", "http://a/g"),
        (BASE, "/../g", "http://a/g"),
        (BASE, "g.", "http://a/b/c/g."),
        (BASE, ".g", "http://a/b/c/.g"),
        (BASE, "g..", "http://a/b/c/g.."),
        (BASE, "..g", "http://a/b/c/..g"),
        (BASE, "./../g", "http://a/b/g"),
        (BASE, "./g/.", "http://a/b/c/g/"),
        (BASE, "g/./h", "http://a/b/c/g/h"),
        (BASE, "g/../h", "http://a/b/c/h"),
        (BASE, "g;x=1/./y", "http://a/b/c/g;x=1/y"),
        (BASE, "g;x=1/../y", "http://a/b/c/y"),
        (BASE, "g?y/./x", "http://a/b/c/g?y/./x"),
        (BASE, "g?y/../x", "http://a/b/c/g?y/../x"),
        (BASE, "g#s/./x", "http://a/b/c/g#s/./x"),
        (BASE, "g#s/../x", "http://a/b/c/g#s/../x"),
        (BASE, "http:g", "http:g"),
        ("http://e.org", "lib", "http://e.org/lib"),
        ("http://e.org?q", "lib", "http://e.org/lib"),
        (DEFAULT_BASE, "lib", "urn:lib"),
    ] {
        assert_eq!(resolve_against(base, reference), expected, "{reference}");
        for profile in [Profile::Strict, Profile::Extended] {
            assert_eq!(resolved(base, reference, profile), expected, "{reference}");
        }
    }
}

/// Every sequence of four pieces, among them the ones with a meaning of their own.
#[test]
fn resolves_every_combination_of_delimiters() {
    const BASES: &[&str] = &[
        "http://h",
        "http://h?q",
        "http://h/a/b",
        "http://h/a/b/../c?q#f",
        DEFAULT_BASE,
        "u:a/b/c",
        "u:",
    ];
    const PIECES: &[&str] = &["", ".", "..", "a", "..a", ":", "/", "//", "?", "#", "u:"];
    for base in BASES {
        for n in 0..PIECES.len().pow(4) {
            let reference: String = (0..4)
                .map(|i| PIECES[n / PIECES.len().pow(i) % PIECES.len()])
                .collect();
            assert_eq!(
                resolved(base, &reference, Profile::Strict),
                resolve_against(base, &reference),
                "<{reference}> against <{base}>"
            );
        }
    }
}

/// RFC 3986, section 5.2.
fn resolve_against(base: &str, reference: &str) -> String {
    let r = IriParts::split(reference);
    let b = IriParts::split(base);
    let (scheme, authority, path, query);
    if r.scheme.is_some() || r.authority.is_some() {
        scheme = r.scheme.or(b.scheme);
        authority = r.authority;
        path = remove_dot_segments(r.path);
        query = r.query;
    } else {
        scheme = b.scheme;
        authority = b.authority;
        if r.path.is_empty() {
            path = b.path.to_string();
            query = r.query.or(b.query);
        } else {
            path = if r.path.starts_with('/') {
                remove_dot_segments(r.path)
            } else if b.authority.is_some() && b.path.is_empty() {
                remove_dot_segments(&format!("/{}", r.path))
            } else {
                let directory = b.path.rfind('/').map_or("", |slash| &b.path[..=slash]);
                remove_dot_segments(&format!("{directory}{}", r.path))
            };
            query = r.query;
        }
    }
    let mut out = String::with_capacity(base.len() + reference.len());
    if let Some(scheme) = scheme {
        out.push_str(scheme);
        out.push(':');
    }
    if let Some(authority) = authority {
        out.push_str("//");
        out.push_str(authority);
    }
    out.push_str(&path);
    if let Some(query) = query {
        out.push('?');
        out.push_str(query);
    }
    if let Some(fragment) = r.fragment {
        out.push('#');
        out.push_str(fragment);
    }
    out
}

/// The components of an IRI reference (RFC 3986, appendix B).
struct IriParts<'a> {
    scheme: Option<&'a str>,
    authority: Option<&'a str>,
    path: &'a str,
    query: Option<&'a str>,
    fragment: Option<&'a str>,
}

impl<'a> IriParts<'a> {
    fn split(iri: &'a str) -> Self {
        let (rest, fragment) = match iri.split_once('#') {
            Some((rest, fragment)) => (rest, Some(fragment)),
            None => (iri, None),
        };
        let (rest, query) = match rest.split_once('?') {
            Some((rest, query)) => (rest, Some(query)),
            None => (rest, None),
        };
        let (scheme, rest) = match rest.split_once(':') {
            Some((scheme, rest)) if is_scheme(scheme) => (Some(scheme), rest),
            _ => (None, rest),
        };
        let (authority, path) = match rest.strip_prefix("//") {
            Some(rest) => {
                let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
                (Some(authority), path)
            }
            None => (None, rest),
        };
        Self {
            scheme,
            authority,
            path,
            query,
            fragment,
        }
    }
}

/// `scheme = ALPHA *( ALPHA / DIGIT / "+" / "-" / "." )`
fn is_scheme(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_alphabetic())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
}

/// RFC 3986 section 5.2.4.
fn remove_dot_segments(path: &str) -> String {
    // Everything before the first segment that starts with a dot stays as it is.
    let kept = if path.starts_with('.') {
        0
    } else {
        path.find("/.").unwrap_or(path.len())
    };
    let mut input = &path[kept..];
    let mut out = String::with_capacity(path.len());
    out.push_str(&path[..kept]);
    while !input.is_empty() {
        if let Some(rest) = input
            .strip_prefix("../")
            .or_else(|| input.strip_prefix("./"))
        {
            input = rest;
        } else if input.starts_with("/./") {
            input = &input[2..];
        } else if input == "/." {
            input = "/";
        } else if input.starts_with("/../") || input == "/.." {
            input = if input == "/.." { "/" } else { &input[3..] };
            out.truncate(out.rfind('/').unwrap_or(0));
        } else if input == "." || input == ".." {
            input = "";
        } else {
            let start = usize::from(input.starts_with('/'));
            let end = input[start..].find('/').map_or(input.len(), |i| i + start);
            out.push_str(&input[..end]);
            input = &input[end..];
        }
    }
    out
}
