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
        last_namespace: None,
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
        let (subject, rest) = field(line)?;
        let (predicate, object) = field(rest.trim_start_matches([' ', '\t']))?;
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

// Both separators are single-byte ASCII, so both cuts are UTF-8 boundaries.
fn field(line: &str) -> Option<(&str, &str)> {
    let i = memchr::memchr2(b' ', b'\t', line.as_bytes())?;
    Some((&line[..i], &line[i + 1..]))
}

struct Names<'a> {
    prefixes: FxHashMap<&'a str, &'a str>,
    expanded: String,
    last_namespace: Option<&'a str>,
}

impl<'a> Names<'a> {
    fn resource(&mut self, token: &'a str, dict: &mut Dict) -> Option<Id> {
        if let Some(label) = token.strip_prefix("_:") {
            return simple_name(label).then(|| dict.intern_blank(label));
        }
        let (prefix, local) = if let Some(raw) = token.strip_prefix('<') {
            let iri = raw.strip_suffix('>')?;
            if let Some(prefix) = self.last_namespace {
                if let Some(local) = iri.strip_prefix(prefix).filter(|name| simple_name(name)) {
                    return Some(dict.intern_iri_parts(prefix, local));
                }
            }
            let parts = crate::dict::split_iri(checked_iri(iri)?);
            self.last_namespace = can_append_local(parts.0).then_some(parts.0);
            parts
        } else {
            let (prefix, local) = self.prefixed(token)?;
            if !can_append_local(prefix) {
                return Some(dict.intern_iri(self.expand(prefix, local)?));
            }
            (prefix, local)
        };
        Some(dict.intern_iri_parts(prefix, local))
    }

    fn prefixed<'b>(&self, token: &'b str) -> Option<(&'a str, &'b str)> {
        let (prefix, local) = token.split_once(':')?;
        if !simple_name(local) {
            return None;
        }
        Some((*self.prefixes.get(prefix)?, local))
    }

    fn iri<'b>(&'b mut self, token: &'b str) -> Option<&'b str> {
        if let Some(raw) = token.strip_prefix('<') {
            return checked_iri(raw.strip_suffix('>')?);
        }
        let (prefix, local) = self.prefixed(token)?;
        self.expand(prefix, local)
    }

    fn expand(&mut self, prefix: &str, local: &str) -> Option<&str> {
        self.expanded.clear();
        self.expanded.push_str(prefix);
        self.expanded.push_str(local);
        checked_iri(&self.expanded)
    }
}

// A simple name contains only unreserved bytes. After a checked slash or
// fragment delimiter it cannot change IRI syntax or the dictionary split.
// Exclude a possible authority introducer and revalidate other expansions.
fn can_append_local(prefix: &str) -> bool {
    prefix.ends_with(['/', '#']) && !prefix.ends_with("//")
}

fn checked_iri(iri: &str) -> Option<&str> {
    NamedNodeRef::new(iri).ok().map(|node| node.as_str())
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
    use crate::{dict::IRI_SPLITS, parse_turtle_chunk, TurtleChunks};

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
    fn resource_namespaces_reuse_only_checked_boundaries() {
        let directives =
            b"PREFIX ex: <http://example.org/path/>\nPREFIX f: <urn:test#>\nPREFIX u: <urn:>\n";
        // Keep even the first line above the directive replay threshold
        // without interning extra terms in the split-count check.
        let padding = " ".repeat(4 * directives.len());
        for (first, second, splits) in [
            ("ex:Name", "<http://example.org/path/Name>", 1),
            ("f:Name", "f:Name_1", 0),
            ("ex:Name", "ex:Name-1", 0),
            ("<urn:test#A>", "<urn:test#B>", 1),
            ("<http://example.org/a>", "<http://example.org/b>", 1),
            ("<http://example.org/a>", "<http://example.org/x/y>", 2),
            ("<http://example.org/a>", "<http://example.org/b%20c>", 2),
            ("<http://example.org/a>", "<http://example.org/δ>", 2),
            ("<urn:test>", "<urn:next>", 2),
            ("u:name", "u:next", 2),
            ("<http://one>", "<http://two>", 2),
            ("<http://a/x>", "<http://ab/y>", 2),
            ("<urn:test#A>", "<urn:test#B.C>", 2),
            ("<urn:test#A>", "<urn:test#B/C>", 2),
        ] {
            let body = format!("{first} a {second} .{padding}\n{second} a {first} .");
            let chunks = TurtleChunks {
                directives: directives.to_vec(),
                bodies: vec![(directives.len(), body.as_bytes())],
            };
            compare(&chunks, true);
            IRI_SPLITS.set(0);
            let line = body.lines().next().unwrap();
            parse(directives, line.as_bytes(), 0).unwrap();
            // The predicate shorthand also interns the type IRI once.
            assert_eq!(IRI_SPLITS.get(), splits + 1, "{line}");
        }
        let header = b"PREFIX port: <http://example.org:>\n";
        for (seed, tail) in [
            ("<http://x/a>", "<http://x/bad%>"),
            ("<http://x/a>", "<http://x/has space>"),
            ("<urn:test#A>", "<urn:test#A#B>"),
            ("<urn:test>", "<relative>"),
            ("port:80", "port:word"),
        ] {
            let body = format!("{seed} a {seed} .{padding}\n{seed} a {tail} .");
            parse(header, body.lines().next().unwrap().as_bytes(), 0).unwrap();
            let chunks = TurtleChunks {
                directives: header.to_vec(),
                bodies: vec![(header.len(), body.as_bytes())],
            };
            compare(&chunks, false);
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

    fn check_row_reservation(directives: Vec<u8>, term_len: usize) {
        let body = format!(":s :p :{} .\n:s :p :o .", "z".repeat(term_len));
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

    #[test]
    fn row_reservation_counts_lines_even_with_long_terms() {
        check_row_reservation(b"@prefix : <urn:test:> .\n".to_vec(), 256);
    }

    #[test]
    fn row_reservation_counts_lines_even_with_long_terms_and_directives() {
        let directives = b"@prefix : <urn:test:> .\n".repeat(256);
        let term_len = 4 * directives.len();
        check_row_reservation(directives, term_len);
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
