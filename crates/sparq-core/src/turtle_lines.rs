//! Borrow terms in Turtle chunks made entirely of simple triple lines.
//! The statement scanner has already separated the directive snapshot.
//! Declining drops the entire partial dictionary, including any earlier rows.

use super::{Dict, Id, TurtleParser};
use oxrdf::vocab::{rdf, xsd};
use oxrdf::NamedNodeRef;
use rustc_hash::FxHashMap;

pub(super) fn parse(
    directives: &[u8],
    body: &[u8],
    capacity: usize,
) -> Option<(Dict, Vec<[Id; 3]>)> {
    // Bound the cost of replaying directives if a chunk falls back. Screen
    // for possible language tags and escapes before interning any rows.
    if directives.len() > body.len() / 4 || memchr::memchr2(b'@', b'\\', body).is_some() {
        return None;
    }

    // Let the regular parser handle declaration syntax and prefix redefinitions.
    // A base can also affect absolute references via dot-segment resolution.
    #[cfg(test)]
    tests::STARTED.set(true);
    let mut header = TurtleParser::new().for_slice(directives);
    if header.next().is_some() || header.base_iri().is_some() {
        return None;
    }
    let mut names = Names {
        prefixes: header.prefixes().collect(),
        expanded: String::new(),
    };
    let mut dict = Dict::with_capacity(capacity);
    // One row per line. Cap the reservation for non-matching input full of blank lines.
    let lines = memchr::memchr_iter(b'\n', body).count() + usize::from(!body.ends_with(b"\n"));
    let mut rows = Vec::with_capacity(lines.min(body.len() / 8));
    // The directive snapshot and dictionary are fixed for this chunk. Keep
    // common predicates and datatypes, bounding storage for open vocabularies.
    let mut predicates = FxHashMap::default();
    let mut datatypes = FxHashMap::<&str, String>::default();
    let mut previous = None;
    for line in std::str::from_utf8(body).ok()?.lines() {
        let line = line.trim_matches([' ', '\t']).strip_suffix('.')?;
        let (subject, rest) = line.split_once([' ', '\t'])?;
        let (predicate, object) = rest
            .trim_start_matches([' ', '\t'])
            .split_once([' ', '\t'])?;
        let s = match previous {
            Some((token, id)) if token == subject => id,
            _ => {
                let id = names.resource(subject, &mut dict)?;
                previous = Some((subject, id));
                id
            }
        };
        let p = if let Some(&id) = predicates.get(predicate) {
            id
        } else {
            let iri = if predicate == "a" {
                rdf::TYPE.as_str()
            } else {
                names.iri(predicate)?
            };
            let id = dict.intern_iri(iri);
            if predicates.len() < 128 {
                predicates.insert(predicate, id);
            }
            id
        };
        let object = object.trim_matches([' ', '\t']);
        let o = if let Some(quoted) = object.strip_prefix('"') {
            let (value, suffix) = quoted.split_once('"')?;
            if value.contains('\r') {
                return None;
            }
            let datatype = if suffix.is_empty() {
                xsd::STRING.as_str()
            } else if let Some(iri) = datatypes.get(suffix) {
                iri.as_str()
            } else {
                let iri = names.iri(suffix.strip_prefix("^^")?)?;
                if iri == rdf::LANG_STRING.as_str() || iri == rdf::DIR_LANG_STRING.as_str() {
                    return None;
                }
                if datatypes.len() < 16 && iri.len() <= 256 {
                    datatypes.insert(suffix, iri.to_owned());
                }
                iri
            };
            dict.intern_lit(value, datatype, None)
        } else {
            names.resource(object, &mut dict)?
        };
        rows.push([s, p, o]);
    }
    Some((dict, rows))
}

struct Names<'a> {
    prefixes: FxHashMap<&'a str, &'a str>,
    expanded: String,
}

impl Names<'_> {
    fn resource(&mut self, token: &str, dict: &mut Dict) -> Option<Id> {
        if let Some(label) = token.strip_prefix("_:") {
            return simple_name(label).then(|| dict.intern_blank(label));
        }
        Some(dict.intern_iri(self.iri(token)?))
    }

    fn iri<'a>(&'a mut self, token: &'a str) -> Option<&'a str> {
        let iri = if let Some(raw) = token.strip_prefix('<') {
            raw.strip_suffix('>')?
        } else {
            let (prefix, local) = token.split_once(':')?;
            if !simple_name(local) {
                return None;
            }
            self.expanded.clear();
            self.expanded.push_str(self.prefixes.get(prefix)?);
            self.expanded.push_str(local);
            &self.expanded
        };
        // Validate the complete IRI, including expansions into an authority.
        NamedNodeRef::new(iri).ok().map(|node| node.as_str())
    }
}

