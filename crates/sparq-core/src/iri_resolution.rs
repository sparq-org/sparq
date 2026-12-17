//! Re-export the parser's resolver for evaluation and credential projection.

pub use spargebra::resolve_iri_reference;

#[cfg(test)]
mod tests {
    use super::*;
    use oxiri::Iri;

    #[test]
    fn simple_paths_and_dot_boundaries() {
        let base = Iri::parse("https://example.org/a.b/c".to_owned()).unwrap();
        for (raw, expected) in [
            ("child42", "https://example.org/a.b/child42"),
            ("file.ttl", "https://example.org/a.b/file.ttl"),
            ("//other/x/..?q", "https://other/?q"),
            ("//other/.#f", "https://other/#f"),
            ("//other/%2E./x", "https://other/%2E./x"),
            ("//other/x?../.#/../", "https://other/x?../.#/../"),
            ("//other/x//y", "https://other/x//y"),
            ("https://other/x/../y", "https://other/x/../y"),
        ] {
            assert_eq!(
                resolve_iri_reference(&base, raw).unwrap().as_str(),
                expected,
                "{raw}"
            );
        }
        for invalid in ["bad iri", "1:a", "//[", "x%zz", "#a#b"] {
            assert!(resolve_iri_reference(&base, invalid).is_none(), "{invalid}");
        }
    }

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