// Common subset of PN_LOCAL and BLANK_NODE_LABEL, without escapes or dots.
fn simple_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{parse_turtle_chunk, TurtleChunks};

    thread_local! {
        pub(super) static STARTED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    fn compare(chunks: &TurtleChunks<'_>, fast: bool) {
        let (end, body) = chunks.bodies[0];
        let direct = parse(&chunks.directives[..end], body, 0);
        assert_eq!(direct.is_some(), fast, "{}", String::from_utf8_lossy(body));
        let mut reference = Dict::new();
        let expected = parse_turtle_chunk(&chunks.input(0), &mut reference);
        let actual = chunks.parse(0);
        match (expected, actual) {
            (Ok(rows), Ok(chunk)) => {
                for (dict, triples) in [Some(chunk), direct].into_iter().flatten() {
                    assert_eq!(triples, rows);
                    assert_eq!(dict.len(), reference.len());
                    for id in 1..=dict.len() as Id {
                        assert_eq!(dict.term(id), reference.term(id));
                    }
                }
            }
            (Err(expected), Err(actual)) => assert_eq!(actual, expected),
            _ => panic!("acceptance changed for {}", String::from_utf8_lossy(body)),
        }
    }

    #[test]
    fn borrowed_lines_match_general_parser_in_id_order() {
        let header = b"PREFIX ex: <urn:old:>\n@prefix ex: <urn:new:> .\nPREFIX : <urn:>\n";
        let mut body = String::new();
        for s in ["_:ab", "_:0", "ex:_sub-1", ":0", "<urn:α>"] {
            for p in ["a", "ex:type", "<urn:p>"] {
                for o in [
                    "ex:a",
                    ":obj",
                    "_:ab",
                    "<https://example.org/a#b>",
                    "\"\"",
                    "\"α . # 🙂\"",
                    "\"01\"^^ex:custom",
                    "\"7\"^^<http://www.w3.org/2001/XMLSchema#integer>",
                ] {
                    body.push_str(&format!("{s}\t{p}  {o}.\r\n"));
                }
            }
        }
        // Cross both memo limits, then revisit cached and uncached tokens.
        for i in (0..150).chain([0, 149]) {
            body.push_str(&format!(":s :p{i} \"value\"^^:d{i}.\n"));
        }
        body.push_str(&format!(":s :p0 \"value\"^^:{}. ", "z".repeat(300)));
        let chunks = TurtleChunks {
            directives: header.to_vec(),
            bodies: vec![(header.len(), body.as_bytes())],
        };
        compare(&chunks, true);
    }

    #[test]
    fn row_reservation_counts_lines_even_with_long_terms() {
        let directives = b"@prefix : <urn:test:> .\n".to_vec();
        let body = format!(":s :p :{} .\n:s :p :o .", "z".repeat(256));
        let chunks = TurtleChunks {
            bodies: vec![(directives.len(), body.as_bytes())],
            directives,
        };
        STARTED.set(false);
        let (_, rows) = chunks.parse(0).unwrap();
        assert!(STARTED.get());
        assert_eq!(rows, [[1, 2, 3], [1, 2, 4]]);
        assert_eq!(rows.capacity(), rows.len());
    }

    fn check_early_decline(directives: Vec<u8>, body: &str) {
        let chunks = TurtleChunks {
            bodies: vec![(directives.len(), body.as_bytes())],
            directives,
        };
        STARTED.set(false);
        compare(&chunks, false);
        assert!(!STARTED.get(), "unnecessary directive replay");
    }

    #[test]
    fn large_snapshots_go_straight_to_the_general_parser() {
        let prefixes = b"@prefix : <urn:test:> .\n".repeat(256);
        check_early_decline(prefixes, &":s :p :o .\n".repeat(8));
        let bases = b"@base <https://example.org/> .\n".repeat(256);
        check_early_decline(bases, &"<s> <p> <o> .\n".repeat(8));
    }

    #[test]
    fn late_language_tags_and_escapes_skip_the_entire_attempt() {
        let body = ":s :p :o .\n".repeat(1024);
        for tail in [
            r#":s :p "bonjour"@fr ."#,
            r#":s :p "escaped\nline" ."#,
            r":s :p :a\#b .",
        ] {
            check_early_decline(b"PREFIX : <urn:test:>\n".to_vec(), &format!("{body}{tail}"));
        }
    }

    #[test]
    fn decline_restarts_the_whole_chunk_even_after_valid_rows() {
        for tail in [
            ":s :p 42 ; :q true .",
            ":s :p 'x' .",
            ":s :p :has.dot .",
            ":s :p \"\"\"two\nlines\"\"\" .",
            ":s :p :o, :o .",
            ":s :p :o . :t :p :o .",
            ":s :p <<( :a :b :c )>> .",
            ":s :p \"bad\rline\" .",
            ":s :p \"x\"^^rdf:langString .",
            ":s :p \"x\"^^rdf:dirLangString .",
            ":s _:p :o .",
            "_:-bad :p :o .",
            ":s :p :-bad .",
            ":s :p unknown:x .",
            ":s :p <relative> .",
            ":s :p <http://example.org/%> .",
            ":s :p :o",
        ] {
            let directives = b"PREFIX : <urn:test:>\nPREFIX rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#>\n".to_vec();
            let body = format!("{}{tail}", ":s :p :o .\n".repeat(32));
            let chunks = TurtleChunks {
                bodies: vec![(directives.len(), body.as_bytes())],
                directives,
            };
            compare(&chunks, false);
        }
        let body = b"<urn:s> <urn:p> <urn:o> .\n".repeat(8);
        for header in [
            "@base <https://example.org/> .\n",
            "@prefix invalid: <relative> .\n",
            "@prefix x: <urn:x:>\n",
        ] {
            let chunks = TurtleChunks {
                directives: header.as_bytes().to_vec(),
                bodies: vec![(header.len(), &body)],
            };
            compare(&chunks, false);
        }
    }
}
